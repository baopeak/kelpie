import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const createSessionMock = vi.fn(async (p: any) => ({ id: "created", kind: p.kind, cwd: p.cwd, ...p }));
const gitStatusMock = vi.fn(async () => ({ files: [] }));

vi.mock("./ipc", () => ({
  createSession: (p: any) => createSessionMock(p),
  gitStatus: () => gitStatusMock(),
  claudeTranscript: vi.fn(async () => []),
  agentLatestSession: vi.fn(async () => null),
  sendInput: vi.fn(async () => {}),
  daemon: vi.fn(async (method: string) =>
    method === "agent.presets"
      ? [
          { id: "claude", label: "Claude Code", bin: "claude", yolo: [], resume_latest: true, acp: [], installed: true, fork: true },
          { id: "codex", label: "Codex", bin: "codex", yolo: [], resume_latest: true, acp: [], installed: true, fork: true },
          { id: "omp", label: "OMP", bin: "omp", yolo: [], resume_latest: true, acp: [], installed: true, fork: false },
        ]
      : undefined,
  ),
}));
vi.mock("./terminal-host", () => ({ disposeView: vi.fn() }));
vi.mock("./worktrees", () => ({ createAgentWorktree: vi.fn(async () => ({ id: "wt", path: "C:/wt", name: "wt" })) }));

let api = 63;
const storeMock = {
  state: { projects: [{ id: "repo", path: "C:/repo", name: "repo" }], settings: { profiles: [] } },
  projectInfo: { repo: { is_repo: true, branch: "main" } } as any,
  sessions: {} as any,
  notify: vi.fn(),
  setSessions: vi.fn(),
  placePane: vi.fn(),
  switchProject: vi.fn(),
  profileLaunch: () => ({ args: [] as string[] }),
  setChatResumer: vi.fn(),
  paneLocation: () => null,
};
vi.mock("./store", () => ({
  store: new Proxy(storeMock, { get: (t, k) => (k === "daemonApi" ? () => api : (t as any)[k]) }),
  sessionLabel: (s: any) => s.name ?? s.kind,
}));

const { forkBlocker, forkMenuItems, forkSession, FORK_API } = await import("./fork");
const { loadAgentPresets } = await import("./agents");
const { forkChat } = await import("../chat/mode-switch");

beforeAll(async () => {
  await loadAgentPresets();
});

beforeEach(() => {
  api = 63;
  createSessionMock.mockClear();
  storeMock.notify.mockClear();
});

const claude = (over: object = {}) =>
  ({
    id: "s1",
    kind: "claude",
    cwd: "C:/repo",
    project_id: "repo",
    agent_session_id: "conv-1",
    args: [],
    env: {},
    chat: false,
    ...over,
  }) as any;

describe("forkBlocker reasons come in order", () => {
  it("an old daemon blocks before anything else", () => {
    api = FORK_API - 1;
    expect(forkBlocker(claude({ remote: { dest: "h" } }), { latest: false, worktree: false })).toContain("daemon");
  });

  it("a session on another machine cannot fork", () => {
    expect(forkBlocker(claude({ remote: { dest: "h", tmux: false } }), { latest: true, worktree: false })).toContain("another machine");
  });

  it("an agent without fork support cannot fork", () => {
    expect(forkBlocker(claude({ kind: "omp" }), { latest: true, worktree: false })).toContain("cannot fork a conversation");
    expect(forkBlocker(claude({ kind: "gemini" }), { latest: true, worktree: false })).toContain("cannot fork a conversation");
  });

  it("an unknown conversation id blocks, named or 'latest'", () => {
    expect(forkBlocker(claude({ agent_session_id: null }), { latest: true, worktree: false })).toContain("Finish one turn first");
    expect(forkBlocker(claude({ agent_session_id: "latest" }), { latest: true, worktree: false })).toContain("Finish one turn first");
  });

  it("a fork away from the latest turn is refused", () => {
    expect(forkBlocker(claude(), { latest: false, worktree: false })).toContain("latest turn");
  });

  it("a worktree fork needs a git repository, and not a detached HEAD", () => {
    expect(forkBlocker(claude(), { latest: true, worktree: true })).toBeNull();
    storeMock.state.projects.push({ id: "plain", path: "C:/plain", name: "plain" } as any);
    expect(forkBlocker(claude({ project_id: "plain" }), { latest: true, worktree: true })).toContain("git repository");
    storeMock.state.projects.push({ id: "wt-src", path: "C:/wt-src", name: "wt-src", parentId: "repo" } as any);
    storeMock.projectInfo["wt-src"] = { is_repo: true, branch: null };
    expect(forkBlocker(claude({ project_id: "wt-src" }), { latest: true, worktree: true })).toContain("detached HEAD");
    storeMock.projectInfo["wt-src"].branch = "feat";
    expect(forkBlocker(claude({ project_id: "wt-src" }), { latest: true, worktree: true })).toBeNull();
  });

  it("a forkable session passes", () => {
    expect(forkBlocker(claude(), { latest: true, worktree: false })).toBeNull();
    expect(forkBlocker(claude({ kind: "codex" }), { latest: true, worktree: false })).toBeNull();
  });
});

