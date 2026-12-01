// The person's ranking of work (daemon API 52, `policy.resources.*`): each project's tier and its place in it, a session's
// own tier, boosts and reservations. The daemon keeps the policy and works out each session's effective priority; the
// window keeps a copy, read when it connects and replaced on every `policy.resources.changed`.
import { createSignal } from "solid-js";
import { daemon } from "./ipc";
import { t } from "./i18n";

/** Daemon API level with `policy.resources.get|set`, `session.priority.set` and the `policy.resources.changed` event. */
export const PRIORITY_API = 52;

export type Tier = "critical" | "normal" | "background";
export const TIERS: readonly Tier[] = ["critical", "normal", "background"];
/** How long a boost lasts: `turn` is until the session's current turn ends. */
export type BoostLength = "30m" | "1h" | "2h" | "turn";

export interface Reserve {
  cores: number;
  ram_mb: number;
  vram_mb: number;
}

/** What a project may spend (daemon API 54): an estimate at API prices per local day and per 5-hour window, or tokens. */
export interface Budget {
  day_usd?: number;
  day_tokens?: number;
  window_usd?: number;
  window_tokens?: number;
}

/** A lead that plans and reviews and a cheaper sidekick that implements: a sub-session opened for a role gets its seat. */
export interface Pair {
  lead: { agent: string; model?: string };
  sidekick: { agent: string; model?: string };
}

/** One seat of a roster (daemon API 56): the agent and, when set, its model and effort. `strong` marks a seat that can be
 *  trusted with exploration and pushback. */
export interface Seat {
  agent: string;
  model?: string;
  effort?: string;
  strong?: boolean;
}

export type RosterRole = "plan" | "implement" | "review" | "research";
export const ROSTER_ROLES: readonly RosterRole[] = ["plan", "implement", "review", "research"];

/** The agents a role tries, in order: the first seat that can takes the task. */
export type Roster = Partial<Record<RosterRole, Seat[]>>;

/** What `policy.roster`/`sub.roster` answer: the effective seats per role, where each list comes from, and the pick now. */
export interface SeatCost {
  role?: string | null;
  agent: string;
  model?: string | null;
  finished: number;
  judged: number;
  done_share?: number | null;
  median_tokens_per_done?: number | null;
  median_usd_per_done?: number | null;
  median_minutes?: number | null;
  median_review_rounds?: number | null;
}

export interface RosterInfo {
  roster: Record<RosterRole, Seat[]>;
  sources: Record<RosterRole, "project" | "pair" | "default" | "builtin">;
  roster_only: boolean;
  picks: Record<RosterRole, { seat: Seat | null; skipped: { seat: Seat; reason: string }[] }>;
  /** What each seat cost in this project, per role, and a hint when another seat does it cheaper (daemon API 59). */
  costs?: Partial<Record<RosterRole, SeatCost[]>>;
  hints?: Partial<Record<RosterRole, string[]>>;
}

export interface ProjectPolicy {
  tier: Tier;
  rank: number;
  reserve?: Reserve | null;
  budget?: Budget | null;
  pair?: Pair | null;
  roster?: Roster | null;
  roster_only?: boolean;
}

export interface SessionPolicy {
  tier?: Tier | null;
  /** `{until: ms}` or `"turn"`. */
  boost?: { until: number } | "turn" | null;
  boosted_at?: number;
  reserve?: Reserve | null;
}

export interface Effective {
  tier: Tier;
  weight: number;
  boosted: boolean;
  /** When the boost ends; null for "until the turn ends". */
  boost_until: number | null;
  source: "boost" | "session" | "project" | "parent" | "default";
  reserve: Reserve | null;
}

export interface Priorities {
  /** Counts the daemon's changes: an answer older than the copy held is dropped. */
  seq?: number;
  policy: {
    projects: Record<string, ProjectPolicy>;
    sessions: Record<string, SessionPolicy>;
    max_agents: number;
    max_agents_per_project: number | null;
    /** Per tier, what Kelpie may do to its work when resources run short. */
    switches?: Record<Tier, { rewrite: boolean; demote: boolean; park: boolean }>;
    /** Per tier and agent, the model new sub-sessions and run tasks start with when they name none. */
    models?: Partial<Record<Tier, Record<string, string>>>;
    /** The roster a project without one of its own uses (daemon API 56). */
    default_roster?: Roster | null;
  };
  effective: Record<string, Effective>;
  boosted: string[];
  reserved: Reserve;
  reservable: Reserve;
  max_boosts: number;
}

