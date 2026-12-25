// The microphone next to a text box: speak, and the computer's speech engine writes it into the box at the caret (voice.ts). Held, it records
// until the finger lifts (push to talk); tapped, it records until tapped again. While recording it shows the time and a cancel; then a spinner
// while the computer works. Nothing is sent: the text waits in the box for the person.
import { createSignal, onCleanup, Show } from "solid-js";
import { Icon } from "./icons";
import { t } from "./i18n";
import { canVoice, connected, voicePort } from "./phone-state";
import { decodeToPcm, elapsedText, MAX_VOICE_MS, Recorder, sendRecording } from "./voice";

/** A press longer than this is push to talk: lifting the finger ends the recording. */
const HOLD_MS = 400;

type Phase = { k: "idle" } | { k: "starting" } | { k: "recording"; since: number } | { k: "working" };

/** What the person is told when there is no text. */
export function voiceErrorText(code: string, message?: string): string | null {
  switch (code) {
    case "cancelled":
      return null;
    case "empty":
    case "nothing":
      return t("Nothing was heard. Hold the microphone and speak, or tap it, speak, and tap it again.");
    case "no_model":
      return t("No speech model is installed on the computer. Install one in Kelpie → Settings → Voice on the computer.");
    case "no_speech_engine":
      return t("Kelpie on the computer has no speech engine. Install Kelpie again on the computer to add it.");
    case "busy":
      return t("The computer is turning other speech into text: try again in a moment.");
    case "rate_limited":
      return t("Speaking too often: wait a moment, then try again.");
    case "too_long":
      return t("That recording is too long: at most two minutes at a time.");
    case "mic_denied":
      return t("Kelpie may not use the microphone. Allow it for this app in the phone's settings.");
    case "no_mic":
      return t("This browser cannot record here. Voice needs the app opened from its HTTPS address.");
    case "decode":
      return t("This phone could not read its own recording. Try again, or type instead.");
    case "offline":
      return t("Offline: the recording was not sent.");
    case "unknown":
      return t("The computer did not answer in time. Try again.");
    case "read_only":
      return t("This device can only read.");
    default:
      return message || t("The speech could not be turned into text.");
  }
}

export function MicButton(props: { onText: (text: string) => void; setNote: (message: string | null) => void; disabled?: boolean }) {
  const [phase, setPhase] = createSignal<Phase>({ k: "idle" });
  const [now, setNow] = createSignal(Date.now());
  let rec: Recorder | null = null;
  let ticker: ReturnType<typeof setInterval> | undefined;
  let cap: ReturnType<typeof setTimeout> | undefined;
  let pressedAt = 0;
  let cancelled = false;
  let run = 0;

  const clearTimers = () => {
    clearInterval(ticker);
    clearTimeout(cap);
  };
  onCleanup(() => {
    clearTimers();
    cancelled = true;
    rec?.cancel();
  });

  const fail = (code: string, message?: string) => {
    clearTimers();
    rec?.cancel();
    rec = null;
    setPhase({ k: "idle" });
    props.setNote(voiceErrorText(code, message));
  };

  const begin = async () => {
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") return fail("no_mic");
    const mine = ++run;
    cancelled = false;
    props.setNote(null);
    setPhase({ k: "starting" });
    // Whether the computer can turn speech into text is asked while the microphone starts: no wait before speaking.
    const ready = voicePort.info();
    const r = new Recorder();
    rec = r;
    try {
      await r.start(() => void finish());
    } catch (e) {
      if (mine !== run) return;
      const name = (e as { name?: string })?.name;
      return fail(name === "NotAllowedError" || name === "SecurityError" ? "mic_denied" : "no_mic");
    }
    if (mine !== run || cancelled) return r.cancel();
    setPhase({ k: "recording", since: Date.now() });
    setNow(Date.now());
    ticker = setInterval(() => setNow(Date.now()), 250);
    cap = setTimeout(() => void finish(), MAX_VOICE_MS);
    const info = await ready;
    if (mine !== run || phase().k !== "recording") return;
    if (info.t === "error") fail(info.code ?? "error", info.message);
    else if (info.t !== "ack") fail(info.t);
  };

  const finish = async () => {
    const r = rec;
    if (!r || phase().k !== "recording") return;
    const mine = run;
    clearTimers();
    rec = null;
    setPhase({ k: "working" });
    const blob = await r.stop();
    if (mine !== run || cancelled) return;
    if (!blob) return fail("nothing");
    let pcm: Uint8Array;
    try {
      pcm = await decodeToPcm(blob);
    } catch {
      return fail("decode");
    }
    const res = await sendRecording(voicePort, `v${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`, pcm, () => cancelled || mine !== run);
    if (mine !== run || cancelled) return;
    setPhase({ k: "idle" });
    if (!res.ok) return fail(res.code, res.message);
    if (!res.text.trim()) return fail("nothing");
    props.onText(res.text.trim());
  };

  const cancel = () => {
    cancelled = true;
    run++;
    clearTimers();
    rec?.cancel();
    rec = null;
    setPhase({ k: "idle" });
  };

  const down = (e: PointerEvent) => {
    // The box keeps the focus (and the phone's keyboard stays where it is).
    e.preventDefault();
    if (props.disabled || !connected()) return;
    const p = phase().k;
    if (p === "idle") {
      // The lift is heard wherever the finger ends up: a recording never goes on because it slid off the button.
      (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
      pressedAt = Date.now();
      void begin();
    } else if (p === "recording") {
      pressedAt = 0;
      void finish();
    }
  };
  const up = () => {
    // Held long enough: push to talk, the lift ends it. A tap leaves it recording until the next tap.
    const held = pressedAt > 0 && Date.now() - pressedAt >= HOLD_MS;
    pressedAt = 0;
    if (!held) return;
    if (phase().k === "recording") void finish();
    // Let go before the microphone was on (the phone was asking for leave, or was slow): nothing was said, and nothing is left listening.
    else if (phase().k === "starting") cancel();
  };

  return (
    <Show when={canVoice()}>
      <span class="mic" classList={{ live: phase().k === "recording" }} data-mic={phase().k}>
        <button type="button" class="btn mic-btn" classList={{ primary: phase().k === "recording" }} disabled={props.disabled || !connected() || phase().k === "working"}
          aria-label={phase().k === "recording" ? t("Stop and turn into text") : t("Speak")} title={phase().k === "recording" ? t("Stop and turn into text") : t("Speak: hold to talk, or tap to start and tap again to stop")}
          onPointerDown={down} onPointerUp={up} onPointerCancel={up} onContextMenu={(e) => e.preventDefault()} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); if (phase().k === "idle") void begin(); else if (phase().k === "recording") void finish(); } }} data-mic-button>
          <Show when={phase().k === "working" || phase().k === "starting"} fallback={<Icon name="mic" size={18} />}><span class="spinner" aria-hidden="true" /></Show>
          <Show when={phase().k === "recording"}><span class="mic-time" data-mic-time>{elapsedText(now() - (phase() as { since: number }).since)}</span></Show>
        </button>
        <Show when={phase().k !== "idle"}>
          <button type="button" class="btn mic-cancel" aria-label={t("Cancel")} onPointerDown={(e) => e.preventDefault()} onClick={cancel} data-mic-cancel><Icon name="close" size={16} /></button>
        </Show>
        <Show when={phase().k === "working"}><span class="mic-status muted" role="status" data-mic-working>{t("Turning speech into text…")}</span></Show>
      </span>
    </Show>
  );
}
