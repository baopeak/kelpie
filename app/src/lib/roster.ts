// Pure helpers of the roster editors (the Priorities page's per-project one and Settings' machine-wide one):
// moving seats, normalizing what is saved, and validation. Tested in roster.test.ts.
import type { Roster, RosterRole, Seat, SeatCost } from "./priorities";
import { ROSTER_ROLES } from "./priorities";

/** A seat with the empty bits dropped (empty model/effort, strong false), as the file keeps it. */
export function cleanSeat(seat: Seat): Seat {
  const out: Seat = { agent: seat.agent };
  if (seat.model?.trim()) out.model = seat.model.trim();
  if (seat.effort?.trim()) out.effort = seat.effort.trim();
  if (seat.strong) out.strong = true;
  return out;
}

/** A roster with every seat cleaned and the empty roles dropped; null when nothing is left (clears it). */
export function normalizeRoster(roster: Roster): Roster | null {
  const out: Roster = {};
  for (const role of ROSTER_ROLES) {
    const seats = (roster[role] ?? []).map(cleanSeat).filter((s) => s.agent);
    if (seats.length) out[role] = seats;
  }
  return ROSTER_ROLES.some((r) => (out[r]?.length ?? 0) > 0) ? out : null;
}

/** The list with the seat at `index` moved one up (up < 0) or down; unchanged at the edges. */
export function moveSeat(seats: Seat[], index: number, up: number): Seat[] {
  const to = index + up;
  if (to < 0 || to >= seats.length || index < 0 || index >= seats.length) return seats;
  const out = seats.slice();
  [out[index], out[to]] = [out[to], out[index]];
  return out;
}

/** Whether the agent has an effort setting at all, and its values (the daemon's `effort_args`). */
export const EFFORTS: Record<string, string[]> = {
  codex: ["minimal", "low", "medium", "high", "xhigh"],
  agy: ["low", "medium", "high", "xhigh", "max"],
};

/** What the editor refuses before the daemon does; null when fine. */
export function rosterError(roster: Roster): string | null {
  for (const role of ROSTER_ROLES) {
    const seats = roster[role] ?? [];
    if (seats.length > 8) return `at most 8 seats for ${role}`;
    for (const seat of seats) {
      if (!seat.agent) return `every seat of ${role} needs an agent`;
      if (seat.effort && !EFFORTS[seat.agent]) return `${seat.agent} has no effort setting`;
      if (seat.effort && !EFFORTS[seat.agent].includes(seat.effort)) return `${seat.agent}'s effort is one of ${EFFORTS[seat.agent].join(", ")}`;
    }
  }
  return null;
}

/** An empty roster for the editor: one seat per role of the first installed agent. */
export function emptyRoster(agent: string): Roster {
  const seat: Seat = { agent };
  return { plan: [{ ...seat }], implement: [{ ...seat }], review: [{ ...seat }], research: [{ ...seat }] };
}

export type { RosterRole };

/** One line of what a seat cost per finished task: money when the agent is priced, tokens otherwise. */
export function costText(c: SeatCost): string {
  const per = c.median_usd_per_done != null ? `$${c.median_usd_per_done.toFixed(2)}` : c.median_tokens_per_done != null ? `${Math.round(c.median_tokens_per_done / 100) / 10}k tokens` : "?";
  const share = c.done_share != null ? Math.round(c.done_share * 100) : 0;
  const label = c.model ? `${c.agent} ${c.model}` : c.agent;
  return `${label}: ${per} per done over ${c.finished} (done ${share}%)`;
}
