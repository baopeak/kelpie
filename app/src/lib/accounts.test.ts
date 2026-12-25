import { beforeEach, describe, expect, it, vi } from "vitest";

const settings: {
  accounts: unknown[];
  activeAccounts: Record<string, string>;
  autoPickAccount?: Record<string, boolean>;
  shellSyncAccounts?: boolean;
  autoSwitchOnLimit?: boolean;
  autoSwitchOrder?: "most" | "list";
  autoSwitchSkip?: string[];
  autoContinue?: boolean;
} = { accounts: [], activeAccounts: {}, autoPickAccount: {} };

const sessions: Record<string, Record<string, unknown>> = {};
const notifyMock = vi.fn();
const resumeSessionMock = vi.fn().mockResolvedValue(undefined);
const profileLaunchMock = vi.fn((kind: string, opts?: { account?: string }) => {
  if (kind === "claude" && opts?.account && opts.account !== "default") {
    const found = (settings.accounts as { id: string; dir: string }[]).find((a) => a.id === opts.account);
    return { env: found ? { CLAUDE_CONFIG_DIR: found.dir } : undefined };
  }
  return { env: undefined };
});

vi.mock("./store", () => ({
  store: {
    state: { settings },
    sessions,
    setSettings: vi.fn((patch: Record<string, unknown>) => Object.assign(settings, patch)),
    notify: notifyMock,
    resumeSession: resumeSessionMock,
    profileLaunch: profileLaunchMock,
  },
  sessionLabel: () => "label",
}));

const daemonMock = vi.fn();
const sendInputMock = vi.fn().mockResolvedValue(undefined);
const accountSyncMock = vi.fn().mockResolvedValue(0);
const accountSyncSystemDefaultMock = vi.fn().mockResolvedValue("work@company.com");
const usageFetchAccountMock = vi.fn();
const usageFetchAccountsMock = vi.fn();

vi.mock("./ipc", () => ({
  daemon: daemonMock,
  sendInput: sendInputMock,
  accountSync: accountSyncMock,
  accountSyncSystemDefault: accountSyncSystemDefaultMock,
  usageFetchAccount: usageFetchAccountMock,
  usageFetchAccounts: usageFetchAccountsMock,
}));

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("./platform", () => ({ sleep: vi.fn().mockResolvedValue(undefined), uid: () => "id", isMac: false, isWindows: true }));

const confirmDialogMock = vi.fn();
vi.mock("./confirm-dialog", () => ({ confirmDialog: confirmDialogMock }));

const isChatBusyMock = vi.fn(() => false);
const chatConversationIdMock = vi.fn(() => "chat-conv-1");
const reloadChatSessionMock = vi.fn().mockResolvedValue(true);
vi.mock("../chat/mode-switch", () => ({
  isChatBusy: isChatBusyMock,
  chatConversationId: chatConversationIdMock,
  reloadChatSession: reloadChatSessionMock,
}));

const {
  switchRefusal,
  switchSessionAccount,
  shellAccountEnv,
  autoSwitchLimitedSession,
  autoSwitchAllowed,
  setAutoSwitchAllowed,
  moveAccountUp,
  homeEnv,
  envHome,
  accountEnv,
  sessionAccount,
  sessionHome,
  accountArgs,
  isSwapAgent,
  autoAccountLabel,
  bestAccountByQuota,
  resolveAccountForLaunch,
  refreshAccountQuotas,
} = await import("./accounts");
const { clearCachedQuota, getCachedQuota, setCachedQuota } = await import("./quota-cache");

const work = { id: "work", agent: "claude", label: "Work", dir: "C:\\accounts\\claude\\work" } as const;

const session = (extra = {}) =>
  ({
    id: "sess-1",
    handle: "h-1",
    kind: "claude",
    cwd: "D:\\proj",
    alive: true,
    status: "idle",
    chat: false,
    remote: null,
    agent_session_id: "conv-1",
    env: {} as Record<string, string>,
    ...extra,
  }) as unknown as Parameters<typeof switchSessionAccount>[0];

beforeEach(() => {
  settings.accounts = [work];
  settings.activeAccounts = {};
  settings.autoPickAccount = {};
  settings.shellSyncAccounts = undefined;
  settings.autoSwitchOnLimit = undefined;
  settings.autoSwitchOrder = undefined;
  settings.autoSwitchSkip = undefined;
  settings.autoContinue = undefined;
  for (const k of Object.keys(sessions)) delete sessions[k];
  notifyMock.mockReset();
  resumeSessionMock.mockReset().mockResolvedValue(undefined);
  daemonMock.mockReset();
  sendInputMock.mockReset().mockResolvedValue(undefined);
  accountSyncMock.mockReset().mockResolvedValue(0);
  usageFetchAccountMock.mockReset();
  usageFetchAccountsMock.mockReset().mockResolvedValue([]);
  invokeMock.mockReset();
  confirmDialogMock.mockReset();
  isChatBusyMock.mockReset().mockReturnValue(false);
  chatConversationIdMock.mockReset().mockReturnValue("chat-conv-1");
  reloadChatSessionMock.mockReset().mockResolvedValue(true);
  clearCachedQuota("claude", null);
  clearCachedQuota("claude", "work");
  clearCachedQuota("claude", "c2");
  clearCachedQuota("agy", null);
  clearCachedQuota("agy", "ag2");
});