const [priorities, setPriorities] = createSignal<Priorities | null>(null);
export { priorities };

/** The window's copy, from `policy.resources.get` or a `policy.resources.changed` event (null: an older daemon). An answer
 *  and an event can cross: the one the daemon wrote later wins. */
export function applyPriorities(p: Priorities | null) {
  const held = priorities();
  if (p && held && (p.seq ?? 0) < (held.seq ?? 0)) return;
  setPriorities(p);
}

export const loadPriorities = () => daemon<Priorities>("policy.resources.get");
export const setSessionPriority = (id: string, change: { tier?: Tier | "project"; boost?: BoostLength | "off"; replace?: string; reserve?: Reserve | null }) =>
  daemon<Priorities>("session.priority.set", { id, ...change });
export const setProjectPolicy = (id: string, change: { tier?: Tier; rank?: number; reserve?: Reserve | null; budget?: Budget | null; pair?: Pair | null; roster?: Roster | null; roster_only?: boolean }) =>
  daemon<Priorities>("policy.resources.set", { projects: { [id]: change } });
/** The machine-wide roster, for a project that sets none (null clears it). */
export const setDefaultRoster = (roster: Roster | null) => daemon<Priorities>("policy.resources.set", { default_roster: roster });
/** The effective roster of a project: seats per role, their sources, the pick now and why seats were skipped. */
export const loadRoster = (project: string) => daemon<RosterInfo>("policy.roster", { project });
/** The model a tier's new sub-sessions of `agent` start with (null: the agent's own). */
export const setTierModel = (tier: Tier, agent: string, model: string | null) => daemon<Priorities>("policy.resources.set", { models: { [tier]: { [agent]: model } } });
export type TierSwitch = "rewrite" | "demote" | "park";
/** Turns one of a tier's switches on or off (the daemon merges it into the others). */
export const setTierSwitch = (tier: Tier, name: TierSwitch, on: boolean) => daemon<Priorities>("policy.resources.set", { switches: { [tier]: { [name]: on } } });
/** Puts the projects of `tier` in this order, the top first (dragging in the Priorities page). */
export const orderTier = (tier: Tier, ids: string[]) => daemon<Priorities>("policy.resources.set", { order: { tier, ids } });

/** A session's weight in the ranking (0 for one the daemon does not rank yet). */
export function weightOf(p: Priorities | null, sessionId: string): number {
  return p?.effective[sessionId]?.weight ?? 0;
}

/** A project's tier (normal when it has none of its own). */
export function projectTier(p: Priorities | null, projectId: string): Tier {
  return p?.policy.projects[projectId]?.tier ?? "normal";
}

/** "1 h 5 min", "12 min", "<1 min": what is left of a boost ending at `until`. */
export function boostLeft(until: number, now: number): string {
  const min = Math.max(0, Math.floor((until - now) / 60_000));
  if (until - now < 60_000) return t("<1 min");
  const h = Math.floor(min / 60);
  return h ? (min % 60 ? t("{h} h {m} min", { h, m: min % 60 }) : t("{n} h", { n: h })) : t("{n} min", { n: min });
}

/** Projects grouped by tier, each tier in its rank order (projects without a policy are normal, after the ranked ones, in
 *  the sidebar's order). */
export function projectsByTier<P extends { id: string }>(p: Priorities | null, projects: P[]): Record<Tier, P[]> {
  const out: Record<Tier, P[]> = { critical: [], normal: [], background: [] };
  const order = new Map(projects.map((project, i) => [project.id, i]));
  const place = (id: string) => p?.policy.projects[id]?.rank ?? Number.MAX_SAFE_INTEGER;
  for (const project of projects) out[projectTier(p, project.id)].push(project);
  for (const tier of TIERS) out[tier].sort((a, b) => place(a.id) - place(b.id) || order.get(a.id)! - order.get(b.id)!);
  return out;
}

/** The order a drop in a tier's list makes: `moved` takes the place of the project it was dropped on (`onto`), so one dragged
 *  down lands after it and one dragged up before it; dropped on the tier itself (null), or from another tier, it goes last
 *  or before `onto`. */
export function reorder(ids: string[], moved: string, onto: string | null): string[] {
  const from = ids.indexOf(moved);
  const rest = ids.filter((id) => id !== moved);
  if (onto === null) return [...rest, moved];
  const at = rest.indexOf(onto);
  if (at < 0) return [...rest, moved];
  rest.splice(from >= 0 && from <= at ? at + 1 : at, 0, moved);
  return rest;
}
