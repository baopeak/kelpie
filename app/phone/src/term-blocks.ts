// Smart terminal segmentation for coding-agent sessions on mobile: distinguishes user input,
// agent prose, tool calls, tables, unsent desktop TUI drafts and TUI status footers from the
// daemon's raw `ScreenView` (`rows` + `styles`) without touching the wire protocol or creating a
// second writer. Pure logic, tested without a browser.
import type { Run } from "./screen-sync";

export interface StyledLine {
  text: string;
  runs: Run[] | null;
}

export type TuiHint = "esc2" | "esc" | "ctrl-o" | "shift-tab" | "ctrl-end";
/** How much the agent does without asking, as its status line says; null when it says nothing (it then asks). */
export type AgentMode = "bypass" | "plan" | "edits" | "auto" | null;

export type TermBlock =
  | { kind: "user"; lines: StyledLine[]; source: "echo" | "right_pill" | "sent" }
  | { kind: "tool"; title: StyledLine; details: StyledLine[]; status: "ok" | "err" | "run" }
  | { kind: "table"; lines: StyledLine[] }
  | { kind: "list"; items: { marker: StyledLine; body: StyledLine }[] }
  | { kind: "prose"; paragraphs: StyledLine[] }
  | { kind: "meta"; line: StyledLine };

export interface ParsedTerminal {
  blocks: TermBlock[];
  activity: { text: string; interruptHint?: "esc2" | "esc" } | null;
  tuiDraft: { text: string; hasImages: boolean } | null;
  footer: { summary: string; rawLines: StyledLine[] } | null;
  hints: TuiHint[];
  mode: AgentMode;
}

export interface ParseContext {
  kind?: string;
  /** True when the daemon detected an interactive prompt menu at the bottom: never hide bottom lines. */
  hasPrompt?: boolean;
  /** Recent prompts sent from this phone to this session, used to tag user input reliably. */
  recentSent?: string[];
}

/** Slices a styled line by UTF-16 code-unit indices while keeping its ANSI runs aligned. */
export function sliceStyled(line: StyledLine, start: number, end = line.text.length): StyledLine {
  const s = Math.max(0, Math.min(start, line.text.length));
  const e = Math.max(s, Math.min(end, line.text.length));
  const text = line.text.slice(s, e);
  if (!line.runs?.length || !text.length) return { text, runs: null };
  const out: Run[] = [];
  let at = 0;
  for (const [len, fg, bg, attrs] of line.runs) {
    const runEnd = at + len;
    const ovStart = Math.max(s, at);
    const ovEnd = Math.min(e, runEnd);
    if (ovEnd > ovStart) {
      const take = ovEnd - ovStart;
      const prev = out[out.length - 1];
      if (prev && prev[1] === fg && prev[2] === bg && prev[3] === attrs) prev[0] += take;
      else out.push([take, fg, bg, attrs]);
    }
    at = runEnd;
    if (at >= e) break;
  }
  return { text, runs: out.length ? out : null };
}

/** Trims leading whitespace from a styled line while preserving run alignment. */
export function trimStartStyled(line: StyledLine): StyledLine {
  const lead = line.text.length - line.text.trimStart().length;
  return lead > 0 ? sliceStyled(line, lead) : line;
}

/** Trims leading and trailing whitespace from a styled line while preserving run alignment. */
export function trimStyled(line: StyledLine): StyledLine {
  const trimmedStart = line.text.trimStart();
  const lead = line.text.length - trimmedStart.length;
  const len = trimmedStart.trimEnd().length;
  return sliceStyled(line, lead, lead + len);
}

