import { describe, expect, it, vi } from "vitest";
import { blankFrame, chooseDetect, orderCameras, paintPreview, startScan, type FrameSource, type ScanEnv, type ScanInfo } from "./qr-scan";

const frame: FrameSource = { videoWidth: 4, videoHeight: 4 };
const env = (over: Partial<ScanEnv> = {}): ScanEnv => ({
  decoder: async () => () => "from the decoder",
  pixels: () => ({ data: new Uint8ClampedArray(64), width: 4, height: 4 }),
  ...over,
});
const stream = () => {
  const stop = vi.fn();
  return { stop, value: { getTracks: () => [{ stop }] } as unknown as MediaStream };
};
const fakeVideo = (play: () => Promise<void> = async () => {}) => ({ srcObject: null as unknown, muted: false, setAttribute() {}, play, videoWidth: 4, videoHeight: 4 }) as unknown as HTMLVideoElement;

function nativeDetector(formats: string[] | null) {
  return class {
    static getSupportedFormats = formats ? async () => formats : undefined;
    async detect() {
      return [{ rawValue: "from the browser" }];
    }
  } as unknown as ScanEnv["BarcodeDetector"];
}

describe("how frames are read", () => {
  it("the browser's detector when it does QR codes", async () => {
    expect(await (await chooseDetect(env({ BarcodeDetector: nativeDetector(["qr_code", "ean_13"]) })))(frame)).toBe("from the browser");
    expect(await (await chooseDetect(env({ BarcodeDetector: nativeDetector(null) })))(frame)).toBe("from the browser");
  });

  it("the decoder when there is no detector, when it does not do QR codes, or when it cannot be made", async () => {
    expect(await (await chooseDetect(env()))(frame)).toBe("from the decoder");
    expect(await (await chooseDetect(env({ BarcodeDetector: nativeDetector(["ean_13"]) })))(frame)).toBe("from the decoder");
    const broken = class {
      constructor() {
        throw new Error("no");
      }
    } as unknown as ScanEnv["BarcodeDetector"];
    expect(await (await chooseDetect(env({ BarcodeDetector: broken })))(frame)).toBe("from the decoder");
  });

  it("a detector that claims QR codes and then refuses a frame gives way to the decoder for good", async () => {
    let asked = 0;
    const refusing = class {
      static getSupportedFormats = async () => ["qr_code"];
      async detect() {
        asked++;
        throw new Error("this frame cannot be read");
      }
    } as unknown as ScanEnv["BarcodeDetector"];
    const detect = await chooseDetect(env({ BarcodeDetector: refusing }));
    expect(await detect(frame)).toBe("from the decoder");
    expect(await detect(frame)).toBe("from the decoder");
    expect(asked).toBe(1);
  });

  it("a frame with nothing in it yet is nothing", async () => {
    expect(await (await chooseDetect(env({ pixels: () => null })))(frame)).toBeNull();
  });
});

