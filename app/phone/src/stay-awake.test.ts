import { describe, expect, it } from "vitest";
import { stayAwake } from "./stay-awake";

function env(request?: () => Promise<{ release(): Promise<void> }>) {
  const heard = new Set<() => void>();
  const doc = {
    visibilityState: "visible" as DocumentVisibilityState,
    addEventListener: (_: string, f: unknown) => void heard.add(f as () => void),
    removeEventListener: (_: string, f: unknown) => void heard.delete(f as () => void),
  };
  return { heard, doc, env: { nav: request ? { wakeLock: { request } } : {}, doc: doc as never } };
}
const settle = () => new Promise((r) => setTimeout(r, 0));

describe("stayAwake", () => {
  it("holds one lock, asks again when the page is back, and lets go at the end", async () => {
    let on = 0;
    let asked = 0;
    const e = env(async () => {
      asked++;
      on++;
      return { release: async () => void on-- };
    });
    const stop = stayAwake(e.env);
    await settle();
    expect([asked, on]).toEqual([1, 1]);
    e.doc.visibilityState = "hidden";
    e.heard.forEach((f) => f());
    await settle();
    expect(asked, "nothing is asked for while hidden").toBe(1);
    e.doc.visibilityState = "visible";
    e.heard.forEach((f) => f());
    await settle();
    expect([asked, on]).toEqual([2, 1]);
    stop();
    await settle();
    expect([on, e.heard.size]).toEqual([0, 0]);
  });

  it("lets go of a lock that comes after the end, and does without one", async () => {
    let on = 0;
    let give = () => {};
    const e = env(() => new Promise((r) => (give = () => { on++; r({ release: async () => void on-- }); })));
    const stop = stayAwake(e.env);
    stop();
    give();
    await settle();
    expect(on).toBe(0);
    stayAwake(env().env)();
    stayAwake(env(() => Promise.reject(new Error("low battery"))).env)();
    await settle();
  });
});
