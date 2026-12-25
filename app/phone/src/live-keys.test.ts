import { describe, expect, it } from "vitest";
import { chordFor, echoOf, editOf, keyPressed, LiveField, LiveQueue, PAD, terminalKey, type LiveOp, type Pressed } from "./live-keys";
import type { Mod } from "./screen";

const text = (s: string): LiveOp => ({ t: "text", text: s });
const key = (k: string, ...mods: Mod[]): LiveOp => ({ t: "key", key: k, mods });
/** What a text field on the computer holds after `ops`. */
function typedInto(ops: LiveOp[], start = ""): string {
  let out = [...start];
  for (const op of ops) {
    if (op.t === "text") out.push(...op.text);
    else if (op.key === "Backspace") out.pop();
  }
  return out.join("");
}

describe("the live keyboard's field", () => {
  it("sends each letter as it is typed", () => {
    const f = new LiveField();
    expect(f.edit(PAD + "l")).toEqual({ ops: [text("l")], restart: false });
    expect(f.edit(PAD + "ls")).toEqual({ ops: [text("s")], restart: false });
    expect(f.edit(PAD + "ls")).toEqual({ ops: [], restart: false });
  });

  it("types Vietnamese as Telex rewrites the word", () => {
    const f = new LiveField();
    const ops = ["t", "ti", "tie", "tiê", "tiên", "tiêng", "tiếng", "tiếng ", "tiếng V", "tiếng Vi", "tiếng Vie", "tiếng Viê", "tiếng Viêt", "tiếng Việt"].flatMap((v) => f.edit(PAD + v).ops);
    expect(typedInto(ops)).toBe("tiếng Việt");
    // Only what changed goes: "tiêng" to "tiếng" is three back, not the whole word.
    expect(editOf("tiêng", "tiếng")).toEqual({ back: 3, text: "ếng" });
  });

  it("counts a letter with its accents, or an emoji, as one Backspace", () => {
    expect(editOf("e\u0302\u0301", "")).toEqual({ back: 1, text: "" });
    expect(editOf("a👨‍👩‍👧", "a")).toEqual({ back: 1, text: "" });
  });

  it("sees Backspace on an empty field, one at a time however much the phone takes", () => {
    const f = new LiveField();
    expect(f.edit(PAD.slice(1))).toEqual({ ops: [key("Backspace")], restart: true });
    f.restart();
    expect(f.edit("")).toEqual({ ops: [key("Backspace")], restart: true });
    f.restart();
    f.edit(PAD + "ab");
    expect(f.edit("").ops).toHaveLength(3);
  });

  it("takes what is typed where a tap left the caret, in the padding, for what it is", () => {
    const f = new LiveField();
    expect(f.edit("l" + PAD)).toEqual({ ops: [text("l")], restart: true });
    f.restart();
    expect(f.edit("\n\nl" + PAD.slice(2))).toEqual({ ops: [text("l")], restart: true });
    f.restart();
    expect(f.edit("c" + PAD, ["ctrl"]).ops).toEqual([key("C", "ctrl")]);
  });

  it("presses Enter for a new line, and types a pasted text whole", () => {
    const f = new LiveField();
    f.edit(PAD + "ls");
    expect(f.edit(PAD + "ls\n")).toEqual({ ops: [key("Enter")], restart: true });
    f.restart();
    expect(f.edit(PAD + "a\nb")).toEqual({ ops: [text("a\nb")], restart: true });
  });

  it("undoes the phone's typography", () => {
    const f = new LiveField();
    const ops = ["git -", "git —", "git —m", "git —m “"].flatMap((v) => f.edit(PAD + v).ops);
    expect(typedInto(ops)).toBe('git --m "');
  });

  it("makes a shortcut of the letter typed while a modifier is held", () => {
    const f = new LiveField();
    expect(f.edit(PAD + "c", ["ctrl"])).toEqual({ ops: [key("C", "ctrl")], restart: true });
    f.restart();
    expect(f.edit(PAD + "?", ["ctrl"]).ops).toEqual([key("Slash", "ctrl", "shift")]);
    f.restart();
    expect(f.edit(PAD + "é", ["ctrl"]).ops).toEqual([text("é")]);
    expect(chordFor("constructor", ["ctrl"])).toBeNull();
  });
});

