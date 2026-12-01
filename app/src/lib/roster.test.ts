import { describe, expect, it } from "vitest";
import { moveSeat, normalizeRoster, cleanSeat, rosterError, emptyRoster, costText } from "./roster";

describe("roster helpers", () => {
  it("cleanSeat drops the empty bits", () => {
    expect(cleanSeat({ agent: "codex", model: "  ", effort: "", strong: false })).toEqual({ agent: "codex" });
    expect(cleanSeat({ agent: "codex", model: " gpt ", effort: "high", strong: true })).toEqual({ agent: "codex", model: "gpt", effort: "high", strong: true });
  });

  it("normalizeRoster drops empty roles and is null when nothing is left", () => {
    expect(normalizeRoster({ implement: [], plan: [{ agent: "claude" }] })).toEqual({ plan: [{ agent: "claude" }] });
    expect(normalizeRoster({ implement: [] })).toBeNull();
    expect(normalizeRoster({})).toBeNull();
  });

  it("moveSeat swaps neighbours and stops at the edges", () => {
    const seats = [{ agent: "a" }, { agent: "b" }, { agent: "c" }];
    expect(moveSeat(seats, 1, -1).map((s) => s.agent)).toEqual(["b", "a", "c"]);
    expect(moveSeat(seats, 1, 1).map((s) => s.agent)).toEqual(["a", "c", "b"]);
    expect(moveSeat(seats, 0, -1).map((s) => s.agent)).toEqual(["a", "b", "c"]);
    expect(moveSeat(seats, 2, 1).map((s) => s.agent)).toEqual(["a", "b", "c"]);
  });

  it("rosterError names effort mistakes and nothing else", () => {
    expect(rosterError({ implement: [{ agent: "claude", effort: "high" }] })).toBe("claude has no effort setting");
    expect(rosterError({ implement: [{ agent: "codex", effort: "max" }] })).toContain("codex's effort");
    expect(rosterError({ implement: [{ agent: "codex", effort: "xhigh" }] })).toBeNull();
    expect(rosterError({ implement: [{ agent: "agy", effort: "max" }] })).toBeNull();
    expect(rosterError({ implement: Array.from({ length: 9 }, () => ({ agent: "codex" })) })).toContain("at most 8");
    expect(rosterError({ implement: [{ agent: "" }] })).toContain("needs an agent");
  });

  it("emptyRoster seeds one seat per role", () => {
    const r = emptyRoster("codex");
    expect(r.plan?.[0].agent).toBe("codex");
    expect(r.research?.[0].agent).toBe("codex");
  });
});

describe("costText", () => {
  it("says dollars for a priced seat and tokens for an unpriced one", () => {
    expect(costText({ agent: "claude", model: "opus", finished: 12, judged: 12, done_share: 0.92, median_usd_per_done: 0.4 } as never)).toBe("claude opus: $0.40 per done over 12 (done 92%)");
    expect(costText({ agent: "codex", finished: 5, judged: 5, done_share: 1, median_tokens_per_done: 48000 } as never)).toBe("codex: 48k tokens per done over 5 (done 100%)");
  });
});
