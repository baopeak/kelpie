// The computer's screen on the phone: what to see (its screens, Kelpie and IDEs first, then windows), then the picture, which a finger drives
// as a trackpad or directly. The picture takes the whole phone screen: everything else sits behind one small round button that floats over it
// (screen-fab.ts) and opens a menu with the mode, the keyboard, the mouse buttons, Fit, Sharpen, the help, the connection's lines and Stop.
// The keyboard (a key bar with Ctrl, Shift and Alt, ⌘ ⌥ ⌃ ⇧ on a Mac, and a field for text sent as one message, said as sent or not sent)
// comes up from the menu or a three-finger tap; the mouse buttons float over the bottom of the picture. Video is decoded with WebCodecs and drawn with the crisp tiles and the cursor over it; the logic is screen.ts.
// Nothing waits to be shown: a decoded frame is drawn as it comes out of the decoder (no smoothing buffer), on a low-latency canvas where the
// browser offers one, and a frame the decoder is too far behind for is skipped. The cursor is a layer of its own over the picture: moving it
// never draws the picture again, so it follows the finger at the screen's own rate, at once where the finger puts it (local echo).
import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { Portal } from "solid-js/web";
import { deviceOrientation, FAB_IDLE_MS, FabFinger, fabFaded, fabFromPoint, fabPlace, fabSnap, keepFabPos, keptFabPos, type FabPos, type Orientation } from "./screen-fab";
import { Icon, type IconName } from "./icons";
import { afterKey, avcChunk, Backlog, canDecode, canDecodeHevc, clampView, decoderWedged, fedSince, detailsText, echoAt, echoPoint, fitView, FrameTimes, followHostCursor, Gestures, hevcChunk, hevcSetupFor, heldMods, keepInView, keyLabel, keyOp, keysFor, LONG_PRESS_MS, mergeMods, modChar, modLabel, modsFor, Overlay, parseMedia, pickerHint, qualityText, remoteText, sameSetup, setupFor, shortcutHint, shortcutsFor, tapMod, toClient, visibleRect, type CursorEcho, type DecoderSetup, type Feel, type Frame, type GestureOut, type Mod, type ModState, type Rect, type ScOp, type Shortcut, type TargetRow, type View } from "./screen";
import { holdPageStill, keepFocusOnPointerDown, watchKeyboardState, type KeyboardViewportState } from "./screen-page-guard";
import { screenBarOpen, screenGesturesSeen, screenKeyboard, screenMouseBar, screenZoomScroll, type Keyboard } from "./prefs";
import { KeyboardSwitch } from "./keyboard-switch";
import { LiveKeyboard, type LiveHandle } from "./live-field";
import { chordFor, LIVE_KEYS_API, LiveQueue, type LiveOp } from "./live-keys";
import { holdToRepeat } from "./press-repeat";
import { needsSessions } from "./inbox-order";
import { NeedsYou } from "./needs-you";
import { canSharpen, connected, daemonApi, livePathNow, onScreenMedia, openSession, sessions, remoteScreen, remoteScreens, route } from "./phone-state";
import { EnterGuard } from "../../src/lib/composer-core";
import { growCap, insertChip, SCREEN_DRAFT_KEY, SCREEN_TEXT_OPTS_API, screenNewLine, screenSubmit, screenTextRequest, typingPieces } from "./compose";
import { screenHistory } from "./history";
import { QuickChips } from "./quick-chips";
import { MicButton } from "./mic-button";
import { store } from "./storage";
import { pathText } from "./conn-path";
import { needsProof, pathRows, type ViaId } from "./screen-paths";
import { HOSTED } from "./hosted";
import { msg, t } from "./i18n";
import { stayAwake } from "./stay-awake";


type Deck = "shortcuts" | "keys" | "quick" | "tools";
const DECK_KEY = "kelpie-screen-deck-v2";
const DECKS: { id: Deck; icon: IconName; label: string }[] = [
  { id: "shortcuts", icon: "command", label: msg("Shortcuts") },
  { id: "keys", icon: "keyboard", label: msg("Keys") },
  { id: "quick", icon: "bolt", label: msg("Quick texts") },
  { id: "tools", icon: "edit", label: msg("Text tools") },
];
const readDeck = (v: string | null): Deck => (v === "keys" || v === "quick" || v === "tools" ? v : "shortcuts");

/** Characters a phone keyboard keeps on another page, for prompts and shells: the key bar puts them in the text box. */
const CHAR_KEYS = ["/", "@", "~", "|", "`"] as const;

/** The keys that go on while they are held, as on a keyboard. */
const REPEATS: ReadonlySet<string> = new Set(["Backspace", "Delete", "ArrowLeft", "ArrowUp", "ArrowDown", "ArrowRight", "PageUp", "PageDown"]);

/** What a finger does in each mode, as the help sheet lists it: the gesture, then what the computer gets. */
const GESTURE_ROWS: Record<"trackpad" | "direct", [string, string][]> = {
  trackpad: [
    [msg("Slide one finger"), msg("Moves the cursor: slowly for a small target, quickly to cross the screen")],
    [msg("Tap"), msg("Clicks where the cursor is")],
    [msg("Tap twice"), msg("Double-clicks there")],
    [msg("Hold, then lift, or tap with two fingers"), msg("Right-clicks")],
    [msg("Hold until the ring shows, then move"), msg("Drags; lift the finger to drop")],
    [msg("Slide one finger, zoomed in"), msg("The cursor moves inside the picture shown; near an edge the view follows it")],
    [msg("Tap with the cursor out of sight"), msg("Brings the cursor back into view and clicks nothing; tap again to click")],
    [msg("Slide two fingers"), msg("Scrolls; zoomed in, moves this phone's view instead (Fit, then slide, to scroll)")],
    [msg("Pinch"), msg("Zooms this phone's view around the cursor; Fit shows all of it again")],
    [msg("Tap with three fingers"), msg("Opens the keyboard on this phone; nothing goes to the computer")],
  ],
  direct: [
    [msg("Tap"), msg("Clicks under the finger")],
    [msg("Tap twice"), msg("Double-clicks there")],
    [msg("Hold, then lift, or tap with two fingers"), msg("Right-clicks")],
    [msg("Hold until the ring shows, then move"), msg("Drags, with a magnifier above the finger; lift it to drop")],
    [msg("Slide one finger"), msg("Scrolls; zoomed in, moves the cursor under the finger, and holding it near an edge moves the view")],
    [msg("Slide two fingers"), msg("Scrolls; zoomed in, moves this phone's view instead (Fit, then slide, to scroll)")],
    [msg("Pinch"), msg("Zooms this phone's view; Fit shows all of it again")],
    [msg("Tap with three fingers"), msg("Opens the keyboard on this phone; nothing goes to the computer")],
  ],
};

/** A short buzz to confirm a click or a long press, where the browser can (Android; Safari on the iPhone cannot). */
function buzz(ms: number) {
  try {
    navigator.vibrate?.(ms);
  } catch {
    /* not allowed here: the ring on the picture says it */
  }
}
const BUZZ: Record<Feel, number> = { click: 8, double: 14, right: 20, drag: 25 };
const FEEL_TEXT: Record<Feel, string> = { click: "", double: msg("Double click"), right: msg("Right click"), drag: "" };
/** The magnifier's size (CSS pixels) and how much it enlarges. */
const LOUPE = 110;
const LOUPE_ZOOM = 2;

/** The ways the computer lists for the screen, as the rows of Connect through (none from a computer that offers no choice). */
const connectRows = () => pathRows(remoteScreen()?.paths, remoteScreen()?.relay, { ...remoteScreens.side(remoteScreen()?.p2pFailed ?? false), hosted: HOSTED }, t);
/** The way chosen can be used now (always, from a computer that offers no choice). */
const startable = () => !connectRows().length || !!connectRows().find((r) => r.id === remoteScreen()?.via)?.ok;

/** Connect through: Automatic, Tailscale and the relay, each with whether it can be used and why not. The choice is kept for this pairing. */
function ConnectThrough() {
  const s = () => remoteScreen()!;
  return (
    <Show when={connectRows().length}>
      <h3 class="muted">{t("Connect through")}</h3>
      <div class="connect-through" role="radiogroup" aria-label={t("Connect through")} data-connect-through>
        <For each={connectRows()}>
          {(r) => (
            <label class="row connect-row" classList={{ off: !r.ok }} data-via={r.id} data-ok={String(r.ok)}>
              <input type="radio" name="screen-via" checked={s().via === r.id} disabled={!r.ok || s().phase !== "pick"} onChange={() => remoteScreens.choosePath(r.id)} />
              <span class="takeover-row-main">
                <span>{r.label}<Show when={r.recommended}> <span class="chip" data-via-recommended>{t("Recommended")}</span></Show></span>
                <span class="muted">{r.ok ? t("Available") : r.why}</span>
              </span>
            </label>
          )}
        </For>
      </div>
    </Show>
  );
}

/** The way the picture takes while it is shown, switched without ending the screen: Automatic, peer to peer, or the link's own way. */
function SwitchWay() {
  const s = () => remoteScreen()!;
  const rows = () => connectRows().filter((r) => r.id === "auto" || r.id === "p2p" || r.id === (s().usedVia === "tailscale" || route() === "direct" ? "tailscale" : "relay"));
  return (
    <Show when={rows().some((r) => r.id === "p2p")}>
      <label class="muted screen-way" data-switch-way>
        {t("Connect through")}{" "}
        <select value={s().via} disabled={s().phase !== "live"} onChange={(e) => void remoteScreens.switchVia(e.currentTarget.value as ViaId)}>
          <For each={rows()}>{(r) => <option value={r.id} disabled={!r.ok}>{r.label}</option>}</For>
        </select>
      </label>
    </Show>
  );
}