describe("a key that says what it is", () => {
  const press = (k: string, code = k, more: Partial<Pressed> = {}): Pressed => ({ key: k, code, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...more });
  it("sends keys that are not text, with what is held on the keyboard and on the bar", () => {
    expect(keyPressed(press("Enter"))).toEqual(key("Enter"));
    expect(keyPressed(press("Tab", "Tab", { shiftKey: true }), ["ctrl"])).toEqual(key("Tab", "ctrl", "shift"));
    expect(keyPressed(press("c", "KeyC", { ctrlKey: true }))).toEqual(key("C", "ctrl"));
    expect(keyPressed(press("`", "Backquote", { ctrlKey: true }))).toEqual(key("Backquote", "ctrl"));
  });
  it("leaves letters, composition, the phone's paste and the layout's own characters to the field", () => {
    for (const e of [press("a", "KeyA"), press("Backspace"), press("Enter", "Enter", { isComposing: true }), press("Unidentified", "", { keyCode: 229 }), press("v", "KeyV", { metaKey: true }), press("ß", "KeyS", { altKey: true })]) expect(keyPressed(e)).toBeNull();
    expect(keyPressed(press("b", "KeyB", { altKey: true }))).toEqual(key("B", "alt"));
  });
});

it("names keys as a terminal session takes them", () => {
  const name = (k: string, ...mods: Mod[]) => terminalKey(key(k, ...mods) as Extract<LiveOp, { t: "key" }>);
  expect([name("Enter"), name("Enter", "shift"), name("Tab", "shift"), name("C", "ctrl"), name("B", "alt"), name("ArrowLeft", "ctrl"), name("F5"), name("Backspace")]).toEqual(["enter", "alt-enter", "shift-tab", "ctrl-c", "alt-b", "ctrl-left", "f5", "backspace"]);
  expect([name("Meta"), name("S", "meta"), name("Slash", "ctrl"), name("Home", "ctrl")]).toEqual([null, null, null, null]);
});

describe("the queue", () => {
  function rig(enterGap = 0) {
    const log: string[] = [];
    let now = 0;
    let fail = 0;
    let ok = true;
    const gates: (() => void)[] = [];
    const answer = () => new Promise<boolean>((done) => gates.push(() => done(ok)));
    const q = new LiveQueue({ text: (s) => (log.push(`text ${s}`), answer()), keys: (ks) => (log.push(`keys ${ks.map((k) => k.key).join(" ")}`), answer()), wait: async (ms) => { log.push(`wait ${ms}`); now += ms; }, now: () => now }, () => void fail++, enterGap);
    const step = async () => { gates.shift()?.(); for (let i = 0; i < 6; i++) await Promise.resolve(); };
    return { q, log, step, fails: () => fail, refuse: () => { ok = false; }, later: (ms: number) => { now += ms; } };
  }
  it("keeps the order, one message at a time, with letters typed meanwhile together", async () => {
    const r = rig();
    r.q.push([text("a")]);
    r.q.push([text("b")]);
    r.q.push([text("c")]);
    r.q.push([key("Backspace"), key("Enter")]);
    r.q.push([text("d")]);
    expect(r.log).toEqual(["text a"]);
    await r.step();
    await r.step();
    await r.step();
    await r.step();
    expect(r.log).toEqual(["text a", "text bc", "keys Backspace Enter", "text d"]);
  });
  it("holds an Enter back from the text before it", async () => {
    const r = rig(150);
    r.q.push([text("hi"), key("Enter")]);
    await r.step();
    expect(r.log).toEqual(["text hi", "wait 150", "keys Enter"]);
  });
  it("lets a key beside the field wait for the letters before it", async () => {
    const r = rig();
    await r.q.settled();
    r.q.push([text("ls")]);
    let gone = false;
    void r.q.settled().then(() => (gone = true));
    await Promise.resolve();
    expect(gone).toBe(false);
    await r.step();
    expect(gone).toBe(true);
  });
  it("drops what came after a failure, and says so once", async () => {
    const r = rig();
    r.q.push([text("rm"), key("Enter")]);
    r.refuse();
    await r.step();
    expect([r.log, r.fails(), r.q.waiting]).toEqual([["text rm"], 1, 0]);
    // Typed on without looking: the Enter must not go by itself. After a pause it is a new start.
    r.later(500);
    r.q.push([key("Enter")]);
    r.later(999);
    r.q.push([key("Enter")]);
    expect([r.log, r.fails()]).toEqual([["text rm"], 3]);
    r.later(1000);
    r.q.push([text("ls")]);
    expect(r.log).toEqual(["text rm", "text ls"]);
  });
});

it("shows what was typed last, a Backspace taking a letter back", () => {
  const name = (m: Mod) => m.toUpperCase();
  const a = echoOf([], [text("lsx"), key("Backspace"), key("Enter"), key("C", "ctrl")], name);
  expect(a.join("")).toBe("ls⏎CTRL+C");
  expect(echoOf(a, [key("Backspace")], name).join("")).toBe("ls⏎CTRL+C⌫");
});
