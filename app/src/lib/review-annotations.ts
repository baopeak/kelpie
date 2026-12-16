// Plannotator-style typed review annotations layered cleanly over Kelpie's existing ReviewNote
// model (wire-compatible with daemon API 13+ and `kelpied review add`). Notes remain plain strings
// in the daemon: `[suggest] ...` marks a suggested replacement, `[cut] ...` marks content/scope to
// remove, and everything else is a standard comment.
import type { ReviewNote } from "./types";

export type AnnotationKind = "comment" | "replace" | "remove";

export interface ParsedAnnotation {
  kind: AnnotationKind;
  body: string;
}

const PREFIX: Record<Exclude<AnnotationKind, "comment">, string> = {
  replace: "[suggest] ",
  remove: "[cut] ",
};

const TAG_RE = /^\[(suggest|cut)\](?:\s+([\s\S]*))?$/i;

/** Decodes a ReviewNote's stored string into its annotation kind and user-visible body. */
export function parseAnnotation(raw: string): ParsedAnnotation {
  const trimmed = raw.trim();
  const m = TAG_RE.exec(trimmed);
  if (!m) return { kind: "comment", body: trimmed };
  const tag = m[1].toLowerCase();
  const body = (m[2] ?? "").trim();
  return { kind: tag === "suggest" ? "replace" : "remove", body };
}

/** Encodes an annotation kind + body into the daemon-compatible ReviewNote.note string. */
export function encodeAnnotation(kind: AnnotationKind, body: string): string {
  const clean = body.trim();
  if (kind === "comment") return clean;
  if (kind === "remove") return clean ? `${PREFIX.remove}${clean}` : "[cut] Remove this section / cut from scope";
  return `${PREFIX.replace}${clean}`;
}

/** Whether a draft with `kind` and `body` can be saved (`remove` is valid even without extra text). */
export function canSaveAnnotation(kind: AnnotationKind, body: string): boolean {
  return kind === "remove" || body.trim().length > 0;
}

const KIND_TAG: Record<AnnotationKind, string> = {
  comment: "Comment",
  replace: "Suggested replacement",
  remove: "Cut / remove",
};

/** Formats one review note line for an agent prompt (also used by `@note` in `mentions.ts`). */
export function formatAnnotationLine(n: ReviewNote, includePath: boolean): string {
  const parsed = parseAnnotation(n.note);
  const loc = includePath
    ? `${n.path}:${n.line}${n.side === "old" ? " (removed line)" : ""}`
    : `${n.side === "old" ? "removed line" : "line"} ${n.line}`;
  const snippet = n.text.trim() ? ` (\`${n.text.trim().slice(0, 120)}\`)` : "";
  const prefix = parsed.kind === "comment" ? "" : `[${KIND_TAG[parsed.kind]}] `;
  const body = parsed.body || (parsed.kind === "remove" ? "Remove this section / cut from scope" : "");
  return `- ${loc}${snippet}: ${prefix}${body}`;
}

/** Groups all review notes by file and builds a structured batch prompt for a coding agent. */
export function formatReviewAnnotationsPrompt(notes: ReviewNote[]): string {
  const byFile = new Map<string, ReviewNote[]>();
  for (const n of notes) byFile.set(n.path, [...(byFile.get(n.path) ?? []), n]);
  const hasTyped = notes.some((n) => parseAnnotation(n.note).kind !== "comment");
  const parts = [...byFile].map(([path, list]) =>
    `${path}\n${list
      .slice()
      .sort((a, b) => a.line - b.line)
      .map((n) => formatAnnotationLine(n, false))
      .join("\n")}`,
  );
  const intro = hasTyped
    ? "Please address these review annotations. Each names a file and line; items tagged [Cut / remove] should be removed or cut from scope, and items tagged [Suggested replacement] propose the replacement to apply."
    : "Please address these review notes on the current changes. Each names a file and a line of the diff.";
  return `${intro}\n\n${parts.join("\n\n")}`;
}
