// Speaking instead of typing, turned into text by the computer (daemon API 62, `voice`): the phone records with MediaRecorder (which works in
// a home-screen app, where the browser's own speech recognition does not), decodes the recording itself to 16 kHz mono 16-bit PCM, sends it
// over the link in pieces that each wait for their answer (so a two-minute recording never floods the relay), and the computer's own speech
// engine returns the text. The text goes into the box at the caret for the person to read: it is never sent on its own.
import type { Outcome } from "./link";

/** The daemon API level that turns speech into text. */
export const VOICE_API = 62;
/** What the computer takes: 16-bit mono at this rate. */
export const VOICE_RATE = 16_000;
/** The longest recording, in milliseconds: recording stops by itself then (the daemon takes no more). */
export const MAX_VOICE_MS = 120_000;
/** PCM bytes in one message (the daemon takes up to 384 KiB). */
export const CHUNK_BYTES = 256 * 1024;
/** The recorder's own output, at most: past this it stops (a phone's encoder never comes near it in two minutes of speech). */
export const MAX_RECORDED_BYTES = 8 * 1024 * 1024;

/** The container to record into: MP4 (AAC) on Safari and every iPhone browser (WebKit's own recorder), Opus in WebM on Chrome and the rest;
 *  "" lets the browser pick. */
export function pickMime(supported: (type: string) => boolean, userAgent: string): string {
  const webkit = /AppleWebKit/.test(userAgent) && !/Chrome|Chromium|Android|Edg\//.test(userAgent);
  const order = webkit ? ["audio/mp4", "audio/webm;codecs=opus", "audio/webm"] : ["audio/webm;codecs=opus", "audio/webm", "audio/ogg;codecs=opus", "audio/mp4"];
  return order.find((t) => supported(t)) ?? "";
}

/** The channels as one (their mean). */
export function downmix(channels: readonly Float32Array[]): Float32Array {
  if (channels.length === 1) return channels[0];
  const n = Math.min(...channels.map((c) => c.length));
  const out = new Float32Array(n);
  for (const c of channels) for (let i = 0; i < n; i++) out[i] += c[i] / channels.length;
  return out;
}

/** `samples` at `to` Hz: going down, each output sample is the mean of the input it covers (which keeps what is above the new Nyquist from
 *  folding back as noise); going up, linear between neighbours. */
export function resample(samples: Float32Array, from: number, to: number): Float32Array {
  if (from === to || !samples.length) return samples;
  const ratio = from / to;
  const n = Math.max(1, Math.floor(samples.length / ratio));
  const out = new Float32Array(n);
  if (ratio > 1) {
    for (let i = 0; i < n; i++) {
      const a = Math.floor(i * ratio);
      const b = Math.min(samples.length, Math.max(a + 1, Math.floor((i + 1) * ratio)));
      let sum = 0;
      for (let j = a; j < b; j++) sum += samples[j];
      out[i] = sum / (b - a);
    }
  } else {
    for (let i = 0; i < n; i++) {
      const x = i * ratio;
      const a = Math.floor(x);
      const b = Math.min(samples.length - 1, a + 1);
      out[i] = samples[a] + (samples[b] - samples[a]) * (x - a);
    }
  }
  return out;
}

/** Float samples (−1…1, clipped) as 16-bit little-endian PCM bytes. */
export function toPcm16(samples: Float32Array): Uint8Array {
  const out = new Uint8Array(samples.length * 2);
  const view = new DataView(out.buffer);
  for (let i = 0; i < samples.length; i++) {
    const v = Math.max(-1, Math.min(1, samples[i]));
    view.setInt16(i * 2, v < 0 ? Math.round(v * 0x8000) : Math.round(v * 0x7fff), true);
  }
  return out;
}

/** `bytes` in pieces of at most `size` (an even size keeps every sample whole). */
export function pcmChunks(bytes: Uint8Array, size = CHUNK_BYTES): Uint8Array[] {
  const out: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; at += size) out.push(bytes.subarray(at, at + size));
  return out;
}

