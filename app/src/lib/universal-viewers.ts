// Pure parsing/formatting helpers for universal file viewers: JSON/JSONC, JSONL/NDJSON,
// ANSI-colored logs, and chunked Hex & ASCII inspection.

/** Strips `//` and `/* *\/` comments and trailing commas outside JSON strings so `.jsonc` parses cleanly. */
export function stripJsonComments(src: string): string {
  let out = "";
  let i = 0;
  let inStr = false;
  let esc = false;
  while (i < src.length) {
    const ch = src[i];
    if (inStr) {
      out += ch;
      if (esc) esc = false;
      else if (ch === "\\") esc = true;
      else if (ch === '"') inStr = false;
      i++;
      continue;
    }
    if (ch === '"') {
      inStr = true;
      out += ch;
      i++;
      continue;
    }
    if (ch === "/" && src[i + 1] === "/") {
      i += 2;
      while (i < src.length && src[i] !== "\n") i++;
      continue;
    }
    if (ch === "/" && src[i + 1] === "*") {
      i += 2;
      while (i < src.length && !(src[i] === "*" && src[i + 1] === "/")) i++;
      i += 2;
      continue;
    }
    out += ch;
    i++;
  }
  return out.replace(/,\s*([}\]])/g, "$1");
}

export interface JsonlTable {
  columns: string[];
  rows: Record<string, unknown>[];
  rawLines: string[];
  total: number;
  invalid: number;
}

export function parseJsonl(src: string, maxRows = 1000): JsonlTable {
  const lines = src.split(/\r?\n/).filter((l) => l.trim().length > 0);
  const colSet = new Set<string>();
  const rows: Record<string, unknown>[] = [];
  const rawLines: string[] = [];
  let invalid = 0;
  for (let i = 0; i < Math.min(lines.length, maxRows); i++) {
    const line = lines[i];
    try {
      const parsed = JSON.parse(line);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        const obj = parsed as Record<string, unknown>;
        for (const k of Object.keys(obj)) colSet.add(k);
        rows.push(obj);
      } else {
        colSet.add("value");
        rows.push({ value: parsed });
      }
      rawLines.push(line);
    } catch {
      invalid++;
      colSet.add("_raw");
      rows.push({ _raw: line });
      rawLines.push(line);
    }
  }
  return { columns: [...colSet], rows, rawLines, total: lines.length, invalid };
}

export interface AnsiSegment {
  text: string;
  fg?: string;
  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
}

const ANSI_COLORS: Record<number, string> = {
  30: "#6b7280",
  31: "#ef4444",
  32: "#22c55e",
  33: "#eab308",
  34: "#3b82f6",
  35: "#c084fc",
  36: "#06b6d4",
  37: "#e5e7eb",
  90: "#9ca3af",
  91: "#f87171",
  92: "#4ade80",
  93: "#facc15",
  94: "#60a5fa",
  95: "#d8b4fe",
  96: "#22d3ee",
  97: "#ffffff",
};

const ANSI_RE = /\x1b\[([0-9;]*)m/g;

export function stripAnsi(line: string): string {
  return line.replace(ANSI_RE, "");
}

export function parseAnsiLine(line: string): AnsiSegment[] {
  const out: AnsiSegment[] = [];
  let fg: string | undefined;
  let bold = false;
  let dim = false;
  let italic = false;
  let last = 0;
  for (const m of line.matchAll(ANSI_RE)) {
    if (m.index > last) {
      out.push({ text: line.slice(last, m.index), fg, bold, dim, italic });
    }
    const codes = (m[1] || "0").split(";").map((n) => Number(n));
    for (const c of codes) {
      if (c === 0) {
        fg = undefined;
        bold = false;
        dim = false;
        italic = false;
      } else if (c === 1) bold = true;
      else if (c === 2) dim = true;
      else if (c === 3) italic = true;
      else if (c === 22) { bold = false; dim = false; }
      else if (c === 23) italic = false;
      else if (c === 39) fg = undefined;
      else if (ANSI_COLORS[c]) fg = ANSI_COLORS[c];
    }
    last = m.index + m[0].length;
  }
  if (last < line.length) {
    out.push({ text: line.slice(last), fg, bold, dim, italic });
  }
  return out.length ? out : [{ text: "" }];
}

export type LogLevel = "error" | "warn" | "info" | "debug" | "other";

export function detectLogLevel(line: string): LogLevel {
  const plain = stripAnsi(line);
  if (/\b(ERROR|ERR|FATAL|PANIC|CRITICAL|EXCEPTION|TRACEBACK)\b/i.test(plain)) return "error";
  if (/\b(WARN|WARNING)\b/i.test(plain)) return "warn";
  if (/\b(INFO)\b/i.test(plain)) return "info";
  if (/\b(DEBUG|TRACE)\b/i.test(plain)) return "debug";
  return "other";
}

export interface HexRow {
  offset: string;
  hex: string;
  ascii: string;
}

export function formatHexRows(bytes: Uint8Array, baseOffset = 0, cols = 16): HexRow[] {
  const rows: HexRow[] = [];
  for (let i = 0; i < bytes.length; i += cols) {
    const slice = bytes.subarray(i, Math.min(bytes.length, i + cols));
    const offset = (baseOffset + i).toString(16).padStart(8, "0");
    let hex = "";
    let ascii = "";
    for (let j = 0; j < cols; j++) {
      if (j === 8) hex += " ";
      if (j < slice.length) {
        const b = slice[j];
        hex += b.toString(16).padStart(2, "0") + " ";
        ascii += b >= 32 && b <= 126 ? String.fromCharCode(b) : ".";
      } else {
        hex += "   ";
      }
    }
    rows.push({ offset, hex: hex.trimEnd(), ascii });
  }
  return rows;
}

export function formatCellValue(v: unknown): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  try {
    return JSON.stringify(v);
  } catch {
    return String(v);
  }
}
