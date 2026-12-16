// Pure helpers for tracking submitted user prompts in desktop terminal sessions and placing
// their gutter/scrollbar ticks, shared by TermView (`terminal-host.ts`) and unit tests.

export type PromptSource = "kbd" | "composer" | "phone";

export interface PromptEntry {
  id: number;
  text: string;
  ts: number;
  source: PromptSource;
  /** Buffer line index at submit time (normal buffer only; null for alt-screen TUIs). */
  line: number | null;
}

export interface RailTick {
  id: number;
  /** Normalized vertical position in [0, 1]. */
  ratio: number;
  text: string;
  ts: number;
  source: PromptSource;
}

const MAX_PREVIEW = 160;
const PREFIX_RE = /^\s*(?:PS\s+[^>]*>\s*|[A-Za-z]:\\[^>]*>\s*|(?:\(\S+\)\s*)?[\w.-]+@[\w.-]+(?::\S*|\s+\S+)?\s*[$#%]\s*|[❯›❭>]\s*)/;

/** Extracts a clean single-line prompt preview from a raw terminal cursor line or composer text. */
export function extractPromptText(raw: string): string {
  const firstLine = raw.replace(/\r\n?/g, "\n").split("\n").map((l) => l.trim()).find(Boolean) ?? "";
  const cleaned = firstLine.replace(PREFIX_RE, "").trim().replace(/\s+/g, " ");
  if (!cleaned) return "";
  return cleaned.length > MAX_PREVIEW ? `${cleaned.slice(0, MAX_PREVIEW - 1)}…` : cleaned;
}

/** Computes normalized vertical rail tick positions in `[0, 1]` for live prompt markers. */
export function railPositions(
  entries: readonly { id: number; line: number | null; text: string; ts: number; source: PromptSource }[],
  totalLines: number,
): RailTick[] {
  if (totalLines <= 1) return [];
  const denom = totalLines - 1;
  const out: RailTick[] = [];
  for (const e of entries) {
    if (e.line === null || e.line < 0) continue;
    const ratio = Math.min(1, Math.max(0, e.line / denom));
    out.push({ id: e.id, ratio, text: e.text, ts: e.ts, source: e.source });
  }
  return out;
}