function Group(props: { title: string; rows: TargetRow[] }) {
  const s = () => remoteScreen()!;
  return (
    <Show when={props.rows.length}>
      <h3 class="muted">{props.title}</h3>
      <For each={props.rows}>
        {(r) => (
          <div class="row takeover-row" data-target={r.id}>
            <div class="takeover-row-main">
              <div>{r.title}</div>
              <div class="muted">{r.kind === "monitor" ? `${r.w}×${r.h}${r.primary ? ` · ${t("main screen")}` : ""}` : r.title === r.app ? "" : r.app}{r.minimized ? ` · ${t("minimized")}` : ""}</div>
            </div>
            <button class="btn primary" disabled={s().phase !== "pick" || !connected() || !startable()} onClick={() => void remoteScreens.pick(r.id)}>{t("See it")}</button>
          </div>
        )}
      </For>
    </Show>
  );
}

/** After a busy refusal: when the phone asks the computer again, counted down, and a way to stop asking. Mounted only while a try waits. */
function RetryLine(props: { at: number }) {
  const [now, setNow] = createSignal(Date.now());
  const tick = setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(tick));
  const left = () => Math.max(0, Math.ceil((props.at - now()) / 1000));
  return (
    <p class="muted" role="status" data-busy-retry>
      {t("Trying again in {n} s.", { n: left() })}{" "}
      <button class="btn" onClick={() => remoteScreens.cancelRetry()}>{t("Stop trying")}</button>
    </p>
  );
}

function Picker() {
  const s = () => remoteScreen()!;
  const rows = (pred: (r: TargetRow) => boolean) => (s().targets ?? []).filter(pred);
  return (
    <div class="card takeover-pick">
      <h2>{t("See the computer's screen")}</h2>
      <p class="muted">{pickerHint(s().os, t)}</p>
      <Show when={s().message}><p class="banner bad" role="status">{s().message}</p></Show>
      <Show when={s().retry}>{(r) => <RetryLine at={r().at} />}</Show>
      <Show when={s().targets} fallback={<p class="muted">{t("Asking the computer…")}</p>}>
        <ConnectThrough />
        <Show when={connectRows().length && needsProof(s().via, route())}>
          <p class="muted" data-face-id-note>{t("Starting through the relay asks for Face ID once for the screen you pick.")}</p>
        </Show>
        <Group title={t("Screens")} rows={rows((r) => r.kind === "monitor")} />
        <Group title={t("Kelpie and code editors")} rows={rows((r) => r.kind === "window" && !!r.shortcut)} />
        <Group title={t("Windows")} rows={rows((r) => r.kind === "window" && !r.shortcut)} />
      </Show>
    </div>
  );
}

/** A small cursor shown where the computer's is, its point at the centre (24, 24) of its 48×48 box (`.screen-cursor`): an arrow, or an I-beam
 *  over text. Vector, so it is crisp at any pixel ratio. */
function CursorShape(props: { shape: number }) {
  return (
    <Show when={props.shape === 1} fallback={
      <svg width="14" height="22" viewBox="-1 -1 14 22" style={{ left: "23px", top: "23px" }}>
        <path d="M0 0 L0 16 L4.5 12 L8 19 L10.5 18 L7 11 L12 11 Z" fill="#fff" stroke="#000" stroke-width="1.5" />
      </svg>
    }>
      <svg width="6" height="20" viewBox="-3 -10 6 20" style={{ left: "21px", top: "14px" }}>
        <rect x="-1.5" y="-9" width="3" height="18" fill="#fff" stroke="#000" stroke-width="1.5" />
      </svg>
    </Show>
  );
}

