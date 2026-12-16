// Pure subtitle parser (.srt, .vtt, .ass) and SRT → WebVTT converter for HTML5 <video><track>.

export interface SubtitleCue {
  index: number;
  startSec: number;
  endSec: number;
  startLabel: string;
  endLabel: string;
  text: string;
}

function parseTimestamp(raw: string): number {
  const clean = raw.trim().replace(",", ".");
  const parts = clean.split(":").map((p) => Number(p));
  if (parts.some((n) => !Number.isFinite(n))) return 0;
  if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
  if (parts.length === 2) return parts[0] * 60 + parts[1];
  return parts[0] ?? 0;
}

export function formatCueTime(sec: number): string {
  const s = Math.max(0, sec);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rem = (s % 60).toFixed(1).padStart(4, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${rem}` : `${String(m).padStart(2, "0")}:${rem}`;
}

export function parseSubtitles(content: string, ext: string): SubtitleCue[] {
  const lower = ext.toLowerCase();
  if (lower === "ass" || lower === "ssa") return parseAss(content);
  return parseSrtOrVtt(content);
}

function parseSrtOrVtt(content: string): SubtitleCue[] {
  const blocks = content.replace(/^\uFEFF/, "").replace(/\r\n/g, "\n").split(/\n{2,}/);
  const cues: SubtitleCue[] = [];
  for (const rawBlock of blocks) {
    const lines = rawBlock.split("\n").map((l) => l.trimEnd());
    const arrowIdx = lines.findIndex((l) => l.includes("-->"));
    if (arrowIdx < 0) continue;
    const [rawStart, rawEndRest] = lines[arrowIdx].split("-->");
    if (!rawStart || !rawEndRest) continue;
    const rawEnd = rawEndRest.trim().split(/\s+/)[0] ?? "";
    const text = lines
      .slice(arrowIdx + 1)
      .join("\n")
      .replace(/<[^>]+>/g, "")
      .trim();
    if (!text) continue;
    const startSec = parseTimestamp(rawStart);
    const endSec = parseTimestamp(rawEnd);
    cues.push({
      index: cues.length + 1,
      startSec,
      endSec,
      startLabel: formatCueTime(startSec),
      endLabel: formatCueTime(endSec),
      text,
    });
  }
  return cues;
}

function parseAss(content: string): SubtitleCue[] {
  const lines = content.replace(/^\uFEFF/, "").split(/\r?\n/);
  const cues: SubtitleCue[] = [];
  for (const line of lines) {
    if (!line.startsWith("Dialogue:")) continue;
    const rest = line.slice("Dialogue:".length).trim();
    const parts = rest.split(",");
    if (parts.length < 10) continue;
    const startSec = parseTimestamp(parts[1]);
    const endSec = parseTimestamp(parts[2]);
    const text = parts
      .slice(9)
      .join(",")
      .replace(/\{[^}]*\}/g, "")
      .replace(/\\N/gi, "\n")
      .trim();
    if (!text) continue;
    cues.push({
      index: cues.length + 1,
      startSec,
      endSec,
      startLabel: formatCueTime(startSec),
      endLabel: formatCueTime(endSec),
      text,
    });
  }
  return cues;
}

/** Converts SRT subtitle text into valid WebVTT so HTML5 `<video><track>` renders it natively. */
export function srtToVtt(srt: string): string {
  const body = srt
    .replace(/^\uFEFF/, "")
    .replace(/\r\n/g, "\n")
    .replace(/(\d{2}:\d{2}:\d{2}),(\d{3})/g, "$1.$2");
  return body.startsWith("WEBVTT") ? body : `WEBVTT\n\n${body}`;
}
