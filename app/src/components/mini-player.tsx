// Persistent background audio mini-player docked in the StatusBar, with expandable popover
// for seek, volume, speed, loop, and folder track queue.
import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { audioPlayer, formatAudioTime } from "../lib/audio-player";
import { t } from "../lib/i18n";
import { setCovering } from "../lib/overlays";
import { basename } from "../lib/platform";
import { store } from "../lib/store";
import { Icon } from "./icons";

const RATES = [0.75, 1, 1.25, 1.5, 2];

export function MiniPlayer() {
  const [open, setOpen] = createSignal(false);
  const s = audioPlayer.state;
  createEffect(() => setCovering("mini-player", open() && !!s().track));

  onMount(() => {
    const close = () => setOpen(false);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && open()) {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
      }
    };
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", onKey, true);
    });
  });

  const progress = () => {
    const d = s().duration;
    return d > 0 ? Math.min(100, (s().currentTime / d) * 100) : 0;
  };

  const openFile = () => {
    const tr = s().track;
    if (!tr) return;
    setOpen(false);
    const real = store.state.projects.find((p) => p.id === tr.project.id);
    if (real) {
      if (store.state.activeProject !== real.id) store.switchProject(real.id);
      store.openFile(real.id, tr.path);
    }
  };

  return (
    <Show when={s().track}>
      {(tr) => (
        <div class="mini-player-wrap" onPointerDown={(e) => e.stopPropagation()}>
          <div class={`mini-player-pill${s().playing ? " playing" : ""}`} data-mini-player>
            <Show when={s().queue.length > 1}>
              <button type="button" class="mp-btn" title={t("Previous track")} onClick={() => audioPlayer.prevTrack()}>
                <Icon name="left" size={11} />
              </button>
            </Show>
            <button
              type="button"
              class="mp-btn mp-play"
              title={s().playing ? t("Pause background audio") : t("Play background audio")}
              onClick={() => audioPlayer.togglePlay()}
            >
              <Icon name={s().playing ? "pause" : "play"} size={11} />
            </button>
            <Show when={s().queue.length > 1}>
              <button type="button" class="mp-btn" title={t("Next track")} onClick={() => audioPlayer.nextTrack()}>
                <Icon name="right" size={11} />
              </button>
            </Show>
            <button
              type="button"
              class="mp-track"
              title={`${tr().name} · ${t("Click for controls & playlist")}`}
              onClick={() => setOpen(!open())}
            >
              <Icon name="music" size={11} />
              <span class="mp-name">{tr().name}</span>
              <span class="mp-time">
                {formatAudioTime(s().currentTime)}
                {s().duration > 0 ? ` / ${formatAudioTime(s().duration)}` : ""}
              </span>
              <span class="mp-bar"><i style={{ width: `${progress()}%` }} /></span>
            </button>
            <button
              type="button"
              class="mp-btn mp-close"
              title={t("Stop background audio")}
              onClick={() => {
                setOpen(false);
                audioPlayer.stopAudio();
              }}
            >
              <Icon name="close" size={11} />
            </button>
          </div>

          <Show when={open()}>
            <div class="mini-player-pop" role="dialog" aria-label={t("Background Audio Player")}>
              <div class="mp-pop-head">
                <div class="mp-pop-title" title={tr().path}>
                  <Icon name="music" size={13} />
                  <strong>{tr().name}</strong>
                </div>
                <button type="button" class="btn-subtle" onClick={openFile}>
                  {t("Open File")}
                </button>
              </div>
              <div class="mp-pop-seek">
                <span>{formatAudioTime(s().currentTime)}</span>
                <input
                  type="range"
                  min="0"
                  max={Math.max(1, s().duration || 1)}
                  step="0.2"
                  value={s().currentTime}
                  onInput={(e) => audioPlayer.seek(Number(e.currentTarget.value))}
                />
                <span>{formatAudioTime(s().duration)}</span>
              </div>
              <div class="mp-pop-controls">
                <div class="mp-pop-group">
                  <button type="button" class="icon-btn" title={t("Previous track")} onClick={() => audioPlayer.prevTrack()}>
                    <Icon name="left" size={13} />
                  </button>
                  <button type="button" class="icon-btn" title={s().playing ? t("Pause") : t("Play")} onClick={() => audioPlayer.togglePlay()}>
                    <Icon name={s().playing ? "pause" : "play"} size={13} />
                  </button>
                  <button type="button" class="icon-btn" title={t("Next track")} onClick={() => audioPlayer.nextTrack()}>
                    <Icon name="right" size={13} />
                  </button>
                  <button
                    type="button"
                    class={`icon-btn${s().loop ? " active" : ""}`}
                    title={t("Loop track")}
                    onClick={() => audioPlayer.toggleLoop()}
                  >
                    <Icon name="repeat" size={13} />
                  </button>
                </div>
                <div class="mp-pop-group">
                  <button
                    type="button"
                    class="mp-rate"
                    title={t("Playback speed")}
                    onClick={() => {
                      const i = RATES.indexOf(s().rate);
                      audioPlayer.setRate(RATES[(i + 1) % RATES.length]);
                    }}
                  >
                    {s().rate}×
                  </button>
                  <button type="button" class="icon-btn" title={s().muted ? t("Unmute") : t("Mute")} onClick={() => audioPlayer.toggleMute()}>
                    <Icon name={s().muted || s().volume === 0 ? "volumeOff" : "volume"} size={13} />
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
              </div>
              <Show when={s().queue.length > 1}>
                <div class="mp-pop-queue">
                  <div class="mp-pop-qtitle">{t("Folder playlist ({n})", { n: s().queue.length })}</div>
                  <div class="mp-pop-qlist">
                    <For each={s().queue}>
                      {(p) => {
                        const active = () => p.replace(/\\/g, "/") === tr().path.replace(/\\/g, "/");
                        return (
                          <button
                            type="button"
                            class={`mp-qrow${active() ? " on" : ""}`}
                            title={p}
                            onClick={() => void audioPlayer.loadTrack(tr().project, p, { autoplay: true })}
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
          </Show>
        </div>
      )}
    </Show>
  );
}
