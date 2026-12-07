// Scanning the pairing QR code inside the installed app: a camera scan would open the browser instead, whose storage is not the app's.
// The browser's own BarcodeDetector where there is one, otherwise a small decoder loaded only then (qr-decode.ts). No camera, or no
// permission, leaves the person with pasting the link, which is always offered.

/** How often a frame is looked at. */
const SCAN_GAP_MS = 200;
/** Frames are read at this width at most: enough for a code on a screen, and little work for the phone. */
const FRAME_WIDTH = 960;
/** The picture shown is drawn at this width at most. */
const PREVIEW_WIDTH = 1280;

export interface FrameSource {
  videoWidth: number;
  videoHeight: number;
}

interface BarcodeDetectorLike {
  detect(source: unknown): Promise<{ rawValue?: string }[]>;
}

export interface ScanEnv {
  /** The camera's stream for these video constraints, or a rejection. Undefined when this browser or origin has none. */
  camera?: (video: MediaTrackConstraints) => Promise<MediaStream>;
  /** The cameras, asked once the first one was granted, when their names can be read. */
  cameras?: () => Promise<CameraChoice[]>;
  BarcodeDetector?: { new (o: { formats: string[] }): BarcodeDetectorLike; getSupportedFormats?: () => Promise<string[]> };
  /** The decoder for when there is no detector. */
  decoder: () => Promise<(rgba: Uint8ClampedArray, w: number, h: number) => string | null>;
  /** The pixels of the frame now. */
  pixels: (source: FrameSource) => { data: Uint8ClampedArray; width: number; height: number } | null;
  /** How long a camera has to show a picture before the next way of asking is tried. */
  pictureWithinMs?: number;
}

export type Detect = (source: FrameSource) => Promise<string | null>;

function pixelsOf(canvas: HTMLCanvasElement) {
  return (source: FrameSource) => {
    if (!source.videoWidth || !source.videoHeight) return null;
    const scale = Math.min(1, FRAME_WIDTH / source.videoWidth);
    canvas.width = Math.round(source.videoWidth * scale);
    canvas.height = Math.round(source.videoHeight * scale);
    const c = canvas.getContext("2d", { willReadFrequently: true });
    if (!c) return null;
    c.drawImage(source as unknown as HTMLVideoElement, 0, 0, canvas.width, canvas.height);
    return c.getImageData(0, 0, canvas.width, canvas.height);
  };
}

/** The first way to ask: the back camera, wide enough for a code across the room. The others follow when it shows no picture: on an
 *  iPhone 15 Pro the size alone may pick a camera that stays white. */
const FIRST_ASK: MediaTrackConstraints = { facingMode: { ideal: "environment" }, width: { ideal: 1280 } };
const PLAIN_ASK: MediaTrackConstraints = { facingMode: { ideal: "environment" } };
/** How many cameras by id are tried after the two ways above. */
const MAX_BY_ID = 3;

/** A camera the person can pick. */
export interface CameraChoice {
  id: string;
  label: string;
}

const FRONT = /front|user|trước|facetime/i;

/** The cameras to offer, back ones first and the plainest name first among them: on an iPhone "Back Camera" is the single wide lens,
 *  where "Back Triple Camera" and the like switch lenses by themselves. A camera with no name (no permission yet) is "Camera" and its number, the same in both languages. */
export function orderCameras(devices: readonly { kind: string; deviceId: string; label: string }[]): CameraChoice[] {
  return devices
    .filter((d) => d.kind === "videoinput" && d.deviceId)
    .map((d, i) => ({ id: d.deviceId, label: d.label.trim() || `Camera ${i + 1}`, front: FRONT.test(d.label) }))
    .sort((a, b) => Number(a.front) - Number(b.front) || a.label.length - b.label.length)
    .map(({ id, label }) => ({ id, label }));
}

/** The back cameras of a list from `orderCameras`, for trying by themselves. */
export const backOnly = (cams: readonly CameraChoice[]) => cams.filter((c) => !FRONT.test(c.label)).map((c) => c.id);

export function browserScanEnv(): ScanEnv {
  const media = navigator.mediaDevices;
  return {
    camera: media?.getUserMedia ? (video) => media.getUserMedia({ audio: false, video }) : undefined,
    cameras: media?.enumerateDevices ? async () => orderCameras(await media.enumerateDevices()) : undefined,
    BarcodeDetector: (window as unknown as { BarcodeDetector?: ScanEnv["BarcodeDetector"] }).BarcodeDetector,
    decoder: () => import("./qr-decode").then((m) => m.decodeQr),
    pixels: pixelsOf(document.createElement("canvas")),
  };
}

