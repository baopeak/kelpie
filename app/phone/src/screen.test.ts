import { describe, expect, it } from "vitest";
import {
  avcC,
  avcChunk,
  Backlog,
  BACKLOG_RUN,
  followHostCursor,
  CURSOR_CATCHUP_MS,
  echoAt,
  echoPoint,
  CURSOR_ECHO_MS,
  CURSOR_SNAP_PX,
  FrameTimes,
  reconcileCursor,
  canDecode,
  canDecodeHevc,
  clampView,
  coalesce,
  codecString,
  detailsText,
  endedText,
  fitView,
  FREEZE_MS,
  Gestures,
  hostOs,
  heldMods,
  hevcChunk,
  hevcSetupFor,
  keyLabel,
  keyOp,
  KEYS,
  keysFor,
  KICK_EVERY_MS,
  LONG_PRESS_MS,
  modChar,
  modLabel,
  MODS,
  modsFor,
  pickerHint,
  shortcutHint,
  shortcutsFor,
  tapMod,
  nalType,
  nalUnits,
  Overlay,
  parseMedia,
  qualityText,
  REBIND_GRACE_MS,
  remoteText,
  sameSetup,
  ScreenSession,
  setupFor,
  SHARPEN_GAP_MS,
  STUCK_MS,
  toClient,
  scaleOf,
  toSource,
  visibleRect,
  zoomAt,
  type Frame,
  type Reply,
  type ScOp,
  type ScreenPort,
  type ScreenState,
  accel,
  afterKey,
  DOUBLE_TAP_MS,
  DOUBLE_TAP_PX,
  cursorIntoView,
  decoderWedged,
  DECODER_WEDGED_MS,
  fedSince,
  EDGE_PAN_DELAY_MS,
  EDGE_PAN_PX,
  EDGE_PAN_SPEED,
  followMargin,
  followView,
  keepInView,
  KEEP_IN_VIEW_PX,
  TRACKPAD_CURVE,
  TRACKPAD_GAIN,
} from "./screen";
import { pathRows, type ViaId } from "./screen-paths";
import type { PeerEvents, PeerSetup } from "./screen-rtc";
import { BUSY_RETRY_MS } from "./screen-busy";

/** Lets the promises a fired timer started run to their end. */
const settle = () => new Promise((done) => setTimeout(done, 0));

const bytes = (...b: number[]) => new Uint8Array(b);

describe("the computer's media messages", () => {
  it("reads a video message as the helper writes it", () => {
    // The fixture of crates/kelpie-screen/src/wire.rs (a_video_message_has_its_header_where_the_phone_reads_it).
    const m = parseMedia(bytes(1, 1, 2, 0, 9, 0, 0, 0, 0xe8, 3, 0, 0, 100, 0, 50, 0, 100, 0, 50, 0, 0, 0, 0, 1, 0x41, 0x9a));
    expect(m).toMatchObject({ kind: "video", key: false, unpaintAll: true, unpaint: [], seq: 9, captureMs: 1000, srcW: 100, srcH: 50, codedW: 100, codedH: 50 });
    expect(m?.kind === "video" && [...m.au]).toEqual([0, 0, 0, 1, 0x41, 0x9a]);
    const withRects = parseMedia(bytes(1, 1, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 10, 0xa0, 5, 0, 5, 0xd0, 2, 64, 0, 128, 0, 192, 0, 64, 0, 0, 0, 0, 1, 0x65));
    expect(withRects).toMatchObject({ key: true, unpaint: [{ x: 64, y: 128, w: 192, h: 64 }], srcW: 2560, srcH: 1440, codedW: 1280, codedH: 720 });
  });

  it("reads which part of the screen a picture is, and that it is H.265", () => {
    // The fixture of wire.rs (a_part_of_the_picture_says_which_and_h265_says_so).
    const b = bytes(1, 1, 12, 1, 9, 0, 0, 0, 0xe8, 3, 0, 0, 100, 0, 50, 0, 60, 0, 40, 0, 1, 0, 2, 0, 3, 0, 4, 0, 10, 0, 6, 0, 60, 0, 40, 0, 0, 0, 0, 1, 2, 1);
    const m = parseMedia(b);
    expect(m).toMatchObject({ kind: "video", part: { x: 10, y: 6, w: 60, h: 40 }, hevc: true, unpaint: [{ x: 1, y: 2, w: 3, h: 4 }], srcW: 100, codedW: 60 });
    expect(m?.kind === "video" && [...m.au]).toEqual([0, 0, 0, 1, 2, 1]);
    expect(parseMedia(b.subarray(0, 36)), "a header alone").toBeNull();
  });

  it("reads tiles and the cursor, and nothing that is not one", () => {
    const tile = parseMedia(bytes(1, 2, 1, 0, 5, 0, 0, 0, 77, 0, 0, 0, 0, 2, 0, 0, 0, 2, 0, 1, 0x89, 0x50));
    expect(tile).toMatchObject({ kind: "tile", format: "png", seq: 5, id: 77, rect: { x: 512, y: 0, w: 512, h: 256 } });
    expect(parseMedia(bytes(1, 3, 1, 1, 0xfd, 0xff, 0xff, 0xff, 0x90, 1, 0, 0))).toEqual({ kind: "cursor", shape: 1, visible: true, x: -3, y: 400 });
    for (const bad of [bytes(0x7b, 0x22), bytes(1), bytes(1, 1, 0, 0, 1, 0, 0, 0), bytes(1, 9, 0, 0, 0, 0), bytes(1, 3, 0, 0), bytes(1, 2, 7, 0, ...new Array(20).fill(0))]) {
      expect(parseMedia(bad)).toBeNull();
    }
  });
});

