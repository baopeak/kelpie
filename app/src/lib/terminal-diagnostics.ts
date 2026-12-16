// Terminal diagnostic prompt builders (Warp-style "Fix / Explain Output with Agent") and lightweight
// Composer helpers for token estimation, `@commits` and `@plan` context summaries.
import { utf8Bytes } from "./platform";
import { fence } from "./mentions";
import { groupSpecs, type SpecDoc } from "./spec-index";
import type { GitCommit } from "./ipc";

export type DiagnosticMode = "fix" | "explain";

const MAX_DIAGNOSTIC_LINES = 120;

/** Trims leading/trailing blank lines and caps output to the last `maxLines` lines. */
export function trimDiagnosticOutput(raw: string, maxLines = MAX_DIAGNOSTIC_LINES): string {
  const lines = raw.replace(/\r\n/g, "\n").split("\n");
  while (lines.length && !lines[0].trim()) lines.shift();
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  return lines.slice(-maxLines).join("\n");
}

/** Builds a clean, fenced agent prompt from terminal output (caller must redact secrets before sending). */
export function buildTerminalDiagnosticPrompt(output: string, mode: DiagnosticMode, sessionName?: string): string {
  const trimmed = trimDiagnosticOutput(output);
  if (!trimmed) return "";
  const source = sessionName ? ` from terminal "${sessionName}"` : "";
  const instruction =
    mode === "fix"
      ? `Please investigate the following terminal output${source}, identify the root cause of any errors or failures, and propose or apply a clean fix.`
      : `Please explain what happened in the following terminal output${source}, highlighting any errors, warnings, or key next steps.`;
  return `${instruction}\n\n${fence(trimmed, "text")}`;
}

/** Deterministic token estimate (~4 UTF-8 bytes per token) for the Composer context budget chip. */
export function estimatePromptTokens(text: string): number {
  const trimmed = text.trim();
  if (!trimmed) return 0;
  return Math.max(1, Math.ceil(utf8Bytes(trimmed) / 4));
}

/** Compact label like `~120 tok` or `~2.4k tok`. */
export function formatTokenEstimate(tokens: number): string {
  if (tokens < 1000) return `~${tokens} tok`;
  return `~${(tokens / 1000).toFixed(1)}k tok`;
}

/** Formats recent git commits for `@commits` in Composer. */
export function formatRecentCommits(commits: GitCommit[], limit = 15): string {
  const slice = commits.slice(0, limit);
  if (!slice.length) return "";
  return slice.map((c) => `${c.short} ${c.subject} (${c.author})`).join("\n");
}

/** Formats active/unfinished plans & specs for `@plan` in Composer. */
export function formatSpecsSummary(docs: SpecDoc[], maxTasksPerDoc = 25): string {
  if (!docs.length) return "";
  const groups = groupSpecs(docs);
  const unfinished = groups.filter((g) => g.total === 0 || g.done < g.total);
  const chosen = (unfinished.length ? unfinished : groups).slice(0, 5);
  const sections: string[] = [];
  for (const g of chosen) {
    const header = `## ${g.title} (${g.done}/${g.total} done)`;
    const docBlocks: string[] = [];
    for (const d of g.docs) {
      if (d.tasks.length) {
        const lines = d.tasks.slice(0, maxTasksPerDoc).map((t) => `- [${t.checked ? "x" : " "}] ${t.text}`);
        if (d.tasks.length > maxTasksPerDoc) lines.push(`- … (${d.tasks.length - maxTasksPerDoc} more tasks)`);
        docBlocks.push(`### ${d.path}\n${lines.join("\n")}`);
      } else if (d.plain.length) {
        const lines = d.plain.slice(0, 12).map((p) => `- ${p}`);
        docBlocks.push(`### ${d.path}\n${lines.join("\n")}`);
      }
    }
    if (docBlocks.length) sections.push(`${header}\n${docBlocks.join("\n\n")}`);
  }
  return sections.join("\n\n");
}
