import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionInfo } from "./types";

const {
  daemon,
  resumeSession,
  resumable,
  notify,
  confirmDialog,
  reloadChatSession,
  checkOutOfBandSignIns,
  refreshAccountQuotas,
  accountsOf,
  activeAccount,
  sessions,
} = vi.hoisted(() => ({
  daemon: vi.fn(async (_method: string, _params?: Record<string, unknown>) => ({})),
  resumeSession: vi.fn(async () => {}),
  resumable: vi.fn(() => true),
  notify: vi.fn(),
  confirmDialog: vi.fn(async () => true),
  reloadChatSession: vi.fn(async () => true),
  checkOutOfBandSignIns: vi.fn(async () => {}),
  refreshAccountQuotas: vi.fn(async () => {}),
  accountsOf: vi.fn((): { id: string }[] => []),
  activeAccount: vi.fn((): { id: string } | null => null),
  sessions: {} as Record<string, SessionInfo>,
}));

vi.mock("./store", () => ({
  store: { sessions, resumeSession, resumable, notify, revealSession: vi.fn(), newSession: vi.fn(), profileLaunch: vi.fn(() => ({})) },
  sessionLabel: (s: SessionInfo) => s.name || s.kind,
}));
vi.mock("./ipc", () => ({ daemon, redact: vi.fn(async (s: string) => s) }));
vi.mock("./quick-commands", () => ({ typeInto: vi.fn() }));
vi.mock("./confirm-dialog", () => ({ confirmDialog }));
vi.mock("../chat/mode-switch", () => ({ getController: vi.fn(), reloadChatSession }));
vi.mock("./accounts", () => ({
  accountsOf,
  activeAccount,
  checkOutOfBandSignIns,
  refreshAccountQuotas,
  isSwapAgent: (k: string) => k === "agy" || k === "devin",
  isQuotaAccountAgent: (k: string) => ["claude", "codex", "agy", "devin"].includes(k),
}));

import { canReloadAgent, reloadAgentSession, reloadAgentSessions } from "./agent-actions";

const makeSession = (overrides: Partial<SessionInfo> = {}): SessionInfo => ({
  id: "s1",
  handle: 7,
  project_id: "p1",
  name: "Claude 1",
  kind: "claude",
  cwd: "D:/proj",
  args: [],
  env: {},
  agent_session_id: "conv-1",
  model: null,
  created_at: 1000,
  title: null,
  status: "idle",
  unread: false,
  alive: true,
  exit_code: null,
  pid: 123,
  cols: 120,
  rows: 32,
  seq: 1,
  chat: false,
  last_activity: 1000,
  interrupted: false,
  ...overrides,
});

beforeEach(() => {
  vi.clearAllMocks();
  for (const k of Object.keys(sessions)) delete sessions[k];
  resumable.mockReturnValue(true);
  confirmDialog.mockResolvedValue(true);
  reloadChatSession.mockResolvedValue(true);
  accountsOf.mockReturnValue([]);
  activeAccount.mockReturnValue(null);
});

describe("canReloadAgent", () => {
  it("allows coding CLIs and excludes shells, custom commands, and side questions", () => {
    expect(canReloadAgent(makeSession({ kind: "claude" }))).toBe(true);
    expect(canReloadAgent(makeSession({ kind: "codex" }))).toBe(true);
    expect(canReloadAgent(makeSession({ kind: "gemini" }))).toBe(true);
    expect(canReloadAgent(makeSession({ kind: "agy" }))).toBe(true);
    expect(canReloadAgent(makeSession({ kind: "shell" }))).toBe(false);
    expect(canReloadAgent(makeSession({ kind: "custom" }))).toBe(false);
    expect(canReloadAgent(makeSession({ kind: "claude", side: true }))).toBe(false);
  });
});

