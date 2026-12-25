import { describe, expect, it, vi } from "vitest";
import { BackStack } from "./back-stack";

/** A browser's history: `run()` lets what waits (timers, then a traversal and its `popstate`) happen. */
function browser(first: Record<string, unknown> | null = null) {
  const entries: (Record<string, unknown> | null)[] = [null, first];
  let at = 1;
  const later: (() => void)[] = [];
  const stack: BackStack = new BackStack({
    state: () => entries[at],
    push: (s) => void entries.splice(++at, entries.length, s),
    replace: (s) => void (entries[at] = s),
    back: () => void later.push(() => go(-1)),
    later: (fn) => void later.push(fn),
  });
  const go = (by: number) => {
    at += by;
    stack.popped();
  };
  const run = () => {
    while (later.length) later.shift()!();
  };
  return { stack, run, go: (by: number) => (go(by), run()), entries, at: () => at, state: () => entries[at] };
}

describe("Back over a view", () => {
  it("closes what lies over it and leaves the view where it was", () => {
    const b = browser({ s: "one" });
    let gone = () => {};
    const close = vi.fn(() => gone());
    gone = b.stack.opened(close);
    b.run();
    expect(b.state()).toEqual({ s: "one", over: true });
    b.go(-1);
    expect(close).toHaveBeenCalledTimes(1);
    expect([b.state(), b.at()]).toEqual([{ s: "one" }, 1]);
  });

  it("closes the one on top first", () => {
    const b = browser();
    const closed: string[] = [];
    b.stack.opened(() => closed.push("screen"));
    b.stack.opened(() => closed.push("sheet"));
    b.run();
    b.go(-1);
    expect(closed).toEqual(["sheet"]);
    b.go(-1);
    expect(closed).toEqual(["sheet", "screen"]);
    expect(b.at()).toBe(1);
  });

  it("takes its entry away when a button closes it, and the next Back is the view's own", () => {
    const b = browser({ s: "one" });
    const close = vi.fn();
    b.stack.opened(close)();
    b.run();
    expect(b.at()).toBe(1);
    const gone = b.stack.opened(close);
    b.run();
    gone();
    b.run();
    expect([b.at(), b.state()]).toEqual([1, { s: "one" }]);
    expect(close).not.toHaveBeenCalled();
  });

  it("a sheet that opens a session and closes, in either order, leaves one entry for the session", () => {
    for (const closesFirst of [true, false]) {
      const b = browser({ s: "one" });
      const gone = b.stack.opened(() => {});
      b.run();
      if (closesFirst) gone();
      b.stack.enter({ s: "two" });
      if (!closesFirst) gone();
      b.run();
      expect(b.entries.slice(1)).toEqual([{ s: "one" }, { s: "two" }]);
      expect(b.at()).toBe(2);
    }
  });

  it("one opened while the last one's entry is still going has its own", () => {
    const b = browser();
    const gone = b.stack.opened(() => {});
    b.run();
    gone();
    const close = vi.fn();
    b.stack.opened(close);
    b.run();
    expect(b.state()).toEqual({ over: true });
    expect(close).not.toHaveBeenCalled();
  });

  it("Forward to a closed one goes back again, and a reload forgets it", () => {
    const b = browser({ s: "one" });
    b.stack.opened(() => {});
    b.run();
    b.go(-1);
    b.go(1);
    expect([b.at(), b.state()]).toEqual([1, { s: "one" }]);
    const r = browser({ s: "one", over: true });
    r.stack.loaded();
    expect(r.state()).toEqual({ s: "one" });
  });
});
