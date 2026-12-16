import { describe, expect, it, vi } from "vitest";

const settings: {
  accounts: unknown[];
  activeAccounts: Record<string, string>;
  autoPickAccount?: Record<string, boolean>;
} = { accounts: [], activeAccounts: {}, autoPickAccount: {} };
vi.mock("./store", () => ({ store: { state: { settings }, setSettings: vi.fn(), notify: vi.fn() }, sessionLabel: () => "label" }));
const usageFetchAccountMock = vi.fn();
vi.mock("./ipc", () => ({ daemon: vi.fn(), usageFetchAccount: usageFetchAccountMock }));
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

  it("allows Antigravity and Devin sessions to switch accounts even without a saved conversation id", () => {
    const agyWork = { id: "ag-work", agent: "agy", label: "Work", dir: "C:\\accounts\\agy\\ag-work" } as const;
    settings.accounts = [agyWork];
    expect(switchRefusal(session({ kind: "agy", agent_session_id: null, env: {} }), agyWork)).toBeNull();
    expect(switchRefusal(session({ kind: "agy", agent_session_id: null, env: { KELPIE_ACCOUNT: "ag-work" } }), agyWork)).toContain("already");
    settings.accounts = [work];
  });

  it("refuses with the reason when the conversation cannot be carried over", () => {
    expect(switchRefusal(session({ kind: "shell" }), work)).toContain("Only Claude Code, Codex, Antigravity and Devin");
    expect(switchRefusal(session({ kind: "omp" }), work)).toContain("Only Claude Code, Codex, Antigravity and Devin");
    expect(switchRefusal(session({ chat: true }), work)).toContain("chat view");
    expect(switchRefusal(session({ remote: { dest: "box", tmux: false } }), work)).toContain("another machine");
    expect(switchRefusal(session({ agent_session_id: null }), work)).toContain("no conversation");
  });

  it("refuses the account the session is already on", () => {
    expect(switchRefusal(session({ env: { CLAUDE_CONFIG_DIR: work.dir } }), work)).toContain("already");
    expect(switchRefusal(session(), null)).toContain("already");
  });
});


const { homeEnv, envHome, accountEnv, sessionAccount, sessionHome, accountArgs, isSwapAgent, autoAccountLabel, bestAccountByQuota, resolveAccountForLaunch, refreshAccountQuotas } = await import("./accounts");
const { setCachedQuota } = await import("./quota-cache");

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

describe("multi-account quota refresh and smart auto-pick", () => {
  it("refreshes every agy account by slot id and caches its windows", async () => {
    const agy2 = { id: "ag2", agent: "agy", label: "Work AGY", dir: "C:/data/accounts/agy/ag2" } as const;
    settings.accounts = [agy2];
    usageFetchAccountMock.mockReset();
    usageFetchAccountMock.mockImplementation(async (_agent: string, _dir: string | null, id: string | null) => ({
      windows: [{ label: "5h", used_percent: id === "ag2" ? 15 : 80, resets_at: Date.now() + 3600_000 }],
      error: null,
      updated_at: Date.now(),
    }));
    await refreshAccountQuotas("agy", true);
    expect(usageFetchAccountMock).toHaveBeenCalledWith("agy", null, "default", true);
    expect(usageFetchAccountMock).toHaveBeenCalledWith("agy", null, "ag2", true);
    const best = bestAccountByQuota("agy");
    expect(best?.id).toBe("ag2");
    expect(best?.remaining).toBe(85);
  });

  it("resolveAccountForLaunch routes to the highest-quota account when autoPickAccount is on", () => {
    const c2 = { id: "c2", agent: "claude", label: "Claude 2", dir: "C:/data/accounts/claude/c2" } as const;
    settings.accounts = [c2];
    settings.autoPickAccount = { claude: true };
    const now = Date.now();
    setCachedQuota("claude", null, { windows: [{ label: "5h", used_percent: 90, resets_at: now + 3600_000 }], at: now });
    setCachedQuota("claude", "c2", { windows: [{ label: "5h", used_percent: 20, resets_at: now + 3600_000 }], at: now });
    expect(resolveAccountForLaunch("claude")).toBe("c2");
    // Explicit account always wins over auto-pick.
    expect(resolveAccountForLaunch("claude", "default")).toBe("default");
    settings.autoPickAccount = {};
    expect(resolveAccountForLaunch("claude")).toBeUndefined();
  });
});
