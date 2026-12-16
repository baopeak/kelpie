// File paths in a terminal's text as xterm links: `src/a.ts:42`, `D:\w\x.py`, a bare `name.py`. A path the terminal wrapped onto the
// next rows — either via soft wrap (`isWrapped`) or TUI hard-wrap with box borders / indentation — is still one link.
// What a link does is the caller's (the terminal opens it only on Ctrl/Cmd+click).
import type { IBufferLine, ILink, ILinkProvider, Terminal } from "@xterm/xterm";
import { findFileRefs, type FileRef } from "../chat/chat-links";
import { t } from "./i18n";
import { isMac } from "./platform";

/** What the pointer shows over a terminal link: links open only with the modifier held, which nothing else tells a person. */
export function linkOpenHint(mac = isMac): string {
  return mac ? t("⌘+click to open") : t("Ctrl+click to open");
}

export interface Cell { chars: string; width: number }

/** At most this many rows make one wrapped line here: a link is looked for on every hover, so a huge wrapped line must stay cheap. */
const MAX_ROWS = 24;
/** Extra non-wrapped rows to peek above/below when a coding-CLI TUI hard-wraps a long path across explicit newlines. */
const MAX_HARD_WRAP_PEEK = 3;

const BOX_BORDER = /^[│┃|║┆┇┊┋]$/;

/** The text of rows that make one line, and where each of its UTF-16 units is: the row (from the first) and the 0-based column. The
 *  second cell of a wide character has width 0 and adds nothing; an empty cell reads as a space. */
export function rowsText(rows: Cell[][]): { text: string; at: { row: number; col: number }[] } {
  let text = "";
  const at: { row: number; col: number }[] = [];
  rows.forEach((cells, row) =>
    cells.forEach((cell, col) => {
      if (cell.width === 0) return;
      const chars = cell.chars || " ";
      for (let i = 0; i < chars.length; i++) at.push({ row, col });
      text += chars;
    }),
  );
  return { text, at };
}

function cellsOf(line: IBufferLine, cols: number): Cell[] {
  const cells: Cell[] = [];
  for (let x = 0; x < cols; x++) {
    const cell = line.getCell(x);
    cells.push(cell ? { chars: cell.getChars(), width: cell.getWidth() } : { chars: "", width: 1 });
  }
  return cells;
}

/** First and last non-padding/non-box-border cell indices of a row, for TUI hard-wrap stitching. */
function trimmedBounds(cells: Cell[]): { start: number; end: number; text: string } {
  let start = 0;
  let end = cells.length - 1;
  while (start <= end) {
    const ch = cells[start].chars || " ";
    if (ch === " " || BOX_BORDER.test(ch)) start++;
    else break;
  }
  while (end >= start) {
    const ch = cells[end].chars || " ";
    if (ch === " " || BOX_BORDER.test(ch)) end--;
    else break;
  }
  let text = "";
  for (let i = start; i <= end; i++) {
    if (cells[i].width === 0) continue;
    text += cells[i].chars || " ";
  }
  return { start, end, text };
}

/** Whether `prev` (trimmed) ends with an incomplete path fragment and `next` (trimmed) continues it across a TUI hard wrap. */
function looksLikeHardWrappedPath(prevCells: Cell[], nextCells: Cell[]): boolean {
  const prev = trimmedBounds(prevCells).text;
  const next = trimmedBounds(nextCells).text;
  if (!prev || !next) return false;
  // Last non-space token of previous row must contain a path separator or drive prefix and end on a path char.
  const prevTail = prev.slice(Math.max(prev.lastIndexOf(" "), prev.lastIndexOf("\t")) + 1);
  if (!(/[\\/]/.test(prevTail) || /^[A-Za-z]:/.test(prevTail))) return false;
  if (!/[\p{L}\p{N}_./\\~@+-]$/u.test(prevTail)) return false;
  // First token of next row must start cleanly with a path separator or continuation segment.
  const nextHead = next.split(/[\s\t]/)[0] ?? "";
  if (!nextHead) return false;
  if (!/^[\\/\p{L}\p{N}_.-]/u.test(nextHead)) return false;
  // Must either join with a separator or complete a path/extension on the next row.
  return /[\\/]/.test(prevTail.slice(-1) + nextHead) || /\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+(?::\d+)?)?$/.test(nextHead);
}

/** Stitches `rows` where `hardBreaks[i]` joins row `i` and `i+1` by skipping trailing/leading TUI box padding across the break. */
function rowsTextStitched(rows: Cell[][], hardBreaks: boolean[]): { text: string; at: { row: number; col: number }[] } {
  let text = "";
  const at: { row: number; col: number }[] = [];
  for (let row = 0; row < rows.length; row++) {
    const cells = rows[row];
    const trimLeft = row > 0 && hardBreaks[row - 1];
    const trimRight = row < rows.length - 1 && hardBreaks[row];
    const bounds = trimLeft || trimRight ? trimmedBounds(cells) : null;
    const from = trimLeft && bounds ? bounds.start : 0;
    const to = trimRight && bounds ? bounds.end : cells.length - 1;
    for (let col = from; col <= to; col++) {
      const cell = cells[col];
      if (cell.width === 0) continue;
      const chars = cell.chars || " ";
      for (let i = 0; i < chars.length; i++) at.push({ row, col });
      text += chars;
    }
  }
  return { text, at };
}

export interface TerminalFileLink {
  ref: FileRef;
  text: string;
  maybeDir?: boolean;
  start: { x: number; y: number };
  end: { x: number; y: number };
}

