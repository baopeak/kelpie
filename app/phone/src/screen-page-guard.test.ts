import { describe, expect, it } from "vitest";
import { holdPageStill, isEditableTarget, keepFocusOnPointerDown, keyboardRoom, watchKeyboard, watchKeyboardState, type KeyboardViewportState } from "./screen-page-guard";

/** An event target that keeps what is added and removed, with the options given. */
function target() {
  const added: { type: string; fn: (e: Event) => void; opts: AddEventListenerOptions }[] = [];
  const removed: string[] = [];
  return {
    added,
    removed,
    addEventListener: (type: string, fn: EventListenerOrEventListenerObject | null, opts?: boolean | AddEventListenerOptions) => {
      added.push({ type, fn: fn as (e: Event) => void, opts: opts as AddEventListenerOptions });
    },
    removeEventListener: (type: string) => {
      removed.push(type);
    },
  };
}

const event = (touches: number, cancelable = true) => {
  const e = { cancelable, touches: { length: touches }, prevented: false, preventDefault: () => (e.prevented = true) };
  return e;
};
const fire = (t: ReturnType<typeof target>, type: string, e: ReturnType<typeof event>) => t.added.filter((a) => a.type === type).forEach((a) => a.fn(e as unknown as Event));

describe("the page held still while the screen is open", () => {
  it("listens on the picture and the document, never passively, and lets go of all of it", () => {
    const box = target();
    const doc = target();
    const undo = holdPageStill(box, doc);
    expect(box.added.map((a) => a.type).sort()).toEqual(["touchmove", "touchstart"]);
    expect(doc.added.map((a) => a.type).sort()).toEqual(["gesturechange", "gestureend", "gesturestart", "touchmove"]);
    // A passive listener could not cancel the page's scroll or pinch (and the document's touch listeners are passive unless told).
    expect([...box.added, ...doc.added].every((a) => a.opts?.passive === false)).toBe(true);
    undo();
    expect(box.removed.sort()).toEqual(["touchmove", "touchstart"]);
    expect(doc.removed.sort()).toEqual(["gesturechange", "gestureend", "gesturestart", "touchmove"]);
  });

  it("cancels a finger moving on the picture, a pinch anywhere and Safari's own pinch; leaves one finger elsewhere alone", () => {
    const box = target();
    const doc = target();
    holdPageStill(box, doc);
    const slide = event(1);
    fire(box, "touchmove", slide);
    expect(slide.prevented, "one finger on the picture never scrolls the page").toBe(true);
    const land = event(1);
    fire(box, "touchstart", land);
    expect(land.prevented, "one finger landing is left alone (focus, the browser's own tap)").toBe(false);
    const second = event(2);
    fire(box, "touchstart", second);
    expect(second.prevented, "a second finger never starts the page's pinch").toBe(true);
    const keyBar = event(1);
    fire(doc, "touchmove", keyBar);
    expect(keyBar.prevented, "the key bar still scrolls").toBe(false);
    const pinch = event(2);
    fire(doc, "touchmove", pinch);
    expect(pinch.prevented).toBe(true);
    for (const type of ["gesturestart", "gesturechange", "gestureend"]) {
      const g = event(0);
      fire(doc, type, g);
      expect(g.prevented, type).toBe(true);
    }
    // A page Safari zoomed before the screen opened can be pinched back out (outside the picture); the picture itself still never lets it.
    let scale = 2;
    const zb = target();
    const zd = target();
    holdPageStill(zb, zd, () => scale);
    const out = event(2);
    fire(zd, "touchmove", out);
    const outGesture = event(0);
    fire(zd, "gesturestart", outGesture);
    expect([out.prevented, outGesture.prevented]).toEqual([false, false]);
    const onPicture = event(2);
    fire(zb, "touchstart", onPicture);
    expect(onPicture.prevented).toBe(true);
    scale = 1;
    const again = event(0);
    fire(zd, "gesturestart", again);
    expect(again.prevented, "back at its own size: held still again").toBe(true);
    const late = event(1, false);
    fire(box, "touchmove", late);
    expect(late.prevented, "a move the browser already scrolls with cannot be cancelled").toBe(false);
  });

  it("cancels a single-finger touchstart on the picture while keepFocus is true, so touching the remote PC never blurs the text box", () => {
    let focused = false;
    const box = target();
    const doc = target();
    holdPageStill(box, doc, () => 1, () => focused);
    const tapFree = event(1);
    fire(box, "touchstart", tapFree);
    expect(tapFree.prevented).toBe(false);
    focused = true;
    const tapWhileTyping = event(1);
    fire(box, "touchstart", tapWhileTyping);
    expect(tapWhileTyping.prevented, "single-finger tap on the picture preserves text-field focus while typing").toBe(true);
  });
});