describe("H.265 made ready for WebCodecs", () => {
  const vps = bytes(0x40, 1, 0x0c), pps = bytes(0x44, 1, 0xc1), idr = bytes(0x26, 1, 0xaf);
  // Main, level 4 (120), with the emulation prevention an SPS has in its zero bytes.
  const sps = bytes(0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0xb0, 0, 0, 3, 0, 0, 3, 0, 0x78, 0xa0);
  const au = bytes(0, 0, 0, 1, ...vps, 0, 0, 0, 1, ...sps, 0, 0, 0, 1, ...pps, 0, 0, 0, 1, ...idr);

  it("builds the codec string, the hvcC description and chunks without the parameter sets", () => {
    const s = hevcSetupFor(au, 768, 1152)!;
    expect(s.codec).toBe("hvc1.1.6.L120.B0");
    expect([...s.description.subarray(0, 23)]).toEqual([1, 1, 0x60, 0, 0, 0, 0xb0, 0, 0, 0, 0, 0, 0x78, 0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
    expect([...s.description.subarray(23, 31)]).toEqual([0xa0, 0, 1, 0, 3, ...vps]);
    expect([...hevcChunk(au)]).toEqual([0, 0, 0, 3, ...idr]);
    expect(hevcSetupFor(bytes(0, 0, 0, 1, ...idr), 10, 10)).toBeNull();
  });

  it("is used only where the browser says it decodes it", async () => {
    expect(await canDecodeHevc({})).toBe(false);
    expect(await canDecodeHevc({ VideoDecoder: { isConfigSupported: async () => ({ supported: true }) } })).toBe(true);
    expect(await canDecodeHevc({ VideoDecoder: { isConfigSupported: async () => Promise.reject(new Error("no")) } })).toBe(false);
  });
});

describe("H.264 made ready for WebCodecs", () => {
  const sps = bytes(0x67, 0x4d, 0x00, 0x28, 0xaa, 0xbb);
  const pps = bytes(0x68, 0xee, 0x3c, 0x80);
  const idr = bytes(0x65, 0x88, 0x84, 0x00, 0x10);
  const au = bytes(0, 0, 0, 1, ...sps, 0, 0, 1, ...pps, 0, 0, 0, 1, ...idr, 0);

  it("splits NAL units on both start codes and keeps the codec string of the SPS", () => {
    const nals = nalUnits(au);
    expect(nals.map(nalType)).toEqual([7, 8, 5]);
    expect([...nals[2]], "the trailing zero is not the picture's, the zero inside is").toEqual([...idr]);
    expect(codecString(sps)).toBe("avc1.4d0028");
  });

  it("builds the avcC description and length-prefixed chunks without the parameter sets", () => {
    const d = avcC(sps, pps);
    expect([...d.subarray(0, 8)]).toEqual([1, 0x4d, 0x00, 0x28, 0xff, 0xe1, 0, 6]);
    expect([...d.subarray(8, 14)]).toEqual([...sps]);
    expect([...d.subarray(14, 17)]).toEqual([1, 0, 4]);
    expect([...d.subarray(17)]).toEqual([...pps]);
    expect([...avcChunk(au)]).toEqual([0, 0, 0, 5, ...idr]);
    const s = setupFor(au, 1280, 720)!;
    expect(s.codec).toBe("avc1.4d0028");
    expect(sameSetup(s, setupFor(au, 1280, 720))).toBe(true);
    expect(sameSetup(s, setupFor(au, 1920, 1080)), "a new size reconfigures").toBe(false);
    expect(setupFor(bytes(0, 0, 0, 1, ...idr), 10, 10), "no parameter sets: no decoder").toBeNull();
  });
});

describe("crisp tiles over the video", () => {
  const frame = (over: Partial<{ seq: number; unpaint: { x: number; y: number; w: number; h: number }[]; unpaintAll: boolean }> = {}) => ({ seq: 0, unpaint: [], unpaintAll: false, srcW: 1000, srcH: 500, ...over });

  it("shows a tile from its frame on, and drops it as the frame that changes its region is drawn", () => {
    const closed: string[] = [];
    const o = new Overlay<string>((img) => closed.push(img));
    o.onFrame(frame());
    o.add({ id: 1, seq: 5, rect: { x: 0, y: 0, w: 512, h: 256 }, image: "a" });
    o.add({ id: 2, seq: 5, rect: { x: 512, y: 0, w: 488, h: 256 }, image: "b" });
    expect(o.drawable(4), "not over an older frame").toEqual([]);
    expect(o.drawable(5).map((t) => t.id)).toEqual([1, 2]);
    o.onFrame(frame({ unpaint: [{ x: 600, y: 100, w: 64, h: 64 }] }));
    expect(o.drawable(9).map((t) => t.id)).toEqual([1]);
    expect(closed, "its image is freed").toEqual(["b"]);
    o.onFrame(frame({ unpaintAll: true }));
    expect(o.count).toBe(0);
    o.add({ id: 3, seq: 6, rect: { x: 0, y: 0, w: 64, h: 64 }, image: "c" });
    o.onFrame({ ...frame(), srcW: 800 });
    expect(o.count, "a new size: no tile fits").toBe(0);
  });

  it("a tile decoded only after a later frame changed its region is refused, and one elsewhere is not", () => {
    const closed: string[] = [];
    const o = new Overlay<string>((img) => closed.push(img));
    o.onFrame(frame());
    // Frame 6 changes the top-left while the image of tile 5 (matching frame 5) was still being decoded.
    o.onFrame(frame({ seq: 6, unpaint: [{ x: 0, y: 0, w: 64, h: 64 }] }));
    expect(o.add({ id: 1, seq: 5, rect: { x: 0, y: 0, w: 128, h: 64 }, image: "late" }), "it would cover the change").toBe(false);
    expect(closed).toEqual(["late"]);
    expect(o.add({ id: 2, seq: 5, rect: { x: 512, y: 0, w: 64, h: 64 }, image: "fine" })).toBe(true);
    expect(o.add({ id: 3, seq: 6, rect: { x: 0, y: 0, w: 64, h: 64 }, image: "new" }), "a tile of that frame or later is fine").toBe(true);
    o.onFrame(frame({ seq: 9, unpaintAll: true }));
    expect(o.add({ id: 4, seq: 8, rect: { x: 900, y: 400, w: 64, h: 64 }, image: "x" }), "unpaint-all covers everything").toBe(false);
  });

  it("a larger tile over the same place replaces the smaller ones under it", () => {
    const o = new Overlay<string>();
    o.onFrame(frame());
    o.add({ id: 1, seq: 1, rect: { x: 0, y: 0, w: 64, h: 64 }, image: "a" });
    o.add({ id: 2, seq: 2, rect: { x: 0, y: 0, w: 128, h: 64 }, image: "b" });
    expect(o.drawable(9).map((t) => t.id)).toEqual([2]);
  });
});

describe("where a finger lands on the picture", () => {
  const el = { left: 0, top: 100, width: 400, height: 300 };

  it("maps the screen to the source at zoom 1 and when zoomed, and back", () => {
    const v = fitView(1600, 1200);
    expect(toSource(200, 250, el, 1600, 1200, v)).toEqual({ x: 800, y: 600 });
    expect(toSource(0, 100, el, 1600, 1200, v)).toEqual({ x: 0, y: 0 });
    expect(toSource(-50, 0, el, 1600, 1200, v), "outside: the nearest edge").toEqual({ x: 0, y: 0 });
    expect(toClient(800, 600, el, 1600, 1200, v)).toEqual({ x: 200, y: 250 });
    const zoomed = zoomAt(el, 1600, 1200, v, 2, 100, 175);
    expect(zoomed.zoom).toBe(2);
    expect(toSource(100, 175, el, 1600, 1200, zoomed), "the point under the fingers stays there").toEqual({ x: 400, y: 300 });
    expect(toSource(1, 1, { left: 0, top: 0, width: 0, height: 0 }, 1600, 1200, v)).toBeNull();
  });

  it("never shows past an edge and never zooms out past the whole picture", () => {
    expect(clampView(el, 1600, 1200, { zoom: 0.5, cx: 0, cy: 0 })).toEqual({ zoom: 1, cx: 800, cy: 600 });
    const v = clampView(el, 1600, 1200, { zoom: 4, cx: 0, cy: 99_999 });
    expect(v.cx).toBe(200);
    expect(v.cy).toBe(1050);
    expect(clampView(el, 1600, 1200, { zoom: 99, cx: 800, cy: 600 }).zoom).toBe(6);
  });
});

describe("what fingers do", () => {
  const el = { left: 0, top: 0, width: 400, height: 225 };
  const f = (zoom = 1): Frame => ({ el, srcW: 1600, srcH: 900, view: { ...fitView(1600, 900), zoom } });

  it("trackpad: a finger moves the cursor by its move, a tap clicks where the cursor is", () => {
    const g = new Gestures();
    g.cursor = { x: 800, y: 450 };
    g.down({ id: 1, x: 100, y: 100 }, 0, f());
    expect(g.move({ id: 1, x: 105, y: 100 }, 30, f()).ops, "within the slop: nothing").toEqual([]);
    const moved = g.move({ id: 1, x: 120, y: 100 }, 80, f()).ops;
    // 20 px of finger at 4 source px a screen px and a gain of 1.2 (an ordinary speed, 0.3 px a ms): 96 px.
    expect(moved).toEqual([{ k: "move", x: 896, y: 450 }]);
    expect(g.up({ id: 1, x: 120, y: 100 }, 90, f()).ops).toEqual([]);
    g.down({ id: 1, x: 300, y: 10 }, 100, f());
    expect(g.up({ id: 1, x: 301, y: 11 }, 150, f()).ops, "a tap is where the cursor is, not the finger").toEqual([{ k: "click", x: 896, y: 450, b: "left" }]);
    g.down({ id: 1, x: 300, y: 10 }, 200, f());
    expect(g.up({ id: 1, x: 300, y: 10 }, 200 + LONG_PRESS_MS, f()).ops, "a long press is a right click").toEqual([{ k: "click", x: 896, y: 450, b: "right" }]);
    // Zoomed in twice, the same finger move is half as far.
    g.down({ id: 1, x: 100, y: 100 }, 1000, f(2));
    expect(g.move({ id: 1, x: 120, y: 100 }, 1030, f(2)).ops).toEqual([{ k: "move", x: 944, y: 450 }]);
  });

  it("a long press then a move drags, in either mode, and the system taking the touch lets go", () => {
    const g = new Gestures();
    g.cursor = { x: 100, y: 100 };
    g.down({ id: 1, x: 50, y: 50 }, 0, f());
    expect(g.move({ id: 1, x: 70, y: 50 }, LONG_PRESS_MS + 5, f()).ops).toEqual([{ k: "down", x: 100, y: 100, b: "left" }, { k: "move", x: 196, y: 100 }]);
    expect(g.up({ id: 1, x: 70, y: 50 }, LONG_PRESS_MS + 50, f()).ops).toEqual([{ k: "up", x: 196, y: 100, b: "left" }]);
    const d = new Gestures();
    d.mode = "direct";
    d.down({ id: 1, x: 100, y: 100 }, 0, f());
    expect(d.move({ id: 1, x: 150, y: 100 }, LONG_PRESS_MS + 1, f()).ops).toEqual([{ k: "down", x: 400, y: 400, b: "left" }, { k: "move", x: 600, y: 400 }]);
    expect(d.cancel().ops).toEqual([{ k: "up", x: 600, y: 400, b: "left" }]);
  });

  it("direct: a tap clicks under the finger, a quick drag scrolls in quarter notches", () => {
    const g = new Gestures();
    g.mode = "direct";
    g.down({ id: 1, x: 200, y: 100 }, 0, f());
    expect(g.up({ id: 1, x: 202, y: 101 }, 60, f()).ops).toEqual([{ k: "click", x: 800, y: 400, b: "left" }]);
    g.down({ id: 1, x: 200, y: 200 }, 100, f());
    // 50 screen px up = 200 source px: the page moves with the finger, so the wheel goes down, 5 notches.
    expect(g.move({ id: 1, x: 200, y: 150 }, 150, f()).ops).toEqual([{ k: "wheel", x: 800, y: 600, dx: 0, dy: 600 }]);
    expect(g.move({ id: 1, x: 200, y: 148 }, 160, f()).ops, "less than a step waits").toEqual([]);
    expect(g.up({ id: 1, x: 200, y: 148 }, 170, f()).ops).toEqual([]);
  });

  it("a scroll let go in motion glides on and slows to a stop; one that rested, or a slow one, just ends", () => {
    const flick = (rest = 0, step = 12) => {
      const g = new Gestures();
      g.mode = "direct";
      g.down({ id: 1, x: 200, y: 250 }, 0, f());
      let sent = 0;
      for (let i = 1; i <= 10; i++) for (const o of g.move({ id: 1, x: 200, y: 250 - i * step }, i * 16, f()).ops) if (o.k === "wheel") sent += o.dy;
      g.up({ id: 1, x: 200, y: 250 - 10 * step }, 160 + rest, f());
      return { g, sent };
    };
    const { g, sent } = flick();
    expect(sent, "120 screen px = 480 source px").toBe(1440);
    expect(g.gliding()).toBe(true);
    const parts: number[] = [];
    let t = 160;
    while (g.gliding() && t < 5000) {
      t += 16;
      const { ops } = g.glideTick(t);
      expect(ops.length).toBeLessThan(2);
      for (const o of ops) {
        expect(o).toMatchObject({ k: "wheel", x: 800, y: 520, dx: 0 });
        if (o.k === "wheel") parts.push(o.dy);
      }
    }
    expect(t).toBeLessThan(1200);
    expect(parts[0]).toBeGreaterThan(parts[parts.length - 1] * 3);
    // 0.75 px/ms, e-folding in 325 ms down to 0.12: about 205 screen px more.
    const total = parts.reduce((a, b) => a + b, 0);
    expect(total).toBeGreaterThan(2300);
    expect(total).toBeLessThan(2500);
    expect(flick(80).g.gliding(), "the finger rested before it lifted").toBe(false);
    expect(flick(0, 3).g.gliding(), "too slow").toBe(false);
  });

  it("a touch stops a glide and clicks nothing, with one finger or two, and the next tap clicks again", () => {
    const g = new Gestures();
    g.cursor = { x: 10, y: 10 };
    const flick = (t: number) => {
      g.down({ id: 1, x: 100, y: 200 }, t, f());
      g.down({ id: 2, x: 200, y: 200 }, t + 5, f());
      for (let i = 1; i <= 6; i++) {
        g.move({ id: 1, x: 100, y: 200 - i * 15 }, t + 10 + i * 16, f());
        g.move({ id: 2, x: 200, y: 200 - i * 15 }, t + 11 + i * 16, f());
      }
      g.up({ id: 1, x: 100, y: 110 }, t + 112, f());
      g.up({ id: 2, x: 200, y: 110 }, t + 120, f());
      expect(g.gliding(), "two fingers let go").toBe(true);
    };
    flick(0);
    g.down({ id: 3, x: 50, y: 50 }, 200, f());
    expect(g.gliding()).toBe(false);
    expect(g.held(200 + LONG_PRESS_MS + 1, f())).toBeNull();
    expect(g.up({ id: 3, x: 50, y: 50 }, 240, f()).ops).toEqual([]);
    flick(1000);
    g.down({ id: 4, x: 50, y: 50 }, 1200, f());
    g.down({ id: 5, x: 90, y: 50 }, 1205, f());
    expect(g.up({ id: 4, x: 50, y: 50 }, 1240, f()).ops).toEqual([]);
    expect(g.up({ id: 5, x: 90, y: 50 }, 1245, f()).ops, "no right click").toEqual([]);
    g.down({ id: 6, x: 50, y: 50 }, 3000, f());
    expect(g.up({ id: 6, x: 50, y: 50 }, 3040, f()).ops).toEqual([{ k: "click", x: 10, y: 10, b: "left" }]);
    flick(4000);
    g.cancel();
    expect(g.gliding()).toBe(false);
  });

  it("a finger lifted out of a pinch and put back elsewhere does not make the picture jump", () => {
    const g = new Gestures();
    g.down({ id: 1, x: 100, y: 100 }, 0, f());
    g.down({ id: 2, x: 200, y: 100 }, 10, f());
    expect(g.move({ id: 2, x: 300, y: 100 }, 50, f()).view?.zoom).toBeCloseTo(2);
    g.up({ id: 2, x: 300, y: 100 }, 60, f(2));
    g.down({ id: 3, x: 150, y: 100 }, 90, f(2));
    expect(g.move({ id: 3, x: 151, y: 100 }, 100, f(2)).view?.zoom).toBeCloseTo(2.04);
  });

  it("two fingers: a tap right-clicks, moving together scrolls, pinching zooms the view and sends nothing", () => {
    const g = new Gestures();
    g.cursor = { x: 10, y: 10 };
    g.down({ id: 1, x: 100, y: 100 }, 0, f());
    g.down({ id: 2, x: 200, y: 100 }, 10, f());
    expect(g.up({ id: 1, x: 100, y: 100 }, 60, f()).ops).toEqual([]);
    expect(g.up({ id: 2, x: 200, y: 100 }, 70, f()).ops).toEqual([{ k: "click", x: 10, y: 10, b: "right" }]);
    g.down({ id: 1, x: 100, y: 100 }, 100, f());
    g.down({ id: 2, x: 200, y: 100 }, 110, f());
    const pinch = g.move({ id: 2, x: 300, y: 100 }, 150, f());
    expect(pinch.ops).toEqual([]);
    expect(pinch.view?.zoom).toBeCloseTo(2);
    g.cancel();
    g.down({ id: 1, x: 100, y: 100 }, 200, f());
    g.down({ id: 2, x: 200, y: 100 }, 210, f());
    g.move({ id: 1, x: 100, y: 60 }, 250, f());
    const scrolled = g.move({ id: 2, x: 200, y: 60 }, 260, f());
    expect(scrolled.ops).toEqual([{ k: "wheel", x: 10, y: 10, dx: 0, dy: 240 }]);
  });

  it("three fingers tapped together ask for the keyboard and send nothing; moved, or once two scrolled, they do not", () => {
    for (const mode of ["trackpad", "direct"] as const) {
      const g = new Gestures();
      g.mode = mode;
      g.cursor = { x: 10, y: 10 };
      g.down({ id: 1, x: 100, y: 100 }, 0, f());
      g.down({ id: 2, x: 150, y: 100 }, 10, f());
      g.down({ id: 3, x: 200, y: 100 }, 20, f());
      expect(g.up({ id: 1, x: 100, y: 100 }, 80, f())).toEqual({ ops: [] });
      expect(g.up({ id: 3, x: 200, y: 100 }, 85, f())).toEqual({ ops: [] });
      expect(g.up({ id: 2, x: 150, y: 100 }, 90, f()), mode).toEqual({ ops: [], keyboard: true });
      expect(g.idle()).toBe(true);
    }
    const moved = new Gestures();
    moved.down({ id: 1, x: 100, y: 100 }, 0, f());
    moved.down({ id: 2, x: 150, y: 100 }, 10, f());
    moved.down({ id: 3, x: 200, y: 100 }, 20, f());
    expect(moved.move({ id: 3, x: 200, y: 160 }, 40, f()).ops).toEqual([]);
    moved.up({ id: 1, x: 100, y: 100 }, 80, f());
    moved.up({ id: 2, x: 150, y: 100 }, 85, f());
    expect(moved.up({ id: 3, x: 200, y: 160 }, 90, f())).toEqual({ ops: [] });
    // Two fingers already scrolling: a third one changes nothing, and no keyboard comes up.
    const scrolling = new Gestures();
    scrolling.cursor = { x: 10, y: 10 };
    scrolling.down({ id: 1, x: 100, y: 100 }, 0, f());
    scrolling.down({ id: 2, x: 200, y: 100 }, 10, f());
    scrolling.move({ id: 1, x: 100, y: 60 }, 50, f());
    scrolling.move({ id: 2, x: 200, y: 60 }, 60, f());
    scrolling.down({ id: 3, x: 300, y: 100 }, 70, f());
    scrolling.up({ id: 3, x: 300, y: 100 }, 80, f());
    scrolling.up({ id: 1, x: 100, y: 60 }, 90, f());
    expect(scrolling.up({ id: 2, x: 200, y: 60 }, 100, f()).keyboard).toBeUndefined();
  });

  it("a second finger during a one-finger gesture is ignored, and the first finger ends it", () => {
    const g = new Gestures();
    g.cursor = { x: 100, y: 100 };
    g.down({ id: 1, x: 50, y: 50 }, 0, f());
    g.move({ id: 1, x: 70, y: 50 }, 30, f());
    expect(g.idle()).toBe(false);
    g.down({ id: 2, x: 300, y: 200 }, 40, f());
    expect(g.move({ id: 2, x: 390, y: 200 }, 50, f()).ops, "the second finger moves nothing").toEqual([]);
    expect(g.move({ id: 1, x: 80, y: 50 }, 63, f()).ops).toEqual([{ k: "move", x: 244, y: 100 }]);
    expect(g.up({ id: 1, x: 80, y: 50 }, 70, f()).ops).toEqual([]);
    expect(g.move({ id: 2, x: 395, y: 200 }, 80, f()).ops, "nor after the first lifted").toEqual([]);
    expect(g.up({ id: 2, x: 395, y: 200 }, 90, f()).ops).toEqual([]);
    expect(g.idle()).toBe(true);
  });

  it("merges moves and wheels in a row, and nothing else", () => {
    const ops: ScOp[] = [{ k: "move", x: 1, y: 1 }, { k: "move", x: 2, y: 2 }, { k: "click", x: 2, y: 2, b: "left" }, { k: "wheel", x: 5, y: 5, dx: 0, dy: 120 }, { k: "wheel", x: 6, y: 6, dx: 120, dy: 120 }, { k: "key", key: "Tab", mods: [] }];
    expect(coalesce(ops)).toEqual([{ k: "move", x: 2, y: 2 }, { k: "click", x: 2, y: 2, b: "left" }, { k: "wheel", x: 5, y: 5, dx: 120, dy: 240 }, { k: "key", key: "Tab", mods: [] }]);
  });
});

/** A computer that answers as told, and a clock this test moves. */
interface RigOptions {
  route?: "direct" | "relay";
  hosted?: boolean;
  remembered?: ViaId | null;
  /** What the person's Face ID gives: an assertion, or null when they did not give it. */
  proof?: Record<string, unknown> | null;
  /** This browser has WebRTC (the session may open peers). */
  webrtc?: boolean;
  /** The computer's answer to `sc_rtc_servers` (undefined: a computer from before TURN). */
  servers?: Reply;
  /** The computer's answers to the next starts, in order; then `replies.start`. */
  startQueue?: Reply[];
}

/** A peer as the session sees it: what it sent on "i", whether it was started or closed, and its events to fire. */
interface FakePeer {
  sc: string;
  sent: object[];
  started: boolean;
  closed: boolean;
  setup: PeerSetup;
  /** "i" takes messages. */
  open: boolean;
  ev: PeerEvents;
}

function rig(replies: Partial<Record<"targets" | "start" | "stop" | "text" | "rebind" | "via", Reply>> = {}, opts: RigOptions = {}) {
  let now = 1000;
  const timers: { at: number; fn: () => void; id: number }[] = [];
  let nextId = 0;
  const sent: { sc: string; ops: ScOp[]; st: number }[] = [];
  const acks: number[] = [];
  const keyframes: number[] = [];
  const resumed: string[] = [];
  const texts: string[] = [];
  const states: (ScreenState | null)[] = [];
  const stopped: string[] = [];
  const kicks: number[] = [];
  let clip: Reply = { t: "offline" };
  const looks: { rect: unknown; hevc: boolean }[] = [];
  const sharpened: { sc: string; rect: { x: number; y: number; w: number; h: number } }[] = [];
  const starts: { target: string; via: ViaId | null; recheck?: Record<string, unknown> }[] = [];
  const remembered: ViaId[] = [];
  const proofs: string[] = [];
  const peers: FakePeer[] = [];
  const serverAsks: boolean[] = [];
  const vias: ViaId[] = [];
  const delivered: Uint8Array[] = [];
  const port: ScreenPort = {
    webrtc: () => opts.webrtc ?? false,
    peer: (sc, ev, setup) => {
      const p: FakePeer = { sc, sent: [], started: false, closed: false, open: false, ev, setup };
      peers.push(p);
      return {
        start: async () => void (p.started = true),
        send: (msg) => p.open && !p.closed && p.sent.push(msg) > 0,
        stats: async () => ({ path: "p2p", local: "host", remote: "prflx", relayProtocol: null, rttMs: 12, bytesReceived: 1 }),
        close: () => void (p.closed = true),
      };
    },
    servers: (_sc, relayOnly) => {
      serverAsks.push(relayOnly);
      return opts.servers ? Promise.resolve(opts.servers) : null;
    },
    via: async (_sc, via) => {
      vias.push(via);
      return replies.via ?? { t: "ack" };
    },
    deliver: (b) => delivered.push(b),
    targets: async () => replies.targets ?? { t: "ack", targets: [{ id: "m:\\\\.\\DISPLAY1", kind: "monitor", title: "Screen 1", app: "", shortcut: null, w: 1920, h: 1080, minimized: false, primary: true }] },
    start: async (target, via, recheck) => {
      starts.push({ target, via, recheck });
      return opts.startQueue?.shift() ?? replies.start ?? { t: "ack", result: "ok", sc: "sc1", title: "main.rs — kelpie", kind: "window", encoder: "hw" };
    },
    stop: async (sc) => {
      stopped.push(sc);
      return replies.stop ?? { t: "ack" };
    },
    text: async (_sc, text) => {
      texts.push(text);
      return replies.text ?? { t: "ack", result: "sent" };
    },
    rebind: async () => replies.rebind ?? { t: "ack" },
    resume: (sc) => resumed.push(sc),
    input: (sc, ops, st) => sent.push({ sc, ops, st }),
    ack: (_sc, seq) => acks.push(seq),
    keyframe: () => keyframes.push(now),
    sharpen: (sc, rect) => sharpened.push({ sc, rect }),
    view: (_sc, rect, hevc) => looks.push({ rect, hevc }),
    copied: async () => clip,
    kick: () => kicks.push(now),
    route: () => opts.route ?? "direct",
    hosted: () => opts.hosted ?? false,
    remembered: () => opts.remembered ?? null,
    remember: (via) => remembered.push(via),
    proof: async (target) => {
      proofs.push(target);
      return opts.proof === undefined ? { expiry: 1, auth_data: "a", client_data: "c", signature: "s" } : opts.proof;
    },
    serverNow: () => now + 5,
    now: () => now,
    setTimeout: (fn, ms) => {
      const id = ++nextId;
      timers.push({ at: now + ms, fn, id });
      return id;
    },
    clearTimeout: (id) => {
      const i = timers.findIndex((x) => x.id === id);
      if (i >= 0) timers.splice(i, 1);
    },
  };
  const advance = (ms: number) => {
    const end = now + ms;
    for (;;) {
      timers.sort((a, b) => a.at - b.at);
      const next = timers[0];
      if (!next || next.at > end) break;
      timers.shift();
      now = next.at;
      next.fn();
    }
    now = end;
  };
  const s = new ScreenSession(port, (x) => states.push(x));
  return { setClip: (r: Reply) => void (clip = r), s, sent, acks, keyframes, resumed, texts, states, stopped, kicks, sharpened, looks, starts, remembered, proofs, peers, vias, delivered, serverAsks, advance, now: () => now };
}

describe("one screen from the phone", () => {
  it("a screen the computer starts after the phone closed it is stopped at once", async () => {
    const r = rig();
    await r.s.openPicker();
    const starting = r.s.pick("w:1:2");
    r.s.close();
    await starting;
    expect(r.stopped).toEqual(["sc1"]);
    expect(r.s.state).toBeNull();
  });

  it("lists what can be seen, starts, acknowledges decoded frames and stops", async () => {
    const r = rig();
    await r.s.openPicker();
    expect(r.s.state?.targets?.[0].title).toBe("Screen 1");
    await r.s.pick("m:\\\\.\\DISPLAY1");
    expect(r.s.state).toMatchObject({ phase: "live", sc: "sc1", kind: "window" });
    r.s.media();
    r.s.decoded(1);
    expect(r.acks).toEqual([1]);
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 15, h: 720, reason: "load", degraded: true });
    expect(qualityText(r.s.state!.stats, (x) => x)).toBe("720p · 15 fps · reduced: computer busy");
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080, crisp: false });
    expect(qualityText(r.s.state!.stats, (x) => x), "the computer turned crisp text off on a slow link").toBe("1080p · 30 fps · crisp text off: slow connection");
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080, crisp: null });
    expect(qualityText(r.s.state!.stats, (x) => x), "switched off on the computer: nothing to say").toBe("1080p · 30 fps");
    r.s.onMessage({ type: "sc_state", sc: "other", state: "locked" });
    expect(r.s.state?.remote, "another screen's word changes nothing").toBe("live");
    r.s.onMessage({ type: "sc_state", sc: "sc1", state: "secure_desktop" });
    expect(remoteText(r.s.state!.remote, (x) => x)).toContain("UAC");
    r.s.onMessage({ type: "sc_state", sc: "sc1", state: "covered_dialog" });
    expect(remoteText(r.s.state!.remote, (x) => x), "another program's dialog over the shared window").toContain("Share the whole monitor to type into this dialog");
    await r.s.stop();
    expect(r.s.state?.phase).toBe("ended");
  });

  it("a frame that overtakes the start's answer is acknowledged once the screen is known", async () => {
    const r = rig();
    await r.s.openPicker();
    const starting = r.s.pick("w:1:2");
    // The picture comes on its own lane and can arrive first: nothing to acknowledge it with yet.
    r.s.decoded(1);
    r.s.skipped(2);
    expect(r.acks).toEqual([]);
    expect(r.keyframes, "the skipped frame asks for a keyframe: nothing to ask it of yet").toEqual([]);
    await starting;
    expect(r.acks, "the last of them, so the computer does not count them in flight").toEqual([2]);
    expect(r.keyframes.length, "and the keyframe it asked for goes with it").toBe(1);
    r.s.decoded(3);
    expect(r.acks).toEqual([2, 3]);
  });

  it("a refusal stays on the picker with the computer's words", async () => {
    const r = rig({ start: { t: "error", code: "host_busy", message: "The computer is too busy." } });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.s.state).toMatchObject({ phase: "pick", message: "The computer is too busy." });
  });

  it("a busy refusal says why with the computer's numbers, tries again on its own after a wait, and starts once the computer has room", async () => {
    const busy: Reply = { t: "error", code: "host_busy", reason: "memory", message: "computer's words", busy: { level: 3, reason: "memory", memory_free: 6, memory_free_mb: 480, min_free_mb: 600 } };
    const r = rig({}, { startQueue: [busy, busy] });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.s.state).toMatchObject({ phase: "pick", message: "Only 6 % of the computer's memory is free (480 MB). Close some programs on the computer.", retry: { target: "w:1:2", attempt: 0, at: r.now() + BUSY_RETRY_MS[0] } });
    r.advance(BUSY_RETRY_MS[0] - 1);
    await settle();
    expect(r.starts.length, "not before the wait").toBe(1);
    r.advance(1);
    await settle();
    expect(r.starts.length).toBe(2);
    expect(r.s.state?.retry, "still busy: the next wait is longer").toMatchObject({ attempt: 1, at: r.now() + BUSY_RETRY_MS[1] });
    r.advance(BUSY_RETRY_MS[1]);
    await settle();
    expect(r.starts.map((x) => x.target)).toEqual(["w:1:2", "w:1:2", "w:1:2"]);
    expect(r.s.state).toMatchObject({ phase: "live", sc: "sc1", retry: null });
  });

  it("tries again a bounded number of times, one at a time, and the person can stop it or start something else", async () => {
    const busy: Reply = { t: "error", code: "host_busy", reason: "cpu", message: "x", busy: { cpu: 99 } };
    const r = rig({ start: busy });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    for (const wait of BUSY_RETRY_MS) {
      r.advance(wait);
      await settle();
    }
    expect(r.starts.length).toBe(1 + BUSY_RETRY_MS.length);
    expect(r.s.state).toMatchObject({ phase: "pick", retry: null });
    expect(r.s.state?.message).toBe("The computer's processor is fully busy (99 %). Wait for a build or another heavy task on it to finish. Still busy. Tap See it to try again.");
    r.advance(60 * 60_000);
    await settle();
    expect(r.starts.length, "then it waits for the person").toBe(1 + BUSY_RETRY_MS.length);

    const stopped = rig({ start: busy });
    await stopped.s.openPicker();
    await stopped.s.pick("w:1:2");
    stopped.s.cancelRetry();
    expect(stopped.s.state).toMatchObject({ retry: null, message: expect.stringMatching(/fully busy/) });
    stopped.advance(10 * 60_000);
    await settle();
    expect(stopped.starts.length, "Stop trying stops it").toBe(1);

    const locked = rig({ start: busy });
    await locked.s.openPicker();
    await locked.s.pick("w:1:2");
    locked.s.locked();
    locked.advance(10 * 60_000);
    await settle();
    expect(locked.starts.length, "the phone locking stops it").toBe(1);
    expect(locked.s.state?.retry).toBeNull();

    const closed = rig({ start: busy });
    await closed.s.openPicker();
    await closed.s.pick("w:1:2");
    closed.s.close();
    closed.advance(10 * 60_000);
    await settle();
    expect(closed.starts.length, "leaving the screen stops it").toBe(1);

    const other = rig({}, { startQueue: [busy] });
    await other.s.openPicker();
    await other.s.pick("w:1:2");
    await other.s.pick("w:3:4");
    other.advance(10 * 60_000);
    await settle();
    expect(other.starts.map((x) => x.target), "another start replaces the waiting try").toEqual(["w:1:2", "w:3:4"]);
  });

  it("a button let go while the picture stood still is let go on the computer once it goes on, and only if it was held", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.input([{ k: "down", x: 1, y: 1, b: "left" }]);
    r.advance(FREEZE_MS + 300);
    r.s.input([{ k: "move", x: 4, y: 4 }]);
    r.s.input([{ k: "up", x: 5, y: 5, b: "left" }]);
    expect(r.sent.length).toBe(1);
    r.s.media();
    expect(r.sent.slice(1).map((x) => x.ops)).toEqual([[{ k: "up", x: 5, y: 5, b: "left" }]]);
    r.advance(FREEZE_MS + 300);
    r.s.input([{ k: "up", x: 6, y: 6, b: "left" }]);
    r.s.media();
    expect(r.sent.length).toBe(2);
  });

  it("input goes merged and stamped while live, and is dropped, not kept, otherwise", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.input([{ k: "move", x: 1, y: 1 }]);
    r.s.input([{ k: "move", x: 2, y: 2 }]);
    expect(r.sent, "moves wait a moment for the next").toEqual([]);
    r.s.input([{ k: "click", x: 2, y: 2, b: "left" }]);
    expect(r.sent).toEqual([{ sc: "sc1", ops: [{ k: "move", x: 2, y: 2 }, { k: "click", x: 2, y: 2, b: "left" }], st: 1005 }]);
    r.advance(FREEZE_MS + 300);
    expect(r.s.state?.phase).toBe("frozen");
    r.s.input([{ k: "click", x: 9, y: 9, b: "left" }]);
    expect(r.sent.length, "nothing is sent while frozen").toBe(1);
    r.s.media();
    expect(r.s.state?.phase).toBe("live");
  });

  it("frames that come and never decode ask for a keyframe, at most once a second", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    for (let i = 0; i < 12; i++) {
      r.advance(250);
      r.s.media();
    }
    expect(r.keyframes.length).toBeGreaterThanOrEqual(1);
    expect(r.keyframes.length).toBeLessThanOrEqual(2);
    expect(r.keyframes[0] - 1000).toBeGreaterThan(STUCK_MS);
  });

  it("the cursor moving alone does not count as frames that fail to decode", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    for (let i = 0; i < 12; i++) {
      r.advance(250);
      r.s.media(false);
    }
    expect(r.keyframes).toEqual([]);
    expect(r.s.state?.phase).toBe("live");
  });

  it("frames that will not be shown are acknowledged all the same, and a keyframe is asked for", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.skipped(7);
    expect(r.acks).toEqual([7]);
    expect(r.keyframes.length).toBe(1);
  });

  it("a picture that stops while the computer says it sends and the heartbeat goes on is called stuck", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.decoded(1);
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 15, h: 720 });
    for (let i = 0; i < 10; i++) {
      r.advance(250);
      r.s.onMessage({ type: "sc_fhb", sc: "sc1" });
    }
    expect(r.s.state).toMatchObject({ phase: "live", stuck: true });
    expect(r.keyframes.length).toBeGreaterThan(0);
    r.s.decoded(2);
    expect(r.s.state?.stuck).toBe(false);
    // A still screen sends nothing, and says so: not stuck.
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 0, h: 720 });
    r.advance(3000);
    r.s.onMessage({ type: "sc_fhb", sc: "sc1" });
    r.advance(250);
    expect(r.s.state?.stuck).toBe(false);
  });

  it("a pause to protect the computer is resumed by a tap, which is not sent as a click", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.onMessage({ type: "sc_state", sc: "sc1", state: "paused_load" });
    r.s.input([{ k: "click", x: 1, y: 1, b: "left" }]);
    expect(r.sent).toEqual([]);
    expect(r.resumed).toEqual(["sc1"]);
  });

  it("this phone locking ends the screen at once, and a picker is left alone", async () => {
    const r = rig();
    await r.s.openPicker();
    r.s.locked();
    expect(r.s.state?.phase, "nothing was being seen").toBe("pick");
    await r.s.pick("w:1:2");
    r.s.locked();
    expect(r.s.state).toMatchObject({ phase: "ended", message: "Ended when this phone locked." });
    r.s.input([{ k: "click", x: 1, y: 1, b: "left" }]);
    expect(r.sent).toEqual([]);
  });

  it("the key bar has the Windows key, alone and as a modifier", () => {
    expect(KEYS).toContain("Meta");
    expect(MODS).toEqual(["ctrl", "shift", "alt", "meta"]);
  });

  it("on a Mac the key bar is ⌘ ⌥ ⌃ ⇧, Spotlight takes the Windows key's place, and there is no menu key", () => {
    expect(modsFor("mac").map((m) => modLabel(m, "mac"))).toEqual(["⌘", "⌥", "⌃", "⇧"]);
    expect(modsFor("windows").map((m) => modLabel(m, "windows"))).toEqual(["Ctrl", "Shift", "Alt", "Win"]);
    const mac = keysFor("mac");
    expect(mac).not.toContain("Meta");
    expect(mac).not.toContain("ContextMenu");
    expect(mac).toContain("Spotlight");
    expect(keyLabel("Spotlight")).toBe("⌘Space");
    expect(keysFor("windows")).toEqual([...KEYS]);
    expect(keyOp("Spotlight", []), "Command+Space").toEqual({ k: "key", key: "Space", mods: ["meta"] });
    expect(keyOp("Spotlight", ["meta", "shift"]), "Command held once").toEqual({ k: "key", key: "Space", mods: ["meta", "shift"] });
    expect(keyOp("S", ["meta"]), "⌘ then S").toEqual({ k: "key", key: "S", mods: ["meta"] });
    expect(shortcutHint("mac", (x) => x)).toContain("⌘ then S");
    expect(shortcutHint("windows", (x) => x)).toContain("Ctrl then S");
    expect(pickerHint("mac", (x) => x)).toContain("login window");
  });

  it("learns which computer it is from its list and its start, and says the Mac's own reasons", async () => {
    expect(hostOs(undefined), "a computer that does not say is Windows").toBe("windows");
    const r = rig({ targets: { t: "ack", targets: [], os: "mac" }, start: { t: "ack", result: "ok", sc: "sc1", title: "Notes", kind: "window", encoder: "hw", os: "mac" }, text: { t: "error", code: "no_accessibility", message: "Not typed" } });
    await r.s.openPicker();
    expect(r.s.state?.os).toBe("mac");
    await r.s.pick("w:1:2");
    expect(r.s.state?.os).toBe("mac");
    r.s.onMessage({ type: "sc_state", sc: "sc1", state: "secure_input" });
    expect(remoteText(r.s.state!.remote, (x) => x, "mac")).toContain("password field on the Mac");
    expect(await r.s.type("hello")).toBe(false);
    expect(r.s.state).toMatchObject({ text: "not_sent", remote: "blocked" });
    expect(remoteText("blocked", (x) => x, "mac")).toContain("Privacy & Security → Accessibility");
    expect(remoteText("blocked", (x) => x, "windows")).toContain("administrator");
    expect(endedText("no_screen_permission", (x) => x), "Screen Recording taken back").toContain("Screen Recording");
  });

  it("text is said as sent or not, and never sent twice", async () => {
    const r = rig({ text: { t: "error", code: "not_sent", message: "late" } });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(await r.s.type("hunter2")).toBe(false);
    expect(r.s.state?.text).toBe("not_sent");
    expect(r.texts).toEqual(["hunter2"]);
  });

  it("a frozen picture checks the connection every two seconds and counts down the time the computer keeps the screen", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.advance(FREEZE_MS + 250);
    expect(r.s.state).toMatchObject({ phase: "frozen", graceLeft: REBIND_GRACE_MS / 1000 });
    expect(r.kicks.length, "checked at once").toBe(1);
    r.advance(KICK_EVERY_MS - 250);
    expect(r.kicks.length, "not again within two seconds").toBe(1);
    r.advance(250);
    expect(r.kicks.length).toBe(2);
    r.advance(10_000);
    expect(r.kicks.length, "no more than one every two seconds").toBe(7);
    expect(r.s.state?.graceLeft).toBe(Math.ceil((REBIND_GRACE_MS - 12_000) / 1000));
    r.advance(60_000);
    expect(r.s.state?.graceLeft, "never below nothing").toBe(0);
    await r.s.reconnected();
    expect(r.s.state).toMatchObject({ phase: "live", graceLeft: null });
    const kicked = r.kicks.length;
    r.advance(1000);
    expect(r.kicks.length, "a live picture is not checked").toBe(kicked);
  });

  it("each shown picture's age is taken by the computer's clock from the stream's start, and its median is shown each second", async () => {
    const r = rig({ start: { t: "ack", result: "ok", sc: "sc1", title: "Screen 1", kind: "monitor", encoder: "hw", t0: 500 } });
    await r.s.openPicker();
    await r.s.pick("m:1");
    expect(r.s.state?.t0).toBe(500);
    // serverNow is now + 5 = 1005: captured at 400 ms after 500, 105 ms old; at 300, 205; at 450, 55.
    for (const c of [400, 300, 450]) r.s.presented(c);
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080, kbps: 1200, stages: { ack_rtt_ms_p50: 84.6 } });
    expect(r.s.state?.age).toBe(105);
    expect(detailsText(r.s.state!.stats, "Tailscale", r.s.state!.age, (x, v) => x.replace("{ms}", String(v?.ms)))).toBe("Tailscale · 85 ms round trip · 1200 kbps · 30 fps · 1080p · 105 ms old");
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080 });
    expect(r.s.state?.age, "a second with no picture shown has no age").toBeNull();
    // A computer that does not say its clock: no age at all.
    const old = rig();
    await old.s.openPicker();
    await old.s.pick("m:1");
    old.s.presented(400);
    old.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080 });
    expect(old.s.state).toMatchObject({ t0: null, age: null });
    expect(detailsText(null, null, null, (x) => x)).toBe("");
  });

  it("Sharpen asks for the part shown once, only while crisp text is off for a slow link, and at most every three seconds", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("m:1");
    const rect = { x: 0, y: 0, w: 960, h: 540 };
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 30, h: 1080, crisp: true });
    expect(r.s.sharpen(rect), "crisp text is on: nothing to sharpen").toBe(false);
    r.s.onMessage({ type: "sc_stats", sc: "sc1", fps: 8, h: 540, crisp: false });
    expect(r.s.sharpen(rect)).toBe(true);
    expect(r.s.sharpen(rect), "not again within three seconds").toBe(false);
    r.advance(SHARPEN_GAP_MS);
    r.s.media();
    expect(r.s.sharpen(null), "no picture shown: nothing").toBe(false);
    expect(r.s.sharpen(rect)).toBe(true);
    expect(r.sharpened).toEqual([{ sc: "sc1", rect }, { sc: "sc1", rect }]);
  });

  it("tells the computer the part shown once for each change, and nothing while all of it is shown in H.264", async () => {
    const r = rig();
    await r.s.openPicker();
    await r.s.pick("m:1");
    r.s.media();
    r.s.look(null, false);
    expect(r.looks).toEqual([]);
    const rect = { x: 10, y: 20, w: 600, h: 400 };
    r.s.look(rect, true);
    r.s.look({ ...rect }, true);
    r.s.look(null, false);
    expect(r.looks).toEqual([{ rect, hevc: true }, { rect: null, hevc: false }]);
  });

  it("the computer's clipboard: its text, or why there is none, and nothing asked without a live picture", async () => {
    const r = rig();
    r.setClip({ t: "ack", text: "x" });
    expect(await r.s.copied()).toHaveProperty("error");
    await r.s.openPicker();
    await r.s.pick("m:1");
    r.s.media();
    expect(await r.s.copied()).toEqual({ text: "x", cut: false });
    r.setClip({ t: "ack", text: "x", cut: true });
    expect(await r.s.copied()).toEqual({ text: "x", cut: true });
    r.setClip({ t: "ack", text: "" });
    expect(await r.s.copied()).toMatchObject({ error: expect.stringContaining("no text") });
    r.setClip({ t: "error", code: "not_copied", message: "marked as secret" });
    expect(await r.s.copied()).toEqual({ error: "marked as secret" });
  });

  it("the part shown is the whole picture at zoom 1 and the zoomed part otherwise, in whole source pixels", () => {
    const el = { left: 0, top: 0, width: 400, height: 225 };
    expect(visibleRect(el, 1920, 1080, fitView(1920, 1080))).toEqual({ x: 0, y: 0, w: 1920, h: 1080 });
    expect(visibleRect(el, 1920, 1080, { zoom: 4, cx: 480, cy: 270 })).toEqual({ x: 240, y: 135, w: 480, h: 270 });
    expect(visibleRect(el, 0, 0, fitView(0, 0))).toBeNull();
  });

  it("a connection back asks for the screen again, and says so when it is gone", async () => {
    const r = rig({ rebind: { t: "error", code: "sc_gone", message: "gone" } });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    await r.s.reconnected();
    expect(r.s.state).toMatchObject({ phase: "ended", message: endedText("link_lost", (x) => x) });
    r.s.onMessage({ type: "sc_end", sc: "sc1", reason: "hotkey" });
    expect(r.s.state?.message, "an ended screen hears nothing more").toBe(endedText("link_lost", (x) => x));
    expect(endedText("hotkey", (x) => x)).toContain("hotkey");
  });
});

