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
  /** Accounts with the same one are sign-ins to one subscription (see `ProviderUsage`). */
  subscription?: string;
  /** Set when the last quota check confirmed this account is signed out or its token expired. */
  expired?: boolean;
  error?: string | null;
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

/** Keeps an account's reading. Two readers fill this (the meter and the account refresh), so the later answer may carry
 *  the older numbers: the newer reading stays. Sign-ins to one subscription share their limits, and so their reading. */
export function setCachedQuota(agent: string, accountId: string | null | undefined, entry: CachedQuota) {
  const key = quotaCacheKey(agent, accountId);
  const usable = (c: CachedQuota | undefined): c is CachedQuota => !!c && !c.expired && !!c.windows?.length && c.at <= Date.now();
  const siblings = entry.subscription
    ? Object.keys(cache).filter((k) => k !== key && (k === agent || k.startsWith(`${agent}:`)) && !cache[k]?.expired && cache[k]?.subscription === entry.subscription)
    : [];
  let newest = entry;
  for (const k of [key, ...siblings]) {
    const c = cache[k];
    if (usable(c) && c.subscription === entry.subscription && c.at > newest.at) newest = c;
  }
  for (const k of [key, ...siblings]) cache[k] = { ...newest, plan: (k === key ? entry.plan : cache[k]?.plan) ?? newest.plan, expired: false, error: null };
  saveRaw(cache);
  setVersion((n) => n + 1);
}

/** Marks an account's cached quota as signed-out / expired so `Auto-pick best` and `LimitBanner`
 *  never route work to a dead sign-in based on stale hours-old numbers. */
export function markQuotaExpired(agent: string, accountId: string | null | undefined, error: string) {
  const key = quotaCacheKey(agent, accountId);
  const prev = cache[key];
  cache[key] = { windows: [], at: Date.now(), plan: prev?.plan ?? null, expired: true, error };
  saveRaw(cache);
  setVersion((n) => n + 1);
}

export function clearCachedQuota(agent: string, accountId?: string | null) {
  const key = quotaCacheKey(agent, accountId);
  if (!(key in cache)) return;
  delete cache[key];
  saveRaw(cache);
  setVersion((n) => n + 1);
}

/** Remaining percentage (0–100) of an account's tightest window, accounting for resets already past.
 *  Returns null if there is no fresh cached snapshot or the account is marked expired. */
export function cachedRemaining(entry: CachedQuota | null | undefined, now = Date.now()): { remaining: number; resetsAt: number | null; at: number } | null {
  if (!entry || entry.expired || !entry.windows?.length) return null;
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
  expired?: boolean;
}

/** Sorts candidate accounts by highest remaining cached quota first (known active quota before
 *  unknown, and expired/signed-out accounts always last; ties preserve the caller's original order). */
export function rankAccountsByQuota<T>(
  candidates: { item: T; cached: CachedQuota | null | undefined }[],
  now = Date.now(),
): RankedAccount<T>[] {
  return candidates
    .map((c, index) => {
      const expired = !!c.cached?.expired;
      const info = expired ? null : cachedRemaining(c.cached, now);
      return {
        item: c.item,
        remaining: info?.remaining ?? null,
        resetsAt: info?.resetsAt ?? null,
        at: info?.at ?? null,
        expired,
        index,
      };
    })
    .sort((a, b) => {
      if (a.expired !== b.expired) return a.expired ? 1 : -1;
      if (a.remaining !== null && b.remaining !== null) {
        if (b.remaining !== a.remaining) return b.remaining - a.remaining;
        return a.index - b.index;
      }
      if (a.remaining !== null) return -1;
      if (b.remaining !== null) return 1;
      return a.index - b.index;
    })
    .map(({ item, remaining, resetsAt, at, expired }) => ({ item, remaining, resetsAt, at, ...(expired ? { expired: true } : {}) }));
}
