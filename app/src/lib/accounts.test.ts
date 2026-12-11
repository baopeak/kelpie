import { describe, expect, it, vi } from "vitest";

const settings: { accounts: unknown[]; activeAccounts: Record<string, string> } = { accounts: [], activeAccounts: {} };
vi.mock("./store", () => ({ store: { state: { settings } }, sessionLabel: () => "label" }));
vi.mock("./ipc", () => ({ daemon: vi.fn(), usageFetchAccount: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("./platform", () => ({ uid: () => "id", isMac: false, isWindows: true }));
vi.mock("./confirm-dialog", () => ({ confirmDialog: vi.fn() }));

const { switchRefusal } = await import("./accounts");
const work = { id: "work", agent: "claude", label: "Work", dir: "C:\\accounts\\claude\\work" } as const;
settings.accounts = [work];

const session = (extra = {}) => ({ kind: "claude", chat: false, remote: null, agent_session_id: "conv-1", env: {} as Record<string, string>, ...extra }) as Parameters<typeof switchRefusal>[0];

describe("switchRefusal", () => {
  it("allows a terminal Claude session with a conversation to move to another account", () => {
    expect(switchRefusal(session(), work)).toBeNull();
    expect(switchRefusal(session({ env: { CLAUDE_CONFIG_DIR: work.dir } }), null)).toBeNull();
  });

  it("refuses with the reason when the conversation cannot be carried over", () => {
    expect(switchRefusal(session({ kind: "shell" }), work)).toContain("Only Claude Code and Codex");
    expect(switchRefusal(session({ kind: "omp" }), work)).toContain("Only Claude Code and Codex");
    expect(switchRefusal(session({ chat: true }), work)).toContain("chat view");
    expect(switchRefusal(session({ remote: { dest: "box", tmux: false } }), work)).toContain("another machine");
    expect(switchRefusal(session({ agent_session_id: null }), work)).toContain("no conversation");
  });

  it("refuses the account the session is already on", () => {
    expect(switchRefusal(session({ env: { CLAUDE_CONFIG_DIR: work.dir } }), work)).toContain("already");
    expect(switchRefusal(session(), null)).toContain("already");
  });
});


const { homeEnv, envHome, accountEnv, sessionAccount, sessionHome, accountArgs, isSwapAgent, autoAccountLabel } = await import("./accounts");

describe("homeEnv / envHome carry the home of claude, codex and omp sessions", () => {
  it("claude and codex get their config dir variable, omp the profile's base name", () => {
    expect(homeEnv("claude", "C:/accts/claude/work")).toEqual({ CLAUDE_CONFIG_DIR: "C:/accts/claude/work" });
    expect(homeEnv("codex", "C:/accts/codex/work")).toEqual({ CODEX_HOME: "C:/accts/codex/work" });
    expect(homeEnv("omp", "C:/Users/u/.omp/profiles/work")).toEqual({ OMP_PROFILE: "work" });
    expect(homeEnv("devin", "C:/data/accounts/devin/work")).toBeUndefined();
  });

  it("envHome reads them back, omp by the account whose profile name matches", () => {
    expect(envHome("claude", { CLAUDE_CONFIG_DIR: "x" })).toBe("x");
    const ompAcct = { id: "o1", agent: "omp", label: "Work", dir: "C:/Users/u/.omp/profiles/work" } as const;
    settings.accounts = [ompAcct];
    expect(envHome("omp", { OMP_PROFILE: "work" })).toBe(ompAcct.dir);
    expect(envHome("omp", {})).toBeUndefined();
    expect(envHome("devin", { KELPIE_ACCOUNT: "x" })).toBeUndefined();
  });
});

describe("accountEnv and sessionAccount for swap agents", () => {
  const devinWork = { id: "dw", agent: "devin", label: "Work", dir: "C:/data/accounts/devin/dw" } as const;
  it("a devin session carries only the KELPIE_ACCOUNT label", () => {
    settings.accounts = [devinWork];
    settings.activeAccounts = { devin: "dw" };
    expect(accountEnv("devin", "dw")).toEqual({ KELPIE_ACCOUNT: "dw" });
    expect(accountEnv("devin")).toEqual({ KELPIE_ACCOUNT: "dw" });
    expect(accountEnv("devin", "default")).toEqual({ KELPIE_ACCOUNT: "default" });
    expect(isSwapAgent("devin")).toBe(true);
    expect(isSwapAgent("claude")).toBe(false);
  });

  it("sessionAccount labels the running session; sessionHome stays undefined", () => {
    settings.accounts = [devinWork];
    expect(sessionAccount({ kind: "devin", env: { KELPIE_ACCOUNT: "dw" } } as never)?.id).toBe("dw");
    expect(sessionAccount({ kind: "devin", env: { KELPIE_ACCOUNT: "default" } } as never)).toBeNull();
    expect(sessionHome({ kind: "devin", env: { KELPIE_ACCOUNT: "dw" } } as never)).toBeUndefined();
    expect(sessionHome({ kind: "omp", env: { OMP_PROFILE: "nope" } } as never)).toBeUndefined();
  });

  it("accountArgs prepends the in-process model only once devin has accounts", () => {
    settings.accounts = [];
    expect(accountArgs("devin")).toEqual([]);
    settings.accounts = [devinWork];
    expect(accountArgs("devin")).toEqual(["--process-model", "in-process"]);
    expect(accountArgs("claude")).toEqual([]);
  });
});

describe("autoAccountLabel", () => {
  it("uses the email local part first and resolves collisions cleanly", () => {
    expect(autoAccountLabel("alice@company.com", [], "Claude Code")).toBe("alice");
    expect(autoAccountLabel("alice@other.io", ["Alice"], "Claude Code")).toBe("alice@other.io");
    expect(autoAccountLabel("alice@other.io", ["alice", "alice@other.io"], "Claude Code")).toBe("alice@other.io (2)");
  });

  it("falls back to a numbered agent label when email is absent", () => {
    expect(autoAccountLabel(null, [], "OMP")).toBe("OMP 2");
    expect(autoAccountLabel("", ["OMP 2"], "OMP")).toBe("OMP 3");
  });
});