describe("whether this browser can show the screen", () => {
  it("needs WebCodecs with an H.264 decoder", async () => {
    expect(await canDecode({})).toBe(false);
    expect(await canDecode({ VideoDecoder: { isConfigSupported: async () => ({ supported: false }) } })).toBe(false);
    expect(await canDecode({ VideoDecoder: { isConfigSupported: async () => { throw new Error("no"); } } })).toBe(false);
    expect(await canDecode({ VideoDecoder: { isConfigSupported: async (c: unknown) => ({ supported: (c as { optimizeForLatency?: boolean }).optimizeForLatency === true }) } })).toBe(true);
  });
});

describe("gestures made for a phone", () => {
  const el = { left: 0, top: 0, width: 400, height: 225 };
  const f = (zoom = 1, cx = 800, cy = 450): Frame => ({ el, srcW: 1600, srcH: 900, view: { zoom, cx, cy } });
  const tap = (g: Gestures, x: number, y: number, at: number, frame = f()) => {
    g.down({ id: 1, x, y }, at, frame);
    return g.up({ id: 1, x, y }, at + 60, frame);
  };

  it("a double tap is a double click at one point: the second click goes where the first did, in either mode", () => {
    const g = new Gestures();
    g.mode = "direct";
    const first = tap(g, 100, 100, 0);
    expect(first).toEqual({ ops: [{ k: "click", x: 400, y: 400, b: "left" }], feel: "click" });
    // A finger never lands twice on the same pixel: 6 px away on the glass is 24 source px, still the first one's point.
    const second = tap(g, 106, 104, 200);
    expect(second).toEqual({ ops: [{ k: "click", x: 400, y: 400, b: "left" }], feel: "double" });
    // A third tap is a click of its own, where the finger is.
    expect(tap(g, 120, 100, 400).feel).toBe("click");
    // Too far apart, or too late: two clicks, each where it was.
    expect(tap(g, 100 + DOUBLE_TAP_PX + 1, 100, 2000).ops[0]).toMatchObject({ x: 4 * (100 + DOUBLE_TAP_PX + 1) });
    const late = new Gestures();
    late.mode = "direct";
    tap(late, 100, 100, 0);
    expect(tap(late, 104, 100, 60 + DOUBLE_TAP_MS + 1)).toMatchObject({ ops: [{ x: 416 }], feel: "click" });
    // Trackpad: both at the cursor, the second one marked a double click.
    const pad = new Gestures();
    pad.cursor = { x: 50, y: 60 };
    tap(pad, 200, 100, 0);
    expect(tap(pad, 230, 120, 150)).toEqual({ ops: [{ k: "click", x: 50, y: 60, b: "left" }], feel: "double" });
  });

  it("a tap after the system took the touches, or in the other mode, is a click of its own", () => {
    const g = new Gestures();
    g.mode = "direct";
    tap(g, 100, 100, 0);
    g.cancel();
    expect(tap(g, 102, 100, 150).feel, "after a cancel").toBe("click");
    const m = new Gestures();
    m.cursor = { x: 50, y: 60 };
    tap(m, 100, 100, 0);
    m.mode = "direct";
    expect(tap(m, 102, 100, 150), "trackpad, then direct").toEqual({ ops: [{ k: "click", x: 408, y: 400, b: "left" }], feel: "click" });
  });

  it("a trackpad pinch with the cursor out of the picture shown zooms around the fingers", () => {
    const p = new Gestures();
    p.cursor = { x: 1500, y: 100 };
    // Zoomed in at the top left: the cursor is off to the right.
    const v = f(2, 400, 225);
    const mid = { x: 200, y: 100 };
    const under = { x: v.view.cx + (mid.x - 200) / 0.5, y: v.view.cy + (mid.y - 112.5) / 0.5 };
    p.down({ id: 1, x: 150, y: 100 }, 0, v);
    p.down({ id: 2, x: 250, y: 100 }, 5, v);
    p.move({ id: 1, x: 120, y: 100 }, 30, v);
    const z = p.move({ id: 2, x: 280, y: 100 }, 40, v);
    const after = toClient(under.x, under.y, el, 1600, 900, z.view!);
    expect(Math.abs(after.x - mid.x) + Math.abs(after.y - mid.y), "the point under the fingers stays under them").toBeLessThan(1);
  });

  it("a long press is shown as held where its right click would be, and a move then picks up a drag", () => {
    const g = new Gestures();
    g.cursor = { x: 300, y: 200 };
    g.down({ id: 1, x: 100, y: 100 }, 0, f());
    expect(g.held(LONG_PRESS_MS - 1, f()), "not yet").toBeNull();
    expect(g.held(LONG_PRESS_MS, f()), "trackpad: at the cursor").toEqual({ x: 300, y: 200 });
    const drag = g.move({ id: 1, x: 120, y: 100 }, LONG_PRESS_MS + 20, f());
    expect(drag.feel).toBe("drag");
    expect(drag.ops[0]).toEqual({ k: "down", x: 300, y: 200, b: "left" });
    expect([g.dragging(), g.held(LONG_PRESS_MS + 30, f())]).toEqual([true, null]);
    expect(g.up({ id: 1, x: 120, y: 100 }, LONG_PRESS_MS + 60, f()).ops[0].k).toBe("up");
    expect(g.dragging()).toBe(false);
    // Direct: under the finger, which the magnifier follows.
    const d = new Gestures();
    d.mode = "direct";
    d.down({ id: 1, x: 50, y: 40 }, 0, f());
    expect([d.held(LONG_PRESS_MS, f()), d.finger()]).toEqual([{ x: 200, y: 160 }, { x: 50, y: 40 }]);
    expect(d.up({ id: 1, x: 50, y: 40 }, LONG_PRESS_MS + 10, f())).toEqual({ ops: [{ k: "click", x: 200, y: 160, b: "right" }], feel: "right" });
    expect(d.finger()).toBeNull();
  });

  it("a slow finger points finely and a quick one goes far; a slow finger still moves the cursor", () => {
    expect(accel(0)).toBe(TRACKPAD_CURVE[0][1]);
    expect(accel(0.3)).toBe(1);
    expect(accel(9)).toBe(TRACKPAD_CURVE[TRACKPAD_CURVE.length - 1][1]);
    expect(accel(0.1)).toBeLessThan(accel(0.2));
    const far = (ms: number) => {
      const g = new Gestures();
      g.cursor = { x: 800, y: 450 };
      g.down({ id: 1, x: 100, y: 100 }, 0, f());
      let t = 0;
      // 60 px in 6 steps of 10 px, `ms` apart.
      for (let x = 110; x <= 160; x += 10) g.move({ id: 1, x, y: 100 }, (t += ms), f());
      return g.cursor.x - 800;
    };
    expect(far(100), "slow: finer than the plain gain").toBeLessThan(60 * 4 * TRACKPAD_GAIN);
    expect(far(5), "quick: further").toBeGreaterThan(60 * 4 * TRACKPAD_GAIN);
    // Zoomed in six times, a slow one-pixel move is under a source pixel: it adds up instead of being lost.
    const fine = new Gestures();
    fine.cursor = { x: 800, y: 450 };
    fine.down({ id: 1, x: 100, y: 100 }, 0, f(6));
    fine.move({ id: 1, x: 112, y: 100 }, 100, f(6));
    const before = fine.cursor.x;
    for (let i = 1; i <= 10; i++) fine.move({ id: 1, x: 112 + i, y: 100 }, 100 + i * 100, f(6));
    expect(fine.cursor.x - before).toBeGreaterThanOrEqual(2);
  });

  it("zoomed in, the view keeps a point in it when the box changes (the keyboard), and a pinch zooms around the cursor", () => {
    expect(keepInView(el, 1600, 900, f().view, { x: 0, y: 0 }), "at zoom 1 all is shown").toEqual(f().view);
    // Zoom 2 at the centre shows 400..1200 × 225..675 at half a screen px a source px; a point at 1190 is within 40 screen px (80 source
    // px) of the right edge, so the view moves right until it is not.
    const moved = keepInView(el, 1600, 900, f(2).view, { x: 1190, y: 450 });
    expect(moved.cx).toBe(800 + (1190 + 80 - 1200));
    expect(keepInView(el, 1600, 900, f(2).view, { x: 800, y: 450 }), "inside: unchanged").toEqual(f(2).view);
    // A pinch in trackpad mode: the cursor stays where it is on the glass while the picture grows around it.
    const p = new Gestures();
    p.cursor = { x: 1200, y: 300 };
    const at = toClient(1200, 300, el, 1600, 900, f().view);
    p.down({ id: 1, x: 150, y: 100 }, 0, f());
    p.down({ id: 2, x: 250, y: 100 }, 5, f());
    // Both fingers spread (the pair's middle stays): a zoom with no pan.
    p.move({ id: 1, x: 110, y: 100 }, 30, f());
    const z = p.move({ id: 2, x: 290, y: 100 }, 40, f());
    expect(z.view!.zoom).toBeGreaterThan(1.5);
    const after = toClient(1200, 300, el, 1600, 900, z.view!);
    expect(Math.abs(after.x - at.x) + Math.abs(after.y - at.y), "the cursor did not move on the glass").toBeLessThan(1);
  });
});

