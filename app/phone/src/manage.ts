// Managing sessions from the phone (daemon API 66, `manage`): what the computer answers, and the plain logic the sheets and boxes use, so that it is
// tested without a browser. manage-state.ts asks, manage-sheets.tsx shows.
import type { ChatCommand } from "../../src/chat/chat-model";
import type { FilesAnswer } from "./files";
import { labelOf, whereOf } from "./inbox-order";
import type { Outcome, SessionRow } from "./link";

export interface Turn { n: number; kind: string; at: number; files: number; added: number; removed: number; undo_of?: number | null }
/** What an undo would do to a file of a turn: `state` is not `clean` once something changed it after the turn. */
export interface PlanItem { path: string; action: "restore" | "delete" | "skip" | string; state: "clean" | "modified" | "shared" | string; reason?: string | null }
export interface TurnPlan { items: PlanItem[]; owner_working: boolean }
export interface Proc { pid: number; name: string; start_time: number; exe?: string | null; mem: number; cpu: number; ports: { port: number; host: string }[] }
export interface Spent { tokens: number; usd: number; unpriced?: number }
export interface Usage {
  agents: Record<string, { today: Spent; week: Spent; limited_until?: number | null }>;
  projects: Record<string, { today: Spent; window: { end?: number | null; tokens: number; usd: number } }>;
}
export interface Auto {
  id: string; name: string; enabled: boolean; agent: string; project_id?: string | null; on_event: boolean;
  next_run: number; last_run: number; last_error?: string | null; last_note?: string | null; needs_approval: boolean;
}

/** One window of a plan: how much of it is used, and when it starts again. */
export interface PlanWindow { label: string; model?: string | null; used: number; resets_at: number | null }
/** An account of an agent on the computer; `id` null is the computer's own sign-in. `active`: new sessions start on it. */
export interface PlanAccount { id: string | null; label: string; active: boolean; plan?: string | null; expired: boolean; at: number | null; windows: PlanWindow[] }
export interface Accounts { agents: { agent: string; accounts: PlanAccount[] }[]; session: { account: string | null } | null }

/** What is left of a window, in percent: all of it once its time to start again has passed. */
export const leftOf = (w: PlanWindow, now: number): number => (w.resets_at !== null && w.resets_at <= now ? 100 : Math.max(0, Math.min(100, Math.round(100 - w.used))));

export function manageAnswer<T>(r: Outcome): FilesAnswer<T> {
  if (r.t === "ack" && r.manage) return { ok: true, value: r.manage as T };
  if (r.t === "error") return { ok: false, code: r.code ?? "error", message: r.message };
  return { ok: false, code: r.t === "ack" ? "error" : r.t };
}

/** The files of a turn an undo can put back, and those of them that something else changed since. */
export function undoable(plan: TurnPlan): { clean: string[]; changed: string[] } {
  const can = plan.items.filter((i) => i.action !== "skip");
  return { clean: can.filter((i) => i.state === "clean").map((i) => i.path), changed: can.filter((i) => i.state !== "clean").map((i) => i.path) };
}

/** The address of a page a program serves, as a browser on the computer opens it. */
export const pageUrl = (p: { port: number; host: string }) => `http://${p.host.includes(":") ? `[${p.host}]` : p.host}:${p.port}/`;

export function tokensText(n: number): string {
  if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
  return n >= 1000 ? `${Math.round(n / 1000)}K` : String(n);
}

// ---- an agent's own commands ----

/** The commands of an agent's terminal that are worth a tap on a phone. A chat has its agent's own list. */
const TERMINAL: Record<string, string[]> = {
  claude: ["model", "effort", "compact", "clear", "rewind", "resume", "usage", "context", "plan", "review", "permissions", "mcp", "agents", "memory", "init", "config", "status", "help"],
  codex: ["model", "permissions", "compact", "new", "resume", "fork", "review", "diff", "status", "plan", "mcp", "skills", "init"],
};

export function commandsFor(kind: string, chat: readonly ChatCommand[] | null): ChatCommand[] {
  return chat ? chat.filter((c) => !c.tuiOnly) : (TERMINAL[kind] ?? []).map((name) => ({ name }));
}

/** What is typed of a command: the text up to the caret is `/` and a word, and nothing else. */
export function slashWord(text: string, caret: number): string | null {
  return /^\/([\w:.-]*)$/.exec(text.slice(0, caret))?.[1] ?? null;
}

/** The commands that go with what is typed: those that begin so, then those that have it somewhere. */
export function commandHits(all: readonly ChatCommand[], typed: string): ChatCommand[] {
  const q = typed.toLowerCase();
  const starts = all.filter((c) => c.name.toLowerCase().startsWith(q));
  return [...starts, ...all.filter((c) => !starts.includes(c) && c.name.toLowerCase().includes(q))].slice(0, 30);
}

// ---- the inbox ----

/** The sessions whose name, agent, state of work or place has every word of `q`. */
export function searchSessions(rows: readonly SessionRow[], projects: Record<string, string>, q: string): SessionRow[] {
  const plain = (s: string) => s.normalize("NFD").replace(/\p{M}/gu, "").replace(/đ/gi, "d").toLowerCase();
  const words = plain(q).split(/\s+/).filter(Boolean);
  return rows.filter((s) => {
    const all = plain([labelOf(s), s.title, s.kind, whereOf(s, projects), s.cwd].filter(Boolean).join(" "));
    return words.every((w) => all.includes(w));
  });
}
