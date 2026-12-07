import { describe, expect, it } from "vitest";
import { AHEAD_MARGIN, QUOTA_CRITICAL, QUOTA_WARN, aheadOfPace, chipRoom, chipRows, chipWindow, countdown, evenPace, fitChips, quotaLevel, remainParts, runsOutEarly, shownAgents, tightest, windowLength, windowStart, worstLevel } from "./quota";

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
    const same = (n: number) => Array<number>(n).fill(80);
    expect(fitChips([], 500, 30)).toBe(0);
    expect(fitChips(same(3), 240, 30)).toBe(3);
    expect(fitChips(same(4), 240, 30)).toBe(2);
    expect(fitChips(same(5), 110, 30)).toBe(1);
    expect(fitChips(same(5), 10, 30)).toBe(1);
  });

  it("adds chips of different widths in order", () => {
    // Two-row chips are wider than a measured one.
    expect(fitChips([120, 120, 60], 300, 30)).toBe(3);
    expect(fitChips([120, 120, 60, 60], 300, 30)).toBe(2);
    expect(fitChips([120, 60, 60, 120], 300, 30)).toBe(3);
  });

  it("gives the chips what they take now plus what the bar leaves free", () => {
    expect(chipRoom(300, 400)).toBe(700);
    expect(chipRoom(0, 400)).toBe(400);
    expect(chipRoom(-100, 400)).toBe(300);
    expect(chipRoom(-500, 400)).toBe(0);
    expect(chipRoom(null, 0)).toBe(Infinity);
    // Four two-row chips (166 px) fit where three and a "+1" did, once the free space is counted.
    expect(fitChips([166, 166, 166, 166], chipRoom(200, 3 * 166 + 44), 44)).toBe(4);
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

const H = 3600_000;
const D = 24 * H;

describe("window lengths", () => {
  it("reads the length from the label", () => {
    expect(["30m", "5h", "1d", "week", "2w", "month"].map(windowLength)).toEqual([30 * 60_000, 5 * H, D, 7 * D, 14 * D, 30 * D]);
    expect([windowLength("?"), windowLength("0h"), windowLength("Premium")]).toEqual([null, null, null]);
  });

  it("starts a window its length before the reset, a month on the same day of the month before", () => {
    expect(windowStart({ label: "5h", resets_at: 10 * H })).toBe(5 * H);
    expect(windowStart({ label: "5h", resets_at: null })).toBeNull();
    expect(windowStart({ label: "?", resets_at: 10 * H })).toBeNull();
    const reset = new Date(2026, 2, 15, 9, 30).getTime();
    expect(windowStart({ label: "month", resets_at: reset })).toBe(new Date(2026, 1, 15, 9, 30).getTime());
    // 31 March follows February: its last day.
    expect(windowStart({ label: "month", resets_at: new Date(2026, 2, 31).getTime() })).toBe(new Date(2026, 1, 28).getTime());
  });
});

describe("even pace", () => {
  const now = 100 * D;

  it("is the elapsed share of the window", () => {
    // 2 h 10 m left of 5 h: 2 h 50 m gone, 56.7 %.
    expect(evenPace(w("5h", 34, now + (2 * 60 + 10) * 60_000), now)).toBeCloseTo(56.67, 1);
    // 4 d 21 h left of a week: 2 d 3 h gone.
    expect(evenPace(w("week", 87, now + 4 * D + 21 * H), now)).toBeCloseTo((51 / 168) * 100, 5);
    expect(evenPace(w("week", 10, now + 7 * D), now)).toBe(0);
  });

  it("is unknown without a reset or a length", () => {
    expect(evenPace(w("5h", 34), now)).toBeNull();
    expect(evenPace(w("?", 34, now + H), now)).toBeNull();
  });

  it("calls a window ahead from the margin above even pace", () => {
    expect(AHEAD_MARGIN).toBe(10);
    const reset = now + 3.5 * D; // half the week gone: even pace 50 %
    expect(aheadOfPace(w("week", 59, reset), now)).toBe(false);
    expect(aheadOfPace(w("week", 60, reset), now)).toBe(true);
    expect(aheadOfPace(w("week", 30, reset), now)).toBe(false);
    expect(aheadOfPace(w("week", 99), now)).toBe(false);
  });

  it("says how long before the reset the window runs out at its rate so far", () => {
    // A quarter of the week gone (42 h) and half used: the other half takes 42 h more, 84 h before the reset.
    const reset = now + 126 * H;
    expect(runsOutEarly(w("week", 50, reset), now)).toBeCloseTo(84 * H, 0);
    // Even pace or slower lasts until the reset.
    expect(runsOutEarly(w("week", 25, reset), now)).toBeNull();
    expect(runsOutEarly(w("week", 10, reset), now)).toBeNull();
    // Used up, nothing used, or no length: nothing to say.
    expect(runsOutEarly(w("week", 100, reset), now)).toBeNull();
    expect(runsOutEarly(w("week", 0, reset), now)).toBeNull();
    expect(runsOutEarly(w("?", 50, reset), now)).toBeNull();
  });
});

describe("chip rows", () => {
  it("puts the shortest window on top and the weekly one below", () => {
    expect(chipRows([w("week", 87), w("5h", 34)]).map((r) => r.label)).toEqual(["5h", "week"]);
    expect(chipRows([w("5h", 34), w("week", 87), w("month", 20)]).map((r) => r.label)).toEqual(["5h", "week"]);
    expect(chipRows([w("1d", 20), w("week", 50)]).map((r) => r.label)).toEqual(["1d", "week"]);
    expect(chipRows([w("5h", 20), w("1d", 50), w("month", 10)]).map((r) => r.label)).toEqual(["5h", "month"]);
  });

  it("shows one row for one length and none without windows", () => {
    expect(chipRows([w("week", 40)]).map((r) => r.label)).toEqual(["week"]);
    expect(chipRows([])).toEqual([]);
    expect(chipRows([w("5h", NaN)])).toEqual([]);
  });

  it("leaves a model's windows to the card unless the agent has no other, then takes the tightest per length", () => {
    expect(chipRows([w("5h", 20), w("week", 30), w("week", 99, null, "Opus")]).map((r) => r.used_percent)).toEqual([20, 30]);
    const gemini = chipRows([w("1d", 40, null, "Gemini Pro"), w("1d", 10, null, "Gemini Flash")]);
    expect(gemini.map((r) => r.model)).toEqual(["Gemini Pro"]);
  });

  it("shows Antigravity's Gemini group even while its Claude and GPT group is tighter, and the tightest group for other agents", () => {
    const agy = [w("5h", 82, null, "Gemini Models"), w("week", 48, null, "Gemini Models"), w("5h", 100, null, "Claude and GPT models"), w("week", 50, null, "Claude and GPT models")];
    expect(chipRows(agy, "agy").map((r) => [r.label, r.used_percent])).toEqual([["5h", 82], ["week", 48]]);
    expect(chipRows(agy, "gemini").map((r) => r.used_percent)).toEqual([100, 50]);
    // No Gemini group reported: the tightest of what there is.
    expect(chipRows(agy.slice(2), "agy").map((r) => r.used_percent)).toEqual([100, 50]);
  });
});

describe("countdown", () => {
  const now = 1_000_000;
  it("is compact: minutes, hours and minutes, days and hours", () => {
    expect(countdown(now + 45 * 60_000, now)).toBe("45m");
    expect(countdown(now + (2 * 60 + 10) * 60_000, now)).toBe("2h10");
    expect(countdown(now + (2 * 60 + 5) * 60_000, now)).toBe("2h05");
    expect(countdown(now + 4 * D + 21 * H, now)).toBe("4d21h");
    expect(countdown(now + 3 * D, now)).toBe("3d0h");
    expect(countdown(null, now)).toBe("");
    expect(countdown(now - 1, now)).toBe("");
  });

  it("takes translated forms", () => {
    expect(countdown(now + 4 * D + 21 * H, now, { dh: "{d}n{h}g", hm: "{h}g{m}", m: "{m}p" })).toBe("4n21g");
  });
});
