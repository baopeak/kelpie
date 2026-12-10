// Plays video and audio in the file pane, fed by the kelpie-file byte stream. The webview's own player does the
// codecs; what it cannot play says so and offers the OS default app. No autoplay, keys only while focused.
import { Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { openStream } from "../lib/file-stream";
import { mediaKind } from "../lib/media-kind";
import { fileOpenDefault } from "../lib/ipc";
import { isRemote } from "../lib/remote";
import { t } from "../lib/i18n";
import { Icon } from "./icons";
import { LoadBar } from "./load-bar";
import type { Project } from "../lib/types";

const sizeText = (bytes: number) => (bytes >= 1 << 20 ? `${(bytes / (1 << 20)).toFixed(1)} MB` : `${Math.max(1, Math.round(bytes / 1024))} KB`);
const timeText = (secs: number) => {
  if (!isFinite(secs)) return "";
  const m = Math.floor(secs / 60);
  const s = Math.floor(secs % 60);
  return `${m}:${String(s).padStart(2, "0")}`;
};

type Stream = { url: string; size: number; mime: string; close: () => void };

export default function MediaView(props: { project: Project; path: string }) {
  const kind = () => mediaKind(props.path) ?? "video";
  const name = () => props.path.split(/[\\/]/).pop() ?? props.path;
  const [stream, setStream] = createSignal<Stream | null>(null);
  const [broken, setBroken] = createSignal(false);
  const [error, setError] = createSignal("");
  const [duration, setDuration] = createSignal(0);
  const [resolution, setResolution] = createSignal("");
  let el: HTMLVideoElement | HTMLAudioElement | undefined;

  // One token per file: a switch closes the last stream before the next opens, and unmount closes the open one.
  createEffect(() => {
    const project = props.project;
    const path = props.path;
    setBroken(false);
    setError("");
    setDuration(0);
    setResolution("");
    if (isRemote(project)) {
      setStream(null);
      return;
    }
    let opened: Stream | null = null;
    openStream(project, path).then(
      (s) => {
        opened = s;
        setStream(s);
      },
      (e) => setError(String(e)),
    );
    onCleanup(() => {
      opened?.close();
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

  const info = () => {
    const parts = [timeText(duration()), resolution(), stream() ? sizeText(stream()!.size) : ""];
    return parts.filter(Boolean).join(" · ");
  };

  const meta = (e: Event) => {
    const m = e.currentTarget as HTMLVideoElement;
    setDuration(m.duration);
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
            <Show
              when={kind() === "video"}
              fallback={
                <div class="media-audio-card">
                  <Icon name="files" size={28} />
                  <div class="media-audio-name">{name()}</div>
                  <audio ref={(a) => (el = a)} controls preload="metadata" src={s().url} onLoadedMetadata={meta} onError={() => setBroken(true)} />
                </div>
              }
            >
              <video ref={(v) => (el = v)} controls preload="metadata" src={s().url} onLoadedMetadata={meta} onError={() => setBroken(true)} />
            </Show>
            <div class="media-info">{info()}</div>
          </Show>
        )}
      </Show>
    </div>
  );
}