describe("the camera", () => {
  it("no camera, or no permission, leaves pasting: no scanner, nothing held", async () => {
    expect(await startScan(fakeVideo(), () => {}, env())).toBeNull();
    expect(await startScan(fakeVideo(), () => {}, env({ camera: () => Promise.reject(new Error("denied")) }))).toBeNull();
  });

  it("a decoder that cannot be loaded leaves pasting too, with the camera let go", async () => {
    const s = stream();
    const scanner = await startScan(fakeVideo(), () => {}, env({ camera: async () => s.value, decoder: () => Promise.reject(new Error("no such chunk")) }));
    expect(scanner).toBeNull();
    expect(s.stop).toHaveBeenCalled();
  });

  it("a video that will not play lets the camera go", async () => {
    const s = stream();
    const scanner = await startScan(fakeVideo(() => Promise.reject(new Error("no"))), () => {}, env({ camera: async () => s.value }));
    expect(scanner).toBeNull();
    expect(s.stop).toHaveBeenCalled();
  });

  it("a code is handed over, and stopping lets the camera go and looks at no more frames", async () => {
    const s = stream();
    const video = fakeVideo();
    const seen: string[] = [];
    let got!: () => void;
    const first = new Promise<void>((resolve) => (got = resolve));
    const scanner = await startScan(video, (t) => {
      seen.push(t);
      got();
    }, env({ camera: async () => s.value }));
    await first;
    expect(seen[0]).toBe("from the decoder");
    expect(video.srcObject).toBe(s.value);
    scanner!.stop();
    expect(s.stop).toHaveBeenCalled();
    expect(video.srcObject).toBeNull();
    const after = seen.length;
    await new Promise((r) => setTimeout(r, 300));
    expect(seen.length).toBe(after);
  });

  it("a frame that fails is not the end", async () => {
    const s = stream();
    let tries = 0;
    let got!: () => void;
    const seen = new Promise<void>((resolve) => (got = resolve));
    const scanner = await startScan(fakeVideo(), () => got(), env({
      camera: async () => s.value,
      decoder: async () => () => {
        if (++tries < 2) throw new Error("bad frame");
        return "at last";
      },
    }));
    await seen;
    expect(tries).toBeGreaterThanOrEqual(2);
    scanner!.stop();
  });
});

