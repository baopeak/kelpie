// The files of a session's project on the phone (daemon API 66, `files`): what in a text can be tapped, how a file is brought here, and what it
// is shown as. Plain logic, so that it is tested without a browser; files-state.ts holds what is open, files-view.tsx shows it.
import { findFileRefs, linkifyText } from "../../src/chat/file-refs";
import type { Outcome } from "./link";

export interface Entry { name: string; dir: boolean; size: number }
/** A file with changes both staged and not has a row for each. */
export interface Change { path: string; state: string; staged: boolean; add?: number | null; del?: number | null }
/** `ahead` and `behind` are null while the branch has no upstream. */
export interface Changes { changes: Change[]; total: number; branch?: string; git?: boolean; ahead?: number | null; behind?: number | null; last?: string | null; remote?: boolean }
export type FilesAnswer<T> = { ok: true; value: T } | { ok: false; code: string; message?: string };
export type AskFiles = <T>(body: Record<string, unknown>) => Promise<FilesAnswer<T>>;

export function filesAnswer<T>(r: Outcome): FilesAnswer<T> {
  if (r.t === "ack" && r.files) return { ok: true, value: r.files as T };
  if (r.t === "error") return { ok: false, code: r.code ?? "error", message: r.message };
  return { ok: false, code: r.t === "ack" ? "error" : r.t };
}

// ---- paths ----

/** A path outside the project is told whole. */
export const isWhole = (path: string) => /^([a-z]:)?\//i.test(path);
/** What the person typed as a path, `/` between its parts. */
export const fromHere = (path: string) => path.trim().replace(/\\/g, "/").replace(/^(\.\/)+/, "");
/** `name` in `folder`; the project's own folder is "". */
export const within = (folder: string, name: string) => (folder ? `${folder.replace(/\/$/, "")}/${name}` : name);

/** A path's parts, each with the folder it leads to. */
export function crumbs(path: string): { name: string; path: string }[] {
  const root = path.startsWith("/") ? "/" : "";
  const parts = path.split("/").filter(Boolean);
  return parts.map((name, i) => ({ name, path: root + parts.slice(0, i + 1).join("/") }));
}

// ---- what can be tapped ----

/** A piece of a text: plain, a path to open here, a web address, or one of the computer itself (`local`). */
export interface Seg { text: string; path?: string; line?: number; url?: string; local?: string }

/** An address on the computer itself: the phone is given a way to it (local-page.ts). */
const LOCAL = /^https?:\/\/(localhost|127\.|0\.0\.0\.0|\[::1?\])/i;
/** The port of a local address, and what comes after it. */
export function localParts(url: string): { port: number; path: string } | null {
  try {
    const u = new URL(url);
    return { port: Number(u.port) || (u.protocol === "https:" ? 443 : 80), path: `${u.pathname}${u.search}${u.hash}` };
  } catch {
    return null;
  }
}
const seen = new Map<string, Seg[]>();
const SEEN = 800;

/** `text` in pieces, or null when nothing in it can be tapped. Remembered: a terminal draws the same rows again and again. */
export function segments(text: string, paths: boolean): Seg[] | null {
  if (!/[./\\]/.test(text)) return null;
  const key = `${paths ? 1 : 0}${text}`;
  let segs = seen.get(key);
  if (!segs) {
    segs = cut(text, paths);
    if (seen.size >= SEEN) seen.clear();
    seen.set(key, segs);
  }
  return segs.some((s) => s.path || s.url || s.local) ? segs : null;
}

function cut(text: string, paths: boolean): Seg[] {
  const out: Seg[] = [];
  for (const part of linkifyText(text)) {
    if ("url" in part) {
      out.push(LOCAL.test(part.url) ? (paths ? { text: part.url, local: part.url } : { text: part.url }) : { text: part.url, url: part.url });
      continue;
    }
    let at = 0;
    for (const ref of paths ? findFileRefs(part.text) : []) {
      if (ref.start > at) out.push({ text: part.text.slice(at, ref.start) });
      out.push({ text: ref.text, path: ref.path, line: ref.line });
      at = ref.end;
    }
    if (at < part.text.length) out.push({ text: part.text.slice(at) });
  }
  return out;
}

/** The files `lines` name, the last named first, each once, at most `max`. */
export function namedFiles(lines: readonly string[], max = 12): { path: string; line?: number }[] {
  const out = new Map<string, { path: string; line?: number }>();
  for (let i = lines.length - 1; i >= 0 && out.size < max; i--) {
    for (const s of [...(segments(lines[i], true) ?? [])].reverse()) {
      // A folder has no ending; the tree is where those are.
      if (!s.path || !extOf(s.path)) continue;
      const key = s.path.replace(/\\/g, "/").toLowerCase();
      if (!out.has(key)) out.set(key, { path: s.path, line: s.line });
    }
  }
  return [...out.values()].slice(0, max);
}

