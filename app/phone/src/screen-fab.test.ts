import { describe, expect, it } from "vitest";
import { deviceOrientation, FAB_DEFAULT, FAB_DRAG_SLOP, FAB_IDLE_MS, FAB_MARGIN, FAB_SIZE, FabFinger, fabFaded, fabFromPoint, fabPlace, fabSnap, keepFabPos, keptFabPos, orientationOf, readFabPos } from "./screen-fab";

describe("the screen's round button: a finger on it", () => {
  it("is a tap when it lifts within the slop", () => {
    const f = new FabFinger();
    f.down(100, 100);
    expect(f.move(100 + FAB_DRAG_SLOP, 100)).toBe(false);
    expect(f.up()).toBe("tap");
  });

  it("moves the button once past the slop, and stays a move even when it comes back", () => {
    const f = new FabFinger();
    f.down(100, 100);
    expect(f.move(100, 100 + FAB_DRAG_SLOP + 1)).toBe(true);
    expect(f.move(100, 100)).toBe(true);
    expect(f.up()).toBe("drop");
  });

  it("does nothing when no finger landed, or the system took it", () => {
    const f = new FabFinger();
    expect(f.move(500, 500)).toBe(false);
    expect(f.up()).toBeNull();
    f.down(0, 0);
    f.move(50, 50);
    f.cancel();
    expect(f.up()).toBeNull();
  });
});

describe("the screen's round button: where it sits", () => {
  const area = { w: 390, h: 700 };

  it("keeps the margin at either end of the room it has", () => {
    expect(fabPlace({ fx: 0, fy: 0 }, area)).toEqual({ x: FAB_MARGIN, y: FAB_MARGIN });
    expect(fabPlace({ fx: 1, fy: 1 }, area)).toEqual({ x: area.w - FAB_SIZE - FAB_MARGIN, y: area.h - FAB_SIZE - FAB_MARGIN });
  });

  it("stays on screen after a turn: a place kept as fractions fits any size", () => {
    const pos = { fx: 1, fy: 1 };
    const turned = { w: 844, h: 360 };
    const p = fabPlace(pos, turned);
    expect(p.x + FAB_SIZE).toBeLessThanOrEqual(turned.w);
    expect(p.y + FAB_SIZE).toBeLessThanOrEqual(turned.h);
  });

  it("clamps out-of-range places, and is centred in an area smaller than itself", () => {
    expect(fabPlace({ fx: -3, fy: 9 }, area)).toEqual(fabPlace({ fx: 0, fy: 1 }, area));
    expect(fabPlace({ fx: 1, fy: 1 }, { w: 30, h: 40 })).toEqual({ x: 0, y: 0 });
  });

  it("puts its centre under the finger, clamped to the area", () => {
    const pos = fabFromPoint({ x: 200, y: 300 }, area);
    const p = fabPlace(pos, area);
    expect(p.x + FAB_SIZE / 2).toBeCloseTo(200);
    expect(p.y + FAB_SIZE / 2).toBeCloseTo(300);
    expect(fabFromPoint({ x: -50, y: 5000 }, area)).toEqual({ fx: 0, fy: 1 });
  });

  it("reads only a place it understands, clamped", () => {
    expect(readFabPos(null)).toBeNull();
    expect(readFabPos("nope")).toBeNull();
    expect(readFabPos('{"fx":"1","fy":0}')).toBeNull();
    expect(readFabPos('{"fx":null,"fy":0}')).toBeNull();
    expect(readFabPos('{"fx":2,"fy":-1}')).toEqual({ fx: 1, fy: 0 });
  });

  it("is kept per orientation", () => {
    expect(orientationOf({ w: 390, h: 700 })).toBe("portrait");
    expect(orientationOf({ w: 844, h: 390 })).toBe("landscape");
    keepFabPos("portrait", { fx: 0.25, fy: 0.75 });
    keepFabPos("landscape", { fx: 0, fy: 0.5 });
    expect(keptFabPos("portrait")).toEqual({ fx: 0, fy: 0.75 });
    expect(keptFabPos("landscape")).toEqual({ fx: 0, fy: 0.5 });
  });

  it("starts in the top right corner", () => {
    expect(FAB_DEFAULT).toEqual({ fx: 1, fy: 0 });
  });

  it("snaps places kept before snapping existed to the nearer side edge", () => {
    keepFabPos("portrait", { fx: 0.84, fy: 0.12 });
    keepFabPos("landscape", { fx: 0.22, fy: 0.65 });
    expect(keptFabPos("portrait")).toEqual({ fx: 1, fy: 0.12 });
    expect(keptFabPos("landscape")).toEqual({ fx: 0, fy: 0.65 });
  });

  it("puts the right edge four CSS pixels from the area's right edge", () => {
    expect(FAB_MARGIN).toBe(4);
    expect(fabPlace({ fx: 1, fy: 0.5 }, area).x).toBe(area.w - FAB_SIZE - 4);
  });

  it("reads the orientation from the device when it says one, otherwise from the fallback area", () => {
    expect(deviceOrientation("portrait-primary", { w: 390, h: 300 })).toBe("portrait");
    expect(deviceOrientation("landscape-secondary", { w: 300, h: 390 })).toBe("landscape");
    expect(deviceOrientation(undefined, { w: 390, h: 300 })).toBe("landscape");
    expect(deviceOrientation(undefined, { w: 300, h: 390 })).toBe("portrait");
  });
});

describe("the screen's round button: where a drop settles", () => {
  it("against the nearer side edge, at the height it was dropped", () => {
    expect(fabSnap({ fx: 0.3, fy: 0.4 })).toEqual({ fx: 0, fy: 0.4 });
    expect(fabSnap({ fx: 0.5, fy: 0 })).toEqual({ fx: 1, fy: 0 });
    expect(fabSnap({ fx: 0.9, fy: 1.4 })).toEqual({ fx: 1, fy: 1 });
  });
});

describe("the screen's round button: fading", () => {
  it("fades once left alone, never while its menu is open", () => {
    expect(fabFaded(0, FAB_IDLE_MS - 1, false)).toBe(false);
    expect(fabFaded(0, FAB_IDLE_MS, false)).toBe(true);
    expect(fabFaded(0, FAB_IDLE_MS * 10, true)).toBe(false);
  });
});
