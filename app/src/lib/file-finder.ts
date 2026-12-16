// Pure helpers and open-prefill state for fast coding-CLI file finding, path sanitization,
// duplicate-name disambiguation, and rich file metadata badges.
import { createSignal } from "solid-js";
import { basename } from "./platform";

export type FinderScope = "project" | "repo" | "all" | "folder";

export interface QuickOpenPrefill {
  query?: string;
  scope?: FinderScope;
  /** Folder root (for `scope: "folder"`) or project-relative subpath filter. */
  folder?: string;
  subpath?: string;
  includeIgnored?: boolean;
}

const [prefill, setPrefill] = createSignal<QuickOpenPrefill | null>(null);

export const peekQuickOpenPrefill = prefill;
export const setQuickOpenPrefill = (next: QuickOpenPrefill | null) => setPrefill(next);
export function consumeQuickOpenPrefill(): QuickOpenPrefill | null {
  const cur = prefill();
  if (cur) setPrefill(null);
  return cur;
}

/** Joins TUI hard-wrapped multi-line pasted paths (with box borders/indentation), strips quotes,
 *  `file:///` prefixes and trailing `:line[:col]` / `#L42`, and normalizes `\` to `/`. */
export function sanitizePathQuery(raw: string): { query: string; line?: number } {
  let s = raw.trim();
  if (!s) return { query: "" };
  // Multi-line pasted path from a wrapped terminal/TUI: stitch lines by stripping box borders and indent.
  if (s.includes("\n")) {
    const lines = s
      .split(/\r?\n/)
      .map((l) => l.replace(/^\s*[│┃|║┆┇┊┋]?\s*/, "").replace(/\s*[│┃|║┆┇┊┋]?\s*$/, ""))
      .filter(Boolean);
    s = lines.join("");
  }
  s = s.replace(/^["'`(<[\s]+|["'`)>\]\s.,;]+$/g, "");
  if (/^file:\/\//i.test(s)) {
    s = s.replace(/^file:\/\/\//i, "");
    try {
      s = decodeURIComponent(s);
    } catch {
      /* keep raw string if percent-encoding is malformed */
    }
    if (!/^[a-zA-Z]:/.test(s) && !s.startsWith("/")) s = `/${s}`;
  }
  let line: number | undefined;
  const hashLine = /#L(\d+)(?:[-C]\d+)*$/i.exec(s);
  if (hashLine) {
    line = Number(hashLine[1]) || undefined;
    s = s.slice(0, hashLine.index);
  } else {
    const colonLine = /:(\d+)(?::\d+)?$/.exec(s);
    // Do not treat Windows drive colon (`D:`) as a line number.
    if (colonLine && !(colonLine.index === 1 && /^[a-zA-Z]/.test(s))) {
      line = Number(colonLine[1]) || undefined;
      s = s.slice(0, colonLine.index);
    }
  }
  s = s.replace(/\\/g, "/").replace(/^\.\//, "");
  return { query: s, ...(line ? { line } : {}) };
}

/** For every path whose basename collides with at least one other path in `paths`, computes the
 *  most specific folder segment that distinguishes it from its siblings (e.g. `261215-pilot-castle-warm`
 *  vs `261214-old-castle` when both end in `/output/hedingham-no-chimney.en.mp4`). */
export function distinguishingSegments(paths: string[]): Map<string, string> {
  const byName = new Map<string, string[]>();
  for (const p of paths) {
    const clean = p.replace(/\\/g, "/").replace(/\/+$/, "");
    const name = basename(clean).toLowerCase();
    const list = byName.get(name) ?? [];
    list.push(p);
    byName.set(name, list);
  }
  const out = new Map<string, string>();
  for (const group of byName.values()) {
    if (group.length < 2) continue;
    const dirs = group.map((p) => {
      const parts = p.replace(/\\/g, "/").replace(/\/+$/, "").split("/");
      return parts.slice(0, -1);
    });
    // Walk from nearest parent upward to find the first level where segments differ.
    const maxDepth = Math.max(...dirs.map((d) => d.length));
    for (let i = 0; i < group.length; i++) {
      const segs = dirs[i];
      let chosen = "";
      for (let fromEnd = 1; fromEnd <= maxDepth; fromEnd++) {
        const mine = segs[segs.length - fromEnd];
        if (!mine) continue;
        const othersSame = dirs.some((d, j) => j !== i && d[d.length - fromEnd] === mine);
        if (!othersSame) {
          chosen = mine;
          break;
        }
      }
      if (!chosen) {
        // Fallback: first segment from the right that is not shared by every single sibling.
        for (let fromEnd = 1; fromEnd <= segs.length; fromEnd++) {
          const mine = segs[segs.length - fromEnd];
          if (!dirs.every((d) => d[d.length - fromEnd] === mine)) {
            chosen = mine;
            break;
          }
        }
      }
      if (chosen) out.set(group[i], chosen);
    }
  }
  return out;
}

export interface RankableHit {
  path: string;
  score: number;
  mtime?: number;
  is_dir?: boolean;
}

/** Context-aware re-ranking for Quick Open: favors exact basename/suffix matches, files under the
 *  active terminal's `cwdRel` or recently opened folders, and sorts duplicate basenames newest-first. */
export function rankFileHits<T extends RankableHit>(
  hits: T[],
  opts: { query?: string; cwdRel?: string; recentDirs?: string[] } = {},
): T[] {
  const q = sanitizePathQuery(opts.query ?? "").query.toLowerCase();
  const cwd = (opts.cwdRel ?? "").replace(/\\/g, "/").replace(/^\/+|\/+$/g, "").toLowerCase();
  const recent = new Set((opts.recentDirs ?? []).map((d) => d.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "").toLowerCase()));
  const bonus = (h: T) => {
    const p = h.path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
    const name = basename(p);
    let b = 0;
    if (q) {
      if (p === q || p.endsWith(`/${q}`)) b += 500;
      else if (name === q) b += 350;
    }
    if (cwd && (p === cwd || p.startsWith(`${cwd}/`))) b += 120;
    const dir = p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
    if (dir && recent.has(dir)) b += 60;
    return b;
  };
  return [...hits].sort((a, b) => {
    const ba = bonus(a);
    const bb = bonus(b);
    if (ba !== bb) return bb - ba;
    // When basenames collide (duplicate files across folders), newest modified wins first.
    const sameName = basename(a.path.replace(/\/+$/, "")).toLowerCase() === basename(b.path.replace(/\/+$/, "")).toLowerCase();
    if (sameName && (a.mtime || b.mtime)) {
      const diff = (b.mtime ?? 0) - (a.mtime ?? 0);
      if (diff !== 0) return diff;
    }
    if (a.score !== b.score) return b.score - a.score;
    return (b.mtime ?? 0) - (a.mtime ?? 0) || a.path.length - b.path.length || a.path.localeCompare(b.path);
  });
}

export function formatFileSize(bytes?: number): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return "";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

const BADGE_BY_EXT: Record<string, string> = {
  mp4: "Video", m4v: "Video", webm: "Video", mov: "Video", mkv: "Video", avi: "Video",
  mp3: "Audio", wav: "Audio", m4a: "Audio", aac: "Audio", ogg: "Audio", oga: "Audio", opus: "Audio", flac: "Audio",
  png: "Image", jpg: "Image", jpeg: "Image", gif: "Image", webp: "Image", svg: "Image", avif: "Image", bmp: "Image", ico: "Image",
  pdf: "PDF",
  srt: "Sub", vtt: "Sub", ass: "Sub",
  json: "JSON", jsonc: "JSON", jsonl: "JSONL", ndjson: "JSONL",
  csv: "CSV", tsv: "TSV",
  xlsx: "Excel", xls: "Excel",
  docx: "Word",
  zip: "Archive", tar: "Archive", tgz: "Archive", gz: "Archive", jar: "Archive", apk: "Archive", epub: "Archive",
  sqlite: "SQLite", sqlite3: "SQLite", db: "SQLite",
  ttf: "Font", otf: "Font", woff: "Font", woff2: "Font",
  html: "HTML", htm: "HTML",
  log: "Log", out: "Log",
};

export function fileKindBadge(path: string, isDir?: boolean): string | null {
  if (isDir) return null;
  const clean = path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  if (clean.endsWith(".tar.gz")) return "Archive";
  const dot = clean.lastIndexOf(".");
  if (dot < 0) return null;
  return BADGE_BY_EXT[clean.slice(dot + 1)] ?? null;
}

/** Whether a selected text snippet looks like a file path or filename worth pre-filling into Quick Open. */
export function looksLikePathSelection(text: string): boolean {
  const s = text.trim();
  if (!s || s.length > 320 || s.split(/\r?\n/).length > 4) return false;
  const { query } = sanitizePathQuery(s);
  if (!query || /\s{2,}/.test(query)) return false;
  return /[\\/]/.test(query) || /\.[a-zA-Z][a-zA-Z0-9]{1,7}$/.test(query);
}
