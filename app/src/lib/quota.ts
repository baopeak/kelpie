// Pure rules of the status bar's quota chips (components/usage-meter.tsx): which window is the tightest, how worried a
// chip looks, which windows get a row, where the even pace stands, which agents are shown, and how many chips fit before
// the rest fold into a "+N" chip.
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

const HOUR = 3600_000;
const DAY = 24 * HOUR;

/** A window's length from its label as the Rust side names it ("30m", "5h", "1d", "week", "2w", "month"); a month as
 *  30 days (`windowStart` places a month exactly). Null for a label that says no length. */
export function windowLength(label: string): number | null {
  if (label === "week") return 7 * DAY;
  if (label === "month") return 30 * DAY;
  const m = /^(\d+)([mhdw])$/.exec(label);
  if (!m) return null;
  const n = Number(m[1]);
  const unit = m[2] === "m" ? 60_000 : m[2] === "h" ? HOUR : m[2] === "d" ? DAY : 7 * DAY;
  return n > 0 ? n * unit : null;
}

/** When a window began: its reset less its length; a billing month the same day of the month before its reset. */
export function windowStart(w: Pick<UsageWindow, "label" | "resets_at">): number | null {
  if (!w.resets_at) return null;
  if (w.label === "month") {
    const d = new Date(w.resets_at);
    const day = d.getDate();
    d.setDate(1);
    d.setMonth(d.getMonth() - 1);
    // A reset on the 31st follows a month that may be shorter: its last day.
    d.setDate(Math.min(day, new Date(d.getFullYear(), d.getMonth() + 1, 0).getDate()));
    return d.getTime();
  }
  const len = windowLength(w.label);
  return len == null ? null : w.resets_at - len;
}

/** Where usage would stand now if it were spent evenly until the reset: the elapsed share of the window, 0–100. Null
 *  when the window's length or reset is unknown. */
export function evenPace(w: Pick<UsageWindow, "label" | "resets_at">, now: number): number | null {
  const start = windowStart(w);
  if (start == null || !w.resets_at || w.resets_at <= start) return null;
  return Math.min(100, Math.max(0, ((now - start) / (w.resets_at - start)) * 100));
}

/** Points above the even pace from which a window counts as spent faster than even. */
export const AHEAD_MARGIN = 10;

/** Spent faster than even pace, by at least `AHEAD_MARGIN` points. */
export function aheadOfPace(w: UsageWindow, now: number): boolean {
  const pace = evenPace(w, now);
  return pace != null && w.used_percent - pace >= AHEAD_MARGIN;
}

/** How long before its reset a window runs out if it goes on at its rate so far (used share over elapsed time); null
 *  when it lasts until the reset, is already used up, or its pace is unknown. */
export function runsOutEarly(w: UsageWindow, now: number): number | null {
  const start = windowStart(w);
  if (start == null || !w.resets_at || now <= start || w.used_percent <= 0 || w.used_percent >= 100) return null;
  const left = ((now - start) * (100 - w.used_percent)) / w.used_percent;
  const early = w.resets_at - now - left;
  return early > 0 ? early : null;
}

/** The model group a chip shows for an agent whose limits come per group of models: Antigravity is used mostly for Gemini,
 *  so its chip shows the Gemini group even while another group is tighter (the card lists them all). */
const CHIP_MODELS: Record<string, RegExp> = { agy: /gemini/i };

/** The windows a chip shows as rows: the shortest on top (normally 5 hours) and the weekly one below (else the longest),
 *  the tightest where several share a length. Agent-wide windows only; a model's own windows only when the agent has
 *  no other, and then the agent's main group of models when it has one (`CHIP_MODELS`). One row when there is one
 *  length, none without windows. */
export function chipRows(windows: UsageWindow[], kind?: string): UsageWindow[] {
  const valid = windows.filter((w) => Number.isFinite(w.used_percent));
  const general = valid.filter((w) => !w.model);
  const main = kind ? CHIP_MODELS[kind] : undefined;
  const preferred = main ? valid.filter((w) => w.model && main.test(w.model)) : [];
  const byLabel = new Map<string, UsageWindow>();
  for (const w of general.length ? general : preferred.length ? preferred : valid) {
    const prev = byLabel.get(w.label);
    byLabel.set(w.label, prev ? tightest([prev, w])! : w);
  }
  const len = (w: UsageWindow) => windowLength(w.label) ?? Infinity;
  const sorted = [...byLabel.values()].sort((a, b) => len(a) - len(b));
  if (sorted.length <= 1) return sorted;
  const rest = sorted.slice(1);
  return [sorted[0], rest.find((w) => w.label === "week") ?? rest[rest.length - 1]];
}

/** Compact time left for a chip row: "45m", "2h10", "4d21h"; "" once passed. `fmt` gives the forms, translated. */
export function countdown(at: number | null, now: number, fmt = { dh: "{d}d{h}h", hm: "{h}h{m}", m: "{m}m" }): string {
  const p = remainParts(at, now);
  if (!p) return "";
  const fill = (s: string, v: Record<string, string | number>) => s.replace(/\{(\w+)\}/g, (k, n: string) => (n in v ? String(v[n]) : k));
  if (p.d) return fill(fmt.dh, { d: p.d, h: p.h });
  if (p.h) return fill(fmt.hm, { h: p.h, m: String(p.m).padStart(2, "0") });
  return fill(fmt.m, { m: p.m });
}

/** An agent the status bar could show: whether it has data now (windows, or what Kelpie measured). */
export interface QuotaCandidate {
  kind: string;
  hasData: boolean;
}

/** The agents with a chip, in the candidates' order: the person's choice per agent, else the ones with data. */
export function shownAgents(candidates: QuotaCandidate[], choice: Record<string, boolean> | undefined): string[] {
  return candidates.filter((c) => choice?.[c.kind] ?? c.hasData).map((c) => c.kind);
}

/** How many chips fit in `room` px, given each chip's width in order, keeping `more` px for the "+N" chip when some do
 *  not fit; at least one is always shown. */
export function fitChips(widths: number[], room: number, more: number): number {
  if (!widths.length) return 0;
  if (widths.reduce((a, b) => a + b, 0) <= room) return widths.length;
  let used = more;
  let n = 0;
  while (n < widths.length - 1 && used + widths[n] <= room) used += widths[n++];
  return Math.max(1, n);
}

/** Room for the chips: the width they take now plus what the bar leaves free (negative when it is too full), so that they use every space the bar
 *  has and no more. Nothing measured yet: room for all. */
export function chipRoom(free: number | null, chipsNow: number): number {
  return free == null ? Infinity : Math.max(0, free + chipsNow);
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
