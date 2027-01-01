import { describe, expect, it } from "vitest";
import {
  QUOTA_CACHE_MAX_AGE,
  cachedRemaining,
  clearCachedQuota,
  getCachedQuota,
  markQuotaExpired,
  quotaCacheKey,
  rankAccountsByQuota,
  setCachedQuota,
  type CachedQuota,
} from "./quota-cache";

const NOW = 1_700_000_000_000;

const snap = (used_percent: number, resets_at: number | null = NOW + 3600_000, at = NOW - 60_000): CachedQuota => ({
  at,
  windows: [{ label: "5h", used_percent, resets_at }],
});

describe("quotaCacheKey", () => {
  it("keeps default under the bare provider key and scopes non-default accounts by id", () => {
    expect(quotaCacheKey("claude", null)).toBe("claude");
    expect(quotaCacheKey("claude", "default")).toBe("claude");
    expect(quotaCacheKey("claude", "work-1")).toBe("claude:work-1");
  });
});

describe("cachedRemaining", () => {
  it("computes remaining percentage from the tightest window", () => {
    const res = cachedRemaining(
      {
        at: NOW - 30_000,
        windows: [
          { label: "5h", used_percent: 25, resets_at: NOW + 100_000 },
          { label: "week", used_percent: 62, resets_at: NOW + 500_000 },
        ],
      },
      NOW,
    );
    expect(res?.remaining).toBe(38);
  });

  it("treats a window whose reset time already passed as 100% remaining", () => {
    const res = cachedRemaining(snap(100, NOW - 10_000, NOW - 60_000), NOW);
    expect(res?.remaining).toBe(100);
    expect(res?.resetsAt).toBeNull();
  });

  it("ignores snapshots older than QUOTA_CACHE_MAX_AGE", () => {
    expect(cachedRemaining(snap(10, NOW + 60_000, NOW - QUOTA_CACHE_MAX_AGE - 1), NOW)).toBeNull();
  });
});

describe("setCachedQuota", () => {
  it("keeps the newer reading when an older one arrives later", () => {
    clearCachedQuota("claude", "two-readers");
    setCachedQuota("claude", "two-readers", snap(96, NOW + 3600_000, NOW));
    setCachedQuota("claude", "two-readers", snap(90, NOW + 3600_000, NOW - 240_000));
    expect(getCachedQuota("claude", "two-readers")?.windows[0].used_percent).toBe(96);
    setCachedQuota("claude", "two-readers", snap(97, NOW + 3600_000, NOW + 1000));
    expect(getCachedQuota("claude", "two-readers")?.windows[0].used_percent).toBe(97);
    clearCachedQuota("claude", "two-readers");
  });

  it("gives every sign-in to one subscription the newest reading, and no other account", () => {
    const of = (used: number, at: number, subscription?: string) => ({ ...snap(used, NOW + 3600_000, at), subscription });
    const used = (id: string | null) => getCachedQuota("claude", id)?.windows[0].used_percent;
    setCachedQuota("claude", null, of(95, NOW, "s1"));
    setCachedQuota("claude", "other", of(20, NOW, "s2"));
    setCachedQuota("claude", "same", of(96, NOW + 1000, "s1"));
    expect([used(null), used("same"), used("other")]).toEqual([96, 96, 20]);
    setCachedQuota("claude", null, of(94, NOW - 1000, "s1"));
    expect([used(null), used("same")]).toEqual([96, 96]);
    // Signed in to another subscription since: its own reading counts, though the last one was newer.
    setCachedQuota("claude", "same", of(5, NOW, "s3"));
    expect([used(null), used("same")]).toEqual([96, 5]);
    // A dead sign-in stays dead.
    markQuotaExpired("claude", "other", "sign-in expired");
    setCachedQuota("claude", null, of(30, NOW + 2000, "s2"));
    expect(getCachedQuota("claude", "other")?.expired).toBe(true);
    for (const id of [null, "same", "other"]) clearCachedQuota("claude", id);
  });
});

describe("rankAccountsByQuota", () => {
  it("orders highest remaining quota first, known before unknown, preserving ties", () => {
    const ranked = rankAccountsByQuota(
      [
        { item: "unknown-1", cached: null },
        { item: "low", cached: snap(90) },
        { item: "high", cached: snap(15) },
        { item: "tied-a", cached: snap(50) },
        { item: "tied-b", cached: snap(50) },
        { item: "reset-now", cached: snap(100, NOW - 1000) },
        { item: "unknown-2", cached: null },
      ],
      NOW,
    );
    expect(ranked.map((r) => [r.item, r.remaining])).toEqual([
      ["reset-now", 100],
      ["high", 85],
      ["tied-a", 50],
      ["tied-b", 50],
      ["low", 10],
      ["unknown-1", null],
      ["unknown-2", null],
    ]);
  });

  it("places expired / signed-out accounts last behind both known and unknown accounts", () => {
    clearCachedQuota("claude", "dead");
    setCachedQuota("claude", "dead", snap(5));
    markQuotaExpired("claude", "dead", "sign-in expired");
    const expiredSnap = getCachedQuota("claude", "dead");
    expect(expiredSnap?.expired).toBe(true);
    expect(cachedRemaining(expiredSnap, NOW)).toBeNull();

    const ranked = rankAccountsByQuota(
      [
        { item: "dead", cached: expiredSnap },
        { item: "unknown", cached: null },
        { item: "active-low", cached: snap(95) },
      ],
      NOW,
    );
    expect(ranked.map((r) => [r.item, r.remaining, !!r.expired])).toEqual([
      ["active-low", 5, false],
      ["unknown", null, false],
      ["dead", null, true],
    ]);
    clearCachedQuota("claude", "dead");
  });
});