describe("focus retention on toolbar/composer pointerdown", () => {
  it("prevents focus shift on buttons, gaps and disabled controls, while leaving editable fields alone", () => {
    const fakeEl = (match: boolean) => ({ closest: () => (match ? {} : null) });
    expect(isEditableTarget(fakeEl(true) as unknown as EventTarget)).toBe(true);
    expect(isEditableTarget(fakeEl(false) as unknown as EventTarget)).toBe(false);
    expect(isEditableTarget(null)).toBe(false);

    let gapPrevented = false;
    keepFocusOnPointerDown({ target: fakeEl(false), preventDefault: () => (gapPrevented = true) } as unknown as PointerEvent);
    expect(gapPrevented).toBe(true);

    let inputPrevented = false;
    keepFocusOnPointerDown({ target: fakeEl(true), preventDefault: () => (inputPrevented = true) } as unknown as PointerEvent);
    expect(inputPrevented).toBe(false);
  });
});

describe("fitting the screen above the phone's keyboard", () => {
  it("reads the room only when the viewport is genuinely keyboard-shrunk", () => {
    expect(keyboardRoom({ height: 498, offsetTop: 12, scale: 1 }, 844)).toEqual({ top: 12, height: 498 });
    expect(keyboardRoom({ height: 844, offsetTop: 0, scale: 1 }, 844)).toBeNull();
    expect(keyboardRoom({ height: 800, offsetTop: 0, scale: 1 }, 844), "a small browser chrome change is not the keyboard").toBeNull();
    expect(keyboardRoom({ height: 420, offsetTop: 120, scale: 2 }, 844), "pinch zoom is not the keyboard").toBeNull();
  });

  it("keeps the room through a focus change, and resets the page scroll iOS leaves when the keyboard closes", () => {
    const vv = Object.assign(target(), { height: 844, offsetTop: 0, scale: 1 });
    let scrollX = 0;
    let scrollY = 0;
    let scrolls = 0;
    const win = {
      get scrollX() { return scrollX; },
      get scrollY() { return scrollY; },
      scrollTo(x: number, y: number) { scrollX = x; scrollY = y; scrolls++; },
    };
    const doc = Object.assign(target(), { documentElement: { clientHeight: 844 } });
    const states: ({ top: number; height: number } | null)[] = [];
    const undo = watchKeyboard(vv, win, doc, (room) => states.push(room));

    vv.height = 498;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toEqual({ top: 0, height: 498 });
    fire(doc, "focusout", event(0));
    expect(states.at(-1), "still shrunk: the layout does not jump mid-tap").toEqual({ top: 0, height: 498 });

    scrollY = 312;
    vv.height = 844;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toBeNull();
    expect([scrollY, scrolls]).toEqual([0, 1]);

    undo();
    expect(vv.removed.sort()).toEqual(["resize", "scroll"]);
    expect(doc.removed.sort()).toEqual(["focusin", "focusout"]);
  });

  it("keeps open=true on Android when clientHeight shrinks alongside visualViewport, and avoids duplicate box override", () => {
    const vv = Object.assign(target(), { height: 850, width: 412, offsetTop: 0, scale: 1 });
    let scrollY = 0;
    const win = { scrollX: 0, get scrollY() { return scrollY; }, scrollTo(_x: number, y: number) { scrollY = y; } };
    const doc = Object.assign(target(), { documentElement: { clientHeight: 850, clientWidth: 412 }, activeElement: { tagName: "TEXTAREA" } as unknown as Element | null });
    const states: KeyboardViewportState[] = [];
    const undo = watchKeyboardState(vv, win, doc, (s) => states.push(s));

    // Frame 1 on Android: visualViewport shrinks before layout catches up.
    vv.height = 520;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toEqual({ open: true, box: { top: 0, height: 520 } });

    // Frame 2 on Android: layout resizes (`clientHeight` drops to 520 too) — keyboard is STILL open, and `box` becomes null so `inset: 0` rules.
    doc.documentElement.clientHeight = 520;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toEqual({ open: true, box: null });

    // Closing with hysteresis: still 70px shy of baseline (850 - 780 = 70 > 60) -> remains open until settled.
    vv.height = 780;
    doc.documentElement.clientHeight = 780;
    fire(vv, "resize", event(0));
    expect(states.at(-1)?.open).toBe(true);

    // Fully closed -> open flips to false cleanly.
    doc.activeElement = null;
    vv.height = 850;
    doc.documentElement.clientHeight = 850;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toEqual({ open: false, box: null });

    // Orientation flip resets baseline without falsely flagging the keyboard as open.
    vv.width = 850;
    doc.documentElement.clientWidth = 850;
    vv.height = 412;
    doc.documentElement.clientHeight = 412;
    fire(vv, "resize", event(0));
    expect(states.at(-1)).toEqual({ open: false, box: null });

    undo();
  });
});
