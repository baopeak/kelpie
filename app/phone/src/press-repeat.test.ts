import { expect, it } from "vitest";
import { REPEAT_AFTER_MS, REPEAT_EVERY_MS, repeater } from "./press-repeat";

it("acts once at a tap, and again and again while held, but not once more at the end", () => {
  let n = 0;
  let next: { f: () => void; ms: number } | null = null;
  const r = repeater(() => void n++, { set: (f, ms) => (next = { f, ms }), clear: () => void (next = null) });
  const tick = () => { const was = next!; next = null; was.f(); return was.ms; };
  r.down();
  r.up();
  r.click();
  expect([n, next]).toEqual([1, null]);
  r.down();
  expect([tick(), tick(), tick()]).toEqual([REPEAT_AFTER_MS, REPEAT_EVERY_MS, REPEAT_EVERY_MS]);
  r.up();
  r.click();
  expect([n, next]).toEqual([4, null]);
});