/** Joins styled lines with `sep` (plain default style) while keeping all ANSI runs exact. */
export function joinStyled(lines: StyledLine[], sep = " "): StyledLine {
  if (!lines.length) return { text: "", runs: null };
  if (lines.length === 1) return lines[0];
  const anyRuns = lines.some((l) => l.runs?.length);
  const text = lines.map((l) => l.text).join(sep);
  if (!anyRuns) return { text, runs: null };
  const out: Run[] = [];
  const push = (len: number, fg: number, bg: number, attrs: number) => {
    if (len <= 0) return;
    const prev = out[out.length - 1];
    if (prev && prev[1] === fg && prev[2] === bg && prev[3] === attrs) prev[0] += len;
    else out.push([len, fg, bg, attrs]);
  };
  lines.forEach((l, i) => {
    if (i > 0 && sep.length) push(sep.length, -1, -1, 0);
    if (!l.runs?.length) {
      push(l.text.length, -1, -1, 0);
    } else {
      let covered = 0;
      for (const [len, fg, bg, attrs] of l.runs) {
        const take = Math.min(len, l.text.length - covered);
        push(take, fg, bg, attrs);
        covered += take;
      }
      if (covered < l.text.length) push(l.text.length - covered, -1, -1, 0);
    }
  });
  return { text, runs: out.length ? out : null };
}

const RULE_RE = /^\s*[─━═⎯\-_]{12,}\s*$/;
const INPUT_PREFIX_RE = /^\s*([❯›❭])\s?(.*)$/;
const PLACEHOLDER_RE = /^(?:Guide Devin while it works|Ask Devin\b.*|Try ["“].*["”]|Type a message.*|Ask anything.*|Send a message.*|Message .*\.\.\.|Press .* to .*|\s*)$/i;
const ACTIVITY_RE = /^\s*[:⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏✳✶✻✽✢·•*]?\s*((?:Thinking|Working|Running|Brewing|Reading|Searching|Editing|Planning|Compacting)\b.*)$/i;
const META_RE = /^\s*(?:\*\s+(?:Brewed|Worked|Baked|Churned|Cogitated|Cooked|Did you know)\b.*|[●•]\s+[A-Za-z]:\\.+|[●•]\s+\/[^\s]+)$/i;
const FOOTER_SIG_RE = /(?:bypass permissions|shift\+tab to cycle|ctrl\+o to expand|subagents|\bctx\s+[━─\-\s]*\d+%|accept edits on|plan mode on|auto-accept|cache\s+\d+[mh]|esc twice to interrupt)/i;
const TABLE_RE = /^\s*(?:[┌┬┐├┼┤└┴┘│╭╮╰╯]|(?:\|[^|\n]+){2,}\|?\s*$)/;
const TOOL_HEAD_RE = /^\s*(?:([✓✔✗✖⎿])\s+(.+)|[●•]\s+((?:Updated todo list|Patched|Read|Wrote|Edited|Bash|Run|Ran|Search|Grep|Glob|WebFetch|WebSearch|Task|Agent)\b.*|[\w.-]+\([^)]*\).*))$/;
const LIST_ITEM_RE = /^(\s*(?:[│|└├]\s*)?(?:[✓✔✗✖●○•\-*]\s+)?(?:\d+[.)]|[•\-*]|[✓✔✗✖])\s+)(.+)$/;

const hasStyledBg = (line: StyledLine): boolean => !!line.runs?.some(([, , bg, attrs]) => bg !== -1 || (attrs & 16) !== 0);

/** Extracts shortcut hints advertised by the agent TUI in the bottom lines. */
function detectHints(lines: StyledLine[]): TuiHint[] {
  const joined = lines.map((l) => l.text).join("\n");
  const hints: TuiHint[] = [];
  if (/esc\s+twice\s+to\s+interrupt/i.test(joined)) hints.push("esc2");
  else if (/\besc\b.{0,14}\b(?:to\s+)?(?:interrupt|cancel|stop)\b/i.test(joined)) hints.push("esc");
  if (/ctrl\+o\b/i.test(joined)) hints.push("ctrl-o");
  if (/shift\+tab\b/i.test(joined)) hints.push("shift-tab");
  // The agent's own view was scrolled up on the computer: the screen stands at older text.
  if (/\(ctrl\+end\)/i.test(joined)) hints.push("ctrl-end");
  return hints;
}

function modeOf(lines: StyledLine[]): AgentMode {
  const said = lines.map((l) => l.text).join("\n");
  if (/bypass permissions on|\byolo mode\b/i.test(said)) return "bypass";
  if (/plan mode on/i.test(said)) return "plan";
  if (/accept edits on/i.test(said)) return "edits";
  return /auto mode on/i.test(said) ? "auto" : null;
}

