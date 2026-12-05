// The daemon's token ledger (daemon API 54, `usage.get`): what each project spent today and in its 5-hour window, read from
// the agents' transcripts whether the window is open or not, and how it stands against the budget the person set. The window
// keeps a copy, read when a view wants it and again on `usage.changed` (a turn ended); it says so in Activity once a
// project reaches 80 % of a budget, and again when it is spent.
import { createSignal } from "solid-js";
import { daemon } from "./ipc";
import { store } from "./store";
import { errorText, t } from "./i18n";
import type { Budget } from "./priorities";
export type { Budget };

/** Daemon API level with `usage.get`, budgets, pairs and tier models. */
export const USAGE_API = 54;

export interface UsageWindow {
  start: number | null;
  end: number | null;
  tokens: number;
  usd: number;
  tokens_per_hour: number;
  usd_per_hour: number;
}

export interface Standing {
  level: "ok" | "warn" | "pace" | "over";
  share: number;
  what: string | null;
  spent_at: number | null;
  until: number | null;
}

export interface ProjectUsage {
  today: { tokens: number; usd: number; unpriced: number };
  window: UsageWindow;
  budget: Budget | null;
  standing: Standing | null;
}

/** What an agent spent over a span, as Kelpie measured it from transcripts. */
export interface AgentSpend {
  tokens: number;
  usd: number;
  unpriced: number;
}

export interface UsageSnapshot {
  projects: Record<string, ProjectUsage>;
  /** Per agent kind, whichever project: today and the last seven days. Absent from daemons before this field. */
  agents?: Record<string, { today: AgentSpend; week: AgentSpend }>;
  sessions: Record<string, { tokens: number; usd: number; cache_ttl_ms: number; cold: boolean; held_mail?: number }>;
  day_start: number;
}

const [usage, setUsage] = createSignal<UsageSnapshot | null>(null);
export { usage };

export const getUsage = () => daemon<UsageSnapshot>("usage.get");

/** Reads the ledger again; an older daemon answers nothing and the views show nothing of it. */
export async function refreshUsage() {
  const next = await getUsage().catch(() => null);
  if (next) {
    noteStandings(usage(), next);
    setUsage(next);
  }
}

/** Budget levels already said in Activity, per project: a level is said once until the project falls back below it. */
const said = new Map<string, Standing["level"]>();
const RANK: Record<Standing["level"], number> = { ok: 0, warn: 1, pace: 2, over: 3 };

/** The Activity line for a project that reached a budget level. */
export function standingText(level: Standing["level"], s: Standing, clock: (ms: number) => string): string | null {
  if (level === "over") return t("Budget spent: {what}. Its background work waits until {at}, and it opens no sub-session.", { what: errorText(s.what ?? ""), at: s.until ? clock(s.until) : "" });
  if (level === "pace") return t("At this rate {what} is spent at {at}: its background work waits.", { what: errorText(s.what ?? ""), at: s.spent_at ? clock(s.spent_at) : "" });
  if (level === "warn") return t("{share} of {what} is used.", { share: `${Math.round(s.share * 100)}%`, what: errorText(s.what ?? "") });
  return null;
}

const clock = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

function noteStandings(_before: UsageSnapshot | null, next: UsageSnapshot) {
  for (const [id, p] of Object.entries(next.projects)) {
    const level = p.standing?.level ?? "ok";
    const prev = said.get(id) ?? "ok";
    if (RANK[level] <= RANK[prev]) {
      if (RANK[level] < RANK[prev]) said.set(id, level);
      continue;
    }
    said.set(id, level);
    const body = p.standing && standingText(level, p.standing, clock);
    if (!body) continue;
    const name = store.state.projects.find((x) => x.id === id)?.name ?? id;
    store.addInbox({ kind: "cost", title: t("Usage budget · {name}", { name }), body, projectId: id });
  }
}

/** "$1.20" or "1.2M tokens" for a figure the person reads. */
export const usd = (n: number) => `$${n.toFixed(n >= 10 ? 1 : 2)}`;

window.addEventListener("kelpie:usage-changed", () => void refreshUsage());