/** Colour runs (`[length, …]`) of `text.slice(from, to)`. */
export function sliceRuns<R extends readonly [number, ...unknown[]]>(runs: readonly R[], from: number, to: number): R[] {
  const out: R[] = [];
  let at = 0;
  for (const run of runs) {
    const start = Math.max(at, from);
    const end = Math.min(at + run[0], to);
    if (end > start) out.push([end - start, ...run.slice(1)] as unknown as R);
    at += run[0];
  }
  return out;
}

// ---- what a file is shown as ----

export type Kind = "code" | "markdown" | "image" | "video" | "audio" | "pdf";
const TYPES: Record<string, [Kind, string]> = {
  png: ["image", "image/png"], jpg: ["image", "image/jpeg"], jpeg: ["image", "image/jpeg"], gif: ["image", "image/gif"], webp: ["image", "image/webp"],
  avif: ["image", "image/avif"], bmp: ["image", "image/bmp"], ico: ["image", "image/x-icon"], svg: ["image", "image/svg+xml"], heic: ["image", "image/heic"],
  mp4: ["video", "video/mp4"], m4v: ["video", "video/mp4"], mov: ["video", "video/quicktime"], webm: ["video", "video/webm"], mkv: ["video", "video/x-matroska"],
  mp3: ["audio", "audio/mpeg"], m4a: ["audio", "audio/mp4"], aac: ["audio", "audio/aac"], wav: ["audio", "audio/wav"], ogg: ["audio", "audio/ogg"],
  oga: ["audio", "audio/ogg"], opus: ["audio", "audio/ogg"], flac: ["audio", "audio/flac"], pdf: ["pdf", "application/pdf"],
  md: ["markdown", "text/plain"], mdx: ["markdown", "text/plain"], markdown: ["markdown", "text/plain"],
};
export const extOf = (path: string) => /\.([a-z0-9]+)$/i.exec(path)?.[1].toLowerCase() ?? "";
export const nameOf = (path: string) => path.split("/").pop() || path;
/** What is not known by its name is taken for text until its bytes say otherwise (`decodeText`). */
export const kindOf = (path: string): Kind => TYPES[extOf(path)]?.[0] ?? "code";
export const mimeOf = (path: string) => TYPES[extOf(path)]?.[1] ?? "application/octet-stream";

/** The text of a file, or null when it is no text. */
export function decodeText(bytes: Uint8Array): string | null {
  const wide = bytes[0] === 0xff && bytes[1] === 0xfe ? "utf-16le" : bytes[0] === 0xfe && bytes[1] === 0xff ? "utf-16be" : null;
  if (!wide && bytes.subarray(0, 8000).includes(0)) return null;
  return new TextDecoder(wide ?? "utf-8").decode(bytes).replace(/\r\n?/g, "\n");
}

/** A file as text to edit, or null when it is not all UTF-8: saving it would then change what was not touched. */
export function editable(bytes: Uint8Array): string | null {
  try {
    if (bytes.includes(0)) return null;
    // `ignoreBOM` keeps a byte order mark as a character, so that it is written back.
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return null;
  }
}

const lineOf = /([^\r\n]*)(\r\n|\r|\n|$)/y;
function linesOf(text: string): [string, string][] {
  const out: [string, string][] = [];
  lineOf.lastIndex = 0;
  for (;;) {
    const m = lineOf.exec(text)!;
    out.push([m[1], m[2]]);
    if (!m[2]) return out;
  }
}

/** The edited text (a text box knows `\n` alone) with the file's own line endings: a line that was there keeps its own, a new one gets the
 *  most common. */
export function withEndings(was: string, edited: string): string {
  const old = linesOf(was);
  const now = edited.replace(/\r\n?/g, "\n").split("\n");
  const count: Record<string, number> = {};
  for (const [, end] of old) if (end) count[end] = (count[end] ?? 0) + 1;
  const usual = Object.entries(count).sort((a, b) => b[1] - a[1])[0]?.[0] ?? "\n";
  let head = 0;
  while (head < old.length && head < now.length && old[head][0] === now[head]) head++;
  let tail = 0;
  while (tail < old.length - head && tail < now.length - head && old[old.length - 1 - tail][0] === now[now.length - 1 - tail]) tail++;
  return now.map((l, i) => {
    if (i === now.length - 1) return l;
    const own = i < head ? old[i][1] : i >= now.length - tail ? old[old.length - now.length + i][1] : "";
    return l + (own || usual);
  }).join("");
}

