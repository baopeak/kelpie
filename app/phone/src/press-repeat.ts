// A button that goes on while it is held, as a key does: once at the tap, then again and again after a moment. For arrows, Backspace and the
// scroll buttons. The repeats stop when the finger lifts, slides off, or the system takes the touch.

export const REPEAT_AFTER_MS = 400;
export const REPEAT_EVERY_MS = 90;

export interface Repeater {
  down(): void;
  /** The finger lifted, left or was taken. */
  up(): void;
  /** The tap itself: nothing when the hold already did it. */
  click(): void;
}

export function repeater(act: () => void, timers: { set(f: () => void, ms: number): unknown; clear(id: unknown): void } = { set: (f, ms) => setTimeout(f, ms), clear: (id) => clearTimeout(id as ReturnType<typeof setTimeout>) }): Repeater {
  let timer: unknown = null;
  let held = false;
  const stop = () => {
    if (timer !== null) timers.clear(timer);
    timer = null;
  };
  const again = () => {
    held = true;
    act();
    timer = timers.set(again, REPEAT_EVERY_MS);
  };
  return {
    down() {
      stop();
      held = false;
      timer = timers.set(again, REPEAT_AFTER_MS);
    },
    up: stop,
    click() {
      stop();
      if (!held) act();
      held = false;
    },
  };
}

/** The handlers of such a button. `enabled` is asked at every repeat. */
export function holdToRepeat(act: () => void, enabled: () => boolean = () => true) {
  const r: Repeater = repeater(() => (enabled() ? act() : r.up()));
  return {
    // The field beside it keeps the focus, and the phone's keyboard stays up.
    onPointerDown: (e: Event) => {
      e.preventDefault();
      r.down();
    },
    onPointerUp: () => r.up(),
    onPointerLeave: () => r.up(),
    onPointerCancel: () => r.up(),
    onContextMenu: (e: Event) => e.preventDefault(),
    onClick: () => r.click(),
  };
}
