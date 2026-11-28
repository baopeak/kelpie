import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionInfo } from "./types";
import type { Effective } from "./priorities";

// A window that carries events: the daemon's `resources.pressure` reaches the module as `kelpie:pressure`.
vi.stubGlobal("window", new EventTarget());

const h = vi.hoisted(() => ({
  sessions: {} as Record<string, Partial<SessionInfo>>,
  effective: {} as Record<string, Partial<Effective>>,
  switches: undefined as undefined | Record<string, { rewrite: boolean; demote: boolean; park: boolean }>,
  addInbox: vi.fn(),
  hibernateSessions: vi.fn(async (ids: string[]) => ids.length),
  getResources: vi.fn(async () => ({ users: { ram: [{ session: "a", project: "p", value: 2048 }, { program: "chrome", count: 3, value: 900 }] } })),
}));

vi.mock("./store", () => ({
  sessionLabel: (s: { id: string }) => `label-${s.id}`,
  store: {
    sessions: h.sessions,
    addInbox: h.addInbox,
    hibernateSessions: h.hibernateSessions,
    isSessionVisible: (id: string) => id === "shown",
    resumable: (s: { id: string }) => s.id !== "fresh-chat",
  },
}));
vi.mock("./resources", () => ({ getResources: h.getResources }));
vi.mock("./priorities", () => ({ priorities: () => ({ effective: h.effective, policy: { switches: h.switches } }) }));

const { newlyShort, parkable, userLine, onPressure, PARK_AFTER_MS, PARK_IDLE_MS } = await import("./resource-pressure");

const calm = { cpu: false, ram: false, disk: false, space: false, gpu: false, demoted: 0 };
const now = 10_000_000;
const idle = (id: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({ id, alive: true, status: "idle", last_activity: now - PARK_IDLE_MS - 1, ...extra }) as SessionInfo;

describe("resource pressure", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(now);
    h.addInbox.mockClear();
    h.hibernateSessions.mockClear();
    for (const k of Object.keys(h.sessions)) delete h.sessions[k];
    for (const k of Object.keys(h.effective)) delete h.effective[k];
    h.switches = undefined;
  });
  afterEach(() => {
    onPressure(calm);
    vi.useRealTimers();
  });

  it("names only the resources that just became short", () => {
    expect(newlyShort(null, { ...calm, ram: true })).toEqual(["ram"]);
    expect(newlyShort({ ...calm, ram: true }, { ...calm, ram: true, cpu: true })).toEqual(["cpu"]);
    expect(newlyShort({ ...calm, ram: true }, calm)).toEqual([]);
  });

  it("puts to sleep only idle, resumable background agents nobody looks at", () => {
    const eff: Record<string, Effective> = {};
    for (const id of ["bg", "shown", "fresh-chat", "busy", "recent", "boosted", "far", "lead"]) eff[id] = { tier: "background", boosted: id === "boosted" } as Effective;
    eff.normal = { tier: "normal", boosted: false } as Effective;
    const sessions = [
      idle("bg"),
      idle("shown"),
      idle("fresh-chat"),
      idle("busy", { status: "working" }),
      idle("recent", { last_activity: now - 1000 }),
      idle("boosted"),
      idle("far", { remote: { dest: "h", tmux: true } }),
      idle("normal"),
      idle("lead"),
      idle("helper", { status: "working", parent: "lead" }),
    ];
    const ids = parkable(sessions, eff, { now, visible: (id) => id === "shown", resumable: (s) => s.id !== "fresh-chat" });
    expect(ids).toEqual(["bg"]);
  });

  it("lists who uses memory in a readable line", () => {
    const label = (id: string) => `label-${id}`;
    expect(userLine({ session: "a", project: null, value: 2048 }, "ram", label)).toBe("label-a 2.0 GB");
    expect(userLine({ program: "chrome", count: 3, value: 900 }, "ram", label)).toBe("chrome ×3 900 MB");
  });

  it("says so in Activity once, and parks after memory stays short", async () => {
    h.sessions.bg = idle("bg");
    h.sessions.a = { id: "a" };
    h.effective.bg = { tier: "background", boosted: false };
    h.switches = { critical: { rewrite: true, demote: false, park: false }, normal: { rewrite: true, demote: true, park: false }, background: { rewrite: true, demote: true, park: true } };
    window.dispatchEvent(new CustomEvent("kelpie:pressure", { detail: { ...calm, ram: true, demoted: 2 } }));
    await vi.advanceTimersByTimeAsync(0);
    expect(h.addInbox).toHaveBeenCalledTimes(1);
    expect(h.addInbox.mock.calls[0][0].body).toContain("label-a 2.0 GB");
    expect(h.hibernateSessions).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(PARK_AFTER_MS);
    expect(h.hibernateSessions).toHaveBeenCalledWith(["bg"]);
    expect(h.addInbox).toHaveBeenCalledTimes(2);
  });

  it("parks nothing when memory eases first, or while parking is not turned on", async () => {
    h.sessions.bg = idle("bg");
    h.effective.bg = { tier: "background", boosted: false };
    onPressure({ ...calm, ram: true });
    await vi.advanceTimersByTimeAsync(PARK_AFTER_MS);
    expect(h.hibernateSessions).not.toHaveBeenCalled();
    onPressure(calm);
    h.switches = { critical: { rewrite: true, demote: false, park: false }, normal: { rewrite: true, demote: true, park: false }, background: { rewrite: true, demote: true, park: true } };
    onPressure({ ...calm, ram: true });
    onPressure(calm);
    await vi.advanceTimersByTimeAsync(PARK_AFTER_MS);
    expect(h.hibernateSessions).not.toHaveBeenCalled();
    h.switches = { critical: { rewrite: true, demote: false, park: false }, normal: { rewrite: true, demote: true, park: false }, background: { rewrite: true, demote: true, park: false } };
    onPressure({ ...calm, ram: true });
    await vi.advanceTimersByTimeAsync(PARK_AFTER_MS);
    expect(h.hibernateSessions).not.toHaveBeenCalled();
  });
});