describe("zoomed in, a finger moves the cursor and the view follows it", () => {
  // A phone's picture box (390 × 300) over a 1920 × 1080 screen: zoom 1 shows it 0.203 screen px a source px, zoom 3 about 0.61.
  const el = { left: 0, top: 100, width: 390, height: 300 };
  const W = 1920;
  const H = 1080;
  const f = (zoom = 3, cx = 960, cy = 540): Frame => ({ el, srcW: W, srcH: H, view: { zoom, cx, cy } });
  const onGlass = (p: { x: number; y: number }, fr: Frame) => toClient(p.x, p.y, el, W, H, fr.view);
  /** A trackpad stroke of `n` steps of (`dx`, `dy`) screen px, 16 ms apart, the frame following each view the gesture asks for. */
  const stroke = (g: Gestures, start: Frame, dx: number, dy: number, n: number, x0 = 195, y0 = 250) => {
    let fr = start;
    const views: Frame["view"][] = [];
    const glass: { x: number; y: number }[] = [];
    g.down({ id: 1, x: x0, y: y0 }, 0, fr);
    for (let i = 1; i <= n; i++) {
      const o = g.move({ id: 1, x: x0 + dx * i, y: y0 + dy * i }, i * 16, fr);
      expect(o.ops.every((op) => op.k === "move"), "a slide sends only moves: never a scroll").toBe(true);
      if (o.view) fr = { ...fr, view: o.view };
      views.push(fr.view);
      glass.push(onGlass(g.cursor, fr));
    }
    g.up({ id: 1, x: x0 + dx * n, y: y0 + dy * n }, n * 16 + 10, fr);
    return { fr, views, glass };
  };

  it("the inner area is a fifth of the box's smaller side, between 40 and 120 px", () => {
    expect(followMargin(el)).toBe(60);
    expect(followMargin({ left: 0, top: 0, width: 100, height: 100 })).toBe(KEEP_IN_VIEW_PX);
    expect(followMargin({ left: 0, top: 0, width: 1200, height: 900 })).toBe(120);
  });

  it("trackpad: inside the inner area only the cursor moves; past it the view follows, the cursor held at the line, never jumping", () => {
    const g = new Gestures();
    g.cursor = { x: 960, y: 540 };
    const m = followMargin(el);
    // A short slide right from the middle: the cursor moves on the glass, the picture stays.
    const short = stroke(g, f(), 4, 0, 10);
    expect(short.fr.view, "the view did not move").toEqual(f().view);
    expect(g.cursor.x).toBeGreaterThan(960);
    // A long slide on: the cursor glides to the inner line, then the view moves with it and the cursor stays on that line.
    const long = stroke(g, short.fr, 4, 0, 60);
    expect(long.fr.view.cx, "the view followed").toBeGreaterThan(960);
    const last = long.glass[long.glass.length - 1];
    expect(last.x).toBeCloseTo(el.left + el.width - m, 0);
    expect(last.y, "a slide right never moves the view up or down").toBeCloseTo(onGlass({ x: 0, y: 540 }, f()).y, 0);
    // Never a jump: the view moves at most as far as the cursor went past the line on any one move.
    const cxs = [short.fr.view.cx, ...long.views.map((v) => v.cx)];
    const steps = cxs.slice(1).map((cx, i) => cx - cxs[i]);
    expect(Math.min(...steps), "only ever right, with the cursor").toBeGreaterThanOrEqual(0);
    const s = scaleOf(el, W, H, f().view);
    expect(Math.max(...steps) * s, "each step no more than the finger's move times the gain at its fastest").toBeLessThanOrEqual(4 * TRACKPAD_GAIN * TRACKPAD_CURVE[TRACKPAD_CURVE.length - 1][1] + 1);
    // Back inward: the cursor moves, the view stays where it went.
    const back = stroke(g, long.fr, -3, 0, 20);
    expect(back.fr.view).toEqual(long.fr.view);
    expect(back.glass[back.glass.length - 1].x).toBeLessThan(last.x);
  });

  it("trackpad: at the picture's own edge the view stops and the cursor goes on to it", () => {
    const g = new Gestures();
    g.cursor = { x: 1800, y: 540 };
    const end = stroke(g, f(3, 1600, 540), 6, 0, 80);
    expect(end.fr.view.cx, "the view went as far as the picture goes").toBe(W - el.width / scaleOf(el, W, H, f().view) / 2);
    expect(g.cursor.x).toBe(W - 1);
  });

  it("trackpad: a cursor out of the picture shown is brought into it, and the view does not jump to it", () => {
    // The view was moved to the top left (two fingers); the cursor stayed at the bottom right.
    const fr = f(3, 400, 250);
    expect(cursorIntoView(el, W, H, fr.view, { x: 500, y: 300 }, 60), "shown already: as it is").toEqual({ x: 500, y: 300 });
    const g = new Gestures();
    g.cursor = { x: 1700, y: 1000 };
    g.down({ id: 1, x: 195, y: 250 }, 0, fr);
    const o = g.move({ id: 1, x: 175, y: 250 }, 16, fr);
    expect(o.view, "the view stays where it was put").toBeUndefined();
    const c = onGlass(g.cursor, fr);
    expect(c.x).toBeGreaterThanOrEqual(el.left);
    expect(c.x).toBeLessThanOrEqual(el.left + el.width);
    expect(c.y).toBeGreaterThanOrEqual(el.top);
    expect(c.y).toBeLessThanOrEqual(el.top + el.height);
    expect(o.ops).toEqual([{ k: "move", x: g.cursor.x, y: g.cursor.y }]);
  });

  it("trackpad: with the cursor out of sight a tap, a long press, a held drag or a two-finger tap only bring it back, clicking nothing", () => {
    // The view moved away to the top left; the cursor is still over something at the bottom right.
    const fr = f(3, 400, 250);
    const hiddenAt = { x: 1700, y: 1000 };
    const shown = (p: { x: number; y: number }) => {
      const c = onGlass(p, fr);
      return c.x >= el.left && c.x <= el.left + el.width && c.y >= el.top && c.y <= el.top + el.height;
    };
    const tapped = new Gestures();
    tapped.cursor = { ...hiddenAt };
    tapped.down({ id: 1, x: 200, y: 250 }, 0, fr);
    const o = tapped.up({ id: 1, x: 200, y: 250 }, 60, fr);
    expect(o.ops).toEqual([{ k: "move", ...tapped.cursor }]);
    expect(o.feel, "no click shown").toBeUndefined();
    expect(shown(tapped.cursor)).toBe(true);
    // Now in sight: the next tap clicks there (a click of its own, not the second half of a double click).
    tapped.down({ id: 1, x: 200, y: 250 }, 120, fr);
    expect(tapped.up({ id: 1, x: 200, y: 250 }, 180, fr)).toEqual({ ops: [{ k: "click", ...tapped.cursor, b: "left" }], feel: "click" });

    const pressed = new Gestures();
    pressed.cursor = { ...hiddenAt };
    pressed.down({ id: 1, x: 200, y: 250 }, 0, fr);
    expect(pressed.held(LONG_PRESS_MS + 10, fr), "no ring for a press at a cursor out of sight").toBeNull();
    expect(pressed.up({ id: 1, x: 200, y: 250 }, LONG_PRESS_MS + 20, fr).ops.map((op) => op.k), "no right click").toEqual(["move"]);

    const dragged = new Gestures();
    dragged.cursor = { ...hiddenAt };
    dragged.down({ id: 1, x: 200, y: 250 }, 0, fr);
    const d = dragged.move({ id: 1, x: 230, y: 250 }, LONG_PRESS_MS + 20, fr);
    expect(d.ops.map((op) => op.k), "a slide, not a drag").toEqual(["move"]);
    expect(dragged.dragging()).toBe(false);
    expect(dragged.up({ id: 1, x: 230, y: 250 }, LONG_PRESS_MS + 40, fr).ops).toEqual([]);

    const two = new Gestures();
    two.cursor = { ...hiddenAt };
    two.down({ id: 1, x: 150, y: 250 }, 0, fr);
    two.down({ id: 2, x: 250, y: 250 }, 5, fr);
    two.up({ id: 1, x: 150, y: 250 }, 50, fr);
    expect(two.up({ id: 2, x: 250, y: 250 }, 60, fr).ops.map((op) => op.k), "no right click").toEqual(["move"]);
    // Direct touch is never affected: a tap clicks under the finger.
    const direct = new Gestures();
    direct.mode = "direct";
    direct.cursor = { ...hiddenAt };
    direct.down({ id: 1, x: 200, y: 250 }, 0, fr);
    expect(direct.up({ id: 1, x: 200, y: 250 }, 60, fr).ops[0].k).toBe("click");
  });

  it("followView: at zoom 1 nothing moves, and inward moves never pan", () => {
    expect(followView(el, W, H, f(1).view, { x: 10, y: 10 }, { x: 0, y: 0 }, 60)).toEqual(f(1).view);
    const v = f().view;
    // From inside the band on the right, going left (inward): nothing.
    const inBand = toSource(el.left + el.width - 10, 250, el, W, H, v)!;
    const inward = toSource(el.left + el.width - 30, 250, el, W, H, v)!;
    expect(followView(el, W, H, v, inBand, inward, 60)).toBe(v);
  });

  it("direct: a one-finger slide moves the cursor under the finger instead of scrolling; at zoom 1 it still scrolls", () => {
    const g = new Gestures();
    g.mode = "direct";
    const fr = f();
    g.down({ id: 1, x: 150, y: 200 }, 0, fr);
    const o = g.move({ id: 1, x: 190, y: 220 }, 50, fr);
    expect(o.ops).toEqual([{ k: "move", ...toSource(190, 220, el, W, H, fr.view)! }]);
    expect(o.view, "the view stays").toBeUndefined();
    expect(g.up({ id: 1, x: 190, y: 220 }, 80, fr).ops, "lifting after a move clicks nothing").toEqual([]);
    g.down({ id: 1, x: 150, y: 200 }, 200, f(1));
    expect(g.move({ id: 1, x: 150, y: 120 }, 250, f(1)).ops[0].k, "zoom 1: a scroll, as before").toBe("wheel");
  });

  it("direct: a finger held near an edge pans the view after a moment, the cursor under it; a tap there never pans", () => {
    const g = new Gestures();
    g.mode = "direct";
    let fr = f();
    const nearRight = { x: el.left + el.width - 6, y: 250 };
    g.down({ id: 1, x: 300, y: 250 }, 0, fr);
    g.move({ id: 1, ...nearRight }, 30, fr);
    expect(g.edgePanning()).toBe(true);
    // Not at once: a finger reaching for a target near the edge is not panned away from it.
    for (let t = 40; t < 30 + EDGE_PAN_DELAY_MS; t += 16) expect(g.tick(t, fr).view, `at ${t} ms`).toBeUndefined();
    let pans = 0;
    for (let t = 30 + EDGE_PAN_DELAY_MS; t < 30 + EDGE_PAN_DELAY_MS + 500; t += 16) {
      const o = g.tick(t, fr);
      if (!o.view) continue;
      pans++;
      expect(o.view.cx, "toward the edge the finger is at").toBeGreaterThan(fr.view.cx);
      // Never faster than the edge speed allows, and the cursor stays under the finger.
      expect((o.view.cx - fr.view.cx) * scaleOf(el, W, H, fr.view)).toBeLessThanOrEqual(EDGE_PAN_SPEED * 16 + 0.001);
      fr = { ...fr, view: o.view };
      expect(o.ops).toEqual([{ k: "move", ...toSource(nearRight.x, nearRight.y, el, W, H, fr.view)! }]);
    }
    expect(pans).toBeGreaterThan(20);
    // Away from the edge: it stops.
    g.move({ id: 1, x: 200, y: 250 }, 1000, fr);
    expect(g.tick(1016, fr).view).toBeUndefined();
    g.up({ id: 1, x: 200, y: 250 }, 1030, fr);
    expect(g.edgePanning()).toBe(false);
    // A tap at the edge: a click under the finger, the view where it was.
    const tap0 = fr.view;
    g.down({ id: 1, ...nearRight }, 2000, fr);
    expect(g.tick(2000 + EDGE_PAN_DELAY_MS + 100, fr).view, "a press is not a pan").toBeUndefined();
    const click = g.up({ id: 1, ...nearRight }, 2060, fr);
    expect(click.ops[0]).toMatchObject({ k: "click", b: "left" });
    expect(click.view).toBeUndefined();
    expect(fr.view).toBe(tap0);
    expect(EDGE_PAN_PX).toBeLessThan(followMargin(el));
  });

  it("direct: a long-press drag held near an edge pans too, the button still held", () => {
    const g = new Gestures();
    g.mode = "direct";
    const fr = f();
    g.down({ id: 1, x: 100, y: 300 }, 0, fr);
    const picked = g.move({ id: 1, x: 100, y: el.top + el.height - 4 }, LONG_PRESS_MS + 10, fr);
    expect(picked.ops[0].k).toBe("down");
    g.tick(LONG_PRESS_MS + 20, fr);
    const o = g.tick(LONG_PRESS_MS + 20 + EDGE_PAN_DELAY_MS + 16, fr);
    expect(o.view!.cy, "down, toward the bottom edge").toBeGreaterThan(fr.view.cy);
    expect(o.ops[0].k).toBe("move");
    expect(g.dragging()).toBe(true);
  });

  it("trackpad never edge-pans by itself: its view follows the cursor's moves only", () => {
    const g = new Gestures();
    g.cursor = { x: 960, y: 540 };
    g.down({ id: 1, x: el.width - 4, y: 250 }, 0, f());
    g.move({ id: 1, x: el.width - 2, y: 262 }, 30, f());
    expect(g.edgePanning()).toBe(false);
    expect(g.tick(1000, f())).toEqual({ ops: [] });
  });

  it("two fingers moving together: zoomed in they move the phone's view and send nothing; at zoom 1 they scroll", () => {
    for (const mode of ["trackpad", "direct"] as const) {
      const g = new Gestures();
      g.mode = mode;
      g.cursor = { x: 960, y: 540 };
      const fr = f();
      g.down({ id: 1, x: 150, y: 250 }, 0, fr);
      g.down({ id: 2, x: 250, y: 250 }, 5, fr);
      g.move({ id: 1, x: 120, y: 250 }, 30, fr);
      const o = g.move({ id: 2, x: 220, y: 250 }, 40, fr);
      expect(o.ops, mode).toEqual([]);
      // The fingers went left 30 px: the picture went with them, so the view now shows more of the right.
      expect(o.view!.cx, mode).toBeCloseTo(960 + 30 / scaleOf(el, W, H, fr.view), 3);
      expect(o.view!.zoom, `${mode}: no zoom`).toBeCloseTo(3);
      expect(g.up({ id: 1, x: 120, y: 250 }, 60, fr).ops, "lifting sends nothing (not a right click)").toEqual([]);
      expect(g.up({ id: 2, x: 220, y: 250 }, 70, fr).ops).toEqual([]);
    }
    // A pan may leave the trackpad's cursor out of the picture shown: the view goes where the fingers took it.
    const p = new Gestures();
    p.cursor = { x: 960, y: 540 };
    p.down({ id: 1, x: 150, y: 250 }, 0, f());
    p.down({ id: 2, x: 250, y: 250 }, 5, f());
    p.move({ id: 1, x: 150 + 300, y: 250 }, 30, f());
    const far = p.move({ id: 2, x: 250 + 300, y: 250 }, 40, f());
    expect(far.view!.cx).toBeCloseTo(960 - 300 / scaleOf(el, W, H, f().view), 3);
  });
});

