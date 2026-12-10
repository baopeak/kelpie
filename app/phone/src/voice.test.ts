import { describe, expect, it } from "vitest";
import type { Outcome } from "./link";
import { base64, CHUNK_BYTES, downmix, elapsedText, pcmChunks, pickMime, resample, sendRecording, toPcm16, VOICE_RATE, type VoicePort } from "./voice";

const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1";
const IPHONE_CHROME = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/138.0 Mobile/15E148 Safari/604.1";
const ANDROID = "Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0 Mobile Safari/537.36";

describe("recording", () => {
  it("picks MP4 on an iPhone's WebKit and Opus in WebM on Chrome", () => {
    const all = () => true;
    expect(pickMime(all, IPHONE)).toBe("audio/mp4");
    expect(pickMime(all, IPHONE_CHROME), "every iPhone browser is WebKit").toBe("audio/mp4");
    expect(pickMime(all, ANDROID)).toBe("audio/webm;codecs=opus");
    expect(pickMime((t) => t === "audio/mp4", ANDROID)).toBe("audio/mp4");
    expect(pickMime(() => false, IPHONE), "the browser's own choice").toBe("");
  });

  it("says how long it has been going", () => {
    expect(elapsedText(0)).toBe("0:00");
    expect(elapsedText(7_900)).toBe("0:07");
    expect(elapsedText(119_000)).toBe("1:59");
  });
});

describe("the recording as the computer takes it", () => {
  it("mixes channels to one and resamples 48 kHz to 16 kHz by averaging", () => {
    expect(Array.from(downmix([new Float32Array([1, 0]), new Float32Array([0, 0])]))).toEqual([0.5, 0]);
    const at48 = new Float32Array(48_000).map((_, i) => (i % 3 === 0 ? 0.3 : 0));
    const at16 = resample(at48, 48_000, VOICE_RATE);
    expect(at16).toHaveLength(16_000);
    expect(at16[5]).toBeCloseTo(0.1, 5);
    // Up: linear between neighbours.
    expect(Array.from(resample(new Float32Array([0, 1]), 8_000, 16_000))).toEqual([0, 0.5, 1, 1]);
    const same = new Float32Array([0.2]);
    expect(resample(same, 16_000, 16_000)).toBe(same);
  });

  it("is 16-bit little-endian, clipped, sent in pieces of whole samples", () => {
    const pcm = toPcm16(new Float32Array([0, 1, -1, 2, -0.5]));
    const view = new DataView(pcm.buffer);
    expect([0, 1, 2, 3, 4].map((i) => view.getInt16(i * 2, true))).toEqual([0, 32767, -32768, 32767, -16384]);
    expect(pcmChunks(new Uint8Array(CHUNK_BYTES * 2 + 2)).map((c) => c.length)).toEqual([CHUNK_BYTES, CHUNK_BYTES, 2]);
    expect(CHUNK_BYTES % 2).toBe(0);
    expect(base64(new Uint8Array([104, 105]))).toBe("aGk=");
  });
});

describe("sending it", () => {
  const port = (answer: (msg: { seq: number; last: boolean }) => Outcome) => {
    const sent: { vid: string; seq: number; last: boolean; pcm: string }[] = [];
    const cancelled: string[] = [];
    const p: VoicePort = {
      info: async () => ({ t: "ack", ready: true }),
      chunk: async (vid, seq, pcm, last) => {
        sent.push({ vid, seq, last, pcm });
        return answer({ seq, last });
      },
      cancel: async (vid) => {
        cancelled.push(vid);
        return { t: "ack" };
      },
    };
    return { p, sent, cancelled };
  };

  it("sends the pieces in order, each after the last one's answer, and the last answer is the text", async () => {
    const { p, sent } = port(({ last }) => (last ? { t: "ack", text: "xin chào" } : { t: "ack" }));
    const r = await sendRecording(p, "v1", new Uint8Array(CHUNK_BYTES + 4), () => false);
    expect(r).toEqual({ ok: true, text: "xin chào" });
    expect(sent.map((s) => [s.vid, s.seq, s.last])).toEqual([["v1", 0, false], ["v1", 1, true]]);
  });

  it("stops at a refusal and says why, and sends nothing more once cancelled", async () => {
    const refused = port(() => ({ t: "error", code: "no_model", message: "install one" }));
    expect(await sendRecording(refused.p, "v2", new Uint8Array(CHUNK_BYTES * 3), () => false)).toEqual({ ok: false, code: "no_model", message: "install one" });
    expect(refused.sent).toHaveLength(1);
    let stop = false;
    const c = port(() => {
      stop = true;
      return { t: "ack" };
    });
    expect(await sendRecording(c.p, "v3", new Uint8Array(CHUNK_BYTES * 3), () => stop)).toEqual({ ok: false, code: "cancelled" });
    expect(c.sent).toHaveLength(1);
    expect(c.cancelled).toEqual(["v3"]);
    expect(await sendRecording(c.p, "v4", new Uint8Array(0), () => false)).toEqual({ ok: false, code: "empty" });
    const offline = port(() => ({ t: "offline" }));
    expect(await sendRecording(offline.p, "v5", new Uint8Array(4), () => false)).toEqual({ ok: false, code: "offline" });
  });
});
