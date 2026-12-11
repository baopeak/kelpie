// Shared per-account quota snapshot cache (localStorage `kelpie-usage`) used by the status-bar
// meters, Accounts modal, Settings → Accounts, and the rate-limit recovery banner.
import { createSignal } from "solid-js";
import { chipWindow } from "./quota";
import type { UsageWindow } from "./types";

export const QUOTA_CACHE_KEY = "kelpie-usage";
export const QUOTA_CACHE_MAX_AGE = 12 * 3600_000;

export interface CachedQuota {
  windows: UsageWindow[];
  at: number;
  plan?: string | null;
}

export type QuotaCacheMap = Partial<Record<string, CachedQuota>>;

export function quotaCacheKey(agent: string, accountId?: string | null): string {
  return !accountId || accountId === "default" ? agent : `${agent}:${accountId}`;
}

function loadRaw(): QuotaCacheMap {
  try {
    return JSON.parse(localStorage.getItem(QUOTA_CACHE_KEY) ?? "{}");
  } catch {
    return {};
  }
}

function saveRaw(map: QuotaCacheMap) {
  try {
    localStorage.setItem(QUOTA_CACHE_KEY, JSON.stringify(map));
  } catch {
    /* storage unavailable */
  }
}

const cache: QuotaCacheMap = loadRaw();
const [version, setVersion] = createSignal(0);

/** Subscribe to reactive updates whenever any account's cached quota changes. */
export const quotaCacheVersion = version;

export function getCachedQuota(agent: string, accountId?: string | null): CachedQuota | null {
  version();
  return cache[quotaCacheKey(agent, accountId)] ?? null;
}

export function setCachedQuota(agent: string, accountId: string | null | undefined, entry: CachedQuota) {
  cache[quotaCacheKey(agent, accountId)] = entry;
  saveRaw(cache);
  setVersion((n) => n + 1);
}

/** Remaining percentage (0–100) of an account's tightest window, accounting for resets already past.
 *  Returns null if there is no fresh cached snapshot. */
export function cachedRemaining(entry: CachedQuota | null | undefined, now = Date.now()): { remaining: number; resetsAt: number | null; at: number } | null {
  if (!entry?.windows?.length) return null;
  if (now - entry.at >= QUOTA_CACHE_MAX_AGE) return null;
  const w = chipWindow(entry.windows);
  if (!w || !Number.isFinite(w.used_percent)) return null;
  const resetPassed = w.resets_at != null && w.resets_at <= now;
  const remaining = resetPassed ? 100 : Math.max(0, Math.min(100, Math.round(100 - w.used_percent)));
  return { remaining, resetsAt: resetPassed ? null : w.resets_at, at: entry.at };
}

export interface RankedAccount<T> {
  item: T;
  remaining: number | null;
  resetsAt: number | null;
  at: number | null;
}

/** Sorts candidate accounts by highest remaining cached quota first (known quota before unknown;
 *  ties preserve the caller's original order). Pure so it can be unit tested cleanly. */
export function rankAccountsByQuota<T>(
  candidates: { item: T; cached: CachedQuota | null | undefined }[],
  now = Date.now(),
): RankedAccount<T>[] {
  return candidates
    .map((c, index) => {
      const info = cachedRemaining(c.cached, now);
      return {
        item: c.item,
        remaining: info?.remaining ?? null,
        resetsAt: info?.resetsAt ?? null,
        at: info?.at ?? null,
        index,
      };
    })
    .sort((a, b) => {
      if (a.remaining !== null && b.remaining !== null) {
        if (b.remaining !== a.remaining) return b.remaining - a.remaining;
        return a.index - b.index;
      }
      if (a.remaining !== null) return -1;
      if (b.remaining !== null) return 1;
      return a.index - b.index;
    })
    .map(({ item, remaining, resetsAt, at }) => ({ item, remaining, resetsAt, at }));
}
