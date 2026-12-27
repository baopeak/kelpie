// Plays video and audio in the file pane, fed by the kelpie-file byte stream.
// Audio uses the global persistent `audioPlayer` so music/voiceovers keep playing across tab
// and project switches, until the tab is closed. Video supports Picture-in-Picture,
// playback speed, frame-step (`,` / `.`), background-audio handoff, and auto-loaded sibling
// `.srt`/`.vtt` subtitles.
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { audioPlayer, formatAudioTime, parentFolderOf } from "../lib/audio-player";
import { fileKey } from "../lib/audio-tab";
import { openStream } from "../lib/file-stream";
import { t } from "../lib/i18n";
import { fileOpenDefault, listDir, readFile } from "../lib/ipc";
import { mediaKind } from "../lib/media-kind";
import { isOutsideFile, outsideParts } from "../lib/outside-file";
import { basename } from "../lib/platform";
import { isRemote } from "../lib/remote";
import { srtToVtt } from "../lib/subtitles";
import type { Project } from "../lib/types";
import { Icon } from "./icons";
import { LoadBar } from "./load-bar";

const sizeText = (bytes: number) => (bytes >= 1 << 20 ? `${(bytes / (1 << 20)).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`);
const RATES = [0.5, 0.75, 1, 1.25, 1.5, 2];

type Stream = { url: string; size: number; mime: string; close: () => void };

function stripExt(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(0, dot) : name;
}

export default function MediaView(props: { project: Project; path: string }) {
  const kind = () => mediaKind(props.path) ?? "video";
  const name = () => basename(props.path);

  return (
    <Show
      when={kind() === "video"}
      fallback={<AudioPane project={props.project} path={props.path} name={name()} />}
    >
      <VideoPane project={props.project} path={props.path} name={name()} />
    </Show>
  );
}

function AudioPane(props: { project: Project; path: string; name: string }) {
  const s = audioPlayer.state;
  // The tab stays the player's own while the folder playlist moves to another file.
  const isCurrent = createMemo(() => {
    const source = s().source;
    return !!source && fileKey(source.project.path, source.path) === fileKey(props.project.path, props.path);
  });
  const shownName = () => (isCurrent() && s().track?.name) || props.name;

  // Load track into persistent background engine (without interrupting if already playing this track).
  // Only when the pane opens a file: stopping from the mini-player must not load it again. Looking at another audio file
  // leaves the one that is playing alone, until Play is pressed here.
  createEffect(on(() => fileKey(props.project.path, props.path), (key) => {
    if (isRemote(props.project) || isCurrent()) return;
    const { track, playing } = s();
    if (!playing || (track && fileKey(track.project.path, track.path) === key)) void audioPlayer.loadTrack(props.project, props.path, { autoplay: false });
  }));

  const info = () => {
    if (!isCurrent()) return "";
    const parts = [
      s().duration > 0 ? formatAudioTime(s().duration) : "",
      s().track?.size ? sizeText(s().track!.size!) : "",
    ];
    return parts.filter(Boolean).join(" · ");
  };

  return (
    <div class="media-view">
      <Show when={isRemote(props.project)}>
        <div class="media-note">{t("Playing media from an SSH host is not supported yet.")}</div>
      </Show>
      <LoadBar when={!isRemote(props.project) && isCurrent() && s().loading} />
      <Show when={!isRemote(props.project)}>
        <Show when={isCurrent() && s().error}>
          <div class="media-note">
            <p>{s().error}</p>
            <button class="media-open-default" onClick={() => void fileOpenDefault(props.project.path, props.path)}>
              {t("Open with default app")}
            </button>
          </div>
        </Show>
        <div class="media-audio-card">
          <div class="media-audio-badge">
            <Icon name="music" size={14} />
            <span>{t("Keeps playing when you switch tabs — closing this tab stops it")}</span>
          </div>
          <div class="media-audio-name" title={(isCurrent() && s().track?.path) || props.path}>{shownName()}</div>
          <div class="media-audio-seek">
            <span>{isCurrent() ? formatAudioTime(s().currentTime) : "0:00"}</span>
            <input
              type="range"
              min="0"
              max={Math.max(1, isCurrent() ? s().duration || 1 : 1)}
              step="0.2"
              value={isCurrent() ? s().currentTime : 0}
              onInput={(e) => isCurrent() && audioPlayer.seek(Number(e.currentTarget.value))}
            />
            <span>{isCurrent() ? formatAudioTime(s().duration) : "0:00"}</span>
          </div>
          <div class="media-audio-controls">
            <Show when={isCurrent() && s().queue.length > 1}>
              <button type="button" class="icon-btn" title={t("Previous track")} onClick={() => audioPlayer.prevTrack()}>
                <Icon name="left" size={15} />
              </button>
            </Show>
            <button
              type="button"
              class="btn media-play-main"
              onClick={() => {
                if (isCurrent()) audioPlayer.togglePlay();
                else void audioPlayer.loadTrack(props.project, props.path, { autoplay: true });
              }}
            >
              <Icon name={isCurrent() && s().playing ? "pause" : "play"} size={14} />
              {isCurrent() && s().playing ? t("Pause") : t("Play")}
            </button>
            <Show when={isCurrent() && s().queue.length > 1}>
              <button type="button" class="icon-btn" title={t("Next track")} onClick={() => audioPlayer.nextTrack()}>
                <Icon name="right" size={15} />
              </button>
            </Show>
            <button
              type="button"
              class={`icon-btn${s().loop ? " active" : ""}`}
              title={t("Loop track")}
              onClick={() => audioPlayer.toggleLoop()}
            >
              <Icon name="repeat" size={14} />
            </button>
            <button
              type="button"
              class="btn-subtle"
              title={t("Playback speed")}
              onClick={() => {
                const i = RATES.indexOf(s().rate);
                audioPlayer.setRate(RATES[(i + 1) % RATES.length]);
              }}
            >
              {s().rate}×
            </button>
            <button type="button" class="icon-btn" title={s().muted ? t("Unmute") : t("Mute")} onClick={() => audioPlayer.toggleMute()}>
              <Icon name={s().muted || s().volume === 0 ? "volumeOff" : "volume"} size={14} />
            </button>
            <input
              class="mp-vol"
              type="range"
              min="0"
              max="1"
              step="0.05"
              value={s().muted ? 0 : s().volume}
              onInput={(e) => audioPlayer.setVolume(Number(e.currentTarget.value))}
            />
          </div>
          <Show when={isCurrent() && s().queue.length > 1}>
            <div class="media-audio-queue">
              <div class="mp-pop-qtitle">{t("Folder playlist ({n})", { n: s().queue.length })}</div>
              <div class="mp-pop-qlist">
                <For each={s().queue}>
                  {(p) => {
                    const active = () => p.replace(/\\/g, "/") === s().track?.path.replace(/\\/g, "/");
                    return (
                      <button
                        type="button"
                        class={`mp-qrow${active() ? " on" : ""}`}
                        onClick={() => audioPlayer.playFromQueue(p)}
                      >
                        <span>{basename(p)}</span>
                      </button>
                    );
                  }}
                </For>
              </div>
            </div>
          </Show>
        </div>
        <Show when={info()}><div class="media-info">{info()}</div></Show>
      </Show>
    </div>
  );
}

