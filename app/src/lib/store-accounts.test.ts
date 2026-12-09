// startSession in the real store: a swap agent (devin) on a local target activates its account
// before the session is created — never for a remote target — and a refusal starts nothing.
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-notification", () => ({ isPermissionGranted: vi.fn(), requestPermission: vi.fn(), sendNotification: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));
vi.mock("./ipc");
vi.mock("./terminal-host", () => ({ disposeView: vi.fn(), peekView: vi.fn(), resetStreams: vi.fn(), setInputFanout: vi.fn() }));
vi.mock("./browser", () => ({ closeBrowser: vi.fn() }));

const invokeMock = vi.fn(async (cmd: string, _args?: unknown) => (cmd === "ssh_session_env" ? {} : null));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (cmd: string, args: unknown) => invokeMock(cmd, args) }));

const devinAccount = { id: "dw", agent: "devin", label: "Work", dir: "C:/data/accounts/devin/dw" };

async function boot(settings: object) {
  vi.resetModules();
  (globalThis as any).window = globalThis;
  const ipc = vi.mocked(await import("./ipc"));
  const state = {
    version: 3,
    projects: [{ id: "p1", path: "C:/repo", name: "repo" }],
    settings,
  };
  ipc.loadState.mockResolvedValue({ state, restored: false, damaged_copy: null });
  ipc.saveState.mockResolvedValue(undefined);
  ipc.listSessions.mockResolvedValue([]);
  ipc.platformInfo.mockResolvedValue({ api: 99, version: "0.1.5", security: 1, os: "windows", home: "", data_dir: "", e2e: false } as any);
  ipc.onEvent.mockImplementation((async () => () => {}) as any);
  // Every other ipc call resolves to nothing in particular; the ones a test cares about are set below.
  for (const fn of Object.values(ipc) as any[]) {
    if (typeof fn?.mockResolvedValue === "function" && !fn.getMockImplementation()) fn.mockResolvedValue(undefined);
  }
  ipc.canonicalPath.mockImplementation((async (p: string) => p) as any);
  ipc.daemon.mockImplementation((async (method: string) => (method === "daemon.info" ? { api: 99, version: "0.1.5", security: 1, exe: "C:/k/kelpied.exe" } : undefined)) as any);
  ipc.createSession.mockImplementation((async (p: any) => ({ id: "s-new", alive: true, ...p })) as any);
  const { store } = await import("./store");
  await store.init();
  return { store, ipc };
}

beforeEach(() => {
  vi.clearAllMocks();
  invokeMock.mockImplementation(async (cmd: string) => (cmd === "ssh_session_env" ? {} : null));
});

describe("startSession activates a swap agent's account before launch", () => {
  it("activates the active account on a local target, then starts with the label and in-process args", async () => {
    const { store, ipc } = await boot({ profiles: [], accounts: [devinAccount], activeAccounts: { devin: "dw" } });
    const info = await store.startSession("p1", "devin");
    expect(info?.id).toBe("s-new");
    expect(invokeMock).toHaveBeenCalledWith("account_activate", { agent: "devin", id: "dw" });
    const args = ipc.createSession.mock.calls[0][0];
    expect(args.env?.KELPIE_ACCOUNT).toBe("dw");
    expect(args.args?.slice(0, 2)).toEqual(["--process-model", "in-process"]);
    // The pointer follows the account the session started on.
    expect(store.state.settings.activeAccounts.devin).toBe("dw");
  });

  it("never activates for a remote target, and the session carries no account label", async () => {
    const { store, ipc } = await boot({
      profiles: [],
      accounts: [devinAccount],
      activeAccounts: { devin: "dw" },
    });
    const target = { dest: "box", path: "/srv/repo", host: {}, agents: [] };
    const info = await store.startSession("p1", "devin", { target } as never);
    expect(info?.id).toBe("s-new");
    expect(invokeMock.mock.calls.filter(([c]) => c === "account_activate")).toHaveLength(0);
    expect(ipc.createSession.mock.calls[0][0].env?.KELPIE_ACCOUNT).toBeUndefined();
  });

  it("a refusal starts nothing", async () => {
    invokeMock.mockImplementation(async (cmd: string) => {
      if (cmd === "account_activate") throw "Close Antigravity first";
      return null;
    });
    const { store, ipc } = await boot({ profiles: [], accounts: [devinAccount], activeAccounts: { devin: "dw" } });
    const info = await store.startSession("p1", "devin");
    expect(info).toBeUndefined();
    expect(ipc.createSession).not.toHaveBeenCalled();
    expect(store.toast()?.text ?? "").toContain("Close Antigravity");
  });

  it("without any devin account the machine store is never touched", async () => {
    const { store, ipc } = await boot({ profiles: [], accounts: [] });
    const info = await store.startSession("p1", "devin");
    expect(info?.id).toBe("s-new");
    expect(invokeMock.mock.calls.filter(([c]) => c === "account_activate")).toHaveLength(0);
    expect(ipc.createSession.mock.calls[0][0].args).toEqual([]);
  });
});
