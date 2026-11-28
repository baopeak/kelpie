import { describe, expect, it } from "vitest";
import { ZOOM_MAX, ZOOM_MIN, zoomByWheel, zoomStep } from "./viewer-zoom";

describe("viewer zoom", () => {
  it("steps through the usual levels and stops at the ends", () => {
    expect(zoomStep(1, 1)).toBe(1.1);
    expect(zoomStep(1, -1)).toBe(0.9);
    expect(zoomStep(1.18, 1)).toBe(1.25);
    expect(zoomStep(1.18, -1)).toBe(1.1);
    expect(zoomStep(ZOOM_MAX, 1)).toBe(ZOOM_MAX);
    expect(zoomStep(ZOOM_MIN, -1)).toBe(ZOOM_MIN);
  });

  it("a wheel notch is about 10 %, up or down, within the limits", () => {
    expect(zoomByWheel(2, -100)).toBeCloseTo(2.21, 2);
    expect(zoomByWheel(2, 100)).toBeCloseTo(1.81, 2);
    expect(zoomByWheel(2, -3, 1)).toBeCloseTo(2.21, 2);
    expect(zoomByWheel(ZOOM_MAX, -1000)).toBe(ZOOM_MAX);
    expect(zoomByWheel(ZOOM_MIN, 1000)).toBe(ZOOM_MIN);
  });

  it("settles on 100 % when it comes near it", () => {
    expect(zoomByWheel(1.01, 5)).toBe(1);
    expect(zoomByWheel(0.9, -100)).toBe(1);
  });
});
