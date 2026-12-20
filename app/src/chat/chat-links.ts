// What the transcript's links and inline code point at. All of it is agent output, so untrusted:
// these functions only read text, and only `web` and project-relative paths lead anywhere.
import { Marked } from "marked";
import type { Project } from "../lib/types";

export interface FileRef { path: string; line?: number }

export type ChatLink =
  | { kind: "web"; url: string }
  | { kind: "file"; path: string; line?: number }
  | { kind: "none" };

const NONE: ChatLink = { kind: "none" };

const lineNumber = (digits: string | undefined) => {
  const line = Number(digits);
  return line > 0 && Number.isSafeInteger(line) ? line : undefined;
};

/** `path:12` and `path:12:7` as the path and the line; anything else as it is. */
function splitLine(text: string): FileRef {
  const m = /^(.+?):(\d+)(?::\d+)?$/.exec(text);
  return m ? { path: m[1], line: lineNumber(m[2]) } : { path: text };
}

/** An `http(s)` address as the OS opener should get it, or null: percent-encoded, so a quote or a
 *  space cannot end it inside a command line, and with a lowercase scheme, which is all the
 *  opener's allowlist matches. */
function webUrl(raw: string): string | null {
  if (!/^https?:\/\//i.test(raw)) return null;
  try {
    return new URL(raw).href;
  } catch {
    return null;
  }
}

/** What a link leads to. Only `http(s)` is for the browser; a `\\host` or `//host` path is refused
 *  here, before anything could touch it (Windows would sign in to that host). */
export function parseChatLink(href: string): ChatLink {
  const raw = href.trim();
  if (!raw || raw.startsWith("#") || /[\x00-\x1f\x7f]/.test(raw)) return NONE;
  const url = webUrl(raw);
  if (url) return { kind: "web", url };
  const hash = raw.indexOf("#");
  let rest = hash < 0 ? raw : raw.slice(0, hash);
  const fragmentLine = hash < 0 ? undefined : lineNumber(/^L(\d+)/i.exec(raw.slice(hash + 1))?.[1]);
  try {
    rest = decodeURIComponent(rest);
  } catch {
    // A name with a stray `%` is still a name.
  }
  if (/^file:/i.test(rest)) {
    const after = /^file:\/\/\/(.*)$/i.exec(rest)?.[1];
    if (after === undefined) return NONE;
    rest = /^[a-zA-Z]:/.test(after) ? after : `/${after}`;
  }
  // Not a scheme: a single letter before the colon (a drive), or `a.ts:42` (a name with a dot and a line).
  const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]+):(.*)$/.exec(rest);
  if (scheme && !(scheme[1].includes(".") && /^\d+(:\d+)?$/.test(scheme[2]))) return NONE;
  const { path, line } = splitLine(rest);
  if (!path || /^[\\/]{2}/.test(path)) return NONE;
  return { kind: "file", path, line: fragmentLine ?? line };
}

/** The file inline code names, if it looks like one: a single word with a folder in it, an
 *  extension or the shape of a dotfile (`.gitignore`), plus `:line[:col]`. A trailing `/` names a
 *  folder. It is taken literally (no percent decoding). A false positive costs one toast on click,
 *  since nothing is checked until then. */
