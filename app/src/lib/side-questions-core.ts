/** Pure form of the agent choice, for the settings row and tests. */
export function chooseSideAgent(sessionKind: string, choice: string, capableInstalled: readonly string[]): string | null {
  if (choice !== "same" && capableInstalled.includes(choice)) return choice;
  if (capableInstalled.includes(sessionKind)) return sessionKind;
  return capableInstalled[0] ?? null;
}

/** The prompt's read-only contract, before whatever context the caller appends. */
export function sidePromptText(question: string, context: string): string {
  return [
    "Answer this side question read-only. Do not edit files, run commands that change anything, or use Kelpie's session tools.",
    "",
    question.trim(),
    context.trim() ? `\nContext:\n${context.trim()}` : "",
  ].filter(Boolean).join("\n");
}

/** The optional recent-output block, already cut to the configured number of lines by the caller. */
export function recentOutputContext(text: string, lines: number): string {
  const trimmed = text.trim();
  return trimmed && lines > 0 ? `Recent output of the main session (last ${lines} lines):
${trimmed}` : "";
}
