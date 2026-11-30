// What the orchestrator view and the status bar's meter show live: the daemon's resource samples (`resources.changed`,
// every few seconds) and the commands the command gate holds now (`gate.holds`), with the person's actions on them.
import { createSignal } from "solid-js";
import { daemon } from "./ipc";
import { getResources, type ResourcesSnapshot } from "./resources";

/** A command the gate holds now. */
export interface Held {
  /** This acquire's own number (daemon API with unique holds; absent from older daemons). */
  id?: number;
  session: string;
  call: string;
  /** What it is (`cargo build`), not its whole command line. */
  command: string;
  why: string;
  since: number;
}

const [live, setLive] = createSignal<ResourcesSnapshot | null>(null);
const [holds, setHolds] = createSignal<Held[]>([]);
export { live, holds };

/** Forgets what a daemon that went away said (its holds ended with it). */
export function resetLive() {
  setLive(null);
  setHolds([]);
}

/** Reads both now (a view that opens, a window that connects); an older daemon answers nothing. */
export async function loadLive() {
  const [snap, held] = await Promise.all([getResources().catch(() => null), daemon<{ holds: Held[] }>("gate.holds").catch(() => null)]);
  if (snap) setLive(snap);
  if (held) setHolds(held.holds);
}

/** Lets a held command run now, as if its wait were over. */
export const runNow = (h: Held) => daemon("gate.run_now", { session: h.session, call: h.call });
/** Delivers what waits for a session idle past its prompt cache. */
export const deliverNow = (session: string) => daemon("sub.deliver_now", { to: session });

/** Memory the system keeps for itself, as the admission queue counts it: 12 %, at least 1 GiB. */
export const floorMb = (totalMb: number) => Math.max(totalMb * 0.12, 1024);

/** "3.2 GB" */
export const gb = (mb: number) => `${(mb / 1024).toFixed(1)} GB`;

window.addEventListener("kelpie:resources", (e) => setLive((e as CustomEvent<ResourcesSnapshot>).detail));
window.addEventListener("kelpie:holds", (e) => setHolds((e as CustomEvent<{ holds: Held[] }>).detail.holds ?? []));
