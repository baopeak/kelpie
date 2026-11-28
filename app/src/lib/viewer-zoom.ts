// The file viewer's zoom: a factor of the size the content fits at (1 = 100 %), from 25 % to 500 %. Buttons step through the
// usual levels; Ctrl (⌘ on a Mac) + wheel and a trackpad pinch change it smoothly, about 10 % for one notch of a mouse wheel.

export const ZOOM_MIN = 0.25;
export const ZOOM_MAX = 5;
/** The levels the − and + buttons go through. */
const LEVELS = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4, 5];

const clamp = (z: number) => Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, z));

/** The next level up (`dir` 1) or down (-1) from `z`, which may lie between levels after a wheel. */
export function zoomStep(z: number, dir: 1 | -1): number {
  const eps = 1e-6;
  if (dir > 0) return LEVELS.find((l) => l > z + eps) ?? ZOOM_MAX;
  return [...LEVELS].reverse().find((l) => l < z - eps) ?? ZOOM_MIN;
}

/** `z` after a wheel event's `deltaY` (in `deltaMode` units: 0 pixels, 1 lines, 2 pages). A notch of a mouse wheel (about 100
 *  pixels) is about 10 %; a pinch, many small deltas, is smooth. Near 100 % it settles on 100 %. */
export function zoomByWheel(z: number, deltaY: number, deltaMode = 0): number {
  const px = deltaMode === 1 ? deltaY * 33 : deltaMode === 2 ? deltaY * 400 : deltaY;
  const next = clamp(z * Math.exp(-px * 0.001));
  return Math.abs(next - 1) < 0.02 ? 1 : Math.round(next * 1000) / 1000;
}
