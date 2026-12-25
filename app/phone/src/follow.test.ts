import { describe, expect, it } from "vitest";
import { Follower, gapBelow } from "./follow";

/** A scrolling element: its position is held to its range, as a browser does. */
function box(height: number, view = 400) {
  let top = 0;
  return {
    scrollHeight: height,
    clientHeight: view,
    get scrollTop() { return top; },
    set scrollTop(v: number) { top = Math.max(0, Math.min(v, this.scrollHeight - this.clientHeight)); },
  };
}

describe("Follower", () => {
  it("stays as soon as the reader moves up, even slowly", () => {
    const el = box(2000), f = new Follower();
    f.stick(el);
    expect(gapBelow(el)).toBe(0);
    for (let i = 0; i < 12; i++) {
      el.scrollTop -= 0.7;
      f.scrolled(el);
    }
    expect(f.scrolled(el)).toBe(false);
  });

  it("follows on when text grows or the view gets shorter without a move of the reader", () => {
    const el = box(2000), f = new Follower();
    f.stick(el);
    el.scrollHeight = 2600;
    expect(f.scrolled(el)).toBe(true);
    f.stick(el);
    el.clientHeight = 200;
    expect(f.scrolled(el)).toBe(true);
  });

  it("follows on when the text got shorter and the position with it", () => {
    const el = box(2000), f = new Follower();
    f.stick(el);
    el.scrollHeight = 900;
    el.scrollTop = el.scrollTop;
    expect(f.scrolled(el)).toBe(true);
  });

  it("follows again only when the reader goes down to the end", () => {
    const el = box(2000), f = new Follower();
    f.stick(el);
    el.scrollTop = 1000;
    expect(f.scrolled(el)).toBe(false);
    el.scrollTop = 1500;
    expect(f.scrolled(el)).toBe(false);
    el.scrollTop = 1600;
    expect(f.scrolled(el)).toBe(true);
  });

  it("keeps the place when text comes in above, at the end too, without following again", () => {
    const el = box(300, 400), f = new Follower();
    f.stick(el);
    f.leave(el);
    expect(f.keep(el, () => (el.scrollHeight += 1000))).toBe(1000);
    expect(f.scrolled(el)).toBe(false);
    el.scrollTop = 100;
    f.scrolled(el);
    f.keep(el, () => (el.scrollHeight += 500));
    expect(el.scrollTop).toBe(600);
  });
});