describe("reloadAgentSession", () => {
  it("kills a running terminal coding CLI, resumes it in place, and refreshes quota", async () => {
    const s = makeSession({ id: "s1", kind: "claude", alive: true });
    sessions[s.id] = s;
    daemon.mockImplementation(async (method: string) => {
      if (method === "session.kill") sessions[s.id] = { ...s, alive: false };
      return {};
    });
    const ok = await reloadAgentSession(s);
    expect(ok).toBe(true);
    expect(daemon).toHaveBeenCalledWith("session.kill", { handle: 7 });
    expect(resumeSession).toHaveBeenCalledWith("s1");
    expect(refreshAccountQuotas).toHaveBeenCalledWith("claude", true);
    expect(notify).toHaveBeenCalledWith("Reloaded Claude 1 with fresh auth (kept conversation).");
  });

  it("syncs out-of-band CLI logins before restarting a swap agent (agy/devin)", async () => {
    const s = makeSession({ id: "s2", kind: "agy", name: "Antigravity", alive: false, agent_session_id: null });
    sessions[s.id] = s;
    resumable.mockReturnValue(false);
    const ok = await reloadAgentSession(s);
    expect(ok).toBe(true);
    expect(checkOutOfBandSignIns).toHaveBeenCalledWith(true);
    expect(daemon).not.toHaveBeenCalled();
    expect(resumeSession).toHaveBeenCalledWith("s2");
    expect(notify).toHaveBeenCalledWith("Reloaded Antigravity with fresh auth.");
  });

  it("updates KELPIE_ACCOUNT via session.update when swap accounts exist and the active account changed", async () => {
    accountsOf.mockReturnValue([{ id: "ag2" }]);
    activeAccount.mockReturnValue({ id: "ag2" });
    const s = makeSession({ id: "s2b", handle: 19, kind: "agy", alive: false, env: { KELPIE_ACCOUNT: "ag1" } });
    sessions[s.id] = s;
    const ok = await reloadAgentSession(s);
    expect(ok).toBe(true);
    expect(daemon).toHaveBeenCalledWith("session.update", { handle: 19, kelpie_account: "ag2" });
    expect(resumeSession).toHaveBeenCalledWith("s2b");
  });

  it("delegates chat sessions to reloadChatSession without killing directly", async () => {
    const s = makeSession({ id: "s3", kind: "codex", chat: true, alive: true });
    sessions[s.id] = s;
    const ok = await reloadAgentSession(s);
    expect(ok).toBe(true);
    expect(reloadChatSession).toHaveBeenCalledWith("s3", { confirm: false });
    expect(resumeSession).not.toHaveBeenCalled();
  });

  it("aborts when the user cancels reloading a working session", async () => {
    const s = makeSession({ id: "s4", status: "working", alive: true });
    sessions[s.id] = s;
    confirmDialog.mockResolvedValue(false);
    const ok = await reloadAgentSession(s);
    expect(ok).toBe(false);
    expect(daemon).not.toHaveBeenCalled();
    expect(resumeSession).not.toHaveBeenCalled();
  });
});

describe("reloadAgentSessions", () => {
  it("reloads every live session of the given agent kind", async () => {
    const a = makeSession({ id: "a", handle: 1, kind: "codex", alive: true });
    const b = makeSession({ id: "b", handle: 2, kind: "codex", alive: true });
    const c = makeSession({ id: "c", handle: 3, kind: "claude", alive: true });
    sessions.a = a;
    sessions.b = b;
    sessions.c = c;
    daemon.mockImplementation(async (method: string, params?: { handle?: number }) => {
      if (method === "session.kill") {
        for (const k of Object.keys(sessions)) {
          if (sessions[k].handle === params?.handle) sessions[k] = { ...sessions[k], alive: false };
        }
      }
      return {};
    });
    const count = await reloadAgentSessions("codex", { confirm: false });
    expect(count).toBe(2);
    expect(resumeSession).toHaveBeenCalledTimes(2);
    expect(resumeSession).toHaveBeenCalledWith("a");
    expect(resumeSession).toHaveBeenCalledWith("b");
  });
});