describe("the cursor the finger moves", () => {
  const at = (x: number, y: number, shape = 0) => ({ shape, visible: true, x, y });
  /** A stroke: the places the phone sent, one every 16 ms, the last at `end`. */
  const stroke = (places: [number, number][], end: number) =>
    places.reduce<ReturnType<typeof echoAt> | null>((e, [x, y], i) => echoAt(e, { x, y }, end - (places.length - 1 - i) * 16), null)!;

  it("is drawn where the finger put it while the computer's positions are older, and then follows the computer", () => {
    const echo = stroke([[420, 300], [460, 300], [500, 300]], 1000);
    // A round trip old: the computer still says where the cursor was before the finger moved it.
    const held = reconcileCursor(at(500, 300), at(420, 300, 1), 1100, echo);
    expect(held.drawn, "no jump back, but the shape is the computer's").toEqual(at(500, 300, 1));
    // Caught up, then a program moves it: followed at once (a place the phone never sent).
    const caught = reconcileCursor(held.drawn, at(501, 299), 1000 + CURSOR_ECHO_MS + 100, held.echo);
    expect(caught.drawn).toEqual(at(500, 300));
    expect(reconcileCursor(caught.drawn, at(640, 200), 1000 + CURSOR_ECHO_MS + 200, caught.echo).drawn).toEqual(at(640, 200));
  });

  it("is not pulled back along its path by positions that come late, even past where the finger left it", () => {
    // A zigzag that passes where it ends several times, as a finger's fine adjustments do; behind the picture on the relay the computer's
    // positions come for a while yet, the end's own place among them before older ones.
    const echo = stroke([[500, 300], [500, 350], [500, 300], [500, 350], [500, 300]], 1000);
    let drawn = at(500, 300);
    let kept: typeof echo | null = echo;
    for (const [y, t] of [[300, 1450], [350, 1500], [300, 1600], [350, 1750]] as const) {
      ({ drawn, echo: kept } = reconcileCursor(drawn, at(500, y), t, kept));
      expect(drawn.y, `a late ${y} at ${t} ms leaves it where the finger left it`).toBe(300);
    }
  });

  it("follows a place the phone never sent once the first moment is over, and any place once the wait is over", () => {
    const echo = stroke([[480, 300], [500, 300]], 1000);
    expect(reconcileCursor(at(500, 300), at(80, 90), 1000 + CURSOR_ECHO_MS - 1, echo).drawn.x, "never during the first moment").toBe(500);
    expect(reconcileCursor(at(500, 300), at(80, 90), 1000 + CURSOR_ECHO_MS, echo).drawn, "the desk's mouse, at once after it").toEqual(at(80, 90));
    expect(reconcileCursor(at(500, 300), at(480, 300), 1000 + CURSOR_CATCHUP_MS - 1, echo).drawn.x, "a place it sent: late").toBe(500);
    expect(reconcileCursor(at(500, 300), at(480, 300), 1000 + CURSOR_CATCHUP_MS, echo)).toEqual({ drawn: at(480, 300), echo: null });
  });

  it("keeps the places sent for as long as they may come back, and never jitters by a pixel or two", () => {
    let e = echoAt(null, { x: 1, y: 1 }, 0);
    e = echoAt(e, { x: 2, y: 2 }, CURSOR_CATCHUP_MS - 1);
    e = echoAt(e, { x: 3, y: 3 }, CURSOR_CATCHUP_MS + 10);
    expect(e.trail.map((t) => t.x)).toEqual([2, 3]);
    expect([e.x, e.y, e.at]).toEqual([3, 3, CURSOR_CATCHUP_MS + 10]);
    const drawn = at(500, 300);
    const near = at(500 + CURSOR_SNAP_PX, 300 - CURSOR_SNAP_PX);
    expect(reconcileCursor(drawn, near, 10_000, null).drawn).toEqual(drawn);
    expect(reconcileCursor(drawn, { ...near, x: 500 + CURSOR_SNAP_PX + 1 }, 10_000, null).drawn.x).toBe(500 + CURSOR_SNAP_PX + 1);
    expect(reconcileCursor(drawn, { ...drawn, visible: false }, 1000, echoAt(null, drawn, 999)).drawn.visible, "hidden by the computer is hidden").toBe(false);
  });

  it("is echoed where the ops sent put the computer's cursor", () => {
    expect(echoPoint([{ k: "move", x: 1, y: 2 }, { k: "move", x: 3, y: 4 }])).toEqual({ x: 3, y: 4 });
    // A tap in direct mode clicks under the finger: the computer's cursor goes there, and so is it shown, at once.
    expect(echoPoint([{ k: "click", x: 90, y: 80, b: "left" }])).toEqual({ x: 90, y: 80 });
    expect(echoPoint([{ k: "up", x: 5, y: 6, b: "left" }, { k: "key", key: "Enter", mods: [] }])).toEqual({ x: 5, y: 6 });
    expect(echoPoint([{ k: "key", key: "Tab", mods: [] }])).toBeNull();
    // A drag to 500 then a tap at 90: the computer's late 500 does not take the cursor back from where the tap put it.
    const echo = echoAt(echoAt(null, { x: 500, y: 300 }, 1000), { x: 90, y: 80 }, 1200);
    expect(reconcileCursor(at(90, 80), at(500, 300), 1700, echo).drawn).toEqual(at(90, 80));
  });
});

