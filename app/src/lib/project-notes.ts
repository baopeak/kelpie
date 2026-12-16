// Cursor-style persistent per-project scratchpad / context notepad. Stored in app settings per
// project id so notes survive restarts, and referenced from any agent prompt via `@notepad`.
import { store } from "./store";

export function projectNotepadText(projectId: string | null | undefined): string {
  if (!projectId) return "";
  return store.state.settings.projectNotes?.[projectId] ?? "";
}

export function setProjectNotepadText(projectId: string, text: string) {
  const next = { ...(store.state.settings.projectNotes ?? {}) };
  if (text.trim()) next[projectId] = text;
  else delete next[projectId];
  store.setSettings({ projectNotes: next });
}

export function notepadStats(text: string): { lines: number; chars: number } {
  if (!text) return { lines: 0, chars: 0 };
  return { lines: text.replace(/\r?\n$/, "").split(/\r?\n/).length, chars: text.length };
}

export const NOTEPAD_STARTER = [
  "# Project Context",
  "",
  "## Key Decisions & Invariants",
  "- ",
  "",
  "## Active Investigation / Repro Steps",
  "- ",
  "",
  "## Useful Commands & Endpoints",
  "- ",
].join("\n");
