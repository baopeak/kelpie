// Text from before the screen the phone follows (the daemon's `history`, `mobile/history.rs`): lines the terminal kept, or the conversation
// from the agent's own file when the terminal kept none (an agent drawn full screen keeps only the screen). Pure logic, no browser.
import { validRuns, type Run } from "./screen-sync";

export interface Said {
  kind: "user" | "assistant" | "tool";
  text: string;
}

export type OlderPage =
  | { source: "rows"; rows: string[]; styles: (Run[] | null)[]; more: boolean }
  | { source: "conversation"; entries: Said[]; before: number | null };

/** What to ask for: what comes before these lines (their first few, and how many lines there are from the first of them on), or before this
 *  place in the agent's file. */
export type OlderRequest = { above: string[]; skip: number } | { before: number };

/** Lines sent to say where the text on the phone begins. */
const ANCHOR_ROWS = 8;

/** The daemon's answer as a page; null when there is nothing older (or it cannot be read). */
export function readPage(raw: unknown): OlderPage | null {
  const m = raw as Record<string, unknown> | null | undefined;
  if (m?.source === "rows" && Array.isArray(m.rows)) {
    const rows: string[] = [];
    const styles: (Run[] | null)[] = [];
    for (const r of m.rows) {
      if (!Array.isArray(r) || typeof r[0] !== "string") continue;
      rows.push(r[0]);
      styles.push(validRuns(r[0], r[1]));
    }
    return rows.length ? { source: "rows", rows, styles, more: m.more === true } : null;
  }
  if (m?.source === "conversation" && Array.isArray(m.entries)) {
    const entries = (m.entries as Said[]).filter((e) => e && typeof e.text === "string" && (e.kind === "user" || e.kind === "assistant" || e.kind === "tool"));
    return { source: "conversation", entries, before: typeof m.before === "number" ? m.before : null };
  }
  return null;
}

/** What to ask for next, above `pages` (the oldest first) and the screen's `rows`; null when the last answer was the beginning. */
export function nextRequest(rows: string[], pages: OlderPage[]): OlderRequest | null {
  const top = pages[0];
  if (top?.source === "conversation") return top.before === null ? null : { before: top.before };
  if (top?.source === "rows" && !top.more) return null;
  const all = [...pages.flatMap((p) => (p.source === "rows" ? p.rows : [])), ...rows];
  return { above: all.slice(0, ANCHOR_ROWS), skip: all.length };
}

/** Letters and digits only: the screen shows a message wrapped, indented and without its Markdown signs. */
const bare = (s: string) => s.replace(/[^\p{L}\p{N}]+/gu, "");
const LOOK = 40;
const TELLING = 8;

/** `entries` (the newest page) without its last ones that the screen shows from their beginning, so that they are not there twice. One whose
 *  beginning has scrolled off is kept whole; a very short text or a tool's name decides nothing. */
export function dropShown(entries: Said[], rows: string[]): Said[] {
  const screen = bare(rows.join("\n"));
  let cut = entries.length;
  let end = screen.length;
  for (let i = entries.length - 1; i >= 0; i--) {
    const e = entries[i];
    const start = bare(e.text).slice(0, LOOK);
    if (e.kind === "tool" || start.length < TELLING) continue;
    // Each before the one that follows it.
    const at = screen.lastIndexOf(start, end - start.length);
    if (at < 0 || end < start.length) break;
    end = at;
    cut = i;
  }
  return entries.slice(0, cut);
}