describe("switchRefusal", () => {
  it("allows terminal and chat sessions across Claude, Codex, OMP, Antigravity and Devin", () => {
    expect(switchRefusal(session(), work)).toBeNull();
    expect(switchRefusal(session({ env: { CLAUDE_CONFIG_DIR: work.dir } }), null)).toBeNull();
    expect(switchRefusal(session({ chat: true }), work)).toBeNull();
    expect(switchRefusal(session({ agent_session_id: null }), work)).toBeNull();

    const ompWork = { id: "omp-work", agent: "omp", label: "OMP Work", dir: "C:\\Users\\u\\.omp\\profiles\\work" } as const;
    settings.accounts = [ompWork];
    expect(switchRefusal(session({ kind: "omp", agent_session_id: null, env: {} }), ompWork)).toBeNull();

    const agyWork = { id: "ag-work", agent: "agy", label: "Work", dir: "C:\\accounts\\agy\\ag-work" } as const;
    settings.accounts = [agyWork];
    expect(switchRefusal(session({ kind: "agy", agent_session_id: null, env: {} }), agyWork)).toBeNull();
    expect(switchRefusal(session({ kind: "agy", agent_session_id: null, env: { KELPIE_ACCOUNT: "ag-work" } }), agyWork)).toContain("already");
  });

  it("refuses non-account shells, remote sessions, and the account the session is already on", () => {
    expect(switchRefusal(session({ kind: "shell" }), work)).toContain("Only Claude Code, Codex, OMP, Antigravity and Devin");
    expect(switchRefusal(session({ remote: { dest: "box", tmux: false } }), work)).toContain("another machine");
    expect(switchRefusal(session({ env: { CLAUDE_CONFIG_DIR: work.dir } }), work)).toContain("already");
    expect(switchRefusal(session(), null)).toContain("already");
  });
});