/** A frame with no picture in it: every sampled pixel about the same brightness (all white, all black). A real scene, even a blank
 *  wall, has the sensor's noise and shading in it. */
export function blankFrame(rgba: Uint8ClampedArray): boolean {
  const pixels = rgba.length >> 2;
  if (!pixels) return true;
  const step = Math.max(1, Math.floor(pixels / 2048));
  let lo = 255;
  let hi = 0;
  for (let i = 0; i < pixels; i += step) {
    const v = (rgba[i * 4] * 77 + rgba[i * 4 + 1] * 150 + rgba[i * 4 + 2] * 29) >> 8;
    if (v < lo) lo = v;
    if (v > hi) hi = v;
  }
  return hi - lo < 6;
}

/** The decoder, loaded the first time a frame needs it. Where it is the only way to read, it is loaded first (`chooseDetect`): if it cannot be, there is no scanner to offer. */
function viaDecoder(env: ScanEnv): Detect {
  let decode: Awaited<ReturnType<ScanEnv["decoder"]>> | undefined;
  return async (source) => {
    decode ??= await env.decoder();
    const frame = env.pixels(source);
    return frame ? decode(frame.data, frame.width, frame.height) : null;
  };
}

/** How frames are read here: the browser's detector when it does QR codes, or the decoder. A detector that claims to and then refuses a frame is not asked again. */
export async function chooseDetect(env: ScanEnv): Promise<Detect> {
  const fallback = viaDecoder(env);
  const Native = env.BarcodeDetector;
  if (Native) {
    try {
      const formats = await Native.getSupportedFormats?.();
      if (!formats || formats.includes("qr_code")) {
        const detector = new Native({ formats: ["qr_code"] });
        let works = true;
        return async (source) => {
          if (works) {
            try {
              return (await detector.detect(source))[0]?.rawValue ?? null;
            } catch {
              works = false;
            }
          }
          return fallback(source);
        };
      }
    } catch {
      /* the decoder, then */
    }
  }
  const decode = await env.decoder();
  return async (source) => {
    const frame = env.pixels(source);
    return frame ? decode(frame.data, frame.width, frame.height) : null;
  };
}

/** Keeps drawing the camera's frames on `canvas` until the returned function is called. The picture is shown this way and not by the
 *  video element itself: on an iPhone 15 Pro Max (Safari) the video element stayed white while its frames could be read. */
export function paintPreview(
  video: FrameSource,
  canvas: { width: number; height: number; getContext(id: "2d"): Pick<CanvasRenderingContext2D, "drawImage"> | null },
  frame: (paint: () => void) => number = requestAnimationFrame,
  cancel: (id: number) => void = cancelAnimationFrame,
): () => void {
  let id = 0;
  let stopped = false;
  const paint = () => {
    if (stopped) return;
    const w = video.videoWidth;
    const h = video.videoHeight;
    if (w && h) {
      const scale = Math.min(1, PREVIEW_WIDTH / w);
      const cw = Math.round(w * scale);
      const ch = Math.round(h * scale);
      if (canvas.width !== cw || canvas.height !== ch) {
        canvas.width = cw;
        canvas.height = ch;
      }
      canvas.getContext("2d")?.drawImage(video as unknown as CanvasImageSource, 0, 0, cw, ch);
    }
    id = frame(paint);
  };
  id = frame(paint);
  return () => {
    stopped = true;
    cancel(id);
  };
}

export interface Scanner {
  stop(): void;
  /** Switches to one camera by id, kept even when it shows no picture; null goes back to choosing by itself. */
  choose(id: string | null): Promise<void>;
}

/** What the camera does now, for the line under the picture: which camera, its size, its track, whether a picture came. */
export interface ScanInfo {
  label: string;
  width: number;
  height: number;
  track: "live" | "muted" | "ended";
  picture: "waiting" | "ok" | "blank";
  /** Which way of asking this is (1 = the first), of how many known so far. */
  attempt: number;
  of: number;
  /** The cameras the person can pick, once they are known. */
  cameras: CameraChoice[];
  /** The camera the person picked; null while Kelpie chooses. */
  chosen: string | null;
}

/** Starts the camera in `video` and calls `found` with each code it reads until stopped. Null when there is no camera to use. While
 *  Kelpie chooses, a camera that shows no picture within a moment is let go and the next way of asking is tried (another size, then
 *  each back camera by id); a camera the person picked stays. `info` hears each change. The camera is let go on stop, whatever happened. */
