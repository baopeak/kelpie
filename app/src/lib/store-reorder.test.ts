// reorderProject in the real store: a project lands before or after a sibling of its own level, a drop on
// another level changes nothing, and a repo's worktrees stay with it (they render under it either way).
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-notification", () => ({ isPermissionGranted: vi.fn(), requestPermission: vi.fn(), sendNotification: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));
vi.mock("./ipc");
vi.mock("./terminal-host", () => ({ disposeView: vi.fn(), peekView: vi.fn(), resetStreams: vi.fn(), setInputFanout: vi.fn() }));
vi.mock("./browser", () => ({ closeBrowser: vi.fn() }));

const project = (id: string, parentId?: string) => ({ id, name: id, path: `C:/w/${id}`, color: "#fff", parentId });
let saved: any;

async function boot() {
  vi.resetModules();
  (globalThis as any).window = globalThis;
  const ipc = await import("./ipc");
  const m = vi.mocked(ipc);
  m.loadState.mockResolvedValue({ state: saved, restored: false, damaged_copy: null });
  m.saveState.mockResolvedValue(undefined);
  m.stateBackup.mockResolvedValue(null);
  m.listSessions.mockResolvedValue([]);
  m.platformInfo.mockResolvedValue({ api: 13, version: "0.1.5", security: 1, os: "windows", home: "", data_dir: "", e2e: false } as any);
  m.canonicalPath.mockImplementation(async (p: string) => p);
  m.gitBranchInfo.mockResolvedValue({ is_repo: true, branch: "main", dirty: false, ahead: 0, behind: 0 } as any);
  m.onEvent.mockImplementation(async () => () => {});
  m.daemon.mockImplementation((async () => []) as any);
  const { store } = await import("./store");
  await store.init();
  return store;
}

beforeEach(() => {
  saved = {
    version: 3,
    projects: [project("a"), project("wa1", "a"), project("wa2", "a"), project("b"), project("c"), project("wc1", "c")],
    activeProject: "a", workspaces: {}, settings: {}, recent: [], collapsed: {}, keymap: {}, approvedSetups: {},
    hibernated: [], inbox: [], floating: { sessions: [], active: null, open: false },
  };
});

const ids = (store: any) => store.state.projects.map((p: any) => p.id);

describe("reorderProject", () => {
  it("moves a top-level project before a sibling", async () => {
    const store = await boot();
    store.reorderProject("c", "a", "before");
    expect(ids(store)).toEqual(["c", "a", "wa1", "wa2", "b", "wc1"]);
  });

  it("moves a top-level project after a sibling", async () => {
    const store = await boot();
    store.reorderProject("a", "b", "after");
    expect(ids(store)).toEqual(["wa1", "wa2", "b", "a", "c", "wc1"]);
  });

  it("moves a worktree among its own siblings only", async () => {
    const store = await boot();
    store.reorderProject("wa2", "wa1", "before");
    expect(ids(store)).toEqual(["a", "wa2", "wa1", "b", "c", "wc1"]);
  });

  it("ignores a drop on another level", async () => {
    const store = await boot();
    store.reorderProject("b", "wa1", "before");
    expect(ids(store)).toEqual(["a", "wa1", "wa2", "b", "c", "wc1"]);
  });

  it("ignores a drop on itself", async () => {
    const store = await boot();
    store.reorderProject("b", "b", "after");
    expect(ids(store)).toEqual(["a", "wa1", "wa2", "b", "c", "wc1"]);
  });

  it("keeps a repo's worktrees under it: only the row moves, the children still belong to it", async () => {
    const store = await boot();
    store.reorderProject("a", "c", "after");
    expect(ids(store)).toEqual(["wa1", "wa2", "b", "c", "a", "wc1"]);
    expect(store.state.projects.find((p: any) => p.id === "wa1")?.parentId).toBe("a");
  });
});