export function sizeText(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

// ---- bringing a file here ----

interface Piece { size: number; mtime: number; data: string }
export interface Fetched { bytes: Uint8Array<ArrayBuffer>; size: number; cut: boolean; mtime: number }

export function fromBase64(data: string): Uint8Array {
  const raw = atob(data);
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  return out;
}

/** The file at `path`, at most its first `max` bytes, piece after piece. One that changes meanwhile is begun again, twice at most. */
export async function fetchFile(
  ask: AskFiles, path: string,
  o: { max?: number; stopped?: () => boolean; progress?: (done: number, of: number) => void; pause?: (ms: number) => Promise<void> } = {},
): Promise<FilesAnswer<Fetched>> {
  const pause = o.pause ?? ((ms: number) => new Promise<void>((done) => setTimeout(done, ms)));
  let slow = 0;
  for (let round = 0; ; ) {
    let all: Uint8Array<ArrayBuffer> | null = null;
    let at = 0;
    let first = null as Piece | null;
    let again = false;
    do {
      if (o.stopped?.()) return { ok: false, code: "stopped" };
      const r: FilesAnswer<Piece> = await ask<Piece>({ op: "read", path, at, mtime: first?.mtime });
      if (!r.ok) {
        if (r.code === "rate_limited" && slow++ < 20) {
          await pause(500);
          continue;
        }
        if (r.code === "changed" && round++ < 2) {
          again = true;
          break;
        }
        return r;
      }
      const piece = fromBase64(r.value.data);
      first ??= r.value;
      all ??= new Uint8Array(Math.min(first.size, o.max ?? Infinity));
      // The file got shorter without its time saying so: what came is what there is.
      if (!piece.length && at < all.length) {
        all = all.slice(0, at);
        break;
      }
      all.set(piece.subarray(0, all.length - at), at);
      at = Math.min(all.length, at + piece.length);
      o.progress?.(at, all.length);
    } while (!all || at < all.length);
    if (!again && all && first) return { ok: true, value: { bytes: all, size: first.size, cut: all.length < first.size, mtime: first.mtime } };
  }
}

/** The most that is edited here: a save goes in one message. */
export const MAX_EDIT = 700 * 1024;

const same = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((x, i) => x === b[i]);

/** Saves a file over the one that was read at `mtime`. A save whose answer was lost and that is asked for again finds its own work there, which
 *  is no conflict. */
export async function saveFile(ask: AskFiles, path: string, bytes: Uint8Array, mtime: number, force: boolean, base64: (b: Uint8Array) => string): Promise<FilesAnswer<{ mtime: number; size: number }>> {
  const r = await ask<{ mtime: number; size: number }>({ op: "write", path, data: base64(bytes), mtime, force });
  if (r.ok || r.code !== "changed") return r;
  const there = await fetchFile(ask, path, { max: MAX_EDIT });
  return there.ok && !there.value.cut && same(there.value.bytes, bytes) ? { ok: true, value: { mtime: there.value.mtime, size: bytes.length } } : r;
}

// ---- a difference ----

export interface DiffLine { kind: "add" | "del" | "same" | "hunk"; text: string; old?: number; now?: number }

/** One file's unified diff as lines with their numbers; what stands before its first `@@` is left out. */
export function parseDiff(text: string): DiffLine[] {
  const out: DiffLine[] = [];
  let old = 0;
  let now = 0;
  let inside = false;
  for (const line of text.replace(/\n$/, "").split("\n")) {
    const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
    if (h) {
      old = Number(h[1]);
      now = Number(h[2]);
      inside = true;
      out.push({ kind: "hunk", text: line });
    } else if (!inside || line.startsWith("\\")) continue;
    else if (line[0] === "+") out.push({ kind: "add", text: line.slice(1), now: now++ });
    else if (line[0] === "-") out.push({ kind: "del", text: line.slice(1), old: old++ });
    else out.push({ kind: "same", text: line.slice(1), old: old++, now: now++ });
  }
  return out;
}

// ---- comments for the agent ----

export interface Note { path: string; line: number; code: string; text: string; /** The line is one that was removed. */ gone?: boolean }

/** The comments as a message to the agent. `oneLine`: for a terminal typed into directly, where a line's end is Enter. */
export function notesText(notes: readonly Note[], oneLine = false): string {
  const each = notes.map((n) => {
    const code = n.code.trim().slice(0, 120).replace(/`/g, "'");
    return `${n.path}:${n.line}${n.gone ? " (removed line)" : ""}${code ? ` \`${code}\`` : ""}: ${n.text.trim()}`;
  });
  if (oneLine) return `${each.join("; ").replace(/\s*\n\s*/g, " ")} `;
  return each.length === 1 ? `${each[0]}\n` : `${each.map((e) => `- ${e}`).join("\n")}\n`;
}

/** The unfinished `@name` before the caret of a message, for finding the file meant. */
export function atWord(text: string, caret: number): { from: number; q: string } | null {
  const m = /(?:^|\s)@([^\s@]{2,80})$/.exec(text.slice(0, caret));
  return m ? { from: caret - m[1].length, q: m[1] } : null;
}

/** A message's piece as a quotation. */
export const quoted = (text: string) => `${text.trim().split("\n").map((l) => `> ${l}`.trimEnd()).join("\n")}\n\n`;