describe("a camera that shows no picture", () => {
  const scene = () => {
    const d = new Uint8ClampedArray(64 * 4);
    for (let i = 0; i < d.length; i++) d[i] = (i * 37) % 256;
    return d;
  };

  it("an all-white or all-black frame is blank, a real one is not", () => {
    expect(blankFrame(new Uint8ClampedArray(64 * 4).fill(255))).toBe(true);
    expect(blankFrame(new Uint8ClampedArray(64 * 4))).toBe(true);
    expect(blankFrame(new Uint8ClampedArray(0))).toBe(true);
    expect(blankFrame(scene())).toBe(false);
  });

  it("cameras to offer: back ones first, the plainest name first, a camera with no name numbered", () => {
    const cams = [
      { kind: "videoinput", deviceId: "triple", label: "Back Triple Camera" },
      { kind: "videoinput", deviceId: "front", label: "Front Camera" },
      { kind: "audioinput", deviceId: "mic", label: "iPhone Microphone" },
      { kind: "videoinput", deviceId: "wide", label: "Back Camera" },
      { kind: "videoinput", deviceId: "ultra", label: "Back Ultra Wide Camera" },
      { kind: "videoinput", deviceId: "plain", label: "" },
    ];
    expect(orderCameras(cams).map((c) => c.id)).toEqual(["plain", "wide", "triple", "ultra", "front"]);
    expect(orderCameras(cams)[0].label).toBe("Camera 5");
  });

  it("is let go for the next way of asking, and the one with a picture stays", async () => {
    const asked: MediaTrackConstraints[] = [];
    const stops: ReturnType<typeof vi.fn>[] = [];
    const infos: ScanInfo[] = [];
    const camera = async (c: MediaTrackConstraints) => {
      asked.push(c);
      const stop = vi.fn();
      stops.push(stop);
      return { getTracks: () => [{ stop }] } as unknown as MediaStream;
    };
    // White until the third way of asking (the first camera by id).
    const scanner = await startScan(fakeVideo(), () => {}, env({
      camera,
      cameras: async () => [{ id: "wide", label: "Back Camera" }, { id: "triple", label: "Back Triple Camera" }, { id: "front", label: "Front Camera" }],
      decoder: async () => () => null,
      pixels: () => ({ data: asked.length >= 3 ? scene() : new Uint8ClampedArray(64 * 4).fill(255), width: 8, height: 8 }),
      pictureWithinMs: 0,
    }), (i) => infos.push(i));
    await vi.waitFor(() => expect(infos.some((i) => i.picture === "ok")).toBe(true), { timeout: 3000 });
    expect(asked.length).toBe(3);
    expect(asked[1]).not.toHaveProperty("width");
    expect(asked[2]).toEqual({ deviceId: { exact: "wide" } });
    expect(stops[0]).toHaveBeenCalled();
    expect(stops[1]).toHaveBeenCalled();
    expect(stops[2]).not.toHaveBeenCalled();
    expect(infos.at(-1)).toMatchObject({ picture: "ok", attempt: 3, of: 4 });
    scanner!.stop();
    expect(stops[2]).toHaveBeenCalled();
  });

  it("says so when no way of asking shows a picture, and keeps the last camera for the person to stop", async () => {
    const infos: ScanInfo[] = [];
    const s = stream();
    const scanner = await startScan(fakeVideo(), () => {}, env({
      camera: async () => s.value,
      decoder: async () => () => null,
      pixels: () => ({ data: new Uint8ClampedArray(64 * 4).fill(255), width: 8, height: 8 }),
      pictureWithinMs: 0,
    }), (i) => infos.push(i));
    await vi.waitFor(() => expect(infos.some((i) => i.picture === "blank")).toBe(true), { timeout: 3000 });
    expect(scanner).not.toBeNull();
    scanner!.stop();
  });

  it("a camera the person picks is opened and kept, even with no picture; Automatic tries again from the first", async () => {
    const asked: MediaTrackConstraints[] = [];
    const infos: ScanInfo[] = [];
    const camera = async (c: MediaTrackConstraints) => {
      asked.push(c);
      return { getTracks: () => [{ stop: vi.fn() }] } as unknown as MediaStream;
    };
    const scanner = await startScan(fakeVideo(), () => {}, env({
      camera,
      cameras: async () => [{ id: "wide", label: "Back Camera" }, { id: "front", label: "Front Camera" }],
      decoder: async () => () => null,
      pixels: () => ({ data: new Uint8ClampedArray(64 * 4).fill(255), width: 8, height: 8 }),
      pictureWithinMs: 0,
    }), (i) => infos.push(i));
    await vi.waitFor(() => expect(infos.at(-1)?.cameras.length).toBe(2));
    await scanner!.choose("front");
    const picked = asked.length;
    expect(asked.at(-1)).toEqual({ deviceId: { exact: "front" } });
    await vi.waitFor(() => expect(infos.at(-1)).toMatchObject({ chosen: "front", picture: "blank" }), { timeout: 3000 });
    expect(asked.length).toBe(picked);
    await scanner!.choose(null);
    expect(asked.at(-1)).toHaveProperty("width");
    expect(infos.at(-1)?.chosen).toBeNull();
    scanner!.stop();
  });
});

describe("the picture shown while scanning", () => {
  it("draws each frame on the canvas at the video's shape, no wider than the preview, and stops when told", () => {
    const video = { videoWidth: 0, videoHeight: 0 };
    const drawn: number[][] = [];
    const canvas = { width: 300, height: 150, getContext: () => ({ drawImage: (_s: unknown, ...a: number[]) => void drawn.push(a) }) };
    const queued: (() => void)[] = [];
    const cancelled: number[] = [];
    let ids = 0;
    const stop = paintPreview(video, canvas as never, (f) => (queued.push(f), ++ids), (id) => void cancelled.push(id));
    queued.shift()!();
    expect(drawn).toEqual([]);
    video.videoWidth = 480;
    video.videoHeight = 640;
    queued.shift()!();
    expect([canvas.width, canvas.height]).toEqual([480, 640]);
    video.videoWidth = 1920;
    video.videoHeight = 1080;
    queued.shift()!();
    expect([canvas.width, canvas.height]).toEqual([1280, 720]);
    expect(drawn).toEqual([[0, 0, 480, 640], [0, 0, 1280, 720]]);
    stop();
    expect(cancelled).toEqual([4]);
    queued.shift()!();
    expect(drawn.length).toBe(2);
  });
});