describe("switchSessionAccount & shellAccountEnv", () => {
  it("switches an idle terminal session in 1 click without confirmDialog, and recovers via resumeSession on restart error", async () => {
    const s = session({ alive: false, status: "idle" });
    sessions[s.id] = s as unknown as Record<string, unknown>;
    invokeMock.mockResolvedValue({ refusal: null, files: 1, bytes: 120 });
    daemonMock.mockResolvedValueOnce({});

    const ok = await switchSessionAccount(s, work);
    expect(ok).toBe(true);
    expect(confirmDialogMock).not.toHaveBeenCalled();
    expect(accountSyncMock).toHaveBeenCalledWith("claude", work.dir);
    expect(daemonMock).toHaveBeenCalledWith("session.set_env_restart", {
      handle: "h-1",
      env: { CLAUDE_CONFIG_DIR: work.dir },
    });

    // If set_env_restart throws after the session stopped, resumeSession recovers it so it is never stranded dead.
    daemonMock.mockRejectedValueOnce(new Error("daemon restart failed"));
    const okFail = await switchSessionAccount(s, work);
    expect(okFail).toBe(false);
    expect(resumeSessionMock).toHaveBeenCalledWith("sess-1");
  });

  it("prompts confirmDialog when a session is actively working and supports in-place Chat View switching", async () => {
    const busy = session({ status: "working", alive: true });
    confirmDialogMock.mockResolvedValueOnce(false);
    expect(await switchSessionAccount(busy, work)).toBe(false);
    expect(confirmDialogMock).toHaveBeenCalledTimes(1);

    const chatSess = session({ chat: true, status: "idle", alive: true });
    invokeMock.mockResolvedValue({ refusal: null, files: 1, bytes: 200 });
    reloadChatSessionMock.mockImplementationOnce(async (_id: string, opts: { prepareAfterStop?: (conv: string | null) => Promise<void> }) => {
      await opts.prepareAfterStop?.("chat-conv-1");
      return true;
    });
    expect(await switchSessionAccount(chatSess, work)).toBe(true);
    expect(reloadChatSessionMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith(
      "account_transcript",
      expect.objectContaining({ agent: "claude", to: work.dir, conversation: "chat-conv-1", apply: true }),
    );
  });

  it("leaves an idle terminal or chat running when its conversation cannot be copied", async () => {
    for (const chat of [false, true]) {
      daemonMock.mockClear();
      sendInputMock.mockClear();
      reloadChatSessionMock.mockClear();
      notifyMock.mockClear();
      invokeMock.mockRejectedValueOnce("no space left");
      expect(await switchSessionAccount(session({ chat }), work, { auto: true })).toBe(false);
      expect(sendInputMock).not.toHaveBeenCalled();
      expect(daemonMock).not.toHaveBeenCalled();
      expect(reloadChatSessionMock).not.toHaveBeenCalled();
      expect(notifyMock).toHaveBeenCalledTimes(1);
    }
  });

  it("exports active per-session account env to local shell terminals unless shellSyncAccounts is false", () => {
    const codexWork = { id: "cx-w", agent: "codex", label: "CX", dir: "C:\\accounts\\codex\\work" } as const;
    const ompWork = { id: "om-w", agent: "omp", label: "OMP", dir: "C:\\Users\\u\\.omp\\profiles\\work" } as const;
    settings.accounts = [work, codexWork, ompWork];
    settings.activeAccounts = { claude: "work", codex: "cx-w", omp: "om-w" };

    expect(shellAccountEnv()).toEqual({
      CLAUDE_CONFIG_DIR: work.dir,
      CODEX_HOME: codexWork.dir,
      OMP_PROFILE: "work",
    });

    settings.shellSyncAccounts = false;
    expect(shellAccountEnv()).toBeUndefined();
  });
});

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
  it("batches parallel quota refresh via usageFetchAccounts and marks expired sign-ins", async () => {
    const agy2 = { id: "ag2", agent: "agy", label: "Work AGY", dir: "C:/data/accounts/agy/ag2" } as const;
    settings.accounts = [agy2];
    setCachedQuota("agy", null, { windows: [{ label: "5h", used_percent: 5, resets_at: Date.now() + 3600_000 }], at: Date.now() });
    usageFetchAccountsMock.mockResolvedValueOnce([
      { key: "default", usage: { windows: [], error: "sign-in expired — run agy login", updated_at: Date.now() } },
      { key: "ag2", usage: { windows: [{ label: "5h", used_percent: 15, resets_at: Date.now() + 3600_000 }], error: null, updated_at: Date.now() } },
    ]);
    await refreshAccountQuotas("agy", true);
    expect(usageFetchAccountsMock).toHaveBeenCalledWith(
      [
        { key: "default", agent: "agy", dir: null, id: "default" },
        { key: "ag2", agent: "agy", dir: null, id: "ag2" },
      ],
      true,
    );
    expect(getCachedQuota("agy", null)?.expired).toBe(true);
    const best = bestAccountByQuota("agy");
    expect(best?.id).toBe("ag2");
    expect(best?.remaining).toBe(85);
  });

  it("resolveAccountForLaunch and autoSwitchLimitedSession route to highest non-expired quota", async () => {
    const c2 = { id: "c2", agent: "claude", label: "Claude 2", dir: "C:/data/accounts/claude/c2" } as const;
    settings.accounts = [work, c2];
    settings.autoPickAccount = { claude: true };
    const now = Date.now();
    setCachedQuota("claude", null, { windows: [{ label: "5h", used_percent: 98, resets_at: now + 3600_000 }], at: now });
    setCachedQuota("claude", "work", { windows: [], at: now, expired: true, error: "sign-in expired" });
    setCachedQuota("claude", "c2", { windows: [{ label: "5h", used_percent: 20, resets_at: now + 3600_000 }], at: now });
    expect(resolveAccountForLaunch("claude")).toBe("c2");
    expect(resolveAccountForLaunch("claude", "default")).toBe("default");

    settings.autoSwitchOnLimit = true;
    const s = session({ id: "lim-1", alive: false, status: "idle" });
    invokeMock.mockResolvedValue({ refusal: null, files: 1, bytes: 100 });
    daemonMock.mockResolvedValueOnce({});
    expect(await autoSwitchLimitedSession(s)).toBe(true);
    expect(daemonMock).toHaveBeenCalledWith("session.set_env_restart", {
      handle: "h-1",
      env: { CLAUDE_CONFIG_DIR: c2.dir },
    });
  });
});

