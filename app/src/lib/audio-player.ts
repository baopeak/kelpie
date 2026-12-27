// Persistent global background audio engine decoupled from tab/project mounts.
// Switching tabs or projects never interrupts playback; closing the tab it was opened from stops it (see `audio-tab.ts`).
import { createRoot, createSignal } from "solid-js";
import { openStream } from "./file-stream";
import * as ipc from "./ipc";
import { mediaKind } from "./media-kind";
import { isOutsideFile, outsideParts } from "./outside-file";
import { basename } from "./platform";
import { isRemote } from "./remote";
import type { DirEntry, Project } from "./types";

export interface AudioTrack {
  project: Project;
  path: string;
  name: string;
  size?: number;
  mime?: string;
}

export interface AudioState {
  track: AudioTrack | null;
  /** The file whose tab started playback. Moving through the folder playlist changes `track`, not this. */
  source: { project: Project; path: string } | null;
  queue: string[];
  playing: boolean;
  loading: boolean;
  error: string;
  currentTime: number;
  duration: number;
  volume: number;
  muted: boolean;
  rate: number;
  loop: boolean;
}

export function formatAudioTime(secs: number): string {
  if (!Number.isFinite(secs) || secs < 0) return "0:00";
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function parentFolderOf(path: string): string {
  const clean = path.replace(/\\/g, "/");
  const idx = clean.lastIndexOf("/");
  return idx > 0 ? clean.slice(0, idx) : "";
}

export function filterAudioQueue(entries: Pick<DirEntry, "name" | "path" | "is_dir">[], outsideRoot?: string): string[] {
  return entries
    .filter((e) => !e.is_dir && mediaKind(e.name) === "audio")
    .map((e) => (outsideRoot ? `${outsideRoot}/${e.name}` : e.path));
}

export function nextTrackPath(queue: string[], currentPath: string, delta: -1 | 1): string | null {
  if (queue.length < 2) return null;
  const norm = (p: string) => p.replace(/\\/g, "/");
  const idx = queue.findIndex((p) => norm(p) === norm(currentPath));
  if (idx < 0) return null;
  return queue[(idx + delta + queue.length) % queue.length] ?? null;
}

type StreamHandle = { url: string; size: number; mime: string; close: () => void };

function createAudioPlayer() {
  const [state, setState] = createSignal<AudioState>({
    track: null,
    source: null,
    queue: [],
    playing: false,
    loading: false,
    error: "",
    currentTime: 0,
    duration: 0,
    volume: 1,
    muted: false,
    rate: 1,
    loop: false,
  });

  let audio: HTMLAudioElement | null = null;
  let stream: StreamHandle | null = null;
  let loadSeq = 0;

  const patch = (next: Partial<AudioState>) => setState((prev) => ({ ...prev, ...next }));

  function ensureEl(): HTMLAudioElement | null {
    if (typeof Audio === "undefined") return null;
    if (audio) return audio;
    const el = new Audio();
    el.preload = "metadata";
    el.addEventListener("play", () => {
      patch({ playing: true, error: "" });
      syncMediaSession();
    });
    el.addEventListener("pause", () => {
      patch({ playing: false });
      syncMediaSession();
    });
    el.addEventListener("loadedmetadata", () => {
      patch({ duration: Number.isFinite(el.duration) ? el.duration : 0, loading: false });
    });
    el.addEventListener("timeupdate", () => {
      patch({ currentTime: el.currentTime });
    });
    el.addEventListener("ended", () => {
      if (state().loop) {
        el.currentTime = 0;
        void el.play().catch(() => {});
        return;
      }
      patch({ playing: false });
    });
    el.addEventListener("error", () => {
      patch({ playing: false, loading: false, error: "Could not decode this audio file." });
    });
    audio = el;
    return el;
  }

  function syncMediaSession() {
    if (typeof navigator === "undefined" || !("mediaSession" in navigator)) return;
    const s = state();
    try {
      if (s.track && typeof MediaMetadata !== "undefined") {
        navigator.mediaSession.metadata = new MediaMetadata({
          title: s.track.name,
          artist: s.track.project.name,
          album: parentFolderOf(s.track.path) || s.track.project.name,
        });
      }
      navigator.mediaSession.playbackState = s.track ? (s.playing ? "playing" : "paused") : "none";
      navigator.mediaSession.setActionHandler("play", () => void togglePlay(true));
      navigator.mediaSession.setActionHandler("pause", () => void togglePlay(false));
      navigator.mediaSession.setActionHandler("previoustrack", () => void prevTrack());
      navigator.mediaSession.setActionHandler("nexttrack", () => void nextTrack());
      navigator.mediaSession.setActionHandler("seekto", (d) => {
        if (d.seekTime != null) seek(d.seekTime);
      });
    } catch {
      /* ignore unsupported MediaSession handlers */
    }
  }

  function closeStream() {
    stream?.close();
    stream = null;
  }

  async function refreshQueue(project: Project, path: string, seq: number) {
    if (isRemote(project)) return;
    const outside = isOutsideFile(path);
    const root = outside ? outsideParts(path).root : project.path;
    const dir = outside ? "" : parentFolderOf(path);
    try {
      const entries = await ipc.listDir(root, dir);
      if (seq !== loadSeq) return;
      const q = filterAudioQueue(entries, outside ? root : undefined);
      patch({ queue: q.length ? q : [path] });
    } catch {
      if (seq === loadSeq) patch({ queue: [path] });
    }
  }

  async function loadTrack(
    project: Project,
    path: string,
    opts: { autoplay?: boolean; startTime?: number; keepSource?: boolean } = {},
  ) {
    const cur = state();
    const sameTrack = cur.track?.project.id === project.id && cur.track.project.path === project.path && cur.track.path === path;
    if (!opts.keepSource) patch({ source: { project, path } });
    if (sameTrack && audio && stream) {
      if (opts.startTime != null && Number.isFinite(opts.startTime)) audio.currentTime = opts.startTime;
      if (opts.autoplay) void audio.play().catch(() => {});
      return;
    }
    const seq = ++loadSeq;
    const el = ensureEl();
    if (isRemote(project)) {
      patch({ track: { project, path, name: basename(path) }, loading: false, error: "Playing audio from an SSH host is not supported yet." });
      return;
    }
    if (el) el.pause();
    closeStream();
    patch({
      track: { project, path, name: basename(path) },
      loading: true,
      playing: false,
      error: "",
      currentTime: opts.startTime ?? 0,
      duration: 0,
    });
    void refreshQueue(project, path, seq);
    try {
      const opened = await openStream(project, path);
      if (seq !== loadSeq) {
        opened.close();
        return;
      }
      stream = opened;
      patch({
        track: { project, path, name: basename(path), size: opened.size, mime: opened.mime },
        loading: false,
      });
      if (el) {
        el.src = opened.url;
        el.volume = state().volume;
        el.muted = state().muted;
        el.playbackRate = state().rate;
        el.loop = state().loop;
        if (opts.startTime && opts.startTime > 0) {
          const seekOnce = () => {
            el.currentTime = opts.startTime!;
            el.removeEventListener("loadedmetadata", seekOnce);
          };
          el.addEventListener("loadedmetadata", seekOnce);
        }
        if (opts.autoplay) {
          await el.play().catch((e) => patch({ error: String(e) }));
        }
      }
      syncMediaSession();
    } catch (e) {
      if (seq === loadSeq) patch({ loading: false, error: String(e) });
    }
  }

  function togglePlay(forcePlay?: boolean) {
    const el = ensureEl();
    if (!el || !state().track) return;
    const wantPlay = forcePlay ?? el.paused;
    if (wantPlay) void el.play().catch((e) => patch({ error: String(e) }));
    else el.pause();
  }

  function seek(seconds: number) {
    const el = ensureEl();
    if (!el) return;
    const clamped = Math.max(0, Math.min(seconds, Number.isFinite(el.duration) ? el.duration : seconds));
    el.currentTime = clamped;
    patch({ currentTime: clamped });
  }

  function setVolume(vol: number) {
    const v = Math.max(0, Math.min(1, vol));
    if (audio) {
      audio.volume = v;
      if (v > 0 && audio.muted) audio.muted = false;
    }
    patch({ volume: v, muted: v === 0 ? true : false });
  }

  function toggleMute() {
    const muted = !state().muted;
    if (audio) audio.muted = muted;
    patch({ muted });
  }

  function setRate(rate: number) {
    const r = Math.max(0.5, Math.min(2.5, rate));
    if (audio) audio.playbackRate = r;
    patch({ rate: r });
  }

  function toggleLoop() {
    const loop = !state().loop;
    if (audio) audio.loop = loop;
    patch({ loop });
  }

  /** Plays a file of the folder playlist, still on behalf of the tab that started playback. */
  function playFromQueue(path: string) {
    const track = state().track;
    if (track) void loadTrack(track.project, path, { autoplay: true, keepSource: true });
  }

  function prevTrack() {
    const s = state();
    if (!s.track) return;
    if (s.currentTime > 3) {
      seek(0);
      return;
    }
    const prev = nextTrackPath(s.queue, s.track.path, -1);
    if (prev) playFromQueue(prev);
  }

  function nextTrack() {
    const s = state();
    if (!s.track) return;
    const next = nextTrackPath(s.queue, s.track.path, 1);
    if (next) playFromQueue(next);
  }

  function stopAudio() {
    loadSeq++;
    if (audio) {
      audio.pause();
      audio.removeAttribute("src");
      audio.load();
    }
    closeStream();
    patch({ track: null, source: null, queue: [], playing: false, loading: false, error: "", currentTime: 0, duration: 0 });
    syncMediaSession();
  }

  return {
    state,
    loadTrack,
    togglePlay,
    seek,
    setVolume,
    toggleMute,
    setRate,
    toggleLoop,
    playFromQueue,
    prevTrack,
    nextTrack,
    stopAudio,
  };
}

export const audioPlayer = createRoot(createAudioPlayer);
