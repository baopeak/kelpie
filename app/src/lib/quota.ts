// Pure rules of the status bar's quota chips (components/usage-meter.tsx): which window is the tightest, how worried a
// chip looks, which agents are shown, and how many chips fit before the rest fold into a "+N" chip.
import type { UsageWindow } from "./types";

/** A chip turns amber at this share of a window… */
export const QUOTA_WARN = 80;
/** …and red at this one. */
export const QUOTA_CRITICAL = 95;

export type QuotaLevel = "ok" | "warn" | "critical";

export function quotaLevel(percent: number): QuotaLevel {
  return percent >= QUOTA_CRITICAL ? "critical" : percent >= QUOTA_WARN ? "warn" : "ok";
}

const RANK: Record<QuotaLevel, number> = { ok: 0, warn: 1, critical: 2 };

/** The worst of several levels (the "+N" chip takes the worst of what it hides). */
export const worstLevel = (levels: QuotaLevel[]): QuotaLevel => levels.reduce<QuotaLevel>((a, b) => (RANK[b] > RANK[a] ? b : a), "ok");

/** The window closest to its limit; between two as full, the one that resets later (it holds the agent back longer). */
export function tightest(windows: UsageWindow[]): UsageWindow | null {
  let best: UsageWindow | null = null;
  for (const w of windows) {
    if (!Number.isFinite(w.used_percent)) continue;
    if (!best || w.used_percent > best.used_percent || (w.used_percent === best.used_percent && (w.resets_at ?? 0) > (best.resets_at ?? 0))) best = w;
  }
  return best;
}

/** The window a chip shows: the tightest agent-wide one; a model's own windows only when the agent has no other (a
 *  per-model limit holds back that model, not the agent — the card lists them all). */
export function chipWindow(windows: UsageWindow[]): UsageWindow | null {
  const general = windows.filter((w) => !w.model);
  return tightest(general.length ? general : windows);
}

/** The chip says when its window resets only when that matters: from the warning level up. */
export const showsReset = (percent: number) => percent >= QUOTA_WARN;

/** An agent the status bar could show: whether it has data now (windows, or what Kelpie measured). */
export interface QuotaCandidate {
  kind: string;
  hasData: boolean;
}

/** The agents with a chip, in the candidates' order: the person's choice per agent, else the ones with data. */
export function shownAgents(candidates: QuotaCandidate[], choice: Record<string, boolean> | undefined): string[] {
  return candidates.filter((c) => choice?.[c.kind] ?? c.hasData).map((c) => c.kind);
}

/** How many chips fit in `room` px, each `chip` px wide, keeping `more` px for the "+N" chip when some do not fit; at least
 *  one is always shown. */
export function fitChips(count: number, room: number, chip: number, more: number): number {
  if (count <= 0) return 0;
  if (count * chip <= room) return count;
  return Math.max(1, Math.min(count - 1, Math.floor((room - more) / chip)));
}

/** Room for the chips at a status bar width: the bar's other items keep theirs (see the container queries in styles.css). */
export function chipRoom(barWidth: number): number {
  if (barWidth >= 1600) return 520;
  if (barWidth >= 1280) return 360;
  if (barWidth >= 960) return 220;
  return 110;
}

/** "45m", "2h 13m", "4d 5h" until `at`, compact, from `now`; "" once it has passed. Units are given translated. */
export function remainParts(at: number | null, now: number): { d: number; h: number; m: number } | null {
  if (!at) return null;
  const total = Math.ceil((at - now) / 60_000);
  if (total <= 0) return null;
  const d = Math.floor(total / 1440);
  const h = Math.floor((total % 1440) / 60);
  const m = total % 60;
  return { d, h, m };
}
