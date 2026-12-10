// The computer's screen keeps one small round button over the picture (the way Chrome Remote Desktop, RustDesk and AnyDesk do): a tap
// opens the menu with everything else, a finger can move it anywhere, and it fades when left alone. This is its logic, kept apart from
// the page: where it sits (kept per orientation, as fractions of the room it has so a turn or a new size never puts it off screen), when a
// finger moving it is a drag and not a tap, and when it fades.
import { store } from "./storage";

/** The button's size and the gap it keeps from the edges, in CSS pixels. 44 px is the smallest touch target. */
export const FAB_SIZE = 44;
export const FAB_MARGIN = 4;
/** A finger that moves farther than this from where it landed is moving the button, not tapping it. */
export const FAB_DRAG_SLOP = 8;
/** Left alone this long, the button fades and shrinks so the picture shows through. */
export const FAB_IDLE_MS = 3000;

export type Orientation = "portrait" | "landscape";
/** Where the button sits: 0 is the left (top) edge of the room it has, 1 the right (bottom). */
export interface FabPos {
  fx: number;
  fy: number;
}
interface Area {
  w: number;
  h: number;
}

/** The top right corner: where Stop used to be, and away from the mouse buttons at the bottom. */
export const FAB_DEFAULT: FabPos = { fx: 1, fy: 0 };

export const orientationOf = (a: Area): Orientation => (a.w > a.h ? "landscape" : "portrait");
/** The device's own orientation where the browser says it; otherwise the area's shape. The keyboard shrinking the screen's stage never turns the phone. */
export const deviceOrientation = (type: string | undefined, fallback: Area): Orientation => (type?.startsWith("landscape") ? "landscape" : type?.startsWith("portrait") ? "portrait" : orientationOf(fallback));

const unit = (v: number) => Math.min(1, Math.max(0, v));

/** A kept place, or null for anything this build cannot read (another build's, or not a place at all). */
export function readFabPos(raw: string | null): FabPos | null {
  if (!raw) return null;
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return null;
  }
  const o = v as { fx?: unknown; fy?: unknown } | null;
  if (!o || typeof o !== "object" || typeof o.fx !== "number" || typeof o.fy !== "number" || !Number.isFinite(o.fx) || !Number.isFinite(o.fy)) return null;
  return { fx: unit(o.fx), fy: unit(o.fy) };
}

/** The button's top left corner in `area` (CSS pixels from the area's corner): always inside it, the margin kept where there is room. */
export function fabPlace(pos: FabPos, area: Area, size = FAB_SIZE, margin = FAB_MARGIN): { x: number; y: number } {
  const room = (len: number) => Math.max(0, len - size - 2 * margin);
  const at = (len: number, f: number) => (len - size - 2 * margin >= 0 ? margin + unit(f) * room(len) : Math.max(0, (len - size) / 2));
  return { x: at(area.w, pos.fx), y: at(area.h, pos.fy) };
}

/** The place that puts the button's centre under `center` (a finger moving it), as near as the area allows. */
export function fabFromPoint(center: { x: number; y: number }, area: Area, size = FAB_SIZE, margin = FAB_MARGIN): FabPos {
  const f = (c: number, len: number) => {
    const room = len - size - 2 * margin;
    return room > 0 ? unit((c - size / 2 - margin) / room) : 0.5;
  };
  return { fx: f(center.x, area.w), fy: f(center.y, area.h) };
}

/** Where a dropped button settles: against the nearer side edge, at the height it was dropped, the way the iPhone's own floating button does.
 *  In the middle of the picture it hid what was under it (a line of text) and read as part of the picture, not as a button. */
export const fabSnap = (pos: FabPos): FabPos => ({ fx: pos.fx < 0.5 ? 0 : 1, fy: unit(pos.fy) });

/** One finger on the button: a tap opens the menu, a move past the slop moves the button, and once moved it never turns into a tap. */
export class FabFinger {
  private start: { x: number; y: number } | null = null;
  private moved = false;

  down(x: number, y: number) {
    this.start = { x, y };
    this.moved = false;
  }

  /** True while the finger is moving the button (the page puts the button under it). */
  move(x: number, y: number): boolean {
    if (!this.start) return false;
    if (!this.moved && Math.hypot(x - this.start.x, y - this.start.y) > FAB_DRAG_SLOP) this.moved = true;
    return this.moved;
  }

  /** What the finger did: a tap, a drop after a move, or nothing (no finger was down). */
  up(): "tap" | "drop" | null {
    if (!this.start) return null;
    const was = this.moved ? "drop" : "tap";
    this.start = null;
    this.moved = false;
    return was;
  }

  /** The system took the finger: neither a tap nor a drop. */
  cancel() {
    this.start = null;
    this.moved = false;
  }
}

/** The button is faded: left alone `FAB_IDLE_MS` since it was last touched, and nothing it opened is showing. */
export const fabFaded = (lastTouched: number, now: number, open: boolean): boolean => !open && now - lastTouched >= FAB_IDLE_MS;

const key = (o: Orientation) => `kelpie-screen-fab-${o}`;
/** Where the button was left in this orientation, or the default. */
export const keptFabPos = (o: Orientation): FabPos => {
  const read = readFabPos(store.get(key(o)));
  return read ? fabSnap(read) : FAB_DEFAULT;
};
export const keepFabPos = (o: Orientation, pos: FabPos) => store.set(key(o), JSON.stringify({ fx: unit(pos.fx), fy: unit(pos.fy) }));