function Live() {
  const s = () => remoteScreen()!;
  let stage!: HTMLDivElement;
  let box!: HTMLDivElement;
  let canvas!: HTMLCanvasElement;
  let cursorEl!: HTMLDivElement;
  let loupeEl: HTMLCanvasElement | undefined;
  let textField!: HTMLTextAreaElement;
  const gestures = new Gestures();
  const [mode, setMode] = createSignal<"trackpad" | "direct">("trackpad");
  const [modState, setModState] = createSignal<ModState>({});
  // The text to type: kept as a draft in this browser (not while hidden), so a closed keyboard or a trip to another app loses nothing.
  const [text, setText] = createSignal(store.get(SCREEN_DRAFT_KEY) ?? "");
  const [debug, setDebug] = createSignal(false);
  const [view, setView] = createSignal<View>({ zoom: 1, cx: 0, cy: 0 });
  const [queue, setQueue] = createSignal(0);
  // What the fingers did, shown on the picture: rings where clicks went (gone after a moment), the long press held, a drag going on, the
  // direct mode's magnifier (CSS pixels from the picture box's corner).
  const [marks, setMarks] = createSignal<{ id: number; x: number; y: number; feel: Feel }[]>([]);
  const [hold, setHold] = createSignal<{ x: number; y: number } | null>(null);
  const [dragging, setDragging] = createSignal(false);
  const [loupe, setLoupe] = createSignal<{ x: number; y: number } | null>(null);
  const [help, setHelp] = createSignal(!screenGesturesSeen.get());
  // The on-screen mouse (floating over the bottom of the picture), and whether its Hold keeps the left button down.
  const [mouseBar, setMouseBar] = createSignal(screenMouseBar.get());
  const [holding, setHolding] = createSignal(false);
  // Zoomed in (>1x): toggle whether two parallel fingers scroll the remote computer instead of panning the phone's viewport.
  const zoomScroll = screenZoomScroll.get;
  // Live monitor/window switcher inside the screen menu.
  const [switcherOpen, setSwitcherOpen] = createSignal(false);
  /** The text on the computer's clipboard, shown to be copied here (null: not asked for). */
  const [pcClip, setPcClip] = createSignal<{ text?: string; cut?: boolean; error?: string; done?: boolean } | null>(null);
  let copiedBox: HTMLTextAreaElement | undefined;
  const askCopied = async () => {
    closeMenu();
    setPcClip({});
    const got = await remoteScreens.copied();
    // Put away meanwhile: it stays away.
    if (pcClip()) setPcClip(got);
  };
  /** On a tap of its own: a browser gives its clipboard only to one, which the computer's answer comes too late for. */
  const keepCopied = async () => {
    const c = pcClip();
    if (!c?.text) return;
    try {
      await navigator.clipboard.writeText(c.text);
      setPcClip({ ...c, done: true });
    } catch {
      copiedBox?.select();
      setPcClip({ ...c, error: t("This browser did not let Kelpie copy: hold the text and copy it.") });
    }
  };
  const [switching, setSwitching] = createSignal(false);
  // The text field shows what is typed; hidden (a password) on request.
  const [hideText, setHideText] = createSignal(false);
  // The on-screen keyboard is up: `open` drives UI state (iOS & Android), `box` overrides fixed geometry only when visualViewport diverges (iOS).
  const [keyboard, setKeyboard] = createSignal<KeyboardViewportState>({ open: false, box: null });
  const live = () => s().phase === "live" && connected();
  // The round button's menu, and the keyboard (the key bar and the text field), each shown only when asked for.
  const [menu, setMenu] = createSignal(false);
  const [keys, setKeys] = createSignal(screenBarOpen.get());
  // Which row shows over the text field: the keys, the quick texts or the text tools. One row at a time, so the picture keeps its room
  // while the phone's keyboard is up; the choice is kept on this phone.
  const [deck, setDeckNow] = createSignal<Deck>(readDeck(store.get(DECK_KEY)));
  const setDeck = (d: Deck) => {
    setDeckNow(d);
    store.set(DECK_KEY, d);
  };
  // The room the picture has (the round button stays in it), the button's place in each orientation, and when it was last touched.
  const [area, setArea] = createSignal({ w: 0, h: 0 });
  const [fabPos, setFabPos] = createSignal<Record<Orientation, FabPos>>({ portrait: keptFabPos("portrait"), landscape: keptFabPos("landscape") });
  const [fabTouched, setFabTouched] = createSignal(performance.now());
  const [clock, setClock] = createSignal(performance.now());
  const [orientationType, setOrientationType] = createSignal<string | undefined>(window.screen.orientation?.type);
  const orientation = () => deviceOrientation(orientationType(), { w: window.innerWidth, h: window.innerHeight });
  const fabAt = () => fabPlace(fabPos()[orientation()], area());
  const faded = () => fabFaded(fabTouched(), clock(), menu());

  let decoder: VideoDecoder | null = null;
  let setup: DecoderSetup | null = null;
  let latest: VideoFrame | null = null;
  // The part of the source `latest` is (null: all of it), and what was shown before it, under it: a view moved past the part sent shows that
  // (older, less sharp) until the computer's next part, never black.
  let latestPart: Rect | null = null;
  const under = document.createElement("canvas");
  let underDrawn = false;
  // Whether this phone decodes H.265: asked once, and no more after a decoder of it failed.
  let hevc = false;
  let hevcSetup = false;
  let lookTimer: ReturnType<typeof setTimeout> | undefined;
  let lookedZoom = 1;
  let skipToKey = true;
  // For a wedged decoder (`decoderWedged`): the first frame given to it since its last picture, and when its last picture came out.
  let fedAt: number | null = null;
  // Wedged decoders made again in a row with no picture between (`unwedge`): from the second one on, a software decoder is tried (a
  // hardware one still waking keeps wedging), unless one failed here already.
  let wedges = 0;
  let softFailed = false;
  let soft = false;
  let outputAt: number | null = null;
  let src = { w: 0, h: 0 };
  let cursor = { shape: 0, visible: false, x: 0, y: 0 };
  const [cursorShape, setCursorShape] = createSignal(0);
  const pending = new Map<number, { unpaint: { x: number; y: number; w: number; h: number }[]; unpaintAll: boolean; srcW: number; srcH: number; captureMs: number; part: Rect | null }>();
  const overlay = new Overlay<ImageBitmap>((b) => b.close());
  let shownSeq = 0;
  let drawFrame = 0;
  /** The edge pan's next frame (direct touch, zoomed in), 0 when none is asked for. */
  let panFrame = 0;
  let ctx2d: CanvasRenderingContext2D | null = null;
  // Where and when the phone last put the cursor, and the places it sent before: the computer's cursor messages (a round trip old, or
  // later) never pull it back to one of those (`reconcileCursor`).
  let echo: CursorEcho | null = null;
  const times = new FrameTimes();
  const backlog = new Backlog();
  // For the measurement plan: what the phone saw, read from the page (a debugging console or a test driver).
  (globalThis as { __kelpieScreenTimes?: () => unknown }).__kelpieScreenTimes = () => ({ ...times.snapshot(), desynchronized: lowLatency() });
  // And how the picture is shown now (zoom, and the source point at the box's centre): whether a gesture moved the view or only the cursor.
  (globalThis as { __kelpieScreenView?: () => View }).__kelpieScreenView = () => ({ ...view() });
  // Asked for once, before any other drawing: a canvas the browser may show without waiting for the next composited frame.
  const context = () => (ctx2d ??= canvas.getContext("2d", { desynchronized: true, alpha: false }));
  const lowLatency = () => !!(context()?.getContextAttributes?.() as { desynchronized?: boolean } | undefined)?.desynchronized;

  const frame = (): Frame => {
    const r = box.getBoundingClientRect();
    return { el: { left: r.left, top: r.top, width: r.width, height: r.height }, srcW: src.w, srcH: src.h, view: view() };
  };

  /** Moves the cursor's layer to where the cursor is in the picture as shown now (zoom and pan included); nothing else is drawn. */
  const placeCursor = () => {
    if (!cursor.visible || !src.w) {
      cursorEl.style.display = "none";
      return;
    }
    const r = box.getBoundingClientRect();
    const c = toClient(cursor.x, cursor.y, { left: 0, top: 0, width: r.width, height: r.height }, src.w, src.h, view());
    cursorEl.style.transform = `translate3d(${c.x}px, ${c.y}px, 0)`;
    cursorEl.style.display = "";
    setCursorShape(cursor.shape);
  };

  /** Keeps `latest` under what comes next: it is another part, or from another decoder. */
  const keepUnder = () => {
    const g = latest && src.w ? under.getContext("2d", { alpha: false }) : null;
    if (!g || !latest) return;
    const k = Math.min(1, 1920 / src.w);
    const w = Math.round(src.w * k), h = Math.round(src.h * k);
    if (under.width !== w || under.height !== h) {
      under.width = w;
      under.height = h;
    }
    const p = latestPart ?? { x: 0, y: 0, w: src.w, h: src.h };
    g.drawImage(latest, p.x * k, p.y * k, p.w * k, p.h * k);
    underDrawn = true;
  };
  /** The computer is told what part is shown, so that it sends that part alone at its own resolution: a moment after a change, and after a
   *  pinch only once the zoom rests (each new size is a new encoder and decoder). */
  const tellLook = () => {
    lookTimer = undefined;
    const v = view();
    if (v.zoom !== lookedZoom) {
      lookedZoom = v.zoom;
      lookTimer = setTimeout(tellLook, 200);
      return;
    }
    if (src.w) remoteScreens.look(v.zoom > 1 ? visibleRect(frame().el, src.w, src.h, v) : null, hevc);
  };

  /** The picture and its crisp tiles, drawn again whole: for a new picture or tile, a new view or size (never for the cursor). */
  const draw = () => {
    if (drawFrame) cancelAnimationFrame(drawFrame);
    drawFrame = 0;
    const ctx = context();
    if (!ctx || !src.w) return;
    const dpr = window.devicePixelRatio || 1;
    const r = box.getBoundingClientRect();
    if (canvas.width !== Math.round(r.width * dpr) || canvas.height !== Math.round(r.height * dpr)) {
      canvas.width = Math.round(r.width * dpr);
      canvas.height = Math.round(r.height * dpr);
    }
    const el = { left: 0, top: 0, width: canvas.width, height: canvas.height };
    const v = view();
    ctx.fillStyle = "#000";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    const at = toClient(0, 0, el, src.w, src.h, v);
    const far = toClient(src.w, src.h, el, src.w, src.h, v);
    ctx.imageSmoothingQuality = "high";
    if (underDrawn && (latestPart || !latest)) ctx.drawImage(under, at.x, at.y, far.x - at.x, far.y - at.y);
    if (latest) {
      const p = latestPart ?? { x: 0, y: 0, w: src.w, h: src.h };
      const a = toClient(p.x, p.y, el, src.w, src.h, v);
      const b = toClient(p.x + p.w, p.y + p.h, el, src.w, src.h, v);
      ctx.drawImage(latest, a.x, a.y, b.x - a.x, b.y - a.y);
    }
    for (const tile of overlay.drawable(shownSeq)) {
      const a = toClient(tile.rect.x, tile.rect.y, el, src.w, src.h, v);
      const b = toClient(tile.rect.x + tile.rect.w, tile.rect.y + tile.rect.h, el, src.w, src.h, v);
      ctx.drawImage(tile.image, a.x, a.y, b.x - a.x, b.y - a.y);
    }
    // The view or the picture's size may have changed: the cursor goes with the picture.
    placeCursor();
    drawLoupe();
    lookTimer ??= setTimeout(tellLook, 200);
  };
  /** One whole drawing at the next animation frame, however many things asked for it (a picture drawn meanwhile takes it). */
  const redraw = () => {
    drawFrame ||= requestAnimationFrame(draw);
  };

  const configure = (next: DecoderSetup, h265: boolean) => {
    decoder?.close();
    keepUnder();
    hevcSetup = h265;
    latest?.close();
    latest = null;
    setup = next;
    fedAt = outputAt = null;
    soft = wedges >= 2 && !softFailed;
    decoder = new VideoDecoder({
      output: (f) => {
        const seq = f.timestamp;
        const out = performance.now();
        outputAt = out;
        wedges = 0;
        const p = pending.get(seq);
        pending.delete(seq);
        const part = p?.part ?? null;
        if (latest && JSON.stringify(part) !== JSON.stringify(latestPart)) keepUnder();
        latest?.close();
        latest = f;
        latestPart = part;
        if (p) {
          remoteScreens.presented(p.captureMs);
          overlay.onFrame({ seq, ...p });
          if (p.srcW !== src.w || p.srcH !== src.h) {
            src = { w: p.srcW, h: p.srcH };
            underDrawn = false;
            setView(fitView(src.w, src.h));
          }
        }
        shownSeq = seq;
        setQueue(decoder?.decodeQueueSize ?? 0);
        remoteScreens.decoded(seq);
        // Drawn now, not at the next animation frame: nothing holds a decoded picture back.
        draw();
        times.presented(seq, out, performance.now());
      },
      error: () => {
        if (soft) softFailed = true;
        remake();
      },
    });
    decoder.configure({ codec: next.codec, description: next.description, codedWidth: next.codedWidth, codedHeight: next.codedHeight, optimizeForLatency: true, hardwareAcceleration: soft ? "prefer-software" : "no-preference" });
  };

  /** A decoder that failed, or wedged, is made again from the next keyframe. The frames it held are acknowledged, so the computer never
   *  waits for them (it stops sending while they are unanswered), and their unpaints still apply. */
  const remake = () => {
    // Safari has said it decodes H.265 and then failed: H.264 from here on.
    if (hevcSetup && hevc) {
      hevc = false;
      wedges = 0;
      tellLook();
    }
    setup = null;
    skipToKey = true;
    fedAt = outputAt = null;
    let last = 0;
    for (const [seq, p] of pending) {
      overlay.onFrame({ seq, ...p });
      last = Math.max(last, seq);
    }
    pending.clear();
    if (last) remoteScreens.skipped(last);
    else remoteScreens.needKeyframe();
    redraw();
  };
  /** A wedged decoder (`decoderWedged`) never fails on its own: it is closed and made again as a failed one is. */
  const unwedge = () => {
    if (!decoder || decoder.state !== "configured" || !decoderWedged(fedAt, outputAt, performance.now())) return;
    decoder.close();
    decoder = null;
    wedges++;
    remake();
  };

  const onMedia = (bytes: Uint8Array) => {
    const m = parseMedia(bytes);
    if (!m) return;
    if (m.kind === "cursor") {
      // With no finger down, a tap clicks where the cursor is drawn (the computer's place once the echo is over), never elsewhere.
      const followed = followHostCursor(cursor, gestures.cursor, { shape: m.shape, visible: m.visible, x: m.x, y: m.y }, performance.now(), echo, gestures.idle());
      cursor = followed.drawn;
      echo = followed.echo;
      gestures.cursor = followed.tapAt;
      return placeCursor();
    }
    if (m.kind === "tile") {
      void createImageBitmap(new Blob([m.image.slice()], { type: m.format === "png" ? "image/png" : "image/jpeg" })).then((image) => {
        overlay.add({ id: m.id, seq: m.seq, rect: m.rect, image });
        redraw();
      }, () => {});
      return;
    }
    times.arrival(m.seq, performance.now());
    if (m.key) {
      const next = (m.hevc ? hevcSetupFor : setupFor)(m.au, m.codedW, m.codedH);
      if (next && (!sameSetup(next, setup) || !decoder || decoder.state !== "configured")) configure(next, m.hevc);
      skipToKey = false;
    }
    // A frame that is not decoded is still acknowledged (the computer must not wait for it), and its unpaint still applies, so that no crisp tile
    // stays over what it changed.
    const skip = () => {
      times.skipped(m.seq);
      overlay.onFrame({ seq: m.seq, unpaint: m.unpaint, unpaintAll: m.unpaintAll, srcW: m.srcW, srcH: m.srcH });
      remoteScreens.skipped(m.seq);
      redraw();
    };
    if (!decoder || decoder.state !== "configured" || skipToKey) return skip();
    // Far behind for this decoder (`Backlog`): a newer picture is better than a late one, and frames after a dropped one cannot be decoded,
    // so everything waits for a keyframe.
    if (m.key) backlog.reset();
    else if (backlog.skip(decoder.decodeQueueSize, performance.now())) {
      skipToKey = true;
      times.backlogSkips++;
      return skip();
    }
    pending.set(m.seq, { unpaint: m.unpaint, unpaintAll: m.unpaintAll, srcW: m.srcW, srcH: m.srcH, captureMs: m.captureMs, part: m.part });
    if (pending.size > 30) pending.delete(pending.keys().next().value!);
    times.decoding(m.seq, performance.now());
    fedAt = fedSince(fedAt, outputAt, performance.now());
    decoder.decode(new EncodedVideoChunk({ type: m.key ? "key" : "delta", timestamp: m.seq, data: (m.hevc ? hevcChunk : avcChunk)(m.au) }));
  };

  onMount(() => {
    onScreenMedia(onMedia);
    void canDecodeHevc(window as unknown as Parameters<typeof canDecodeHevc>[0]).then((ok) => {
      hevc = ok;
      if (latest) redraw();
    });
    // The box changes size with the window, the keyboard and the lines around it (a status, the way's choice): the picture and the cursor
    // follow, and a zoomed view keeps a cursor that was in it in it (where the person is typing, near enough). A view moved away from the
    // cursor on purpose stays where it is: the lines under the picture change height as their figures change.
    let before: Frame["el"] | null = null;
    const sized = new ResizeObserver(() => {
      const now = frame();
      if (src.w && cursor.visible && before) {
        const c = toClient(cursor.x, cursor.y, before, src.w, src.h, view());
        const wasShown = c.x >= before.left && c.x <= before.left + before.width && c.y >= before.top && c.y <= before.top + before.height;
        if (wasShown) setView((v) => keepInView(now.el, src.w, src.h, v, cursor));
      }
      before = now.el;
      redraw();
    });
    sized.observe(box);
    onCleanup(() => sized.disconnect());
    const room = new ResizeObserver(() => setArea({ w: stage.clientWidth, h: stage.clientHeight }));
    room.observe(stage);
    onCleanup(() => room.disconnect());
    wake();
    onCleanup(stayAwake());
    // A wedged decoder is looked for on a timer: one that never answers leaves frames unacknowledged, and the computer stops sending.
    const wedgeCheck = setInterval(unwedge, 500);
    onCleanup(() => clearInterval(wedgeCheck));
    // Only the app's view zooms and pans: Safari's own pinch and the page's scroll are cancelled while the screen is open.
    // While the text box has focus (soft keyboard up), a single touch on the picture also stays non-focusing so tapping the PC never drops the keyboard.
    onCleanup(holdPageStill(box, document, () => window.visualViewport?.scale ?? 1, () => document.activeElement === textField));
    // The keyboard: tracks both iOS (visualViewport shrink/pan) and Android (layout resize) with hysteresis so taps never jump.
    const vv = window.visualViewport;
    if (vv) onCleanup(watchKeyboardState(vv, window, document, setKeyboard));
    const turned = () => setOrientationType(window.screen.orientation?.type);
    window.screen.orientation?.addEventListener("change", turned);
    window.addEventListener("resize", turned);
    onCleanup(() => {
      window.screen.orientation?.removeEventListener("change", turned);
      window.removeEventListener("resize", turned);
    });
  });
  onCleanup(() => {
    delete (globalThis as { __kelpieScreenTimes?: unknown }).__kelpieScreenTimes;
    delete (globalThis as { __kelpieScreenView?: unknown }).__kelpieScreenView;
    if (drawFrame) cancelAnimationFrame(drawFrame);
    drawFrame = 0;
    if (panFrame) cancelAnimationFrame(panFrame);
    panFrame = 0;
    clearTimeout(lookTimer);
    clearTimeout(holdTimer);
    clearTimeout(fadeTimer);
    letGo();
    onScreenMedia(null);
    decoder?.close();
    latest?.close();
    latest = null;
    overlay.clear();
    gestures.cancel();
  });

  const send = (ops: ScOp[]) => {
    // The lift of a held button goes to the session even while nothing can be sent: it keeps it for when the picture is back.
    if (ops.length && (live() || ops.some((o) => o.k === "up"))) remoteScreens.input(ops);
  };
  /** A source point → CSS pixels from the picture box's corner. */
  const inBox = (p: { x: number; y: number }) => {
    const r = box.getBoundingClientRect();
    return toClient(p.x, p.y, { left: 0, top: 0, width: r.width, height: r.height }, src.w, src.h, view());
  };
  let markId = 0;
  /** A ring where a click, double click, right click or drag went (a drag's where it was picked up), and a short buzz. */
  const feel = (o: GestureOut) => {
    const at = o.feel === "drag" ? echoPoint(o.ops.slice(0, 1)) : o.feel ? echoPoint(o.ops) : null;
    if (!o.feel || !at) return;
    buzz(BUZZ[o.feel]);
    const m = { id: ++markId, ...inBox(at), feel: o.feel };
    setMarks((all) => [...all.slice(-4), m]);
    setTimeout(() => setMarks((all) => all.filter((x) => x.id !== m.id)), 600);
  };
  /** The magnifier above the finger (direct mode): what the picture shows under it, enlarged, with the point marked. */
  const drawLoupe = () => {
    const at = loupe();
    const ctx = at && loupeEl?.getContext("2d");
    if (!at || !ctx || !loupeEl) return;
    const dpr = window.devicePixelRatio || 1;
    const size = Math.round(LOUPE * dpr);
    if (loupeEl.width !== size) loupeEl.width = loupeEl.height = size;
    const half = (LOUPE / LOUPE_ZOOM / 2) * dpr;
    ctx.fillStyle = "#000";
    ctx.fillRect(0, 0, size, size);
    ctx.drawImage(canvas, at.x * dpr - half, at.y * dpr - half, half * 2, half * 2, 0, 0, size, size);
    ctx.strokeStyle = "rgba(232, 116, 59, .9)";
    ctx.lineWidth = dpr;
    ctx.beginPath();
    ctx.moveTo(size / 2 - 6 * dpr, size / 2);
    ctx.lineTo(size / 2 + 6 * dpr, size / 2);
    ctx.moveTo(size / 2, size / 2 - 6 * dpr);
    ctx.lineTo(size / 2, size / 2 + 6 * dpr);
    ctx.stroke();
  };
  /** The long press, the drag and the magnifier as the gesture is now. */
  const showHeld = () => {
    const r = box.getBoundingClientRect();
    const h = gestures.held(performance.now(), frame());
    setHold(h ? inBox(h) : null);
    setDragging(gestures.dragging());
    const finger = gestures.finger();
    setLoupe(mode() === "direct" && finger && (h || gestures.dragging()) ? { x: finger.x - r.left, y: finger.y - r.top } : null);
    drawLoupe();
  };
  let holdTimer: ReturnType<typeof setTimeout> | undefined;

  const out = (o: GestureOut) => {
    // Three fingers tapped: this phone's keyboard, and nothing for the computer.
    if (o.keyboard) openKeys();
    if (o.view) {
      setView(o.view);
      redraw();
    }
    const sent = o.ops.length > 0 && live();
    // Anything else that lets the left button go (a tap, a drag's end, the Left button) ends Hold too: the button says what the computer has.
    if (sent && holding() && o.ops.some((op) => (op.k === "up" || op.k === "click") && op.b === "left")) setHolding(false);
    send(o.ops);
    // What was sent puts the computer's cursor somewhere (a move, or a click, press or wheel at the finger in direct mode): shown there at
    // once (local echo), the computer's next positions reconciled to it. Nothing sent, nothing echoed.
    const at = sent ? echoPoint(o.ops) : null;
    if (at) {
      cursor = { ...cursor, x: at.x, y: at.y };
      echo = echoAt(echo, at, performance.now());
      placeCursor();
    }
    // Shown and buzzed only when it went to the computer.
    if (sent) feel(o);
  };
  const touch = (e: PointerEvent) => ({ id: e.pointerId, x: e.clientX, y: e.clientY });
  let prevSc: string | null = s().sc;
  createEffect(() => {
    const sc = s().sc;
    if (prevSc !== null && sc !== prevSc) {
      letGo();
      skipToKey = true;
      pending.clear();
      overlay.clear();
      backlog.reset();
      shownSeq = 0;
      underDrawn = false;
      setView({ zoom: 1, cx: 0, cy: 0 });
      redraw();
    }
    prevSc = sc;
  });
  createEffect(() => {
    gestures.zoomScroll = zoomScroll();
  });

  const down = (e: PointerEvent) => {
    if (document.activeElement === textField || document.activeElement?.closest("[data-live-field]")) e.preventDefault();
    if (!live() || !src.w) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    gestures.mode = mode();
    gestures.zoomScroll = zoomScroll();
    out(gestures.down(touch(e), e.timeStamp, frame()));
    // Held still long enough, the press shows what it will do (a ring and a buzz; the magnifier in direct mode).
    clearTimeout(holdTimer);
    holdTimer = setTimeout(() => {
      showHeld();
      if (hold()) buzz(BUZZ.right);
    }, LONG_PRESS_MS + 10);
  };
  // Direct touch, zoomed in: while a finger moving the cursor or dragging is held near an edge, the view pans each frame (`Gestures.tick`),
  // even with the finger still. A scroll let go in motion glides on the same way (`Gestures.glideTick`), while the picture is live.
  const edgePan = () => {
    panFrame = 0;
    if (gestures.gliding()) {
      if (!live()) return void gestures.stopGlide();
      out(gestures.glideTick(performance.now()));
      panFrame = requestAnimationFrame(edgePan);
      return;
    }
    if (!gestures.edgePanning()) return;
    out(gestures.tick(performance.now(), frame()));
    if (loupe()) showHeld();
    panFrame = requestAnimationFrame(edgePan);
  };
  const move = (e: PointerEvent) => {
    out(gestures.move(touch(e), e.timeStamp, frame()));
    if (hold() || dragging() || loupe()) showHeld();
    if (!panFrame && view().zoom > 1 && gestures.edgePanning()) panFrame = requestAnimationFrame(edgePan);
  };
  const up = (e: PointerEvent) => {
    out(gestures.up(touch(e), e.timeStamp, frame()));
    if (!panFrame && gestures.gliding()) panFrame = requestAnimationFrame(edgePan);
    if (gestures.idle()) clearTimeout(holdTimer);
    showHeld();
  };
  const cancel = () => {
    out(gestures.cancel());
    clearTimeout(holdTimer);
    showHeld();
  };

  /** An on-screen mouse button at the cursor: a click, a scroll notch, or Hold (the left button down until tapped again; a slide meanwhile drags).
   *  A cursor out of sight (zoomed away from it) is brought back first, and nothing else is done. */
  const mouse = (what: "left" | "middle" | "right" | "up" | "down" | "hold") => {
    if (!live() || !src.w) return;
    gestures.stopGlide();
    gestures.mode = mode();
    // Release lets go where the cursor is, seen or not: bringing it back first would drag what is held to the view's edge.
    if (what === "hold" && holding()) {
      setHolding(false);
      return send([{ k: "up", x: gestures.cursor.x, y: gestures.cursor.y, b: "left" }]);
    }
    const back = gestures.bringBack(frame());
    if (back) return out(back);
    const at = gestures.cursor;
    if (what === "up" || what === "down") return out({ ops: [{ k: "wheel", x: at.x, y: at.y, dx: 0, dy: what === "down" ? 120 : -120 }] });
    if (what === "hold") {
      setHolding(true);
      return out({ ops: [{ k: "down", x: at.x, y: at.y, b: "left" }], feel: "drag" });
    }
    out({ ops: [{ k: "click", x: at.x, y: at.y, b: what }], feel: what === "right" ? "right" : "click" });
  };
  /** Hold let go wherever the screen goes (stopped, ended, lost): the computer's button is never left down. */
  const letGo = () => {
    if (!holding()) return;
    setHolding(false);
    send([{ k: "up", x: gestures.cursor.x, y: gestures.cursor.y, b: "left" }]);
  };
  const toggleMouseBar = () => {
    const on = !mouseBar();
    if (!on) letGo();
    setMouseBar(on);
    screenMouseBar.set(on);
  };

  // The live keyboard: each key goes as it is typed, letters as text (which the computer says it typed) and the rest as keys, in order.
  let liveField: LiveHandle | undefined;
  const isLive = () => screenKeyboard.get() === "live" && daemonApi() >= LIVE_KEYS_API;
  const liveQueue = new LiveQueue({
    text: async (typed) => {
      for (const piece of typingPieces(typed)) if (!(await remoteScreens.type(piece, { nl: "shift_enter", live: true }))) return false;
      return true;
    },
    keys: async (ops) => remoteScreens.keys(ops.map((op) => ({ k: "key" as const, key: op.key, mods: op.mods }))),
    wait: (ms) => new Promise((done) => setTimeout(done, ms)),
    now: () => performance.now(),
  }, () => setNote(t("Some keys did not reach the computer: check the screen before typing on.")));
  const sendLive = (ops: LiveOp[]) => {
    setNote(null);
    liveQueue.push(ops);
  };
  /** A key of the bar while the live keyboard is up: after what was typed, and shown with it. */
  const pressLive = (op: ScOp) => {
    if (op.k !== "key") return;
    const ops: LiveOp[] = [{ t: "key", key: op.key, mods: op.mods }];
    sendLive(ops);
    liveField?.pressed(ops);
  };

  const key = (k: string) => {
    const op = keyOp(k, heldMods(modState()));
    if (isLive()) pressLive(op);
    else send([op]);
    setModState(afterKey);
  };
  const sendShortcut = (shortcut: Shortcut) => {
    if (shortcut.op.k !== "key") return;
    const op = { ...shortcut.op, mods: mergeMods(shortcut.op.mods, heldMods(modState())) };
    if (isLive()) pressLive(op);
    else send([op]);
    setModState(afterKey);
  };
  const toggleMod = (m: Mod) => setModState((all) => tapMod(all, m));
  // For a field run (plans: the remote desktop's measurements): what this phone measured of the picture and its way, sizes and timings only,
  // never what the picture shows, copied to paste into a note.
  const [copied, setCopied] = createSignal<"yes" | "no" | null>(null);
  const copyMeasurements = async () => {
    const st = s();
    // Sizes, timings and the kind of connection (and the browser, which decodes): never what the picture shows.
    const summary = { at: new Date().toISOString(), path: st.path, way: st.pathStats, via: st.usedVia, stats: st.stats, age_ms_p50: st.age, phone: { ...times.snapshot(), desynchronized: lowLatency() }, agent: navigator.userAgent };
    let done: "yes" | "no" = "no";
    try {
      await navigator.clipboard.writeText(JSON.stringify(summary));
      done = "yes";
    } catch {
      /* no clipboard here (an insecure page, or refused): said as not copied */
    }
    setCopied(done);
    setTimeout(() => setCopied(null), 2000);
  };
  // The text box: Enter types it on the computer (never while an input method is composing), Shift+Enter or the new-line button is a new line.
  const guard = new EnterGuard();
  const [typing, setTyping] = createSignal(false);
  const [note, setNote] = createSignal<string | null>(null);
  const saveDraft = () => {
    if (text() && !hideText()) store.set(SCREEN_DRAFT_KEY, text());
    else store.del(SCREEN_DRAFT_KEY);
  };
  const edit = (value: string, caret?: number) => {
    setText(value);
    setNote(null);
    saveDraft();
    if (caret !== undefined) textField.setSelectionRange(caret, caret);
  };
  // The box grows with its lines, up to 40% of what the page shows above the keyboard.
  createEffect(() => {
    text();
    if (!textField) return;
    textField.style.height = "auto";
    textField.style.height = `${Math.min(textField.scrollHeight, growCap(window.visualViewport?.height ?? window.innerHeight, true))}px`;
  });
  /** `chunk` at the caret (in place of a selection); a chip gets a space before it when it would stick to a word. Keeps an open keyboard up
   *  without popping a closed keyboard open unexpectedly. */
  const insert = (chunk: string, chip = false) => {
    if (isLive()) {
      const held = heldMods(modState());
      const chord = held.length ? chordFor(chunk, held) : null;
      const ops: LiveOp[] = [chord ?? { t: "text", text: chunk }];
      if (chord) setModState(afterKey);
      sendLive(ops);
      liveField?.pressed(ops);
      return;
    }
    const wasFocused = document.activeElement === textField;
    const start = textField.selectionStart ?? text().length;
    const end = textField.selectionEnd ?? start;
    const r = chip ? insertChip(text(), start, end, chunk) : { value: text().slice(0, start) + chunk + text().slice(end), caret: start + chunk.length };
    edit(r.value, r.caret);
    screenHistory.edited();
    if (wasFocused) keepTyping();
  };
  /** An older text from the history (↑, or the history button), or a newer one (↓). */
  const recall = (dir: 1 | -1) => {
    const next = screenHistory.step(dir, text());
    if (next === null) return false;
    edit(next, next.length);
    return true;
  };
  const sendText = async (value = text(), fromBox = true) => {
    // With a modifier held, one letter or digit is a shortcut (Ctrl+S), not text.
    if (fromBox && heldMods(modState()).length && /^[A-Za-z0-9]$/.test(value)) {
      key(value.toUpperCase());
      edit("");
      return;
    }
    if (!value || typing()) return;
    const req = screenTextRequest(value, { newline: screenNewLine.get(), submit: screenSubmit.get() }, daemonApi());
    const pieces = typingPieces(req.text);
    setTyping(true);
    setNote(null);
    let typed = 0;
    try {
      for (const [i, piece] of pieces.entries()) {
        const last = i === pieces.length - 1;
        if (!(await remoteScreens.type(piece, { ...(req.nl ? { nl: req.nl } : {}), ...(req.enter && last ? { enter: true as const } : {}) }))) break;
        typed += piece.length;
      }
    } finally {
      setTyping(false);
    }
    const all = typed === req.text.length;
    // A computer that cannot press Enter after a text itself: the phone presses it, once the text is typed.
    if (all && req.enterAfter) send([keyOp("Enter", [])]);
    if (all && !hideText()) screenHistory.sent(value);
    if (!fromBox) return;
    // Only what was typed leaves the box: words typed meanwhile stay, and what a failure left untyped stays to try again.
    // (A textarea's lines end in a line feed alone, so what was typed is a prefix of the box as it was.)
    const done = all ? value : value.slice(0, typed);
    if (done) edit(text().startsWith(done) ? text().slice(done.length) : text());
    if (!all && typed) setNote(t("Part of the text was typed on the computer; the rest is still in the box."));
  };
  const onTextKey = (e: KeyboardEvent) => {
    if (guard.sends(e) && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      void sendText();
      return;
    }
    // Enter that only confirms a composition (Telex, VNI, dictation) is the input method's.
    if (e.key === "Enter" && (e.isComposing || e.keyCode === 229)) return;
    if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !e.isComposing) {
      const atEdge = e.key === "ArrowUp" ? textField.selectionStart === 0 : textField.selectionEnd === text().length;
      if ((atEdge || !text()) && recall(e.key === "ArrowUp" ? 1 : -1)) e.preventDefault();
    }
  };
  const beforeTextInput = (e: InputEvent) => {
    const op = e.inputType === "insertText" && !e.isComposing ? modChar(e.data, heldMods(modState())) : null;
    if (!op) return;
    e.preventDefault();
    send([op]);
    setModState(afterKey);
  };
  /** The phone's clipboard into the box: read on the tap itself (Safari asks with its own Paste bubble). */
  const pasteFromPhone = () => {
    if (!navigator.clipboard?.readText) {
      setNote(t("This browser does not let Kelpie read the clipboard: hold the box and paste."));
      return;
    }
    navigator.clipboard.readText().then(
      (clip) => (clip ? insert(clip) : setNote(t("The phone's clipboard has no text."))),
      () => setNote(t("This browser does not let Kelpie read the clipboard: hold the box and paste.")),
    );
  };
  /** The field keeps the focus (and the keyboard stays up) after a button next to it: asked again within the tap itself. */
  const keepTyping = () => (isLive() ? liveField?.focus() : textField.focus({ preventScroll: true }));
  const switchKeyboard = (k: Keyboard) => {
    const wasUp = keyboard().open;
    screenKeyboard.set(k);
    setNote(null);
    // Within the tap, so that the phone's keyboard moves to the other field instead of closing.
    if (wasUp) keepTyping();
  };
  const keepTypingIfFocused = (wasFocused: boolean) => {
    if (wasFocused) keepTyping();
  };
  /** Drops only the OS soft keyboard while keeping the shortcut/key bar visible. */
  const hideSoftKeyboard = () => (isLive() ? liveField?.blur() : textField.blur());
  // The part shown now, sent crisp once (while crisp text is off for a slow connection).
  const sharpen = () => remoteScreens.sharpen(visibleRect(frame().el, src.w, src.h, view()));
  const resetView = () => {
    setView(clampView(frame().el, src.w, src.h, fitView(src.w, src.h)));
    redraw();
  };
  const closeHelp = () => {
    screenGesturesSeen.set(true);
    setHelp(false);
  };

  /** The keyboard: the key bar and the text field come up, the field takes the focus (within the tap, so the phone's own keyboard shows). */
  const openKeys = () => {
    setMenu(false);
    setKeys(true);
    screenBarOpen.set(true);
    keepTyping();
  };
  const closeKeys = () => {
    hideSoftKeyboard();
    setKeys(false);
    screenBarOpen.set(false);
  };

  // The round button: touched, it shows at full strength, and fades again once left alone (`fabFaded`).
  let fadeTimer: ReturnType<typeof setTimeout> | undefined;
  const wake = () => {
    const now = performance.now();
    setFabTouched(now);
    setClock(now);
    clearTimeout(fadeTimer);
    fadeTimer = setTimeout(() => setClock(performance.now()), FAB_IDLE_MS + 50);
  };
  // A finger on it either taps it (the menu) or moves it (never both, and never sent to the computer: the button is not on the picture).
  const fabFinger = new FabFinger();
  let fabDropped = false;
  const fabDown = (e: PointerEvent) => {
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    fabFinger.down(e.clientX, e.clientY);
    fabDropped = false;
    wake();
  };
  const fabMove = (e: PointerEvent) => {
    if (!fabFinger.move(e.clientX, e.clientY)) return;
    const r = stage.getBoundingClientRect();
    const o = orientation();
    setFabPos((all) => ({ ...all, [o]: fabFromPoint({ x: e.clientX - r.left, y: e.clientY - r.top }, area()) }));
    wake();
  };
  const fabUp = () => {
    if (fabFinger.up() === "drop") {
      fabDropped = true;
      const o = orientation();
      const settled = fabSnap(fabPos()[o]);
      setFabPos((all) => ({ ...all, [o]: settled }));
      keepFabPos(o, settled);
    }
    wake();
  };
  // A tap (or Enter on a keyboard): the click after a move is the drop, not a tap.
  const fabClick = () => {
    if (fabDropped) {
      fabDropped = false;
      return;
    }
    setMenu(!menu());
    wake();
  };
  const closeMenu = () => {
    setMenu(false);
    setSwitcherOpen(false);
    wake();
  };
  const toggleSwitcher = () => {
    const next = !switcherOpen();
    setSwitcherOpen(next);
    if (next) void remoteScreens.refreshTargets();
  };
  const chooseTarget = async (id: string) => {
    if (switching() || id === s().target) return;
    setSwitching(true);
    closeMenu();
    try {
      await remoteScreens.switchTarget(id);
    } finally {
      setSwitching(false);
    }
  };

  return (
    <div class="takeover screen-live" classList={{ dim: !live(), keyboard: keyboard().open }} data-phase={s().phase} data-keyboard={keyboard().open ? "up" : undefined} data-screen-keys={keys() ? "open" : undefined}
      style={keyboard().box ? { top: `${keyboard().box!.top}px`, height: `${keyboard().box!.height}px`, bottom: "auto" } : undefined}>
      <div class="screen-stage" ref={stage}>
        <div class="takeover-screen screen-canvas" ref={box} style={{ "touch-action": "none" }} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={cancel}>
          <canvas ref={canvas} aria-label={t("The computer's screen")} />
          <div class="screen-cursor" ref={cursorEl} style={{ display: "none" }} aria-hidden="true" data-screen-cursor><CursorShape shape={cursorShape()} /></div>
          <For each={marks()}>
            {(m) => (
              <div class={`screen-mark ${m.feel}`} style={{ transform: `translate3d(${m.x}px, ${m.y}px, 0)` }} aria-hidden="true" data-screen-mark={m.feel}>
                <Show when={FEEL_TEXT[m.feel]}><span>{t(FEEL_TEXT[m.feel])}</span></Show>
              </div>
            )}
          </For>
          <Show when={hold()}>
            {(h) => (
              <div class="screen-mark held" style={{ transform: `translate3d(${h().x}px, ${h().y}px, 0)` }} data-screen-held>
                <span>{t("Lift for a right click, or move to drag")}</span>
              </div>
            )}
          </Show>
          <Show when={loupe()}>
            {(l) => <canvas class="screen-loupe" ref={(el) => { loupeEl = el; queueMicrotask(drawLoupe); }} style={{ transform: `translate3d(${l().x - LOUPE / 2}px, ${Math.max(0, l().y - LOUPE - 40)}px, 0)` }} aria-hidden="true" data-screen-loupe />}
          </Show>
          <Show when={dragging()}><div class="screen-chip" role="status" data-screen-dragging>{t("Dragging: lift your finger to drop")}</div></Show>
          <Show when={remoteText(s().remote, t, s().os)}>{(line) => <div class="takeover-lost" role="status" data-remote-state={s().remote}>{line()}</div>}</Show>
          <Show when={s().phase === "frozen" || !connected()}>
            <div class="takeover-lost" role="status" data-screen-reconnecting>
              {s().graceLeft !== null ? t("Reconnecting… the computer keeps this screen for {s} s more. Nothing is sent until the picture is back.", { s: s().graceLeft ?? 0 }) : t("Connection lost: nothing is sent until the picture is back.")}
            </div>
          </Show>
          <Show when={s().phase === "live" && s().stuck}><div class="takeover-lost" role="status" data-screen-stuck>{t("The picture is stuck: asking the computer for a fresh one.")}</div></Show>
          <Show when={debug()}>
            <pre class="screen-debug">{JSON.stringify({ ...s().stats, age_ms_p50: s().age, queue: queue(), shown: shownSeq, tiles: overlay.count, encoder: s().encoder, phone: { ...times.snapshot(), desynchronized: lowLatency() } }, null, 1)}</pre>
          </Show>
        </div>
        <NeedsYou rows={needsSessions(sessions())} onOpen={(id) => { remoteScreens.close(); openSession(id); }} />
        <Show when={view().zoom > 1.05 && live()}>
          {/* Floating right-edge scroll rail while zoomed in: quick scroll notches and a 2-finger Pan/Scroll toggle without un-zooming or losing keyboard focus. */}
          <div class="screen-zoom-rail" role="toolbar" aria-label={t("Zoom scroll controls")} data-screen-zoom-rail onPointerDown={keepFocusOnPointerDown}>
            <button type="button" class="btn" aria-label={t("Scroll up")} title={t("Scroll up")} {...holdToRepeat(() => mouse("up"), live)} data-zoom-scroll="up">▲</button>
            <button type="button" class="btn" classList={{ primary: zoomScroll() }} aria-pressed={zoomScroll()}
              title={t("Two fingers scroll the computer while zoomed in")} onClick={() => screenZoomScroll.set(!zoomScroll())} data-screen-zoom-scroll>
              {zoomScroll() ? t("Scroll") : t("Pan")}
            </button>
            <button type="button" class="btn" aria-label={t("Scroll down")} title={t("Scroll down")} {...holdToRepeat(() => mouse("down"), live)} data-zoom-scroll="down">▼</button>
          </div>
        </Show>
        <Show when={mouseBar()}>
          {/* Over the bottom of the picture, small: buttons that act where the cursor is, for a person who would rather press than gesture.
              Beside the picture, not in it, so a press here never reaches the computer as a touch. */}
          <div class="screen-mouse" role="toolbar" aria-label={t("Mouse buttons")} data-screen-mouse onPointerDown={keepFocusOnPointerDown}>
            <button class="btn" disabled={!live()} onClick={() => mouse("left")} data-mouse="left">{t("Left")}</button>
            <button class="btn" disabled={!live()} onClick={() => mouse("middle")} data-mouse="middle">{t("Middle")}</button>
            <button class="btn" disabled={!live()} onClick={() => mouse("right")} data-mouse="right">{t("Right")}</button>
            <button class="btn" disabled={!live()} aria-label={t("Scroll up")} {...holdToRepeat(() => mouse("up"), live)} data-mouse="up">▲</button>
            <button class="btn" disabled={!live()} aria-label={t("Scroll down")} {...holdToRepeat(() => mouse("down"), live)} data-mouse="down">▼</button>
            <button class="btn" classList={{ primary: holding() }} aria-pressed={holding()} disabled={!live()} onClick={() => mouse("hold")} data-mouse="hold">{holding() ? t("Release") : t("Hold")}</button>
          </div>
        </Show>
        {/* The menu's scrim: a tap outside the menu closes it and never reaches the computer. */}
        <div class="screen-menu-scrim" classList={{ open: menu() }} onClick={closeMenu} aria-hidden="true" />
        {/* Always in the page (hidden while closed), so a test driver finds every control in one place. */}
        <div class="screen-menu" classList={{ open: menu() }} role="dialog" aria-modal="false" aria-label={t("Screen menu")} data-screen-menu={menu() ? "open" : "closed"}>
          <div class="screen-menu-head">
            <span class="takeover-title">{s().title}</span>
            <button class="btn" aria-label={t("Close menu")} onClick={closeMenu} data-screen-menu-close><Icon name="close" size={20} /></button>
          </div>
          {/* Tiles, an icon over a word: found at a glance, the way remote desktop apps lay out their menus. */}
          <div class="screen-menu-grid">
            <button class="btn tile" classList={{ primary: keys() }} aria-pressed={keys()} data-screen-keyboard onClick={() => (keys() ? closeKeys() : openKeys())}><Icon name="keyboard" size={22} /><span>{t("Keyboard")}</span></button>
            <button class="btn tile" classList={{ primary: mouseBar() }} aria-pressed={mouseBar()} data-screen-mouse-toggle onClick={toggleMouseBar}><Icon name="mouse" size={22} /><span>{t("Mouse")}</span></button>
            <button class="btn tile" data-screen-mode onClick={() => setMode(mode() === "trackpad" ? "direct" : "trackpad")}><Icon name="touch" size={22} /><span>{mode() === "trackpad" ? t("Trackpad") : t("Direct touch")}</span></button>
            <Show when={view().zoom > 1}><button class="btn tile" data-screen-fit onClick={() => { resetView(); closeMenu(); }}><Icon name="fit" size={22} /><span>{t("Fit")}</span></button></Show>
            <button class="btn tile" classList={{ primary: switcherOpen() }} aria-expanded={switcherOpen()} data-screen-switch-toggle onClick={toggleSwitcher}><Icon name="monitor" size={22} /><span>{t("Switch window")}</span></button>
            <Show when={daemonApi() >= LIVE_KEYS_API}><button class="btn tile" disabled={!live()} data-screen-copied onClick={() => void askCopied()}><Icon name="copy" size={22} /><span>{t("Computer's clipboard")}</span></button></Show>
            <button class="btn tile" aria-expanded={help()} data-screen-help onClick={() => { setMenu(false); help() ? closeHelp() : setHelp(true); }}><Icon name="info" size={22} /><span>{t("How the fingers work")}</span></button>
          </div>
          <Show when={switcherOpen()}>
            <div class="screen-switch-list" data-screen-switch-list>
              <Show when={(s().targets ?? []).length > 0} fallback={<p class="muted">{t("Asking the computer…")}</p>}>
                <For each={s().targets ?? []}>
                  {(r) => {
                    const current = () => r.id === s().target;
                    return (
                      <button type="button" class="btn screen-switch-item" classList={{ current: current() }} disabled={switching() || current()} data-screen-switch-target={r.id} onClick={() => void chooseTarget(r.id)}>
                        <span class="screen-switch-title">{r.title}</span>
                        <span class="muted screen-switch-meta">{current() ? t("Current") : r.kind === "monitor" ? `${r.w}×${r.h}` : r.app}</span>
                      </button>
                    );
                  }}
                </For>
              </Show>
            </div>
          </Show>
          <div class="screen-menu-conn">
            <p class="muted screen-quality" onClick={() => setDebug(!debug())}>
              {qualityText(s().stats, t)}
              <Show when={s().encoder === "sw"}> · {t("software encoder")}</Show>
              <Show when={s().stats?.crisp === false && live() && canSharpen()}>
                {" "}
                <button class="btn" data-screen-sharpen onClick={(e) => { e.stopPropagation(); sharpen(); closeMenu(); }}>{t("Sharpen")}</button>
              </Show>
            </p>
            <Show when={debug()}>
              {/* Off the picture: a tap here never reaches the computer. */}
              <button class="btn" data-screen-copy onClick={() => void copyMeasurements()}>{copied() === "yes" ? t("Copied") : copied() === "no" ? t("Not copied") : t("Copy measurements")}</button>
            </Show>
            <p class="muted screen-details" data-screen-details data-screen-path={s().path ?? ""} data-screen-p2p={s().path === "p2p" ? (s().pathStats?.path ?? "p2p") : ""}>
              {detailsText(s().stats, connected() ? pathText(livePathNow(), t) : null, s().age, t, s().path === "link" ? (s().usedVia === "p2p" ? null : s().usedVia) : s().usedVia, s().path === "p2p" ? (s().pathStats ?? { path: "p2p", local: "", remote: "", relayProtocol: null, rttMs: null, bytesReceived: 0 }) : null)}
            </p>
            <SwitchWay />
          </div>
          <button class="btn danger" data-screen-stop onClick={() => void remoteScreens.stop()}>{t("Stop")}</button>
        </div>
        <Show when={help()}>
          <div class="screen-help card" role="dialog" aria-modal="false" aria-label={t("How the fingers work")} data-screen-help-sheet={mode()}>
            <h3>{mode() === "trackpad" ? t("Trackpad: the finger moves the cursor") : t("Direct touch: the finger is the cursor")}</h3>
            <table>
              <tbody>
                <For each={GESTURE_ROWS[mode()]}>{([g, a]) => <tr><th>{t(g)}</th><td>{t(a)}</td></tr>}</For>
              </tbody>
            </table>
            <p class="muted">{t("The round button opens the menu: Trackpad or Direct touch, the keyboard, the mouse buttons and Stop. Drag it anywhere; it fades when left alone. Text you type is shown as you type it; Hide covers a password.")}</p>
            <p class="muted" data-screen-shortcut-hint>{shortcutHint(s().os, t)}</p>
            <div class="actions"><button class="btn primary" data-screen-help-close onClick={closeHelp}>{t("Got it")}</button></div>
          </div>
        </Show>
        <Show when={pcClip()}>
          {(c) => (
            <div class="screen-help card" role="dialog" aria-modal="false" aria-label={t("Computer's clipboard")} data-screen-copied-sheet>
              <h3>{t("Computer's clipboard")}</h3>
              <Show when={c().text} fallback={<p class="muted" data-screen-copied-note>{c().error ?? t("Asking the computer…")}</p>}>
                <textarea class="screen-copied" ref={copiedBox} readonly rows={6} value={c().text} />
                <Show when={c().cut}><p class="muted">{t("Only the beginning is here: the text is longer.")}</p></Show>
                <Show when={c().error}><p class="muted">{c().error}</p></Show>
              </Show>
              <div class="actions">
                <button class="btn" data-screen-copied-close onClick={() => setPcClip(null)}>{t("Close")}</button>
                <Show when={c().text}><button class="btn primary" data-screen-copied-keep onClick={() => void keepCopied()}>{c().done ? t("Copied") : t("Copy to this phone")}</button></Show>
              </div>
            </div>
          )}
        </Show>
        {/* The round button: over the picture, not part of it. */}
        <button class="screen-fab" classList={{ faded: faded(), open: menu(), gone: keyboard().open && keys() }} data-fab-side={fabPos()[orientation()].fx < 0.5 ? "left" : "right"} style={{ translate: `${fabAt().x}px ${fabAt().y}px` }}
          aria-label={t("Screen menu")} aria-expanded={menu()} data-screen-menu-button
          onPointerDown={fabDown} onPointerMove={fabMove} onPointerUp={fabUp} onPointerCancel={() => fabFinger.cancel()} onClick={fabClick}>
          <Icon name={menu() ? "close" : "menu"} size={22} />
        </button>
      </div>
      <div class="composer screen-keys" classList={{ open: keys() }} onPointerDown={keepFocusOnPointerDown}>
        {/* One row over the text field, and tabs to change it: the shortcuts, the keys, the quick texts, the text tools. Three rows stacked took a quarter of a
            phone with its keyboard up, as much as the picture had. While the phone's keyboard is up the menu is here too, in place of the round
            button over the picture. */}
        <div class="screen-acc">
          <div class="screen-deck" role="tablist" aria-label={t("Keyboard")}>
            <For each={DECKS}>
              {(d) => (
                <button type="button" role="tab" class="btn" classList={{ on: deck() === d.id }} aria-selected={deck() === d.id} aria-label={t(d.label)} title={t(d.label)}
                  onClick={() => setDeck(d.id)} data-screen-deck={d.id}><Icon name={d.icon} size={18} /></button>
              )}
            </For>
          </div>
          <div class="screen-acc-row" data-deck={deck()}>
            <div class="keybar shortcutbar" role="toolbar" aria-label={t("Shortcuts")}>
              <For each={shortcutsFor(s().os)}>{(shortcut) => <button type="button" class="btn" disabled={!live()} title={t(shortcut.title)} aria-label={t(shortcut.title)} data-shortcut={shortcut.id} {...(REPEATS.has(shortcut.id) ? holdToRepeat(() => sendShortcut(shortcut), live) : { onClick: () => sendShortcut(shortcut) })}>{shortcut.label}</button>}</For>
            </div>
            <div class="keybar" role="toolbar" aria-label={t("Keys")}>
              <For each={modsFor(s().os)}>{(m) => <button type="button" class="btn" classList={{ primary: !!modState()[m], locked: modState()[m] === "locked" }} aria-pressed={!!modState()[m]} disabled={!live()} onClick={() => toggleMod(m)} data-mod={m}>{modLabel(m, s().os)}</button>}</For>
              <For each={keysFor(s().os)}>{(k) => <button type="button" class="btn" disabled={!live()} aria-label={k} {...(REPEATS.has(k) ? holdToRepeat(() => key(k), live) : { onClick: () => key(k) })} data-key={k}>{keyLabel(k)}</button>}</For>
              {/* Characters a phone keyboard hides behind its symbols page: they go into the box at the caret, with what is typed around them. */}
              <For each={CHAR_KEYS}>{(c) => <button type="button" class="btn" disabled={!live()} onClick={() => insert(c)} data-char={c}>{c}</button>}</For>
            </div>
            <div class="screen-acc-quick">
              <QuickChips onInsert={(c) => insert(c, true)} onSend={(c) => void sendText(c, false)} disabled={!live()} sendDisabled={typing()} />
            </div>
            <div class="compose-tools" role="toolbar" aria-label={t("Text tools")}>
              <button type="button" class="btn" aria-label={t("Earlier text")} title={t("Earlier text")} onClick={() => { const f = document.activeElement === textField; recall(1); keepTypingIfFocused(f); }} data-screen-history><Icon name="history" size={18} /></button>
              <button type="button" class="btn" aria-label={t("Paste from phone")} title={t("Paste from phone")} onClick={pasteFromPhone} data-screen-paste><Icon name="paste" size={18} /></button>
              <button type="button" class="btn" aria-label={t("New line")} title={t("New line")} onClick={() => insert("\n")} data-screen-newline><Icon name="newline" size={18} /></button>
              <MicButton onText={(said) => insert(said, true)} setNote={setNote} disabled={!live()} />
              {/* How a new line is typed on the computer, and whether Enter follows the text: kept on this phone. */}
              <Show when={daemonApi() >= SCREEN_TEXT_OPTS_API}>
                <button type="button" class="btn" onClick={() => screenNewLine.set(screenNewLine.get() === "shift_enter" ? "enter" : "shift_enter")} data-screen-nl={screenNewLine.get()}
                  title={screenNewLine.get() === "shift_enter" ? t("A new line is typed as Shift+Enter, so a chat box does not send early") : t("A new line is typed as Enter")}>
                  {screenNewLine.get() === "shift_enter" ? t("New line ⇧⏎") : t("New line ⏎")}
                </button>
              </Show>
              <button type="button" class="btn" classList={{ primary: screenSubmit.get() }} aria-pressed={screenSubmit.get()} onClick={() => screenSubmit.set(!screenSubmit.get())} title={t("Press Enter after the text, which sends it")} data-screen-submit>{t("Then ⏎")}</button>
              <button type="button" class="btn" classList={{ primary: hideText() }} aria-pressed={hideText()} onClick={() => { const f = document.activeElement === textField; setHideText(!hideText()); saveDraft(); keepTypingIfFocused(f); }} data-screen-text-hide>{t("Hide")}</button>
            </div>
          </div>
        </div>
        <form class="takeover-text" classList={{ live: isLive(), two: daemonApi() >= LIVE_KEYS_API && (!isLive() || keyboard().open) }} onSubmit={(e) => { e.preventDefault(); const f = document.activeElement === textField; void sendText(); keepTypingIfFocused(f); }}>
          <Show when={daemonApi() >= LIVE_KEYS_API}><KeyboardSwitch value={isLive() ? "live" : "compose"} onChange={switchKeyboard} /></Show>
          {/* Both fields stay in the page: moving from one to the other keeps the phone's keyboard up. */}
          <LiveKeyboard send={sendLive} mods={() => heldMods(modState())} modsUsed={() => setModState(afterKey)} os={s().os} hidden={hideText()} disabled={!live()} handle={(h) => { liveField = h; }} />
          {/* Shown as typed, so the person sees what goes to the computer; Hide masks it for a password (and keeps it out of the history and the
              draft). The phone's own text field, so its input methods, autocorrect and dictation work. Enter while a word is still being composed
              does not send; Shift+Enter is a new line. */}
          <textarea class="field" classList={{ masked: hideText() }} ref={textField} rows="1" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck={false} enterkeyhint="send"
            placeholder={t("Text to type on the computer")} value={text()}
            onBeforeInput={beforeTextInput} onInput={(e) => { edit(e.currentTarget.value); screenHistory.edited(); }} onKeyDown={onTextKey}
            onCompositionStart={() => guard.compositionStart()} onCompositionEnd={() => guard.compositionEnd()} data-screen-text />
          <Show when={keyboard().open}>
            <button type="button" class="btn" classList={{ primary: menu() }} aria-label={t("Screen menu")} aria-expanded={menu()} onClick={() => setMenu(!menu())} data-screen-acc-menu><Icon name="menu" size={18} /></button>
            <button type="button" class="btn screen-kb-hide" aria-label={t("Hide keyboard")} title={t("Hide keyboard")} onClick={hideSoftKeyboard} data-screen-kb-hide><Icon name="keyboardDown" size={18} /></button>
          </Show>
          {/* Pressed without taking the focus from the field: the keyboard stays up for the next words. */}
          <button class="btn primary screen-type" aria-label={t("Type it")} title={t("Type it")} disabled={!live() || !text() || typing()} data-screen-type><Icon name="send" size={20} /></button>
          <button type="button" class="btn screen-keys-close" aria-label={t("Close keyboard")} onClick={closeKeys} data-screen-keys-close><Icon name="close" size={20} /></button>
        </form>
        <Show when={note()}><p class="muted" role="status" data-screen-note>{note()}</p></Show>
        <Show when={s().text}>
          {(r) => <p class="muted" role="status" data-text-result={r()}>{r() === "sending" ? t("Sending…") : r() === "sent" ? t("Typed on the computer.") : t("Not sent: check the screen, then type it again.")}</p>}
        </Show>
      </div>
    </div>
  );
}

