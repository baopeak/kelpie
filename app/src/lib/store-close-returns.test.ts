// Closing a tab or a pane goes back to where the person was before it, in the real store. The owner's report: a video opened with
// Ctrl+click and closed again left the keyboard in the last session of the list, and the next message went to the wrong one.
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-notification", () => ({ isPermissionGranted: vi.fn(), requestPermission: vi.fn(), sendNotification: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));
vi.mock("./ipc");
vi.mock("./terminal-host", () => ({ disposeView: vi.fn(), peekView: vi.fn(), resetStreams: vi.fn(), setInputFanout: vi.fn() }));
vi.mock("./browser", () => ({ closeBrowser: vi.fn() }));

let P: string;
let store: typeof import("./store").store;

beforeEach(async () => {
  vi.resetModules();
  (globalThis as any).window = globalThis;
  (globalThis as any).requestAnimationFrame = (run: () => void) => setTimeout(run, 0);
  const ipc = vi.mocked(await import("./ipc"));
  // What a call answers plays no part here.
  for (const fn of Object.values(ipc)) if (vi.isMockFunction(fn)) fn.mockResolvedValue(undefined as never);
  ipc.loadState.mockResolvedValue({ state: null, restored: false, damaged_copy: null });
  ipc.saveState.mockResolvedValue(undefined);
  ipc.listSessions.mockResolvedValue([]);
  ipc.canonicalPath.mockImplementation(async (p: string) => p);
  ipc.gitBranchInfo.mockResolvedValue({ is_repo: false } as any);
  ipc.platformInfo.mockResolvedValue({ api: 13, version: "0.1.5", security: 1, os: "windows", home: "", data_dir: "", e2e: false } as any);
  ipc.onEvent.mockResolvedValue(() => {});
  ipc.daemon.mockImplementation((async (method: string) => (method === "daemon.info" ? { api: 13, version: "0.1.5", security: 1, exe: "C:/k/kelpied.exe" } : [])) as any);
  ({ store } = await import("./store"));
  await store.init();
  P = store.addProject("D:/p") as string;
  store.switchProject(P);
});

const tab = (id: string) => store.addTab(P, { id, kind: "terminal", sessionId: `s-${id}` } as any);
const active = () => store.activeTab(P)!;
const closeActive = () => store.closePane(P, active().id, active().focus);

describe("closing what was opened", () => {
  it("returns from a file to the tab it was opened from, not to the last one", async () => {
    const [a] = [tab("a"), tab("b"), tab("c")];
    store.selectTab(P, a.id);
    store.openFile(P, "out/video.mp4");
    expect(active().preview).toBe(true);
    await closeActive();
    expect(active().id).toBe(a.id);
  });

  it("does so when the preview tab was already there, opened from another tab", async () => {
    const [a, b] = [tab("a"), tab("b"), tab("c")];
    store.selectTab(P, a.id);
    store.openFile(P, "out/one.mp4");
    store.selectTab(P, b.id);
    store.openFile(P, "out/two.mp4");
    await closeActive();
    expect(active().id).toBe(b.id);
    await store.closePane(P, b.id, "b");
    expect(active().id, "and one step further back").toBe(a.id);
  });

  it("keeps the pane that had the keyboard in a split, and goes back to it from a pane beside it", async () => {
    const t = tab("a");
    store.placePane(P, { id: "a2", kind: "terminal", sessionId: "s-a2" } as any, "down");
    store.placePane(P, { id: "a3", kind: "terminal", sessionId: "s-a3" } as any, "down");
    store.focusPane(P, t.id, "a2");
    store.openFile(P, "out/video.mp4");
    await closeActive();
    expect([active().id, active().focus]).toEqual([t.id, "a2"]);
    store.placePane(P, { id: "side", kind: "file", path: "x.md" } as any, "right");
    await store.closePane(P, t.id, "side");
    expect(active().focus).toBe("a2");
  });

  it("leaves the active tab alone when another one is closed", async () => {
    const [a, b, c] = [tab("a"), tab("b"), tab("c")];
    store.selectTab(P, a.id);
    await store.closePane(P, c.id, "c");
    expect(active().id).toBe(a.id);
    await closeActive();
    expect(active().id).toBe(b.id);
  });
});
