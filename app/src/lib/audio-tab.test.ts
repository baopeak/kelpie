import { createRoot, createSignal } from "solid-js";
import { createStore } from "solid-js/store";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Pane, Project, Tab, Workspace } from "./types";

vi.mock("./file-stream", () => ({ openStream: vi.fn(async (_p: unknown, path: string) => ({ url: `s:${path}`, size: 1, mime: "audio/mpeg", close: () => {} })) }));
vi.mock("./ipc", () => ({ listDir: vi.fn(async () => ["a", "b"].map((n) => ({ name: `${n}.mp3`, path: `out/${n}.mp3`, is_dir: false }))) }));

class FakeAudio extends EventTarget {
  static last: FakeAudio;
  paused = true;
  src = "";
  currentTime = 0;
  duration = 10;
  constructor() { super(); FakeAudio.last = this; }
  async play() { this.paused = false; this.dispatchEvent(new Event("play")); }
  pause() { if (!this.paused) { this.paused = true; this.dispatchEvent(new Event("pause")); } }
  load() {}
  removeAttribute() { this.src = ""; }
}
vi.stubGlobal("Audio", FakeAudio);

const { audioPlayer } = await import("./audio-player");
const { fileKey, stopAudioWithItsTab } = await import("./audio-tab");

const project = { id: "p", name: "p", path: "D:\\work\\p" } as Project;
const tab = (id: string, path: string): Tab => ({ id, focus: id, root: { type: "leaf", id: `l${id}`, pane: { id, kind: "file", path } as Pane } });
const settle = () => new Promise((r) => setTimeout(r, 0));

describe("audio and its tab", () => {
  const [state, setState] = createStore<{ projects: Project[]; workspaces: Record<string, Workspace> }>({ projects: [], workspaces: {} });
  const [peeking, setPeeking] = createSignal(false);
  const setTabs = (...tabs: Tab[]) => setState("workspaces", "p", { tabs, activeTab: tabs[0]?.id ?? null, rightPanel: null });
  let dispose = () => {};

  beforeEach(async () => {
    setState({ projects: [project], workspaces: { p: { tabs: [], activeTab: null, rightPanel: null } } });
    setTabs(tab("1", "out/a.mp3"), tab("2", "notes.md"));
    createRoot((d) => { dispose = d; stopAudioWithItsTab(() => state, peeking); });
    await audioPlayer.loadTrack(project, "out/a.mp3", { autoplay: true });
    await settle();
  });
  afterEach(() => { dispose(); audioPlayer.stopAudio(); setPeeking(false); });

  it("keeps playing on a tab switch and stops when the tab closes", async () => {
    setState("workspaces", "p", "activeTab", "2");
    await settle();
    expect(FakeAudio.last.paused).toBe(false);
    setTabs(tab("2", "notes.md"));
    await settle();
    expect(FakeAudio.last.paused).toBe(true);
    expect(audioPlayer.state().track).toBeNull();
  });

  it("still belongs to its tab after moving to another file of the playlist", async () => {
    audioPlayer.nextTrack();
    await settle();
    expect(audioPlayer.state()).toMatchObject({ playing: true, track: { path: "out/b.mp3" }, source: { path: "out/a.mp3" } });
    setTabs(tab("2", "notes.md"));
    await settle();
    expect(audioPlayer.state().track).toBeNull();
  });

  it("does not start the next file by itself", async () => {
    FakeAudio.last.pause();
    FakeAudio.last.dispatchEvent(new Event("ended"));
    await settle();
    expect(audioPlayer.state()).toMatchObject({ playing: false, track: { path: "out/a.mp3" } });
  });

  it("stops with Quick Peek, unless the file moves into a tab", async () => {
    setPeeking(true);
    setTabs();
    await settle();
    expect(audioPlayer.state().playing).toBe(true);
    setPeeking(false);
    setTabs(tab("3", "out/a.mp3"));
    await settle();
    expect(audioPlayer.state().playing).toBe(true);
    setPeeking(true);
    setTabs();
    setPeeking(false);
    await settle();
    expect(audioPlayer.state().track).toBeNull();
  });

  it("matches a file outside the project with the folder it is read from", () => {
    expect(fileKey("D:/work/p", "C:\\music\\x.mp3")).toBe(fileKey("C:\\music", "x.mp3"));
  });
});