function mapFound(text: string, at: { row: number; col: number }[], first: number, y: number): TerminalFileLink[] {
  return findFileRefs(text)
    .map((r) => {
      const a = at[r.start];
      const b = at[r.end - 1];
      return {
        ref: { path: r.path, ...(r.line ? { line: r.line } : {}) },
        text: r.text,
        ...(r.maybeDir ? { maybeDir: true } : {}),
        start: { x: a.col + 1, y: first + a.row },
        end: { x: b.col + 1, y: first + b.row },
      };
    })
    .filter((l) => l.start.y <= y && l.end.y >= y);
}

/** The file links on buffer row `y` (1-based, as xterm asks), found in the whole wrapped line it belongs to; both ends 1-based and
 *  inclusive. `maybeDir` marks a folder candidate: it becomes a link only once the caller's probe says it exists.
 *  When `hardBreaks` is provided (true at index `i` when row `i+1` is a TUI hard-wrap continuation), stitched cross-row links are
 *  included alongside normal single-row links. */
export function fileLinksAt(rows: Cell[][], first: number, y: number, hardBreaks?: boolean[]): TerminalFileLink[] {
  if (!hardBreaks || !hardBreaks.some(Boolean)) {
    const { text, at } = rowsText(rows);
    return mapFound(text, at, first, y);
  }
  // Stitch across hard-wrapped path boundaries and combine with normal matches on row `y`.
  const stitched = rowsTextStitched(rows, hardBreaks);
  const crossLinks = mapFound(stitched.text, stitched.at, first, y).filter((l) => l.start.y !== l.end.y && !l.maybeDir);
  const targetIdx = y - first;
  const singleLinks = targetIdx >= 0 && targetIdx < rows.length ? mapFound(rowsText([rows[targetIdx]]).text, rowsText([rows[targetIdx]]).at, y, y) : [];
  if (!crossLinks.length) return singleLinks;
  // Drop partial single-row matches that overlap a full cross-row stitched path.
  const keepSingle = singleLinks.filter((s) => !crossLinks.some((c) => !(s.end.y < c.start.y || s.start.y > c.end.y)));
  return [...crossLinks, ...keepSingle];
}

/** At most this many folder candidates of one line are checked: a link is looked for on every
 *  hover, and a probe is a round trip to the disk (VS Code's per-line cap, for the same reason). */
const MAX_PROBES_PER_LINE = 10;

/** An xterm link provider for file paths: `activate` gets each click (the modifier check is the caller's), `hover` the link under the
 *  pointer and then null. `probe` says which folder candidates exist (one batch for the line); without it, or past the line's cap,
 *  folder candidates never become links — unlike file candidates, which keep their click-and-toast behaviour. */
export function fileLinkProvider(term: Terminal, on: { activate: (e: MouseEvent, ref: FileRef) => void; hover: (ref: FileRef | null) => void; probe?: (candidates: string[]) => Promise<(unknown | null)[]> }): ILinkProvider {
  return {
    provideLinks(y, callback) {
      const buffer = term.buffer.active;
      let first = y - 1;
      while (first > 0 && y - 1 - first < MAX_ROWS && buffer.getLine(first)?.isWrapped) first--;
      let last = y - 1;
      while (last - first < MAX_ROWS && buffer.getLine(last + 1)?.isWrapped) last++;
      const rows: Cell[][] = [];
      const hardBreaks: boolean[] = [];
      for (let r = first; r <= last; r++) {
        const line = buffer.getLine(r);
        if (line) {
          if (rows.length > 0) hardBreaks.push(false);
          rows.push(cellsOf(line, term.cols));
        }
      }
      // Peek up/down across TUI hard-wrapped rows (e.g. Claude/Codex box-wrapped paths).
      let upSteps = 0;
      while (first > 0 && upSteps < MAX_HARD_WRAP_PEEK && rows.length < MAX_ROWS) {
        const prevLine = buffer.getLine(first - 1);
        if (!prevLine) break;
        const prevCells = cellsOf(prevLine, term.cols);
        if (!looksLikeHardWrappedPath(prevCells, rows[0])) break;
        first--;
        rows.unshift(prevCells);
        hardBreaks.unshift(true);
        upSteps++;
      }
      let downSteps = 0;
      while (downSteps < MAX_HARD_WRAP_PEEK && rows.length < MAX_ROWS) {
        const nextLine = buffer.getLine(last + 1);
        if (!nextLine) break;
        const nextCells = cellsOf(nextLine, term.cols);
        if (!looksLikeHardWrappedPath(rows[rows.length - 1], nextCells)) break;
        last++;
        rows.push(nextCells);
        hardBreaks.push(true);
        downSteps++;
      }

      const found = fileLinksAt(rows, first + 1, y, hardBreaks);
      const link = (l: (typeof found)[number]): ILink => ({
        range: { start: l.start, end: l.end },
        text: l.text,
        decorations: { pointerCursor: true, underline: true },
        activate: (e) => on.activate(e, l.ref),
        hover: () => on.hover(l.ref),
        leave: () => on.hover(null),
      });
      const dirs = found.filter((l) => l.maybeDir).slice(0, MAX_PROBES_PER_LINE);
      const answer = (list: typeof found) => callback(list.length ? list.map(link) : undefined);
      if (!dirs.length || !on.probe) return answer(found.filter((l) => !l.maybeDir));
      void on
        .probe(dirs.map((d) => d.text))
        .then((res) => {
          const exists = new Set(dirs.filter((_, i) => res?.[i]).map((d) => d.text));
          answer(found.filter((l) => !l.maybeDir || exists.has(l.text)));
        })
        .catch(() => answer(found.filter((l) => !l.maybeDir)));
    },
  };
}
