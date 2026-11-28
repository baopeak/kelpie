import { beforeEach, describe, expect, it, vi } from "vitest";

vi.stubGlobal("window", new EventTarget());

const h = vi.hoisted(() => ({ addInbox: vi.fn(), answer: null as unknown }));

vi.mock("./store", () => ({ store: { addInbox: h.addInbox, state: { projects: [{ id: "p", name: "Shop" }] } } }));
vi.mock("./ipc", () => ({ daemon: vi.fn(async () => h.answer) }));

const { refreshUsage, standingText, usage } = await import("./usage-ledger");

const project = (level: string, share: number) => ({
  today: { tokens: 1, usd: 1, unpriced: 0 },
  window: { start: null, end: null, tokens: 0, usd: 0, tokens_per_hour: 0, usd_per_hour: 0 },
  budget: { day_usd: 10 },
  standing: { level, share, what: "today's $10.00", spent_at: null, until: 1_000 },
});
const snapshot = (level: string, share: number) => ({ projects: { p: project(level, share) }, sessions: {}, day_start: 0 });

describe("usage ledger", () => {
  beforeEach(() => h.addInbox.mockClear());

  it("says each budget level in Activity once, and again after it fell back", async () => {
    h.answer = snapshot("ok", 0.5);
    await refreshUsage();
    expect(h.addInbox).not.toHaveBeenCalled();
    h.answer = snapshot("warn", 0.85);
    await refreshUsage();
    expect(h.addInbox).toHaveBeenCalledTimes(1);
    expect(h.addInbox.mock.calls[0][0]).toMatchObject({ kind: "cost", projectId: "p", body: "85% of today's $10.00 is used." });
    await refreshUsage();
    expect(h.addInbox).toHaveBeenCalledTimes(1);
    h.answer = snapshot("over", 1.1);
    await refreshUsage();
    expect(h.addInbox).toHaveBeenCalledTimes(2);
    expect(h.addInbox.mock.calls[1][0].body).toContain("Budget spent");
    h.answer = snapshot("ok", 0.1);
    await refreshUsage();
    h.answer = snapshot("warn", 0.9);
    await refreshUsage();
    expect(h.addInbox).toHaveBeenCalledTimes(3);
    expect(usage()?.projects.p.standing?.level).toBe("warn");
  });

  it("an older daemon changes nothing", async () => {
    h.answer = Promise.reject(new Error("unknown method usage.get"));
    await refreshUsage();
    expect(usage()?.projects.p.standing?.level).toBe("warn");
  });

  it("says what the standing means", () => {
    const s = { level: "pace" as const, share: 0.5, what: "this window's $5.00", spent_at: 5, until: null };
    expect(standingText("pace", s, () => "15:40")).toBe("At this rate this window's $5.00 is spent at 15:40: its background work waits.");
    expect(standingText("ok", s, () => "")).toBeNull();
  });
});