/** Builds a concise one-line summary from multi-line Claude/Devin/Codex TUI status footers. */
function summarizeFooter(lines: StyledLine[]): string {
  const flat = lines.map((l) => l.text.trim()).filter(Boolean).join(" ").replace(/\s+/g, " ");
  const parts: string[] = [];
  const model = flat.match(/\b((?:Opus|Sonnet|Haiku|GPT-[\w.-]+|Claude[\w\s.-]*|Gemini[\w\s.-]+|o[134][\w.-]*)(?:\s+(?:Astra|High|Medium|Low|Thinking|Pro|Flash|Mini|Max|[\d.]+)){0,3})\b/i);
  if (model) parts.push(model[1].trim());
  const ctx = flat.match(/\bctx\b[^0-9%]{0,16}(\d+%(?:\s+of\s+\S+)?)/i);
  if (ctx) parts.push(`ctx ${ctx[1]}`);
  const diff = flat.match(/(\+\d+\s+-\d+)/);
  if (diff) parts.push(diff[1]);
  const sub = flat.match(/\b(\d+\s+subagents?)\b/i);
  if (sub) parts.push(sub[1]);
  if (/bypass/i.test(flat)) parts.push("bypass");
  else if (/plan mode/i.test(flat)) parts.push("plan");
  else if (/accept edits/i.test(flat)) parts.push("auto-edit");
  if (parts.length) return parts.join(" · ");
  return flat.length > 72 ? `${flat.slice(0, 71)}…` : flat;
}

/** `next` with each block that says the same as one of `prev` replaced by that one, so that the page leaves it as it is (a folded tool
 *  call the person opened stays open) and draws only what changed. */
export function reuseBlocks(prev: TermBlock[], next: TermBlock[]): TermBlock[] {
  const had = new Map<string, TermBlock[]>();
  for (const b of prev) {
    const key = JSON.stringify(b);
    const same = had.get(key);
    if (same) same.push(b);
    else had.set(key, [b]);
  }
  return next.map((b) => had.get(JSON.stringify(b))?.shift() ?? b);
}

/** Whether `kind` is an interactive coding agent TUI (not a plain shell). */
export function isAgentTerminalKind(kind?: string): boolean {
  return !!kind && kind !== "shell";
}