export async function startScan(
  video: HTMLVideoElement,
  found: (text: string) => void,
  env: ScanEnv = browserScanEnv(),
  info: (i: ScanInfo) => void = () => {},
): Promise<Scanner | null> {
  const camera = env.camera;
  if (!camera) return null;
  let asks: MediaTrackConstraints[] = [FIRST_ASK, PLAIN_ASK];
  let attempt = 0;
  let stream: MediaStream;
  try {
    stream = await camera(asks[0]);
  } catch {
    return null;
  }
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let cameras: CameraChoice[] | null = null;
  let chosen: string | null = null;
  /** Bumped by each switch, so that a switch overtaken by another lets its camera go. */
  let turn = 0;
  let since = Date.now();
  let picture: ScanInfo["picture"] = "waiting";
  const track = () => stream.getVideoTracks?.()[0];
  const tell = () => {
    const tr = track();
    const set = tr?.getSettings?.() ?? {};
    info({
      label: tr?.label ?? "",
      width: video.videoWidth || set.width || 0,
      height: video.videoHeight || set.height || 0,
      track: !tr || tr.readyState === "ended" ? "ended" : tr.muted ? "muted" : "live",
      picture,
      attempt: attempt + 1,
      of: asks.length,
      cameras: cameras ?? [],
      chosen,
    });
  };
  const watch = () => {
    const tr = track();
    if (tr) tr.onmute = tr.onunmute = tr.onended = () => !stopped && tell();
  };
  const letGo = () => {
    for (const t of stream.getTracks()) t.stop();
    video.srcObject = null;
  };
  const stop = () => {
    stopped = true;
    turn++;
    clearTimeout(timer);
    letGo();
  };
  const show = async () => {
    video.srcObject = stream;
    video.setAttribute("playsinline", "");
    video.setAttribute("autoplay", "");
    video.muted = true;
    await video.play();
    since = Date.now();
    picture = "waiting";
    watch();
    tell();
  };
  /** The cameras, read once: their names exist only after a first camera was granted. */
  let reading: Promise<void> | null = null;
  const known = () =>
    (reading ??= (async () => {
      let list: CameraChoice[] = [];
      try {
        list = (await env.cameras?.()) ?? [];
      } catch {
        /* none to offer */
      }
      cameras = list;
      if (!chosen) asks = [...asks, ...backOnly(list).slice(0, MAX_BY_ID).map((id) => ({ deviceId: { exact: id } }))];
    })());
  /** Opens `asks[at]` in place of the camera now. False when it could not be opened. */
  const open = async (at: number): Promise<boolean> => {
    const mine = ++turn;
    letGo();
    try {
      const next = await camera(asks[at]);
      if (stopped || mine !== turn) {
        for (const t of next.getTracks()) t.stop();
        return true;
      }
      stream = next;
      attempt = at;
      await show();
      return true;
    } catch {
      attempt = at;
      return false;
    }
  };
  /** The next way of asking, when this one shows no picture. False when there is none left (the last one keeps running). */
  const next = async (): Promise<boolean> => {
    await known();
    while (attempt + 1 < asks.length) if (await open(attempt + 1)) return true;
    return false;
  };
  const choose = async (id: string | null) => {
    if (stopped) return;
    chosen = id;
    if (id) {
      asks = [{ deviceId: { exact: id } }];
    } else {
      asks = [FIRST_ASK, PLAIN_ASK];
      if (cameras) asks.push(...backOnly(cameras).slice(0, MAX_BY_ID).map((c) => ({ deviceId: { exact: c } })));
    }
    if (!(await open(0)) && !stopped) {
      picture = "blank";
      tell();
    }
  };
  try {
    await show();
    void known().then(() => !stopped && tell());
    const detect = await chooseDetect(env);
    const within = env.pictureWithinMs ?? 2500;
    const look = async () => {
      if (stopped) return;
      if (picture !== "ok" && video.srcObject) {
        const frame = env.pixels(video);
        if (frame && !blankFrame(frame.data)) {
          picture = "ok";
          tell();
        } else if (Date.now() - since > within && picture === "waiting") {
          if (chosen || !(await next())) {
            picture = "blank";
            tell();
          }
          if (stopped) return;
        }
      }
      let text: string | null = null;
      try {
        if (video.srcObject) text = await detect(video);
      } catch {
        /* the next frame */
      }
      if (stopped) return;
      if (text) found(text);
      timer = setTimeout(() => void look(), SCAN_GAP_MS);
    };
    void look();
  } catch {
    stop();
    return null;
  }
  return { stop, choose };
}