describe("what the phone measures of each frame", () => {
  it("counts the intervals between frames received and shown, their gaps, the decoder's time and what was never shown", () => {
    const t = new FrameTimes();
    let at = 0;
    for (let seq = 1; seq <= 20; seq++) {
      at += seq === 10 ? 300 : 33;
      t.arrival(seq, at);
      t.decoding(seq, at + 1);
      if (seq === 15) t.skipped(seq);
      else t.presented(seq, at + 6, at + 7);
    }
    const s = t.snapshot();
    expect(s.arrivalInterval.n).toBe(19);
    expect(s.arrivalInterval.p50).toBe(33);
    expect(s.arrivalInterval.max).toBe(300);
    expect(s.arrivalGaps, "one gap over 100 ms and over 250 ms").toEqual([1, 1]);
    expect(s.gapThresholdsMs).toEqual([100, 250]);
    expect(s.presentGaps).toEqual([1, 1]);
    expect(s.decodeMs.p50).toBe(5);
    expect(s.receiveToPresentMs.p95).toBe(7);
    expect(s.dropped, "the skipped one").toBe(1);
    // A frame that never comes out of the decoder counts once it is far behind.
    t.arrival(21, 2000);
    t.arrival(100, 2100);
    expect(t.snapshot().dropped).toBe(2);
  });
});
describe("a trackpad tap after the finger moved the cursor", () => {
  it("clicks where the cursor is drawn, not where a message a round trip old says it was", () => {
    // The finger moved the cursor from 440 to 500 and lifted: the echo draws it there.
    let drawn = { shape: 0, visible: true, x: 500, y: 300 };
    let tapAt = { x: 500, y: 300 };
    let echo: ReturnType<typeof echoAt> | null = echoAt(echoAt(null, { x: 440, y: 300 }, 980), { x: 500, y: 300 }, 1000);
    // The computer's message, a round trip old, still says 440.
    ({ drawn, tapAt, echo } = followHostCursor(drawn, tapAt, { shape: 0, visible: true, x: 440, y: 300 }, 1100, echo, true));
    expect(drawn.x).toBe(500);
    expect(tapAt, "the tap goes where the cursor is drawn").toEqual({ x: 500, y: 300 });
    // Still late after the first moment: the tap stays where the cursor is drawn.
    ({ drawn, tapAt, echo } = followHostCursor(drawn, tapAt, { shape: 0, visible: true, x: 440, y: 300 }, 1600, echo, true));
    expect([drawn.x, tapAt.x]).toEqual([500, 500]);
    // A place the phone never sent (moved at the desk): drawn, and the tap follows it there.
    ({ drawn, tapAt, echo } = followHostCursor(drawn, tapAt, { shape: 0, visible: true, x: 520, y: 310 }, 1700, echo, true));
    expect([drawn.x, tapAt.x]).toEqual([520, 520]);
    // With a finger down the gesture's own point is not touched.
    ({ tapAt } = followHostCursor(drawn, { x: 7, y: 8 }, { shape: 0, visible: true, x: 600, y: 600 }, 5000, null, false));
    expect(tapAt).toEqual({ x: 7, y: 8 });
  });
});