/** Segments a terminal snapshot into visual Input / Output / Tool / Table / Draft / Footer parts. */
export function parseTerminalScreen(rows: string[], styles: (Run[] | null)[] = [], ctx: ParseContext = {}): ParsedTerminal {
  const all: StyledLine[] = rows.map((text, i) => ({ text, runs: styles[i] ?? null }));
  // Trim trailing empty rows.
  while (all.length && !all[all.length - 1].text.trim()) all.pop();

  const tailWindow = all.slice(-14);
  const hints = detectHints(tailWindow);

  let end = all.length;
  let footer: ParsedTerminal["footer"] = null;
  let tuiDraft: ParsedTerminal["tuiDraft"] = null;
  let activity: ParsedTerminal["activity"] = null;
  let activityIdx = -1;

  // Extract bottom TUI chrome (statusline, input box, spinner) only when there is no live prompt menu.
  if (!ctx.hasPrompt && all.length > 0) {
    // 1. Walk up from the bottom for status-footer lines below the last divider rule (max 9 lines).
    let lastRule = -1;
    const searchFrom = Math.max(0, all.length - 14);
    for (let i = all.length - 1; i >= searchFrom; i--) {
      if (RULE_RE.test(all[i].text)) {
        lastRule = i;
        break;
      }
    }

    if (lastRule >= 0 && lastRule < all.length - 1) {
      const below = all.slice(lastRule + 1).filter((l) => l.text.trim());
      if (below.length && below.length <= 8 && below.some((l) => FOOTER_SIG_RE.test(l.text) || hasStyledBg(l))) {
        footer = { summary: summarizeFooter(below), rawLines: below };
        end = lastRule;
      }
    } else if (all.length >= 2) {
      // Footer without a preceding rule (some compact TUIs): take up to 3 trailing footer-signature lines.
      const footerLines: StyledLine[] = [];
      let i = all.length - 1;
      while (i >= Math.max(0, all.length - 4) && footerLines.length < 3) {
        if (!all[i].text.trim()) { i--; continue; }
        if (FOOTER_SIG_RE.test(all[i].text)) {
          footerLines.unshift(all[i]);
          i--;
        } else break;
      }
      if (footerLines.length) {
        footer = { summary: summarizeFooter(footerLines), rawLines: footerLines };
        end = i + 1;
      }
    }

    // Drop trailing blank lines and horizontal rules right above the footer.
    while (end > 0 && (!all[end - 1].text.trim() || RULE_RE.test(all[end - 1].text))) end--;

    // 2. Check for the agent's live TUI input box right above the footer (bounded by a rule above or ≤ 5 lines tall).
    let inputStart = -1;
    const lookBack = Math.max(0, end - 7);
    for (let i = end - 1; i >= lookBack; i--) {
      const t = all[i].text;
      if (RULE_RE.test(t)) break;
      if (INPUT_PREFIX_RE.test(t)) {
        // Confirm it's the input box (either bounded by a rule above or right above the extracted footer).
        const hasRuleAbove = i > 0 && (RULE_RE.test(all[i - 1].text) || (i > 1 && !all[i - 1].text.trim() && RULE_RE.test(all[i - 2].text)));
        if (footer || hasRuleAbove) {
          inputStart = i;
          break;
        }
      }
    }

    if (inputStart >= 0) {
      const inputLines = all.slice(inputStart, end).filter((l) => l.text.trim());
      const firstMatch = INPUT_PREFIX_RE.exec(inputLines[0].text);
      const bodyParts = [firstMatch ? firstMatch[2].trim() : inputLines[0].text.trim()];
      for (let j = 1; j < inputLines.length; j++) bodyParts.push(inputLines[j].text.trim());
      const draftText = bodyParts.filter(Boolean).join(" ").trim();
      if (draftText && !PLACEHOLDER_RE.test(draftText)) {
        tuiDraft = { text: draftText, hasImages: /\[Image #\d+\]/i.test(draftText) };
      }
      end = inputStart;
      // Check if right above `inputStart` there's a right-aligned Devin user prompt inside the rule box;
      // leave it in the body so it renders as a clear User Input block, only trimming bare rules/blanks.
      while (end > 0 && (!all[end - 1].text.trim() || RULE_RE.test(all[end - 1].text))) end--;
    }

    // 3. Check if the last line (or one just above a right-aligned prompt) is an active Thinking/Working spinner.
    for (let i = end - 1; i >= Math.max(0, end - 4); i--) {
      const m = ACTIVITY_RE.exec(all[i].text);
      if (m) {
        const text = m[1].trim();
        const interruptHint = /esc\s+twice/i.test(text) ? "esc2" : /\besc\b/i.test(text) ? "esc" : undefined;
        activity = { text, interruptHint };
        activityIdx = i;
        // Remove the spinner line from body if it's at the very end of the remaining lines.
        if (i === end - 1) {
          end = i;
          while (end > 0 && (!all[end - 1].text.trim() || RULE_RE.test(all[end - 1].text))) end--;
        }
        break;
      }
    }
  }

  const body = activityIdx >= 0 && activityIdx < end ? all.slice(0, end).filter((_, idx) => idx !== activityIdx) : all.slice(0, end);
  const blocks = segmentBody(body, ctx.recentSent ?? []);
  return { blocks, activity, tuiDraft, footer, hints, mode: modeOf(all.slice(-8)) };
}

function matchesSent(text: string, recentSent: string[]): boolean {
  const clean = text.trim();
  if (clean.length < 4 || !recentSent.length) return false;
  return recentSent.some((s) => {
    const t = s.trim();
    return t.length >= 4 && (clean === t || (clean.length >= 8 && t.startsWith(clean.replace(/…$/, ""))));
  });
}

function isRightAlignedPill(line: StyledLine): boolean {
  const lead = line.text.length - line.text.trimStart().length;
  const trimmed = line.text.trim();
  if (lead < 12 || !trimmed || RULE_RE.test(trimmed)) return false;
  return hasStyledBg(line) || lead >= 24;
}

function segmentBody(lines: StyledLine[], recentSent: string[]): TermBlock[] {
  const blocks: TermBlock[] = [];
  let i = 0;

  while (i < lines.length) {
    const cur = lines[i];
    const trimmed = cur.text.trim();

    // Skip blank lines and standalone horizontal divider rules between sections.
    if (!trimmed || RULE_RE.test(trimmed)) {
      i++;
      continue;
    }

    // 1. Right-aligned user prompt pill (e.g. Devin's queued/previous prompt pushed right with desktop spaces).
    if (isRightAlignedPill(cur)) {
      const parts: StyledLine[] = [trimStyled(cur)];
      i++;
      // Merge wrapped continuation line that dropped to column 0 (often ending with `… ──` or `…`).
      while (i < lines.length) {
        const nextText = lines[i].text.trim();
        if (!nextText || RULE_RE.test(nextText) || INPUT_PREFIX_RE.test(lines[i].text) || TOOL_HEAD_RE.test(lines[i].text)) break;
        // Stop if the next line looks like a fresh section/activity/meta.
        if (ACTIVITY_RE.test(nextText) || META_RE.test(nextText) || TABLE_RE.test(lines[i].text)) break;
        const cleaned = lines[i].text.replace(/\s*[─━—]{1,}\s*$/, "");
        parts.push(trimStyled(sliceStyled(lines[i], 0, cleaned.length)));
        i++;
        if (cleaned.length < lines[i - 1].text.length) break;
      }
      blocks.push({ kind: "user", lines: [joinStyled(parts, " ")], source: "right_pill" });
      continue;
    }

    // 2. Echoed user prompt (`❯ ...`, `› ...`, `❭ ...`) or exact match against recent phone-sent prompt.
    const inputMatch = INPUT_PREFIX_RE.exec(cur.text);
    if (inputMatch || matchesSent(cur.text, recentSent)) {
      const source = inputMatch ? "echo" : "sent";
      const firstLine = inputMatch
        ? trimStyled(sliceStyled(cur, cur.text.indexOf(inputMatch[1]) + inputMatch[1].length))
        : trimStyled(cur);
      const userLines: StyledLine[] = firstLine.text ? [firstLine] : [];
      i++;
      while (i < lines.length) {
        const nt = lines[i].text;
        if (!nt.trim() || RULE_RE.test(nt) || INPUT_PREFIX_RE.test(nt) || TOOL_HEAD_RE.test(nt) || TABLE_RE.test(nt)) break;
        const indent = nt.length - nt.trimStart().length;
        if (indent >= 2) {
          userLines.push(trimStyled(lines[i]));
          i++;
        } else break;
      }
      if (userLines.length) blocks.push({ kind: "user", lines: [joinStyled(userLines, " ")], source });
      continue;
    }

    // 3. Table block (Unicode box drawing or Markdown pipe tables) — preserved un-wrapped for horizontal scroll.
    if (TABLE_RE.test(cur.text)) {
      const tbl: StyledLine[] = [];
      while (i < lines.length && TABLE_RE.test(lines[i].text)) {
        tbl.push(lines[i]);
        i++;
      }
      blocks.push({ kind: "table", lines: tbl });
      continue;
    }

    // 4. Meta / completion / tip lines (`* Brewed for 46m 1s · done 19:47`, `* Did you know`).
    if (META_RE.test(cur.text)) {
      blocks.push({ kind: "meta", line: trimStyled(cur) });
      i++;
      continue;
    }

    // 5. Tool call / action block (`✓ Patched ...`, `⎿ Wrote 33 lines...`, `● Updated todo list`).
    const toolMatch = TOOL_HEAD_RE.exec(cur.text);
    if (toolMatch) {
      const marker = toolMatch[1] ?? "";
      const status: "ok" | "err" | "run" = marker === "✗" || marker === "✖" ? "err" : marker === "✓" || marker === "✔" || marker === "⎿" ? "ok" : "run";
      const title = trimStartStyled(cur);
      const details: StyledLine[] = [];
      i++;
      const baseIndent = cur.text.length - cur.text.trimStart().length;
      while (i < lines.length) {
        const nt = lines[i].text;
        const nTrim = nt.trim();
        if (!nTrim) {
          // Allow single blank line inside a code preview (`1 # Pilot... \n 2 \n 3 ## What exists`) if next line is still indented.
          if (i + 1 < lines.length && (lines[i + 1].text.length - lines[i + 1].text.trimStart().length) > baseIndent + 1 && !TOOL_HEAD_RE.test(lines[i + 1].text)) {
            details.push(lines[i]);
            i++;
            continue;
          }
          break;
        }
        if (RULE_RE.test(nTrim) || TOOL_HEAD_RE.test(nt) || INPUT_PREFIX_RE.test(nt) || isRightAlignedPill(lines[i]) || META_RE.test(nt) || ACTIVITY_RE.test(nt)) break;
        const indent = nt.length - nt.trimStart().length;
        const isTreeOrPreview = indent > baseIndent || /^\s*[│|└├]/.test(nt) || /^\s*\.\.\.\s*\+\d+\s+lines/i.test(nt);
        // Also absorb wrapped continuation of a long tool line (e.g. `sound.md +79` wrapped right below `✓ Patched ...`).
        const isWrap = details.length === 0 && cur.text.length >= 44 && !LIST_ITEM_RE.test(nt) && !/^[●•]/.test(nTrim);
        if (isTreeOrPreview || isWrap) {
          details.push(lines[i]);
          i++;
        } else {
          break;
        }
      }
      blocks.push({ kind: "tool", title, details, status });
      continue;
    }

    // 6. List block (numbered or bullet items with hanging indents and reflowed wrapped continuations).
    const listMatch = LIST_ITEM_RE.exec(cur.text);
    if (listMatch) {
      const items: { marker: StyledLine; body: StyledLine }[] = [];
      while (i < lines.length) {
        const lm = LIST_ITEM_RE.exec(lines[i].text);
        if (!lm) break;
        const markerLen = lm[1].length;
        const marker = trimStyled(sliceStyled(lines[i], 0, markerLen));
        const bodyParts: StyledLine[] = [trimStartStyled(sliceStyled(lines[i], markerLen))];
        i++;
        while (i < lines.length) {
          const nt = lines[i].text;
          const nTrim = nt.trim();
          if (!nTrim || RULE_RE.test(nTrim) || LIST_ITEM_RE.test(nt) || TOOL_HEAD_RE.test(nt) || TABLE_RE.test(nt) || INPUT_PREFIX_RE.test(nt) || META_RE.test(nt) || ACTIVITY_RE.test(nt) || isRightAlignedPill(lines[i])) break;
          const indent = nt.length - nt.trimStart().length;
          // Continuation of the list item (indented or wrapped from a long line).
          if (indent >= 2 || bodyParts[bodyParts.length - 1].text.length >= 44) {
            bodyParts.push(trimStyled(lines[i]));
            i++;
          } else {
            break;
          }
        }
        items.push({ marker, body: joinStyled(bodyParts, " ") });
      }
      blocks.push({ kind: "list", items });
      continue;
    }

    // 7. Regular prose paragraph — rejoin desktop hard-wrapped lines so mobile wraps naturally without 2-word orphans.
    const paraParts: StyledLine[] = [trimStyled(cur)];
    i++;
    while (i < lines.length) {
      const nt = lines[i].text;
      const nTrim = nt.trim();
      if (!nTrim || RULE_RE.test(nTrim) || TABLE_RE.test(nt) || TOOL_HEAD_RE.test(nt) || LIST_ITEM_RE.test(nt) || INPUT_PREFIX_RE.test(nt) || META_RE.test(nt) || ACTIVITY_RE.test(nt) || isRightAlignedPill(lines[i])) break;
      const prevLen = paraParts[paraParts.length - 1].text.length;
      const startsNewHeading = /^(?:\d+\.\s|[●•]\s)/.test(nTrim);
      if (startsNewHeading) break;
      if (prevLen >= 42 || (nt.length - nt.trimStart().length) >= 2) {
        paraParts.push(trimStyled(lines[i]));
        i++;
      } else {
        break;
      }
    }
    const merged = joinStyled(paraParts, " ");
    const prevBlock = blocks[blocks.length - 1];
    if (prevBlock && prevBlock.kind === "prose") prevBlock.paragraphs.push(merged);
    else blocks.push({ kind: "prose", paragraphs: [merged] });
  }

  return blocks;
}