export function base64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

/** "0:07", "1:59": the recording's length so far. */
export function elapsedText(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

/** What sends the recording: the link's `voice` requests. */
export interface VoicePort {
  info(): Promise<Outcome>;
  chunk(vid: string, seq: number, pcm: string, last: boolean): Promise<Outcome>;
  cancel(vid: string): Promise<Outcome>;
}

export type VoiceResult = { ok: true; text: string } | { ok: false; code: string; message?: string };

/** Sends `pcm` piece by piece, each after the last one's answer, and returns the computer's text (or why there is none). `stopped()`: the
 *  person cancelled meanwhile, and nothing more goes. */
export async function sendRecording(port: VoicePort, vid: string, pcm: Uint8Array, stopped: () => boolean): Promise<VoiceResult> {
  const pieces = pcmChunks(pcm);
  if (!pieces.length) return { ok: false, code: "empty" };
  for (const [seq, piece] of pieces.entries()) {
    if (stopped()) {
      void port.cancel(vid);
      return { ok: false, code: "cancelled" };
    }
    const last = seq === pieces.length - 1;
    const r = await port.chunk(vid, seq, base64(piece), last);
    if (r.t === "error") return { ok: false, code: r.code ?? "error", message: r.message };
    if (r.t !== "ack") return { ok: false, code: r.t };
    if (last) return { ok: true, text: r.text ?? "" };
  }
  return { ok: false, code: "error" };
}

/** The recording's bytes as the computer takes them: decoded by the browser, one channel at `VOICE_RATE`. */
export async function decodeToPcm(blob: Blob): Promise<Uint8Array> {
  const Ctx: typeof AudioContext = window.AudioContext ?? (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
  const ctx = new Ctx();
  try {
    const audio = await ctx.decodeAudioData(await blob.arrayBuffer());
    const channels = Array.from({ length: audio.numberOfChannels }, (_, i) => audio.getChannelData(i));
    return toPcm16(resample(downmix(channels), audio.sampleRate, VOICE_RATE));
  } finally {
    void ctx.close();
  }
}

/** One recording from the microphone. */
export class Recorder {
  private rec: MediaRecorder | null = null;
  private stream: MediaStream | null = null;
  private parts: Blob[] = [];
  private bytes = 0;
  private done: ((blob: Blob | null) => void) | null = null;

  /** Asks for the microphone and starts; `onFull` when it stopped by itself (too long). Throws what getUserMedia throws. */
  async start(onFull: () => void): Promise<void> {
    this.stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
    const mimeType = pickMime((t) => typeof MediaRecorder.isTypeSupported === "function" && MediaRecorder.isTypeSupported(t), navigator.userAgent);
    const rec = new MediaRecorder(this.stream, { ...(mimeType ? { mimeType } : {}), audioBitsPerSecond: 48_000 });
    this.rec = rec;
    rec.ondataavailable = (e) => {
      if (!e.data.size) return;
      this.parts.push(e.data);
      this.bytes += e.data.size;
      if (this.bytes > MAX_RECORDED_BYTES) onFull();
    };
    rec.onstop = () => {
      this.release();
      const blob = this.parts.length ? new Blob(this.parts, { type: rec.mimeType || mimeType || "audio/webm" }) : null;
      this.done?.(blob);
      this.done = null;
    };
    rec.start(1000);
  }

  /** The recording so far, once the recorder has handed over its last part; null when nothing was recorded. */
  stop(): Promise<Blob | null> {
    const rec = this.rec;
    if (!rec || rec.state === "inactive") {
      this.release();
      return Promise.resolve(null);
    }
    return new Promise((resolve) => {
      this.done = resolve;
      rec.stop();
    });
  }

  /** Stops and keeps nothing. */
  cancel() {
    this.done = null;
    this.parts = [];
    if (this.rec && this.rec.state !== "inactive") this.rec.stop();
    this.release();
  }

  private release() {
    for (const track of this.stream?.getTracks() ?? []) track.stop();
    this.stream = null;
  }
}