describe("a decoder that is wedged", () => {
  it("was given a frame a while ago and has shown nothing since: made again; a working or new one is left alone", () => {
    expect(decoderWedged(null, null, 99_999), "nothing given yet").toBe(false);
    expect(decoderWedged(1_000, null, 1_000 + DECODER_WEDGED_MS - 1), "a moment to decode it").toBe(false);
    expect(decoderWedged(1_000, null, 1_000 + DECODER_WEDGED_MS), "nothing ever came out").toBe(true);
    expect(decoderWedged(1_000, 1_020, 60_000), "it showed that frame: working, however long the screen stays still").toBe(false);
    // An iPhone that slept: pictures came out before, then a frame went in and nothing came out of it.
    expect(decoderWedged(5_000, 4_990, 5_000 + DECODER_WEDGED_MS)).toBe(true);
  });

  it("waits from the first frame given since the last picture, not from the latest one", () => {
    // Frames keep coming every 33 ms and none comes out: the wait is not started over by each one.
    let fed: number | null = null;
    for (let t = 0; t <= 2_000; t += 33) fed = fedSince(fed, null, t);
    expect(fed).toBe(0);
    expect(decoderWedged(fed, null, 2_000)).toBe(true);
    // Working: each picture comes out right after its frame, so the next frame starts a new wait.
    expect(fedSince(1_000, 1_010, 1_033)).toBe(1_033);
    expect(fedSince(1_000, 990, 1_033), "still waiting for the frame given at 1000").toBe(1_000);
  });
});

describe("a decoder that is behind", () => {
  it("is skipped to the next keyframe only past its own usual queue, for several deltas in a row", () => {
    const b = new Backlog();
    // An Android decoder that always keeps three chunks: never behind.
    let skips = 0;
    for (let i = 0; i < 100; i++) if (b.skip(3, i * 33)) skips++;
    expect(skips).toBe(0);
    // It falls behind for real: skipped once the run is long enough.
    const run = [6, 7, 8].map((n, i) => b.skip(n, 4000 + i * 33));
    expect(run).toEqual(Array.from({ length: BACKLOG_RUN }, (_, i) => i === BACKLOG_RUN - 1));
    b.reset();
    expect(b.skip(8, 4200), "a keyframe starts the run again").toBe(false);
    // A decoder that keeps none: three waiting for three deltas is behind.
    const c = new Backlog();
    c.skip(0, 0);
    expect([3, 3, 3].map((n, i) => c.skip(n, 10 + i * 33))).toEqual([false, false, true]);
  });
});
describe("choosing how the screen connects", () => {
  const paths = [{ id: "auto", ok: true }, { id: "tailscale", ok: false, why: "no_direct_link" }, { id: "relay", ok: true }] as const;
  const targets: Reply = { t: "ack", targets: [{ id: "w:1:2", kind: "window", title: "Code", app: "Code.exe", shortcut: "ide", w: 100, h: 100, minimized: false, primary: false }], paths: [...paths], relay: { ours: true, host: "relay.example" } };

  it("preselects Automatic, or the way chosen last when it can be used, and keeps a new choice", async () => {
    const plain = rig({ targets });
    await plain.s.openPicker();
    expect(plain.s.state).toMatchObject({ via: "auto", relay: { ours: true, host: "relay.example" } });
    const kept = rig({ targets }, { remembered: "relay" });
    await kept.s.openPicker();
    expect(kept.s.state?.via).toBe("relay");
    const gone = rig({ targets }, { remembered: "tailscale" });
    await gone.s.openPicker();
    expect(gone.s.state?.via, "a remembered way that cannot be used now is not preselected").toBe("auto");
    kept.s.choosePath("auto");
    expect(kept.s.state?.via).toBe("auto");
    expect(kept.remembered).toEqual(["auto"]);
    kept.s.choosePath("webrtc" as ViaId);
    expect(kept.remembered, "a way the computer did not list is ignored").toEqual(["auto"]);
  });

  it("starts through Tailscale without Face ID, and says which way was used", async () => {
    const r = rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via: "tailscale" } }, { route: "direct" });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.proofs).toEqual([]);
    expect(r.starts).toEqual([{ target: "w:1:2", via: "auto", recheck: undefined }]);
    expect(r.s.state).toMatchObject({ phase: "live", usedVia: "tailscale" });
  });

  it("asks for Face ID over the screen before a start through the relay, and sends it with the start", async () => {
    const r = rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via: "relay" } }, { route: "relay", hosted: true });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.proofs).toEqual(["w:1:2"]);
    expect(r.starts[0]).toMatchObject({ via: "auto", recheck: { auth_data: "a", signature: "s" } });
    expect(r.s.state?.usedVia).toBe("relay");
    const chosen = rig({ targets }, { route: "direct" });
    await chosen.s.openPicker();
    chosen.s.choosePath("relay");
    await chosen.s.pick("w:1:2");
    expect(chosen.proofs, "the relay chosen on a direct link needs it too").toEqual(["w:1:2"]);
  });

  it("does not start when Face ID was not given, and the person can try again", async () => {
    const r = rig({ targets }, { route: "relay", proof: null });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.starts).toEqual([]);
    expect(r.s.state).toMatchObject({ phase: "pick" });
    expect(r.s.state?.message).toMatch(/Not verified/);
  });

  it("says Face ID was needed, and shows the computer's words for the other refusals", async () => {
    const face = rig({ targets, start: { t: "error", code: "needs_face_id", message: "Needs Face ID." } }, { route: "relay" });
    await face.s.openPicker();
    await face.s.pick("w:1:2");
    expect(face.s.state).toMatchObject({ phase: "pick" });
    expect(face.s.state?.message).toMatch(/Face ID did not reach your computer in time/);
    for (const code of ["relay_budget_spent", "screen_remote_off"]) {
      const r = rig({ targets, start: { t: "error", code, message: `computer says ${code}` } }, { route: "relay" });
      await r.s.openPicker();
      await r.s.pick("w:1:2");
      expect(r.s.state?.message).toBe(`computer says ${code}`);
    }
  });

  it("a try on its own after a busy refusal never asks for Face ID: once the computer has room the person taps to start", async () => {
    const busy: Reply = { t: "error", code: "host_busy", reason: "lag", message: "x", busy: { lag_ms: 250 } };
    const r = rig({ targets }, { route: "relay", startQueue: [busy, busy, { t: "error", code: "needs_face_id", message: "Needs Face ID." }] });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.proofs).toEqual(["w:1:2"]);
    expect(r.s.state?.message).toBe("The computer is responding slowly. Wait for a build or another heavy task on it to finish.");
    r.advance(BUSY_RETRY_MS[0]);
    await settle();
    r.advance(BUSY_RETRY_MS[1]);
    await settle();
    expect(r.proofs, "Face ID only for the tap").toEqual(["w:1:2"]);
    expect(r.starts.map((x) => x.recheck === undefined)).toEqual([false, true, true]);
    expect(r.s.state).toMatchObject({ phase: "pick", retry: null, message: "The computer is less busy now. Tap See it to start." });
  });

  it("a computer that lists no ways is asked as before: no choice, no Face ID", async () => {
    const r = rig({}, { route: "relay" });
    await r.s.openPicker();
    expect(r.s.state?.paths).toBeNull();
    await r.s.pick("w:1:2");
    expect(r.proofs).toEqual([]);
    expect(r.starts).toEqual([{ target: "w:1:2", via: null, recheck: undefined }]);
  });

  it("a screen closed while Face ID is asked is not started", async () => {
    const r = rig({ targets }, { route: "relay" });
    await r.s.openPicker();
    const starting = r.s.pick("w:1:2");
    r.s.close();
    await starting;
    expect(r.starts).toEqual([]);
  });

  it("the details line names the way the computer used, else the phone's own", () => {
    const t = (x: string) => x;
    expect(detailsText({ kbps: 400 }, "this network", null, t, "relay")).toBe("the relay · 400 kbps");
    expect(detailsText({ kbps: 400 }, "the relay", null, t, "tailscale")).toBe("Tailscale · 400 kbps");
    expect(detailsText({ kbps: 400 }, "Tailscale", null, t, "webrtc")).toBe("Tailscale · 400 kbps");
    expect(detailsText({ kbps: 400 }, "Tailscale", null, t)).toBe("Tailscale · 400 kbps");
  });
});

describe("the screen peer to peer", () => {
  const paths = [{ id: "auto", ok: true }, { id: "tailscale", ok: false, why: "no_direct_link" }, { id: "p2p", ok: true }, { id: "relay", ok: true }] as const;
  const targets: Reply = { t: "ack", targets: [{ id: "w:1:2", kind: "window", title: "Code", app: "Code.exe", shortcut: "ide", w: 100, h: 100, minimized: false, primary: false }], paths: [...paths], relay: { ours: true, host: "relay.example" } };
  const onRelay = (via: string) => rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via } }, { route: "relay", hosted: true, webrtc: true });
  const video = (seq: number) => {
    const b = new Uint8Array(40);
    b[0] = 0x01;
    b[1] = 1;
    new DataView(b.buffer).setUint32(4, seq, true);
    return b;
  };

  it("Automatic on the relay starts at once and opens a peer beside it; acknowledgements and input move onto it once the computer says so", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.s.state).toMatchObject({ phase: "live", usedVia: "relay" });
    expect(r.peers).toHaveLength(1);
    expect(r.peers[0]).toMatchObject({ sc: "sc1", started: true });
    // Before the computer moved the picture: still on the link.
    r.s.decoded(1);
    expect(r.acks).toEqual([1]);
    r.peers[0].open = true;
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    expect(r.s.state?.path).toBe("p2p");
    r.s.decoded(2);
    r.s.input([{ k: "click", x: 1, y: 2, b: "left" }]);
    expect(r.acks, "the link no more").toEqual([1]);
    expect(r.peers[0].sent).toEqual([{ type: "sc_ack", seq: 2 }, { type: "sc_input", ops: [{ k: "click", x: 1, y: 2, b: "left" }], st: r.now() + 5 }]);
    // A channel that cannot take it now: the link carries it.
    r.peers[0].open = false;
    r.s.decoded(3);
    expect(r.acks).toEqual([1, 3]);
  });

  it("the live keyboard's keys stay on the link its text goes by, so that a Backspace never comes after the letters typed over it", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.peers[0].open = true;
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    expect(r.s.keys([{ k: "key", key: "Backspace", mods: [] }])).toBe(true);
    expect(r.peers[0].sent).toEqual([]);
    r.s.onMessage({ type: "sc_end", sc: "sc1", reason: "hotkey" });
    expect(r.s.keys([{ k: "key", key: "Enter", mods: [] }])).toBe(false);
  });

  it("the details line names P2P from the browser's stats", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    r.advance(1200);
    await Promise.resolve();
    await Promise.resolve();
    expect(r.s.state?.pathStats).toMatchObject({ path: "p2p", rttMs: 12 });
    expect(detailsText({ kbps: 900 }, "the relay", null, (x) => x, "relay", r.s.state!.pathStats)).toBe("P2P · {ms} ms round trip · 900 kbps");
    expect(detailsText({ kbps: 900 }, null, null, (x) => x, null, { path: "turn", local: "relay", remote: "host", relayProtocol: "udp", rttMs: null, bytesReceived: 0 })).toBe("TURN · 900 kbps");
  });

  it("a peer that fails leaves the picture on the link, and Automatic does not try again on its own for a while", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "relay", state: "failed", why: "not_open" });
    expect(r.peers[0].closed).toBe(true);
    expect(r.s.state?.p2pFailed).toBe(true);
    await r.s.stop();
    r.s.close();
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.peers, "no new peer within the retry time").toHaveLength(1);
    const row = pathRowsOf(r.s);
    expect(row).toMatchObject({ ok: true, why: "A direct connection did not work from this network a moment ago." });
  });

  it("the picture going back to the link closes the peer, and a computer's switch is followed", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "failed", why: "ice_disconnected" });
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "relay", state: "live", why: "ice_disconnected" });
    expect(r.s.state?.path).toBe("link");
    expect(r.peers[0].closed).toBe(true);
    r.s.decoded(4);
    expect(r.acks).toEqual([4]);
  });

  it("peer to peer from the start opens a peer at once; a reconnect opens a new one", async () => {
    const r = onRelay("p2p");
    await r.s.openPicker();
    r.s.choosePath("p2p");
    await r.s.pick("w:1:2");
    expect(r.starts[0].via).toBe("p2p");
    expect(r.peers).toHaveLength(1);
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    await r.s.reconnected();
    expect(r.peers).toHaveLength(2);
    expect(r.peers[0].closed, "the one in use stays until the computer moves to the new one").toBe(false);
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    expect(r.peers[0].closed).toBe(true);
    expect(r.peers[1].closed).toBe(false);
  });

  it("switching the way mid-screen asks the computer, and opens a peer for peer to peer", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    r.s.choosePath("relay");
    await r.s.pick("w:1:2");
    expect(r.peers, "the relay chosen: no peer").toHaveLength(0);
    await r.s.switchVia("p2p");
    expect(r.vias).toEqual(["p2p"]);
    expect(r.peers).toHaveLength(1);
    expect(r.remembered.at(-1)).toBe("p2p");
    const refused = rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via: "relay" }, via: { t: "error", code: "method_off", message: "Turned off." } }, { route: "relay", webrtc: true });
    await refused.s.openPicker();
    refused.s.choosePath("relay");
    await refused.s.pick("w:1:2");
    await refused.s.switchVia("p2p");
    expect(refused.peers).toHaveLength(0);
    expect(refused.s.state?.message).toBe("Turned off.");
  });

  it("a live peer that dropped (the phone moved networks) is not a failure of the way: Automatic offers again once the link is back", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "failed", why: "ice_disconnected" });
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "relay", state: "live", why: "ice_disconnected" });
    expect(r.s.state?.p2pFailed).toBe(false);
    await r.s.reconnected();
    expect(r.peers).toHaveLength(2);
    expect(r.peers[1].started).toBe(true);
  });

  it("video older than what the view has is not shown again, whichever way it came", async () => {
    const r = onRelay("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.s.incoming(video(5))).toBe(true);
    expect(r.s.incoming(video(4)), "the link's last frame after the peer's keyframe").toBe(false);
    expect(r.s.incoming(video(6))).toBe(true);
    expect(r.s.incoming(new Uint8Array([0x01, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])), "a cursor always goes").toBe(true);
    // Closed, its last frames still come (a page that slept reads them late): they go nowhere, and the next screen counts from 0 again.
    r.s.close();
    expect(r.s.incoming(video(900))).toBe(false);
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.s.incoming(video(1)), "the next screen's first frame").toBe(true);
  });

  it("no peer without WebRTC in this browser, and the row says why", async () => {
    const r = rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via: "relay" } }, { route: "relay", webrtc: false });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.peers).toHaveLength(0);
    expect(pathRowsOf(r.s)).toMatchObject({ ok: false, why: "This browser cannot connect peer to peer (no WebRTC)." });
  });
});

