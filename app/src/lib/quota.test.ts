import { describe, expect, it } from "vitest";
import { QUOTA_CRITICAL, QUOTA_WARN, chipRoom, chipWindow, fitChips, quotaLevel, remainParts, showsReset, shownAgents, tightest, worstLevel } from "./quota";

const w = (label: string, used_percent: number, resets_at: number | null = null, model: string | null = null) => ({ label, used_percent, resets_at, model });

describe("quota levels", () => {
  it("warns from 80 % and is critical from 95 %", () => {
    expect([QUOTA_WARN, QUOTA_CRITICAL]).toEqual([80, 95]);
    expect([0, 79.9, 80, 94.9, 95, 100].map(quotaLevel)).toEqual(["ok", "ok", "warn", "warn", "critical", "critical"]);
  });

  it("takes the worst of several", () => {
    expect(worstLevel([])).toBe("ok");
    expect(worstLevel(["ok", "warn", "ok"])).toBe("warn");
    expect(worstLevel(["critical", "warn"])).toBe("critical");
  });

  it("shows the reset only from the warning level", () => {
    expect([showsReset(79), showsReset(80), showsReset(100)]).toEqual([false, true, true]);
  });
});

describe("tightest window", () => {
  it("is the fullest, and between two as full the one that resets later", () => {
    expect(tightest([])).toBeNull();
    expect(tightest([w("5h", 33, 10), w("week", 69, 50)])?.label).toBe("week");
    expect(tightest([w("5h", 70, 10), w("week", 70, 50)])?.label).toBe("week");
    expect(tightest([w("5h", 90, 10), w("week", 70, 50)])?.label).toBe("5h");
    expect(tightest([w("5h", NaN), w("week", 1)])?.label).toBe("week");
  });

  it("puts the agent-wide windows on the chip, a model's only when there is nothing else", () => {
    expect(chipWindow([w("5h", 20), w("week", 30), w("week", 99, null, "Opus")])?.used_percent).toBe(30);
    expect(chipWindow([w("1d", 40, null, "Gemini Pro"), w("1d", 10, null, "Gemini Flash")])?.model).toBe("Gemini Pro");
    expect(chipWindow([])).toBeNull();
  });
});

describe("shown agents", () => {
  const candidates = [
    { kind: "claude", hasData: true },
    { kind: "codex", hasData: false },
    { kind: "agy", hasData: true },
    { kind: "devin", hasData: false },
  ];

  it("shows the agents with data unless the person chose", () => {
    expect(shownAgents(candidates, undefined)).toEqual(["claude", "agy"]);
    expect(shownAgents(candidates, {})).toEqual(["claude", "agy"]);
  });

  it("follows the person's choice per agent, in the candidates' order", () => {
    expect(shownAgents(candidates, { agy: false, codex: true })).toEqual(["claude", "codex"]);
    expect(shownAgents(candidates, { claude: false, agy: false })).toEqual([]);
  });
});

describe("overflow", () => {
  it("shows every chip that fits, else keeps room for the +N chip", () => {
    expect(fitChips(0, 500, 80, 30)).toBe(0);
    expect(fitChips(3, 240, 80, 30)).toBe(3);
    expect(fitChips(4, 240, 80, 30)).toBe(2);
    expect(fitChips(5, 110, 80, 30)).toBe(1);
    expect(fitChips(5, 10, 80, 30)).toBe(1);
  });

  it("gives the chips less room on a narrow bar", () => {
    const rooms = [1800, 1300, 1000, 700].map(chipRoom);
    expect(rooms).toEqual([...rooms].sort((a, b) => b - a));
    expect(chipRoom(700)).toBeGreaterThan(0);
  });
});

describe("time left", () => {
  it("splits into days, hours and minutes, and is nothing once passed", () => {
    const now = 1_000_000;
    expect(remainParts(null, now)).toBeNull();
    expect(remainParts(now - 1, now)).toBeNull();
    expect(remainParts(now + 45 * 60_000, now)).toEqual({ d: 0, h: 0, m: 45 });
    expect(remainParts(now + (2 * 60 + 13) * 60_000, now)).toEqual({ d: 0, h: 2, m: 13 });
    expect(remainParts(now + (4 * 1440 + 5 * 60) * 60_000, now)).toEqual({ d: 4, h: 5, m: 0 });
  });
});
