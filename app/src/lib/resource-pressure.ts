// What the window does when the daemon says the computer is short of something (`resources.pressure`, daemon API 53).
// The daemon already gives the builds and tests of lower-ranked sessions less CPU and memory priority; the window says so
// in Activity, with who uses the resource most, and, when memory stays short and the person turned on the background tier's
// `park` switch, puts idle background agents to sleep (they resume when opened, as a slept project's do).
import { store, sessionLabel } from "./store";
import { visibleSessions } from "./session-visibility";
import { getResources, type ResourceUser } from "./resources";
import { priorities, type Effective, type Tier } from "./priorities";
import { t } from "./i18n";
import type { SessionInfo } from "./types";

export interface Pressure {
  cpu: boolean;
  ram: boolean;
  disk: boolean;
  space: boolean;
  gpu: boolean;
  /** Processes given less priority now. */
  demoted: number;
}

/** Memory short this long before idle agents are put to sleep. */
export const PARK_AFTER_MS = 30_000;
/** An agent idle at least this long may be put to sleep. */
export const PARK_IDLE_MS = 5 * 60_000;
/** One card per resource in this time, however often it comes and goes. */
const CARD_EVERY_MS = 10 * 60_000;

/** The resources that just became short: in `now`, not in `before`. */
export function newlyShort(before: Pressure | null, now: Pressure): ("cpu" | "ram" | "space")[] {
  return (["cpu", "ram", "space"] as const).filter((k) => now[k] && !before?.[k]);
}

/** The idle background agents that may sleep to free memory: alive, idle for a while, resumable, not on screen, and with no
 *  sub-session of their own still running (a lead waiting for its helpers' reports). */
export function parkable(
  sessions: SessionInfo[],
  effective: Record<string, Effective>,
  opts: { now: number; visible: (id: string) => boolean; resumable: (s: SessionInfo) => boolean },
): string[] {
  return sessions
    .filter((s) => s.alive && s.status === "idle" && !s.remote && effective[s.id]?.tier === "background" && !effective[s.id]?.boosted)
    .filter((s) => s.last_activity > 0 && opts.now - s.last_activity >= PARK_IDLE_MS)
    .filter((s) => opts.resumable(s) && !opts.visible(s.id) && !sessions.some((c) => c.alive && c.parent === s.id))
    .map((s) => s.id);
}

/** "name 1.2 GB" for the card's list of who uses the resource. */
export function userLine(u: ResourceUser, kind: "cpu" | "ram", label: (id: string) => string): string {
  const value = kind === "ram" ? (u.value >= 1024 ? `${(u.value / 1024).toFixed(1)} GB` : `${Math.round(u.value)} MB`) : t("{n} cores", { n: u.value.toFixed(1) });
  const who = "session" in u ? label(u.session) : u.count > 1 ? `${u.program} ×${u.count}` : u.program;
  return `${who} ${value}`;
}

const TITLE = { cpu: () => t("The processor is saturated"), ram: () => t("Memory is running out"), space: () => t("Disk space is running out") };

let last: Pressure | null = null;
/** Runs the park once memory has stayed short `PARK_AFTER_MS` (the daemon sends an event only when something changes). */
let parkTimer: ReturnType<typeof setTimeout> | null = null;
const carded: Record<string, number> = {};

/** The tier's `park` switch (off until the person turns it on). */
function parkOn(tier: Tier): boolean {
  return priorities()?.policy.switches?.[tier]?.park ?? false;
}

async function card(kind: "cpu" | "ram" | "space", p: Pressure) {
  const at = Date.now();
  if (at - (carded[kind] ?? 0) < CARD_EVERY_MS) return;
  carded[kind] = at;
  const lines: string[] = [];
  if (kind !== "space") {
    const snap = await getResources().catch(() => null);
    const users = snap?.users[kind] ?? [];
    const label = (id: string) => (store.sessions[id] ? sessionLabel(store.sessions[id]) : id);
    if (users.length) lines.push(t("Using it most: {list}", { list: users.slice(0, 3).map((u) => userLine(u, kind, label)).join(", ") }));
    if (p.demoted > 0) lines.push(t("{n} builds or tests of lower-ranked sessions get less priority until it eases.", { n: p.demoted }));
  } else {
    lines.push(t("Heavy disk writers wait their turn; free some space to let them run."));
  }
  store.addInbox({ kind: "resources", title: TITLE[kind](), body: lines.join(" ") });
}

async function park() {
  const effective = priorities()?.effective;
  if (!effective || !parkOn("background")) return;
  const ids = parkable(visibleSessions(Object.values(store.sessions)), effective, { now: Date.now(), visible: store.isSessionVisible, resumable: store.resumable });
  if (!ids.length) return;
  const n = await store.hibernateSessions(ids);
  if (n > 0) {
    const body = n === 1 ? t("1 idle background agent was put to sleep to free memory; it resumes when you open it.") : t("{n} idle background agents were put to sleep to free memory; they resume when you open them.", { n });
    store.addInbox({ kind: "resources", title: TITLE.ram(), body });
  }
}

export function onPressure(p: Pressure) {
  for (const kind of newlyShort(last, p)) void card(kind, p);
  if (!p.ram && parkTimer) {
    clearTimeout(parkTimer);
    parkTimer = null;
  } else if (p.ram && !last?.ram) {
    parkTimer = setTimeout(() => {
      parkTimer = null;
      if (last?.ram) void park();
    }, PARK_AFTER_MS);
  }
  last = p;
}

window.addEventListener("kelpie:pressure", (e) => onPressure((e as CustomEvent<Pressure>).detail));