function VideoPane(props: { project: Project; path: string; name: string }) {
  const [stream, setStream] = createSignal<Stream | null>(null);
  const [broken, setBroken] = createSignal(false);
  const [error, setError] = createSignal("");
  const [duration, setDuration] = createSignal(0);
  const [resolution, setResolution] = createSignal("");
  const [rate, setRate] = createSignal(1);
  const [loop, setLoop] = createSignal(false);
  const [subUrl, setSubUrl] = createSignal<string | null>(null);
  const [subLabel, setSubLabel] = createSignal("");
  let el: HTMLVideoElement | undefined;

  createEffect(() => {
    const project = props.project;
    const path = props.path;
    setBroken(false);
    setError("");
    setDuration(0);
    setResolution("");
    setSubUrl(null);
    setSubLabel("");
    if (isRemote(project)) {
      setStream(null);
      return;
    }
    let opened: Stream | null = null;
    let blobUrl: string | null = null;
    openStream(project, path).then(
      (s) => {
        opened = s;
        setStream(s);
      },
      (e) => setError(String(e)),
    );

    // Auto-detect sibling .vtt or .srt subtitle with the same stem (e.g. hedingham-no-chimney.en.srt).
    const outside = isOutsideFile(path);
    const root = outside ? outsideParts(path).root : project.path;
    const dir = outside ? "" : parentFolderOf(path);
    const stem = stripExt(basename(path)).toLowerCase();
    void listDir(root, dir)
      .then(async (entries) => {
        const match = entries.find((e) => {
          if (e.is_dir) return false;
          const lower = e.name.toLowerCase();
          return (lower === `${stem}.vtt` || lower === `${stem}.srt`);
        });
        if (!match) return;
        const rel = outside ? match.name : match.path;
        const fc = await readFile(root, rel, 2 * 1024 * 1024);
        if (fc.binary || !fc.text) return;
        const vtt = match.name.toLowerCase().endsWith(".srt") ? srtToVtt(fc.text) : fc.text;
        blobUrl = URL.createObjectURL(new Blob([vtt], { type: "text/vtt" }));
        setSubUrl(blobUrl);
        setSubLabel(match.name);
      })
      .catch(() => {});

    onCleanup(() => {
      opened?.close();
      if (blobUrl) URL.revokeObjectURL(blobUrl);
      setStream(null);
    });
  });

  const onKey = (e: KeyboardEvent) => {
    const media = el;
    if (!media || document.activeElement !== media) return;
    if (e.key === " ") {
      e.preventDefault();
      void (media.paused ? media.play() : media.pause());
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      media.currentTime = Math.max(0, media.currentTime - 5);
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      media.currentTime = media.currentTime + 5;
    } else if (e.key === "," && media.paused) {
      e.preventDefault();
      media.currentTime = Math.max(0, media.currentTime - 1 / 30);
    } else if (e.key === "." && media.paused) {
      e.preventDefault();
      media.currentTime = media.currentTime + 1 / 30;
    } else if (e.key === "f") {
      e.preventDefault();
      if (document.fullscreenElement) void document.exitFullscreen();
      else void media.requestFullscreen?.();
    }
  };
  onMount(() => {
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
  });

  const togglePiP = async () => {
    if (!el) return;
    try {
      if (document.pictureInPictureElement) await document.exitPictureInPicture();
      else await el.requestPictureInPicture();
    } catch {
      /* PiP not supported */
    }
  };

  const handoffAudio = () => {
    const pos = el?.currentTime ?? 0;
    el?.pause();
    void audioPlayer.loadTrack(props.project, props.path, { autoplay: true, startTime: pos });
  };

  const cycleRate = () => {
    const next = RATES[(RATES.indexOf(rate()) + 1) % RATES.length];
    setRate(next);
    if (el) el.playbackRate = next;
  };

  const toggleLoop = () => {
    const next = !loop();
    setLoop(next);
    if (el) el.loop = next;
  };

  const info = () => {
    const parts = [
      duration() > 0 ? formatAudioTime(duration()) : "",
      resolution(),
      stream() ? sizeText(stream()!.size) : "",
      subLabel() ? `CC: ${subLabel()}` : "",
    ];
    return parts.filter(Boolean).join(" · ");
  };

  const meta = (e: Event) => {
    const m = e.currentTarget as HTMLVideoElement;
    setDuration(m.duration);
    m.playbackRate = rate();
    m.loop = loop();
    if (m.videoWidth) setResolution(`${m.videoWidth}×${m.videoHeight}`);
  };

  return (
    <div class="media-view">
      <Show when={isRemote(props.project)}>
        <div class="media-note">{t("Playing media from an SSH host is not supported yet.")}</div>
      </Show>
      <LoadBar when={!isRemote(props.project) && !stream() && !error()} />
      <Show when={error()}>
        <div class="media-note">{error()}</div>
      </Show>
      <Show when={stream()}>
        {(s) => (
          <Show
            when={!broken() && el?.canPlayType(s().mime) !== ""}
            fallback={
              <div class="media-note">
                <p>{t("This system can't play this file's format ({mime}).", { mime: s().mime })}</p>
                <button class="media-open-default" onClick={() => void fileOpenDefault(props.project.path, props.path).catch((e) => setError(String(e)))}>
                  {t("Open with default app")}
                </button>
              </div>
            }
          >
            <video ref={(v) => (el = v)} controls preload="metadata" src={s().url} onLoadedMetadata={meta} onError={() => setBroken(true)}>
              <Show when={subUrl()}>
                {(url) => <track kind="subtitles" label={subLabel() || "Subtitles"} src={url()} default />}
              </Show>
            </video>
            <div class="media-toolbar">
              <div class="media-info">{info()}</div>
              <div class="media-tools">
                <button type="button" class="btn-subtle" title={t("Playback speed")} onClick={cycleRate}>
                  {rate()}×
                </button>
                <button type="button" class={`btn-subtle${loop() ? " on" : ""}`} title={t("Loop video")} onClick={toggleLoop}>
                  <Icon name="repeat" size={12} /> {t("Loop")}
                </button>
                <Show when={typeof document !== "undefined" && "pictureInPictureEnabled" in document}>
                  <button type="button" class="btn-subtle" title={t("Picture-in-Picture")} onClick={() => void togglePiP()}>
                    <Icon name="pip" size={12} /> PiP
                  </button>
                </Show>
                <button type="button" class="btn-subtle" title={t("Continue playing audio in background when switching tabs")} onClick={handoffAudio}>
                  <Icon name="music" size={12} /> {t("Background Audio")}
                </button>
              </div>
            </div>
          </Show>
        )}
      </Show>
    </div>
  );
}
