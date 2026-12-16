// While the computer's screen is open, the page itself never zooms or scrolls: only the app's own view does, with the app's own pinch
// (screen.ts `Gestures`). `touch-action: none` on the picture is all Chromium needs; Safari on the iPhone ignores `user-scalable=no`, may
// still start its own pinch from a finger that landed outside the picture (the header, the key bar), and a page it zoomed then pans under a
// one-finger drag instead of the cursor moving. So the touches that would scroll or zoom the page are cancelled here as well, with
// listeners that are never passive (a passive listener cannot cancel anything, and document-level touch listeners are passive by default).

type Listens = Pick<EventTarget, "addEventListener" | "removeEventListener">;

const cancel = (e: Event) => {
  if (e.cancelable) e.preventDefault();
};

/** Whether `el` is (or sits inside) an editable field that should receive normal focus and caret touches. */
export function isEditableTarget(el: EventTarget | null): boolean {
  return !!el && typeof (el as Element).closest === "function" && !!(el as Element).closest("textarea, input, select");
}

/** Keeps the active text field focused when the person taps buttons, gaps or disabled controls inside a toolbar/composer, so the soft
 *  keyboard never drops and bounces between taps. Touches directly inside a text field keep normal focus/caret behaviour. */
export function keepFocusOnPointerDown(e: PointerEvent): void {
  if (!isEditableTarget(e.target)) e.preventDefault();
}

/** Cancels the page's own scroll and zoom while the screen is shown; returns what undoes it. On the picture: every one-finger move (never
 *  a page or `main` scroll), a second finger landing (never the page's pinch), and when `keepFocus()` is true (the soft keyboard is open)
 *  even a single finger landing so tapping or dragging the remote picture never blurs the text field and drops the keyboard. Anywhere: a
 *  two-finger move, and Safari's gesture events, which are its pinch. A single touch elsewhere (the key bar's own scroll, the help sheet)
 *  is left alone. `pageScale` is the page's own zoom (`visualViewport.scale`): a page already zoomed before the screen opened can still be
 *  pinched back out, outside the picture. */
export function holdPageStill(box: Listens, doc: Listens, pageScale: () => number = () => 1, keepFocus: () => boolean = () => false): () => void {
  const zoomed = () => pageScale() > 1.01;
  /** Two fingers or more: a pinch the page would take. */
  const pinch = (e: Event) => {
    if (((e as TouchEvent).touches?.length ?? 0) > 1) cancel(e);
  };
  const onBoxStart = (e: Event) => {
    if (((e as TouchEvent).touches?.length ?? 0) > 1 || keepFocus()) cancel(e);
  };
  const opts: AddEventListenerOptions = { passive: false };
  const on: [Listens, string, (e: Event) => void][] = [
    [box, "touchstart", onBoxStart],
    [box, "touchmove", cancel],
    [doc, "touchmove", (e) => !zoomed() && pinch(e)],
    [doc, "gesturestart", (e) => !zoomed() && cancel(e)],
    [doc, "gesturechange", (e) => !zoomed() && cancel(e)],
    [doc, "gestureend", (e) => !zoomed() && cancel(e)],
  ];
  for (const [target, type, fn] of on) target.addEventListener(type, fn, opts);
  return () => {
    for (const [target, type, fn] of on) target.removeEventListener(type, fn, opts);
  };
}

export interface VisualViewportRoom {
  height: number;
  width?: number;
  offsetTop: number;
  scale: number;
}

/** Room above the keyboard when the visual viewport shrank relative to the layout viewport (iOS Safari), plus whether the soft keyboard is
 *  genuinely open (including Android Chrome where `clientHeight` shrinks alongside `visualViewport.height`). */
export interface KeyboardViewportState {
  open: boolean;
  box: { top: number; height: number } | null;
}

/** Hysteresis thresholds (CSS px) to prevent mid-animation flickering between open and closed states. */
const KB_OPEN_DELTA = 110;
const KB_CLOSE_DELTA = 60;

/** The room left above the phone's keyboard, or null when there is no keyboard (or the shrink is the page's own pinch zoom). */
export function keyboardRoom(vv: VisualViewportRoom, clientHeight: number): { top: number; height: number } | null {
  return vv.scale <= 1.01 && vv.height < clientHeight - 80 ? { top: Math.max(0, vv.offsetTop), height: vv.height } : null;
}

type KeyboardViewport = VisualViewportRoom & Listens;
type KeyboardWindow = { scrollX: number; scrollY: number; scrollTo(x: number, y: number): void; innerWidth?: number };
type KeyboardDocument = Listens & { documentElement: { clientHeight: number; clientWidth?: number }; activeElement?: Element | null };