function pathRowsOf(s: ScreenSession) {
  return pathRows(s.state?.paths, s.state?.relay, s.side(s.state?.p2pFailed ?? false), (x) => x).find((r) => r.id === "p2p");
}
describe("the screen through the relay's TURN", () => {
  const paths = [{ id: "auto", ok: true }, { id: "p2p", ok: true }, { id: "relay_turn", ok: true }, { id: "relay", ok: true }] as const;
  const targets: Reply = { t: "ack", targets: [{ id: "w:1:2", kind: "window", title: "Code", app: "Code.exe", shortcut: "ide", w: 100, h: 100, minimized: false, primary: false }], paths: [...paths], relay: { ours: true, host: "relay.example" } };
  const TURN = [{ urls: "stun:stun.cloudflare.com:3478" }, { urls: ["turn:turn.example:3478?transport=udp"], username: "u", credential: "c" }];
  const on = (via: string, servers?: Reply) => rig({ targets, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via } }, { route: "relay", hosted: true, webrtc: true, servers });
  const flush = () => new Promise((r) => setTimeout(r, 0));

  it("Automatic asks the computer for its servers first and makes the peer with them, TURN's included", async () => {
    const r = on("relay", { t: "ack", ice_servers: TURN, turn: null });
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    await flush();
    expect(r.serverAsks).toEqual([false]);
    expect(r.peers[0].setup).toEqual({ servers: TURN, relayOnly: false });
  });

  it("Direct (peer to peer) chosen asks for no TURN: STUN only", async () => {
    const r = on("p2p", { t: "ack", ice_servers: TURN, turn: null });
    await r.s.openPicker();
    r.s.choosePath("p2p");
    await r.s.pick("w:1:2");
    await flush();
    expect(r.serverAsks).toEqual([]);
    expect(r.peers[0].setup.servers[0].urls).toMatch(/^stun:/);
    expect(r.peers[0].setup.servers).toHaveLength(1);
  });

  it("the relay's TURN chosen opens a peer through TURN alone, and none when the computer has no TURN to give", async () => {
    const r = on("relay", { t: "ack", ice_servers: TURN, turn: null });
    await r.s.openPicker();
    r.s.choosePath("relay_turn");
    await r.s.pick("w:1:2");
    await flush();
    expect(r.starts[0].via).toBe("relay_turn");
    expect(r.peers[0].setup.relayOnly).toBe(true);
    const none = on("relay", { t: "ack", ice_servers: [{ urls: "stun:x" }], turn: "turn_not_configured" });
    await none.s.openPicker();
    none.s.choosePath("relay_turn");
    await none.s.pick("w:1:2");
    await flush();
    expect(none.peers).toHaveLength(0);
    expect(none.s.state?.message).toMatch(/TURN is not available now/);
  });

  it("renewed credentials open a new peer of the same kind with them, without asking again", async () => {
    const r = on("relay", { t: "ack", ice_servers: TURN, turn: null });
    await r.s.openPicker();
    r.s.choosePath("relay_turn");
    await r.s.pick("w:1:2");
    await flush();
    r.s.onMessage({ type: "sc_path", sc: "sc1", path: "p2p", state: "live" });
    const renewed = [{ urls: ["turn:turn.example:3478"], username: "u2", credential: "c2" }];
    r.s.onMessage({ type: "sc_rtc_servers", sc: "sc1", ice_servers: renewed });
    await flush();
    expect(r.peers).toHaveLength(2);
    expect(r.peers[1].setup).toEqual({ servers: renewed, relayOnly: true });
    expect(r.serverAsks, "the servers came with the message").toEqual([true]);
    expect(r.peers[0].closed, "the one in use stays until the computer swaps").toBe(false);
  });

  it("Automatic through the relay with peer to peer not usable goes through TURN, and a computer that started TURN only gets its peer", async () => {
    const noP2p = rig({ targets: { ...targets, paths: [{ id: "auto", ok: true }, { id: "p2p", ok: false, why: "method_off" }, { id: "relay_turn", ok: true }, { id: "relay", ok: true }] }, start: { t: "ack", result: "ok", sc: "sc1", title: "Code", kind: "window", via: "relay" } }, { route: "relay", hosted: true, webrtc: true, servers: { t: "ack", ice_servers: TURN, turn: null } });
    await noP2p.s.openPicker();
    await noP2p.s.pick("w:1:2");
    await flush();
    expect(noP2p.peers[0]?.setup.relayOnly).toBe(true);
    const turnOnly = on("relay_turn", { t: "ack", ice_servers: TURN, turn: null });
    await turnOnly.s.openPicker();
    await turnOnly.s.pick("w:1:2");
    await flush();
    expect(turnOnly.peers[0]?.setup.relayOnly, "the computer waits for a TURN peer: Automatic opens it").toBe(true);
  });

  it("a computer from before TURN gives no servers: Automatic uses STUN, and TURN alone opens nothing", async () => {
    const r = on("relay");
    await r.s.openPicker();
    await r.s.pick("w:1:2");
    expect(r.peers[0].setup.relayOnly).toBe(false);
    expect(r.peers[0].setup.servers[0].urls).toMatch(/^stun:/);
  });

  it("the row names the relay, and the details say what went through TURN", () => {
    const row = pathRows([{ id: "relay_turn", ok: false, why: "turn_budget_spent" }], { ours: true, host: "r" }, { hosted: true, webrtc: true }, (x, v) => (v ? x.replace("{relay}", String(v.relay)) : x))[0];
    expect(row).toMatchObject({ label: "Kelpie's relay (TURN)", ok: false });
    expect(row.why).toMatch(/TURN allowance is used up/);
    expect(detailsText({ kbps: 300, turn_mb: 120 }, null, null, (x, v) => (v ? x.replace(/\{(\w+)\}/g, (_m, k: string) => String(v[k])) : x), null, { path: "turn", local: "relay", remote: "srflx", relayProtocol: "udp", rttMs: 80, bytesReceived: 0 })).toBe("TURN · 80 ms round trip · 300 kbps · 120 MB through TURN");
  });
});

describe("the remote screen's shortcut deck and lockable modifiers", () => {
  const ids = (os: "windows" | "mac") => shortcutsFor(os).map((shortcut) => shortcut.id);
  const op = (os: "windows" | "mac", id: string) => shortcutsFor(os).find((shortcut) => shortcut.id === id)?.op;

  it("puts the common shortcuts first on Windows, in the settled order", () => {
    expect(ids("windows")).toEqual(["copy", "paste", "Enter", "Backspace", "undo", "selectAll", "cut", "Delete", "Escape", "Tab", "redo", "save", "find", "switchApp", "desktop", "snip", "newTab", "closeTab", "refresh", "taskManager"]);
    expect(op("windows", "copy")).toEqual({ k: "key", key: "C", mods: ["ctrl"] });
    expect(op("windows", "redo")).toEqual({ k: "key", key: "Y", mods: ["ctrl"] });
    expect(op("windows", "switchApp")).toEqual({ k: "key", key: "Tab", mods: ["alt"] });
    expect(op("windows", "snip")).toEqual({ k: "key", key: "S", mods: ["meta", "shift"] });
    expect(op("windows", "taskManager")).toEqual({ k: "key", key: "Escape", mods: ["ctrl", "shift"] });
    expect(op("windows", "refresh")).toEqual({ k: "key", key: "F5", mods: [] });
  });

  it("uses Command on a Mac and omits Show desktop", () => {
    expect(ids("mac")).toEqual(["copy", "paste", "Enter", "Backspace", "undo", "selectAll", "cut", "Delete", "Escape", "Tab", "redo", "save", "find", "switchApp", "snip", "newTab", "closeTab", "refresh", "taskManager"]);
    expect(ids("mac")).not.toContain("desktop");
    expect(op("mac", "copy")).toEqual({ k: "key", key: "C", mods: ["meta"] });
    expect(op("mac", "redo")).toEqual({ k: "key", key: "Z", mods: ["meta", "shift"] });
    expect(op("mac", "switchApp")).toEqual({ k: "key", key: "Tab", mods: ["meta"] });
    expect(op("mac", "snip")).toEqual({ k: "key", key: "4", mods: ["meta", "shift"] });
    expect(op("mac", "taskManager")).toEqual({ k: "key", key: "Escape", mods: ["meta", "alt"] });
    expect(op("mac", "refresh")).toEqual({ k: "key", key: "R", mods: ["meta"] });
  });

  it("arms a modifier for one key, locks it on a second tap, and releases it on the next", () => {
    let state = tapMod({}, "shift");
    expect(state).toEqual({ shift: "armed" });
    expect(heldMods(state)).toEqual(["shift"]);
    expect(afterKey(state)).toEqual({});

    state = tapMod(state, "shift");
    expect(state).toEqual({ shift: "locked" });
    expect(afterKey(state)).toEqual({ shift: "locked" });
    expect(tapMod(state, "shift")).toEqual({});

    state = tapMod(tapMod({ shift: "locked" }, "ctrl"), "alt");
    expect(state).toEqual({ shift: "locked", ctrl: "armed", alt: "armed" });
    expect(heldMods(state)).toEqual(["ctrl", "shift", "alt"]);
    expect(afterKey(state)).toEqual({ shift: "locked" });
  });

  it("turns a modifier plus one ASCII letter or digit into a key operation, never other text", () => {
    expect(modChar("s", ["ctrl"])).toEqual({ k: "key", key: "S", mods: ["ctrl"] });
    expect(modChar("7", ["meta", "shift"])).toEqual({ k: "key", key: "7", mods: ["meta", "shift"] });
    expect(modChar("c", [])).toBeNull();
    expect(modChar("ab", ["ctrl"])).toBeNull();
    expect(modChar("é", ["ctrl"])).toBeNull();
    expect(modChar(null, ["ctrl"])).toBeNull();
  });
});

describe("zoomed two-finger scroll and live target switching", () => {
  const frame = (zoom = 2.5): Frame => ({
    el: { left: 0, top: 0, width: 400, height: 300 },
    srcW: 1600,
    srcH: 1200,
    view: { zoom, cx: 800, cy: 600 },
  });

  it("scrolls the computer instead of panning when zoomScroll is enabled, while pinch still zooms", () => {
    const g = new Gestures();
    g.zoomScroll = true;
    const f = frame(2.5);
    g.down({ id: 1, x: 180, y: 150 }, 0, f);
    g.down({ id: 2, x: 220, y: 150 }, 10, f);
    // Parallel slide upward by 40 px: emits wheel ops and does not change the zoomed viewport.
    g.move({ id: 1, x: 180, y: 110 }, 20, f);
    const scrolled = g.move({ id: 2, x: 220, y: 110 }, 25, f);
    expect(scrolled.view).toBeUndefined();
    expect(scrolled.ops.some((o) => o.k === "wheel" && o.dy > 0)).toBe(true);
    g.up({ id: 1, x: 180, y: 110 }, 30, f);
    g.up({ id: 2, x: 220, y: 110 }, 35, f);

    // Spreading fingers apart by > 24 px still enters pinch mode and zooms.
    g.down({ id: 3, x: 180, y: 150 }, 100, f);
    g.down({ id: 4, x: 220, y: 150 }, 110, f);
    const pinched = g.move({ id: 4, x: 280, y: 150 }, 120, f);
    expect(pinched.ops).toEqual([]);
    expect((pinched.view?.zoom ?? 0)).toBeGreaterThan(2.5);
  });

  it("refreshes targets and switches to another window while live without losing Face ID protection", async () => {
    let scSeq = 0;
    const stopped: string[] = [];
    const started: string[] = [];
    let proofResult: Record<string, unknown> | null = { ok: true };
    let targetCall = 0;
    const port: ScreenPort = {
      targets: async () => {
        targetCall++;
        return {
          t: "ack",
          os: "windows",
          paths: [{ id: "relay", ok: true }],
          targets: targetCall === 1
            ? [{ id: "m:0", kind: "monitor", title: "Main", app: "", shortcut: null, w: 1920, h: 1080, minimized: false, primary: true }]
            : [
                { id: "m:0", kind: "monitor", title: "Main", app: "", shortcut: null, w: 1920, h: 1080, minimized: false, primary: true },
                { id: "w:9", kind: "window", title: "Code", app: "Code", shortcut: "ide", w: 1200, h: 800, minimized: false, primary: false },
              ],
        };
      },
      start: async (target) => {
        started.push(target);
        return { t: "ack", sc: `sc-${++scSeq}`, title: target === "m:0" ? "Main" : "Code", kind: target.startsWith("m:") ? "monitor" : "window", via: "relay", os: "windows" };
      },
      stop: async (sc) => { stopped.push(sc); return { t: "ack" }; },
      rebind: async () => ({ t: "ack" }),
      input: () => {},
      text: async () => ({ t: "ack", result: "sent" }),
      copied: async () => ({ t: "offline" }),
      ack: () => {},
      keyframe: () => {},
      resume: () => {},
      sharpen: () => {},
      view: () => {},
      kick: () => {},
      route: () => "relay",
      hosted: () => false,
      remembered: () => null,
      remember: () => {},
      proof: async () => proofResult,
      now: () => 1000,
      serverNow: () => 1000,
      setTimeout: (fn) => setTimeout(fn, 10_000),
      clearTimeout: (id) => clearTimeout(id as ReturnType<typeof setTimeout>),
    };
    const s = new ScreenSession(port, () => {});
    await s.openPicker();
    await s.pick("m:0");
    expect(s.state?.phase).toBe("live");
    expect(s.state?.target).toBe("m:0");

    // Refresh targets while live keeps stream active and populates newly opened windows.
    expect(await s.refreshTargets()).toBe(true);
    expect(s.state?.phase).toBe("live");
    expect(s.state?.targets?.map((r) => r.id)).toEqual(["m:0", "w:9"]);

    // Cancelling Face ID leaves the existing live stream untouched.
    proofResult = null;
    expect(await s.switchTarget("w:9")).toBe(false);
    expect(s.state?.phase).toBe("live");
    expect(s.state?.sc).toBe("sc-1");
    expect(stopped).toEqual([]);

    // Verified Face ID stops old stream and starts the new target.
    proofResult = { ok: true };
    expect(await s.switchTarget("w:9")).toBe(true);
    expect(stopped).toEqual(["sc-1"]);
    expect(started).toEqual(["m:0", "w:9"]);
    expect(s.state?.phase).toBe("live");
    expect(s.state?.sc).toBe("sc-2");
    expect(s.state?.target).toBe("w:9");
    expect(s.state?.title).toBe("Code");
    s.close();
  });
});