export function fileRefInCode(text: string): FileRef | null {
  if (text.length > 260 || /[\s*?"'<>|#]/.test(text) || /^(-|@|\\|file:)/i.test(text) || /[\\)]$/.test(text)) return null;
  if (parseChatLink(text).kind !== "file") return null;
  const ref = splitLine(text);
  return /[\\/]/.test(ref.path) || /\.[a-zA-Z][a-zA-Z0-9]{0,7}$/.test(ref.path) || /^\.[a-z][a-z0-9_]{0,15}$/.test(ref.path) ? ref : null;
}

/** Extensions a bare name in prose must end in to be taken for a file: with no folder in it, `x.com` or `e.g` must stay words. */
const PROSE_EXTENSIONS = new Set(
  ("py pyi ts tsx mts cts js jsx mjs cjs rs go java kt kts swift c h cc cpp cxx hpp hh cs fs rb php pl lua dart scala r jl ex exs erl hs ml " +
    "clj nim zig vue svelte astro html htm css scss sass less json jsonc json5 jsonl ndjson toml yaml yml xml md mdx rst txt csv tsv log out ini cfg conf env " +
    "lock sh bash zsh fish ps1 psm1 psd1 bat cmd sql graphql gql proto tf hcl nix gradle ipynb " +
    "png jpg jpeg gif svg webp avif bmp ico pdf " +
    "mp4 m4v webm mov mkv avi mp3 wav m4a aac ogg oga opus flac " +
    "srt vtt ass docx xlsx xls ods pptx zip tar tgz jar apk epub sqlite db sqlite3 ttf otf woff woff2").split(" "),
);

export interface FoundFileRef extends FileRef { start: number; end: number; text: string; maybeDir?: boolean }

/** Ranges `text` spends inside `http(s)` addresses: nothing in them is a path on this computer. */
function urlRanges(text: string): [number, number][] {
  return [...text.matchAll(/\bhttps?:\/\/[^\s<>"'`\x00-\x1f\x7f]+/gi)].map((m) => [m.index, m.index + m[0].length]);
}

const overlap = (start: number, end: number, ranges: [number, number][]) => ranges.some(([a, b]) => start < b && end > a);

/** A path-ish token without a known file extension, when it reads as a folder: it ends in a
 *  separator, or has at least two. Numbers and dates (`1/2`, `12/08/2026`), `and/or` pairs (one
 *  separator, so never matched), segments of only punctuation and anything over the path limit are
 *  not folders. This is a candidate only: the caller checks it exists before making it a link. */
function dirCandidate(raw: string): boolean {
  if (raw.length > 260 || /^[\\/]{2}/.test(raw)) return false;
  const endsWithSep = /[\\/]$/.test(raw);
  const body = raw.replace(/[\\/]+$/, "");
  const seps = (body.match(/[\\/]/g) ?? []).length;
  if (!endsWithSep && seps < 2) return false;
  const parts = body.split(/[\\/]/).filter((p) => p !== "." && p !== "..");
  if (!parts.length) return false;
  if (parts.some((p, i) => !(i === 0 && p === "~") && /^[.,;:!?*_~+@%-]+$/.test(p))) return false;
  if (parts.every((p) => /^\d+$/.test(p))) return false;
  const last = parts[parts.length - 1];
  const ext = /\.([A-Za-z][A-Za-z0-9]{0,7})$/.exec(last)?.[1]?.toLowerCase();
  return !ext || !PROSE_EXTENSIONS.has(ext);
}

/** File paths named in plain text (an agent's prose, a terminal line): `a/b.py`, `src\x.ts:42:7`, `D:\w\y.rs`, `/abs/z.go`, or a bare
 *  `name.ext` with a known extension. Never part of an address or of a longer word, and a sentence's closing `.`, `,` or `)` is not
 *  taken. Tokens that read as folders (`a/b/c`, `a/b/`) come out marked `maybeDir` — the caller checks they exist before linking them.
 *  Like `fileRefInCode`, a file candidate is not checked here: a word that only looks like a file costs one toast on click. */
export function findFileRefs(text: string): FoundFileRef[] {
  const found: FoundFileRef[] = [];
  const urls = urlRanges(text);
  // Allow Unicode letters/numbers (e.g. Vietnamese folder/file names) and `:` / `=` immediately before
  // a path (e.g. `output:D:\Works\...` or `--out=content\items\...`) while staying out of URLs.
  const re = /(?<![\p{L}\p{N}_.\\/@%~+-])((?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|[\\/])?(?:[\p{L}\p{N}_@+~-][\p{L}\p{N}_.@+~-]*[\\/])*[\p{L}\p{N}_@+~-][\p{L}\p{N}_.@+~-]*\.([A-Za-z][A-Za-z0-9]{0,7}))(?::(\d+)(?::\d+)?)?(?![\p{L}\p{N}_\\/@-]|\.\p{L})/gu;
  for (const m of text.matchAll(re)) {
    const start = m.index;
    const end = start + m[0].length;
    if (overlap(start, end, urls)) continue;
    // Skip scheme-prefixed tokens like `ssh://host/a.py` or `file:///...` (handled separately by link parsers).
    if (start > 0 && text[start - 1] === ":" && /^[a-z][a-z0-9+.-]*:$/i.test(text.slice(Math.max(0, start - 16), start)) && !/^[A-Za-z]:[\\/]/.test(m[1])) {
      // Allow `output:src/a.ts` and `file:a.ts`? Keep `mailto:` / `javascript:` / `vscode:` skipped when `//` follows or bare.
      const prefix = text.slice(Math.max(0, start - 16), start).toLowerCase();
      if (/^(https?|ssh|ftp|mailto|javascript|data|vbscript|vscode|file):$/.test(prefix.replace(/^.*[^\w+.-]/, ""))) continue;
    }
    const path = m[1];
    const ext = m[2].toLowerCase();
    const folder = /[\\/]/.test(path);
    // A bare name: a known extension, and not `Node.js` (a product name, capitalised, one plain word).
    // An `@` only after a folder (`node_modules/@types/x.d.ts`): a bare `user@host.py` reads as an address.
    if (!folder && (!PROSE_EXTENSIONS.has(ext) || path.includes("@") || (ext === "js" && /^[A-Z][a-z]+\.js$/.test(path)))) continue;
    if (/^[\\/]{2}/.test(path) || path.length > 260) continue;
    const line = lineNumber(m[3]);
    found.push({ start, end, text: m[0], path, ...(line ? { line } : {}) });
  }
  const dirRe = /(?<![\p{L}\p{N}_.\\/@%~+-])((?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|[\\/])?[\p{L}\p{N}_@+~-][\p{L}\p{N}_.@+~-]*(?:[\\/][\p{L}\p{N}_@+~-][\p{L}\p{N}_.@+~-]*)+[\\/]?)/gu;
  for (const m of text.matchAll(dirRe)) {
    const start = m.index;
    const end = m.index + m[0].length;
    if (overlap(start, end, urls)) continue;
    if (found.some((f) => start < f.end && end > f.start)) continue;
    if (!dirCandidate(m[1])) continue;
    found.push({ start, end, text: m[0], path: m[1], maybeDir: true });
  }
  return found.sort((a, b) => a.start - b.start);
}

/** `path` relative to the project folder, or null when it lies outside. A remote project's root
 *  is `ssh://host/abs`, its paths plain `/abs/…`. What comes back is never rooted: `D:foo` and
 *  `D:/proj//etc/x` would otherwise leave the project as soon as they are joined to its folder. */
export function projectRelative(project: Pick<Project, "path">, path: string): string | null {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const root = norm(project.path.replace(/^ssh:\/\/[^/]+/, ""));
  const p = norm(path).replace(/^\.\//, "");
  // Stricter than the file system: a name of dots and spaces is no real file, and reads like `..`.
  if (p.split("/").some((part) => /^\.\.[. ]*$/.test(part))) return null;
  const win = /^[a-zA-Z]:/.test(root);
  const same = (a: string, b: string) => (win ? a.toLowerCase() === b.toLowerCase() : a === b);
  const inside = same(p.slice(0, root.length), root) && p[root.length] === "/";
  const rel = !/^([a-zA-Z]:)?\//.test(p) ? p : inside ? p.slice(root.length + 1) : null;
  // On POSIX `a:b.txt` is an ordinary name.
  return rel && !(win ? /^([a-zA-Z]:|\/)/ : /^\//).test(rel) ? rel : null;
}

const BRACKETS: Record<string, string> = { ")": "(", "]": "[", "}": "{" };

/** `url` without the punctuation that follows an address in a sentence; a closing bracket stays when
 *  it closes one opened inside the address. */
function trimUrl(url: string): string {
  const count = (c: string) => url.split(c).length - 1;
  const extra: Record<string, number> = {};
  for (const close in BRACKETS) extra[close] = count(close) - count(BRACKETS[close]);
  let end = url.length;
  for (; end > 0; end--) {
    const last = url[end - 1];
    if (last in BRACKETS ? extra[last]-- <= 0 : !".,;:!?*".includes(last)) break;
  }
  return url.slice(0, end);
}

/** `text` split into plain parts and valid `http(s)` addresses. */
export function linkifyText(text: string): ({ text: string } | { url: string })[] {
  const parts: ({ text: string } | { url: string })[] = [];
  let at = 0;
  // Control characters and CJK or curly punctuation end an address: none is valid in one unencoded.
  for (const m of text.matchAll(/\bhttps?:\/\/[^\s<>"'`\x00-\x1f\x7f“”‘’«»。，、；：！？（）【】《》「」『』]+/gi)) {
    const url = trimUrl(m[0]);
    if (!webUrl(url)) continue;
    if (m.index > at) parts.push({ text: text.slice(at, m.index) });
    parts.push({ url });
    at = m.index + url.length;
  }
  if (at < text.length) parts.push({ text: text.slice(at) });
  return parts;
}

const escapeAttr = (s: string) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

// DOMPurify's URI filter empties `file:///…`, `D:/x` and `a.ts:42` hrefs, and the app's other
// markdown must keep its normal links. So a chat link's target is data, read by `parseChatLink`
// alone on click, and its `href` is only there to make it a focusable link. A task list's state is
// text: chat refuses form controls.
const chatMarked = new Marked({
  gfm: true,
  renderer: {
    link({ href, title, tokens }) {
      const label = this.parser.parseInline(tokens);
      return `<a href="#" data-href="${escapeAttr(href)}" title="${escapeAttr(title || href)}">${label}</a>`;
    },
    checkbox({ checked }) {
      return checked ? "☑ " : "☐ ";
    },
  },
});

/** A reply as HTML, not yet sanitized. */
export const chatMarkdownHtml = (text: string) => chatMarked.parse(text, { async: false }) as string;

/** DOMPurify's settings for a reply. A form or an image map navigates the window on click, and
 *  `style`, `class` (any of the app's own, like the fixed `.toast`) or an open `<dialog>` could lay a reply
 *  over the approval buttons. Table cells keep their alignment: marked writes it as `align=`. */
export const CHAT_SANITIZE = {
  FORBID_TAGS: ["style", "form", "input", "button", "textarea", "select", "map", "area", "dialog"],
  FORBID_ATTR: ["style", "class"],
};
