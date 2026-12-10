// While the computer's screen is open, the page itself never zooms or scrolls: only the app's own view does, with the app's own pinch
// (screen.ts `Gestures`). `touch-action: none` on the picture is all Chromium needs; Safari on the iPhone ignores `user-scalable=no`, may
// still start its own pinch from a finger that landed outside the picture (the header, the key bar), and a page it zoomed then pans under a
// one-finger drag instead of the cursor moving. So the touches that would scroll or zoom the page are cancelled here as well, with
// listeners that are never passive (a passive listener cannot cancel anything, and document-level touch listeners are passive by default).

type Listens = Pick<EventTarget, "addEventListener" | "removeEventListener">;

const cancel = (e: Event) => {
  if (e.cancelable) e.preventDefault();
};

/** Cancels the page's own scroll and zoom while the screen is shown; returns what undoes it. On the picture: every one-finger move (never
 *  a page or `main` scroll) and a second finger landing (never the page's pinch). Anywhere: a two-finger move, and Safari's gesture events,
 *  which are its pinch. A single touch elsewhere (the key bar's own scroll, the help sheet) is left alone. `pageScale` is the page's own
 *  zoom (`visualViewport.scale`): a page already zoomed before the screen opened can still be pinched back out, outside the picture. */
export function holdPageStill(box: Listens, doc: Listens, pageScale: () => number = () => 1): () => void {
  const zoomed = () => pageScale() > 1.01;
  /** Two fingers or more: a pinch the page would take. */
  const pinch = (e: Event) => {
    if (((e as TouchEvent).touches?.length ?? 0) > 1) cancel(e);
  };
  const opts: AddEventListenerOptions = { passive: false };
  const on: [Listens, string, (e: Event) => void][] = [
    [box, "touchstart", pinch],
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
  offsetTop: number;
  scale: number;
}

/** The room left above the phone's keyboard, or null when there is no keyboard (or the shrink is the page's own pinch zoom). */
export function keyboardRoom(vv: VisualViewportRoom, clientHeight: number): { top: number; height: number } | null {
  return vv.scale <= 1.01 && vv.height < clientHeight - 80 ? { top: Math.max(0, vv.offsetTop), height: vv.height } : null;
}

type KeyboardViewport = VisualViewportRoom & Listens;
type KeyboardWindow = { scrollX: number; scrollY: number; scrollTo(x: number, y: number): void };
type KeyboardDocument = Listens & { documentElement: { clientHeight: number } };

/** Watches the visual viewport for the phone's keyboard. A closing keyboard can leave iOS's page scrolled, which offsets the fixed screen's
 *  hit tests; once the viewport is whole again the page is put back at its origin. Returns what removes every listener. */
export function watchKeyboard(vv: KeyboardViewport, win: KeyboardWindow, doc: KeyboardDocument, onChange: (room: { top: number; height: number } | null) => void): () => void {
  const fit = () => {
    const room = keyboardRoom(vv, doc.documentElement.clientHeight);
    onChange(room);
    if (!room && (win.scrollX || win.scrollY)) win.scrollTo(0, 0);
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
