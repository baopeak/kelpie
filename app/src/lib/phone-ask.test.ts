import { beforeEach, describe, expect, it, vi } from "vitest";

const sessions: Record<string, any> = {};
let toast: { text: string } | null = null;
let active: string | null = null;
const store = {
  sessions, toast: () => toast,
  resumeSession: vi.fn(async (_id: string) => {}),
};
const switchSessionAccount = vi.fn(async (..._a: any[]) => true);
const forkSession = vi.fn(async (..._a: any[]): Promise<any> => undefined);
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("./ipc", () => ({ onEvent: vi.fn() }));
vi.mock("./store", () => ({ store }));
vi.mock("./agents", () => ({ loadAgentPresets: async () => {} }));
vi.mock("./identity-mask", () => ({ shownName: (n: string) => `${n[0]}•••` }));
vi.mock("./quota-cache", () => ({ getCachedQuota: (agent: string, id: string | null) => (agent === "claude" && id ? { windows: [{ label: "5h", used_percent: 40, resets_at: 9 }], at: 5, plan: "Max" } : null) }));
vi.mock("./fork", () => ({ forkBlocker: (s: any) => (s.agent_session_id ? null : "Finish one turn first"), forkSession: (...a: any[]) => forkSession(...a) }));
vi.mock("../chat/mode-switch", () => ({ getController: () => ({ attachUnseen: () => {} }) }));
vi.mock("./accounts", () => ({
  ACCOUNT_AGENTS: ["claude", "codex"],
  accountsOf: (a: string) => (a === "claude" ? [{ id: "w", agent: "claude", label: "work", dir: "C:/w" }] : []),
  activeAccount: () => (active ? { id: active } : null),
  isAccountAgent: (k: string) => k === "claude" || k === "codex",
  isQuotaAccountAgent: () => true,
  refreshAccountQuotas: async () => {}, refreshAllAccountQuotas: async () => {},
  sessionAccount: () => null,
  setActiveAccount: async (_a: string, id: string | null) => void (id === "broken" || (active = id)),
  switchRefusal: (_s: any, target: any) => (target ? null : "The session is already on that account."),
  switchSessionAccount: (...a: any[]) => switchSessionAccount(...a),
}));

const { answerPhone } = await import("./phone-ask");
const chat = (id: string, over = {}) => ({ id, kind: "claude", chat: true, alive: false, cwd: "C:/p", handle: 1, agent_session_id: "c1", ...over });

beforeEach(() => {
  for (const k of Object.keys(sessions)) delete sessions[k];
  toast = null;
  active = null;
  switchSessionAccount.mockClear();
});

describe("what a phone asks of this window", () => {
  it("lists the accounts with what is left, names masked as the window shows them, and no agent without any", async () => {
    const got: any = await answerPhone({ op: "accounts" });
    expect(got.agents.map((a: any) => a.agent)).toEqual(["claude"]);
    expect(got.agents[0].accounts).toMatchObject([{ id: null, active: true, windows: [] }, { id: "w", label: "w•••", active: false, plan: "Max", windows: [{ label: "5h", used: 40, resets_at: 9 }] }]);
    expect(JSON.stringify(got)).not.toContain("C:/w");
  });

  it("starts a stopped chat again and says the id it goes on under, or the window's reason", async () => {
    sessions.a = chat("a");
    store.resumeSession.mockImplementationOnce(async () => void (sessions.b = chat("b", { alive: true })));
    expect(await answerPhone({ op: "chat_resume", id: "a" })).toEqual({ id: "b" });
    delete sessions.b;
    store.resumeSession.mockImplementationOnce(async () => void (toast = { text: "Could not resume: gone" }));
    await expect(answerPhone({ op: "chat_resume", id: "a" })).rejects.toThrow("Could not resume: gone");
    await expect(answerPhone({ op: "chat_resume", id: "x" })).rejects.toThrow();
  });

  it("changes a session's account without asking on this screen", async () => {
    sessions.a = chat("a", { alive: true });
    expect(await answerPhone({ op: "account_switch", id: "a", account: "w" })).toEqual({ id: "a" });
    expect(switchSessionAccount.mock.calls[0][2]).toEqual({ confirmIfWorking: false, continueAfter: true });
    await expect(answerPhone({ op: "account_switch", id: "a", account: null })).rejects.toThrow("already on that account");
    await expect(answerPhone({ op: "account_switch", id: "a", account: "nope" })).rejects.toThrow();
  });

  it("uses an account for new sessions", async () => {
    await answerPhone({ op: "account_use", agent: "claude", account: "w" });
    expect(active).toBe("w");
    await expect(answerPhone({ op: "account_use", agent: "bash", account: null })).rejects.toThrow();
  });

  it("forks, or says why not", async () => {
    sessions.a = chat("a");
    forkSession.mockResolvedValueOnce(chat("f"));
    expect(await answerPhone({ op: "fork", id: "a", where: "worktree" })).toEqual({ id: "f" });
    expect(forkSession).toHaveBeenCalledWith(sessions.a, "worktree");
    sessions.a = chat("a", { agent_session_id: null });
    await expect(answerPhone({ op: "fork", id: "a" })).rejects.toThrow("Finish one turn first");
  });
});
