import { beforeEach, describe, expect, it } from "vitest";
import { EnterGuard } from "../../src/lib/composer-core";
import { DEFAULT_CHIPS, growCap, insertChip, isPrefixChip, KeptHistory, MAX_CHIP_CHARS, MAX_CHIPS, parseChips, readChips, readHistory, SCREEN_DRAFT_KEY, SCREEN_HISTORY_KEY, SCREEN_TEXT_OPTS_API, screenTextRequest, shouldTapSend, typingPieces } from "./compose";
import { store, wipeTypedText } from "./storage";

describe("quick chips", () => {
  it("are read from the editor one a line, trimmed, without blanks or repeats, and capped", () => {
    expect(parseChips(" continue \r\n\n/clear\ncontinue\n  @  ")).toEqual(["continue", "/clear", "@"]);
    expect(parseChips(Array.from({ length: 40 }, (_, i) => `c${i}`).join("\n"))).toHaveLength(MAX_CHIPS);
    expect(parseChips("x".repeat(500))[0]).toHaveLength(MAX_CHIP_CHARS);
  });

  it("come back as kept, an empty list included; anything else is the defaults", () => {
    expect(readChips(null)).toEqual(DEFAULT_CHIPS);
    expect(readChips(JSON.stringify(["yes", " no ", "yes"]))).toEqual(["yes", "no"]);
    expect(readChips("[]")).toEqual([]);
    expect(readChips("{not json")).toEqual(DEFAULT_CHIPS);
    expect(readChips(JSON.stringify([1, 2]))).toEqual(DEFAULT_CHIPS);
  });

  it("go in at the caret, a space before one that would stick to a word and none after", () => {
    expect(insertChip("", 0, 0, "continue")).toEqual({ value: "continue", caret: 8 });
    expect(insertChip("look at", 7, 7, "@")).toEqual({ value: "look at @", caret: 9 });
    expect(insertChip("look at ", 8, 8, "@")).toEqual({ value: "look at @", caret: 9 });
    // A selection is replaced; what follows the caret stays after it.
    expect(insertChip("say X please", 4, 5, "yes")).toEqual({ value: "say yes please", caret: 7 });
    expect(insertChip("a\n", 2, 2, "/clear")).toEqual({ value: "a\n/clear", caret: 8 });
  });

  it("distinguishes prefix chips from standalone chips that send on a single tap", () => {
    expect(isPrefixChip("@")).toBe(true);
    expect(isPrefixChip("/")).toBe(true);
    expect(isPrefixChip("/review ")).toBe(true);
    expect(isPrefixChip("yes")).toBe(false);
    expect(shouldTapSend("yes", { tapSends: true, hasOnSend: true })).toBe(true);
    expect(shouldTapSend("/compact", { tapSends: true, hasOnSend: true })).toBe(true);
    expect(shouldTapSend("@", { tapSends: true, hasOnSend: true })).toBe(false);
    expect(shouldTapSend("yes", { tapSends: false, hasOnSend: true })).toBe(false);
    expect(shouldTapSend("yes", { tapSends: true, hasOnSend: true, sendDisabled: true })).toBe(false);
  });
});

describe("the screen's text", () => {
  const shift = { newline: "shift_enter" as const, submit: false };
  it("asks a computer at API 62 to type new lines as Shift+Enter, and Enter after it when wanted", () => {
    expect(screenTextRequest("a\r\nb\rc", shift, SCREEN_TEXT_OPTS_API)).toEqual({ text: "a\nb\nc", nl: "shift_enter", enterAfter: false });
    expect(screenTextRequest("go", { newline: "enter", submit: true }, 70)).toEqual({ text: "go", enter: true, enterAfter: false });
    expect(screenTextRequest("go", { newline: "enter", submit: false }, 70)).toEqual({ text: "go", enterAfter: false });
  });

  it("asks an older computer for nothing new, and presses Enter itself after the text", () => {
    expect(screenTextRequest("a\nb", { newline: "shift_enter", submit: true }, SCREEN_TEXT_OPTS_API - 1)).toEqual({ text: "a\nb", enterAfter: true });
    expect(screenTextRequest("a", shift, 0)).toEqual({ text: "a", enterAfter: false });
  });

  it("splits a long text into pieces the computer takes, at a new line near the end, never inside a surrogate pair", () => {
    expect(typingPieces("short")).toEqual(["short"]);
    expect(typingPieces("")).toEqual([]);
    const lines = `${"a".repeat(7)}\n${"b".repeat(5)}`;
    expect(typingPieces(lines, 10)).toEqual(["aaaaaaa\n", "bbbbb"]);
    expect(typingPieces("x".repeat(25), 10)).toEqual(["x".repeat(10), "x".repeat(10), "x".repeat(5)]);
    const emoji = `${"x".repeat(9)}😀y`;
    const pieces = typingPieces(emoji, 10);
    expect(pieces.join("")).toBe(emoji);
    expect(pieces[0]).toBe("x".repeat(9));
    for (const p of typingPieces("ab\n".repeat(5000))) expect(p.length).toBeLessThanOrEqual(4000);
  });
});

describe("the screen's history and draft", () => {
  beforeEach(() => store.del(SCREEN_HISTORY_KEY));

  it("are kept in this browser, newest first and capped, and wiped with the rest of what was typed", () => {
    const h = new KeptHistory(SCREEN_HISTORY_KEY, 3);
    for (const x of ["one", "two", "three", "four", "two"]) h.sent(x);
    expect(h.history).toEqual(["two", "four", "three"]);
    expect(new KeptHistory(SCREEN_HISTORY_KEY, 3).history).toEqual(["two", "four", "three"]);
    // ↑ walks back from the draft, ↓ comes back to it.
    expect(h.step(1, "draft")).toBe("two");
    expect(h.step(1, "two")).toBe("four");
    expect(h.step(-1, "four")).toBe("two");
    expect(h.step(-1, "two")).toBe("draft");
    store.set(SCREEN_DRAFT_KEY, "a long prompt");
    store.set("kelpie-chips", "[]");
    wipeTypedText();
    expect(store.get(SCREEN_HISTORY_KEY)).toBeNull();
    expect(store.get(SCREEN_DRAFT_KEY)).toBeNull();
    expect(store.get("kelpie-chips"), "the chips are settings, not typed text").toBe("[]");
  });

  it("reads only a list of text", () => {
    expect(readHistory("nope", 5)).toEqual([]);
    expect(readHistory(JSON.stringify(["a", 3, " ", "b"]), 5)).toEqual(["a", "b"]);
    expect(readHistory(null, 5)).toEqual([]);
  });
});

describe("Enter in the screen's box", () => {
  it("types the text, but not while an input method confirms a word (Safari ends the composition before the keydown)", () => {
    let now = 1000;
    const g = new EnterGuard(() => now);
    expect(g.sends({ key: "Enter" })).toBe(true);
    expect(g.sends({ key: "Enter", shiftKey: true }), "Shift+Enter is a new line").toBe(false);
    g.compositionStart();
    expect(g.sends({ key: "Enter", isComposing: true })).toBe(false);
    g.compositionEnd();
    expect(g.sends({ key: "Enter" }), "Safari: Enter right after compositionend").toBe(false);
    now += 100;
    expect(g.sends({ key: "Enter" })).toBe(true);
    expect(g.sends({ key: "Enter", keyCode: 229 })).toBe(false);
  });

  it("grows the box to 40% of what shows, at least three lines", () => {
    expect(growCap(800)).toBe(320);
    expect(growCap(100)).toBe(72);
    expect(growCap(800, true)).toBe(112);
    expect(growCap(100, true)).toBe(72);
  });
});