/** The screen, from what to see to its end; or a plain word when this browser cannot show it. */
export function ScreenView() {
  const [supported, setSupported] = createSignal<boolean | null>(null);
  onMount(() => void canDecode(window as unknown as Parameters<typeof canDecode>[0]).then(setSupported));
  return (
    <Show when={remoteScreen()}>
      {(s) => (
        <Show when={supported() !== false} fallback={
          <div class="card" role="status" data-screen-unsupported>
            <h2>{t("This browser cannot show the screen")}</h2>
            <p class="muted">{t("Showing the computer's screen needs a browser that decodes H.264 video with WebCodecs: Safari on iOS 16.4 or later (iOS 26 works best), or Chrome on Android. Update the phone, then open Kelpie again.")}</p>
            <div class="actions"><button class="btn" onClick={() => remoteScreens.close()}>{t("Close")}</button></div>
          </div>
        }>
          <Show when={s().phase !== "pick"} fallback={<Picker />}>
            <Show when={s().phase !== "ended"} fallback={
              <div class="card" role="status" data-screen-ended>
                <h2>{t("Screen ended")}</h2>
                <p class="muted">{s().message}</p>
                <div class="actions"><button class="btn" onClick={() => remoteScreens.close()}>{t("Close")}</button></div>
              </div>
            }>
              {/* Out of the page's main element, under the body: in iOS Safari the scrolling main element is a layer of its own, so a
                  fixed picture inside it, whatever its z-index, stayed under the header, which hid the round button and every control. */}
              <Portal><Live /></Portal>
            </Show>
          </Show>
        </Show>
      )}
    </Show>
  );
}