describe("forkMenuItems", () => {
  it("both entries are enabled with their explanations when a fork can start", () => {
    const items = forkMenuItems(claude(), true);
    expect(items).toHaveLength(2);
    expect(items[0].label).toBeTruthy();
    expect(items.every((i) => !i.disabled)).toBe(true);
    expect(items[1].title).toContain("not copied");
  });

  it("a codex chat source says it opens in the terminal view", () => {
    const items = forkMenuItems(claude({ kind: "codex", chat: true }), true);
    expect(items[0].disabled).toBeFalsy();
    expect(items[0].title).toContain("terminal");
  });

  it("a blocked fork is disabled and its title says why", () => {
    const items = forkMenuItems(claude({ kind: "omp" }), true);
    expect(items.every((i) => i.disabled)).toBe(true);
    expect(items[0].title).toContain("cannot fork");
    const away = forkMenuItems(claude(), false);
    expect(away[0].disabled).toBe(true);
    expect(away[0].title).toContain("latest turn");
  });
});

describe("forkSession", () => {
  it("a terminal fork creates a session with fork_from, the same args and a (fork) name", async () => {
    const s = claude({ args: ["--model", "haiku"], env: { A: "1" } });
    await forkSession(s, "here");
    expect(createSessionMock).toHaveBeenCalledTimes(1);
    const p = createSessionMock.mock.calls[0][0];
    expect(p.fork_from).toBe("s1");
    expect(p.args).toEqual(["--model", "haiku"]);
    expect(p.env).toEqual({ A: "1" });
    expect(p.name).toContain("(fork)");
    expect(p.project_id).toBe("repo");
    expect(p.cwd).toBe("C:/repo");
    expect(storeMock.placePane).toHaveBeenCalledWith("repo", expect.objectContaining({ kind: "terminal" }), "tab");
  });

  it("a codex chat source forks into the terminal with the profile's args", async () => {
    storeMock.profileLaunch = () => ({ args: ["-c", "model=\"x\""] });
    await forkSession(claude({ kind: "codex", chat: true }), "here");
    const p = createSessionMock.mock.calls[0][0];
    expect(p.fork_from).toBe("s1");
    expect(p.chat_argv).toBeUndefined();
    expect(p.args).toEqual(["-c", "model=\"x\""]);
  });

  it("a failure notifies and does not throw", async () => {
    createSessionMock.mockRejectedValueOnce(new Error("nope"));
    await forkSession(claude(), "here");
    expect(storeMock.notify).toHaveBeenCalledWith(expect.stringContaining("nope"), undefined, 8000);
  });
});

describe("forkChat (claude chat sources)", () => {
  it("carries fork_from and no --resume of the app's own in the chat argv", async () => {
    createSessionMock.mockClear();
    await forkChat(claude({ chat: true }), { cwd: "C:/repo", projectId: "repo", name: "n" });
    expect(createSessionMock).toHaveBeenCalledTimes(1);
    const p = createSessionMock.mock.calls[0][0];
    expect(p.fork_from).toBe("s1");
    expect(p.agent_session_id).toBeUndefined();
    expect(p.chat_argv[0]).toBe("claude");
    expect(p.chat_argv).not.toContain("--resume");
    expect(storeMock.placePane).toHaveBeenCalledWith("repo", expect.objectContaining({ kind: "chat" }), "tab");
  });
});