describe("automatic switching at the usage limit", () => {
  const acct = (id: string) => ({ id, agent: "codex", label: id.toUpperCase(), dir: `C:/data/accounts/codex/${id}` }) as const;
  const HOUR = 3600_000;
  const quota = (id: string | null, used: number, resets: number) => setCachedQuota("codex", id, { windows: [{ label: "5h", used_percent: used, resets_at: resets }], at: Date.now() });
  const limited = (id: string, extra = {}) => session({ id, kind: "codex", alive: false, limited: true, ...extra });
  const restarts = () => daemonMock.mock.calls.filter((c) => c[0] === "session.set_env_restart").map((c) => c[1]);

  // Which accounts are used up is remembered between calls, so every test has accounts and sessions of its own.
  const setUp = (...ids: string[]) => {
    settings.accounts = ids.map(acct);
    settings.autoSwitchOnLimit = true;
    invokeMock.mockResolvedValue({ refusal: null, files: 1, bytes: 1 });
    daemonMock.mockResolvedValue({});
  };

  it("continues in the resumed conversation, says where it went and offers the way back", async () => {
    setUp("a1", "a2");
    quota("a1", 100, Date.now() + HOUR);
    quota("a2", 40, Date.now() + HOUR);
    expect(await autoSwitchLimitedSession(limited("s-a", { env: { CODEX_HOME: acct("a1").dir } }))).toBe(true);
    expect(restarts()).toEqual([{ handle: "h-1", env: { CODEX_HOME: acct("a2").dir }, continue: true }]);
    const [text, action] = notifyMock.mock.calls.at(-1)!;
    expect(text).toContain("A1");
    expect(text).toContain("A2");
    expect(action.label).toBe("Switch back");
  });

  it("switches without a message when continuing after a limit is off, and a plain manual switch never sends one", async () => {
    setUp("b1", "b2");
    settings.autoContinue = false;
    quota("b2", 40, Date.now() + HOUR);
    expect(await autoSwitchLimitedSession(limited("s-b", { env: { CODEX_HOME: acct("b1").dir } }))).toBe(true);
    settings.autoContinue = true;
    await switchSessionAccount(limited("s-b2", { env: { CODEX_HOME: acct("b1").dir } }), acct("b2"));
    expect(restarts()).toHaveLength(2);
    for (const r of restarts()) expect(r).not.toHaveProperty("continue");
  });

  it("follows the list order when asked, and leaves out accounts the person excluded", async () => {
    setUp("c1", "c2", "c3");
    for (const [id, used] of [["c2", 70], ["c3", 10]] as const) quota(id, used, Date.now() + HOUR);
    settings.autoSwitchOrder = "list";
    setAutoSwitchAllowed("codex", null, false);
    const env = { CODEX_HOME: acct("c1").dir };
    await autoSwitchLimitedSession(limited("s-c", { env }));
    expect(restarts().at(-1).env).toEqual({ CODEX_HOME: acct("c2").dir });
    setAutoSwitchAllowed("codex", "c2", false);
    expect(autoSwitchAllowed("codex", "c2")).toBe(false);
    await autoSwitchLimitedSession(limited("s-c2", { env }));
    expect(restarts().at(-1).env).toEqual({ CODEX_HOME: acct("c3").dir });
    moveAccountUp("c3");
    expect((settings.accounts as { id: string }[]).map((a) => a.id)).toEqual(["c1", "c3", "c2"]);
  });

  it("with every account used up says so once, looks again when the first comes back, and does not bounce", async () => {
    vi.useFakeTimers();
    try {
      setUp("d1", "d2");
      setAutoSwitchAllowed("codex", null, false);
      const start = Date.now();
      quota("d1", 100, start + 3 * HOUR);
      quota("d2", 100, start + HOUR);
      const s = limited("s-d", { alive: true, env: { CODEX_HOME: acct("d1").dir } });
      sessions["s-d"] = s as unknown as Record<string, unknown>;
      expect(await autoSwitchLimitedSession(s)).toBe(false);
      expect(await autoSwitchLimitedSession(s)).toBe(false);
      expect(notifyMock).toHaveBeenCalledTimes(1);
      expect(restarts()).toHaveLength(0);
      daemonMock.mockImplementation(async (method: string) => {
        if (method === "session.kill") sessions["s-d"] = { ...sessions["s-d"], alive: false };
        return {};
      });
      sendInputMock.mockImplementation(async () => void (sessions["s-d"] = { ...sessions["s-d"], alive: false }));
      await vi.advanceTimersByTimeAsync(HOUR + 31_000);
      expect(restarts()).toEqual([{ handle: "h-1", env: { CODEX_HOME: acct("d2").dir }, continue: true }]);
      // Now d2 is stopped too. d1 is still used up, even if a stale reading says otherwise.
      quota("d1", 0, start + 9 * HOUR);
      quota("d2", 100, start + 6 * HOUR);
      expect(await autoSwitchLimitedSession(limited("s-d2", { env: { CODEX_HOME: acct("d2").dir } }))).toBe(false);
      expect(restarts()).toHaveLength(1);
    } finally {
      vi.clearAllTimers();
      vi.useRealTimers();
    }
  });
});