const isTextFieldActive = (doc: KeyboardDocument): boolean => {
  const el = doc.activeElement;
  if (!el || typeof el.tagName !== "string") return false;
  const tag = el.tagName.toUpperCase();
  return tag === "TEXTAREA" || tag === "INPUT" || tag === "SELECT";
};

/** Watches the visual viewport for the phone's keyboard on both iOS (visual viewport shrinks while `clientHeight` stays fixed) and Android
 *  (both shrink together, which naive `vv.height < clientHeight - 80` misreads as closed). Separates `open` (UI chrome state) from `box`
 *  (fixed-container geometry override needed only when the visual viewport differs from the layout viewport), uses hysteresis so closing
 *  animations do not oscillate, and resets iOS's leftover page scroll once the viewport settles. */
export function watchKeyboardState(
  vv: KeyboardViewport,
  win: KeyboardWindow,
  doc: KeyboardDocument,
  onChange: (state: KeyboardViewportState) => void,
): () => void {
  const widthOf = () => vv.width ?? doc.documentElement.clientWidth ?? win.innerWidth ?? 0;
  let lastWidth = widthOf();
  let baseline = Math.max(vv.height, doc.documentElement.clientHeight);
  let wasOpen = false;
  let lastState: KeyboardViewportState | null = null;

  const sameState = (a: KeyboardViewportState | null, b: KeyboardViewportState) =>
    !!a && a.open === b.open && a.box?.top === b.box?.top && a.box?.height === b.box?.height;

  const fit = () => {
    const clientHeight = doc.documentElement.clientHeight;
    const w = widthOf();
    const focused = isTextFieldActive(doc);
    // An orientation change changes the width: re-establish the full-height baseline immediately.
    if (w && lastWidth && Math.abs(w - lastWidth) > 40) {
      lastWidth = w;
      baseline = Math.max(vv.height, clientHeight);
      wasOpen = false;
    } else if (w) {
      lastWidth = w;
    }

    const zoomed = vv.scale > 1.01;
    if (zoomed) {
      const next: KeyboardViewportState = { open: false, box: null };
      wasOpen = false;
      if (!sameState(lastState, next)) {
        lastState = next;
        onChange(next);
      }
      return;
    }

    const maxNow = Math.max(vv.height, clientHeight);
    if (maxNow > baseline) baseline = maxNow;
    else if (!focused && !wasOpen && vv.height >= baseline - KB_CLOSE_DELTA) baseline = maxNow;

    const effective = Math.min(vv.height, clientHeight);
    const delta = baseline - effective;
    const vvShrunk = vv.height < clientHeight - 80;
    const open = wasOpen ? delta > KB_CLOSE_DELTA || vv.height < clientHeight - KB_CLOSE_DELTA : delta >= KB_OPEN_DELTA || vvShrunk;
    wasOpen = open;

    // Only override fixed/root coordinates when the visual viewport diverges from the layout viewport (iOS Safari panning/shrinking).
    // When Android already resized the layout viewport (`vv.height === clientHeight` and `offsetTop === 0`), `inset: 0` already fits.
    const diverged = vv.height < clientHeight - 2 || vv.offsetTop > 1;
    const box = open && diverged ? { top: Math.max(0, vv.offsetTop), height: vv.height } : null;
    const next: KeyboardViewportState = { open, box };

    if (!sameState(lastState, next)) {
      lastState = next;
      onChange(next);
    }
    if (!open && !diverged && !focused && (win.scrollX || win.scrollY)) {
      win.scrollTo(0, 0);
    }
  };

  const on: [Listens, string][] = [
    [vv, "resize"],
    [vv, "scroll"],
    [doc, "focusin"],
    [doc, "focusout"],
  ];
  for (const [target, type] of on) target.addEventListener(type, fit);
  return () => {
    for (const [target, type] of on) target.removeEventListener(type, fit);
  };
}

/** Backwards-compatible wrapper that reports `{ top, height } | null` when the keyboard shrinks the visual viewport. */
export function watchKeyboard(
  vv: KeyboardViewport,
  win: KeyboardWindow,
  doc: KeyboardDocument,
  onChange: (room: { top: number; height: number } | null) => void,
): () => void {
  return watchKeyboardState(vv, win, doc, (s) => onChange(s.open ? (s.box ?? { top: Math.max(0, vv.offsetTop), height: vv.height }) : null));
}
