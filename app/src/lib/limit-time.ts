// When a usage limit lifts. Pure, so it is tested without the app (limits.ts holds the state).
import type { ProviderUsage, UsageWindow } from "./types";

function groupMatchesModel(group: string, model: string): boolean {
  const g = group.toLowerCase();
  const m = model.toLowerCase().trim();
  if (!m) return false;
  if (g.includes(m) || m.includes(g)) return true;
  const isGemini = /gemini|neon|carbon|helium|hydrogen/.test(m);
  if (isGemini && g.includes("gemini")) return true;
  const isClaudeOrGpt = /claude|gpt|sonnet|opus|haiku|\bo[134]\b/.test(m);
  if (isClaudeOrGpt && (g.includes("claude") || g.includes("gpt"))) return true;
  return false;
}

function latestValidReset(windows: UsageWindow[], now: number): number | null {
  if (!windows.length || windows.some((w) => !w.resets_at || w.resets_at <= now)) return null;
  return Math.max(...windows.map((w) => w.resets_at!));
}

/** When the limit lifts: the latest reset of the windows that are full and still ahead. Both a
 *  full 5 h window and a full weekly one in the same bucket have to reset before the agent can
 *  work. For multi-bucket providers (such as Antigravity's separate Gemini vs Claude/GPT groups),
 *  matches the session's active `model` group when known, else picks the earliest full group to
 *  lift. `null`: no window is full, or a required full window does not say when. */
export function resetTime(usage: ProviderUsage | null | undefined, now = Date.now(), model?: string | null): number | null {
  if (!usage) return null;
  const full = usage.windows.filter((w) => w.used_percent >= 100);
  if (!full.length) return null;

  const planFull = full.filter((w) => !w.model);
  let planLift = 0;
  if (planFull.length) {
    const lift = latestValidReset(planFull, now);
    if (lift == null) return null;
    planLift = lift;
  }

  const modelFull = full.filter((w) => !!w.model);
  if (!modelFull.length) return planLift || null;

  const byGroup = new Map<string, UsageWindow[]>();
  for (const w of modelFull) {
    const key = w.model!;
    const list = byGroup.get(key);
    if (list) list.push(w);
    else byGroup.set(key, [w]);
  }

  const groups = [...byGroup.entries()].map(([name, wins]) => ({ name, lift: latestValidReset(wins, now) }));
  const matched = model ? groups.filter((g) => groupMatchesModel(g.name, model)) : [];
  if (matched.length) {
    if (matched.some((g) => g.lift == null)) return null;
    const modelLift = Math.max(...matched.map((g) => g.lift!));
    return Math.max(planLift, modelLift);
  }

  if (groups.some((g) => g.lift == null)) return null;
  const modelLift = Math.min(...groups.map((g) => g.lift!));
  return Math.max(planLift, modelLift);
}

/** The next time the clock shows `hh:mm`, strictly after `now` (today, else tomorrow). */
export function nextClockTime(hh: number, mm: number, now = Date.now()): number {
  const d = new Date(now);
  d.setHours(hh, mm, 0, 0);
  if (d.getTime() <= now) d.setDate(d.getDate() + 1);
  return d.getTime();
}
