import { describe, expect, it } from "vitest";
import { colorCss, runCss } from "./term-style";

describe("terminal run styles", () => {
  it("maps palette, xterm cube, greyscale and truecolour colours", () => {
    expect(colorCss(-1)).toBeNull();
    expect(colorCss(1)).toBe("var(--ansi-1)");
    expect(colorCss(15)).toBe("var(--ansi-15)");
    expect(colorCss(16)).toBe("#000000");
    expect(colorCss(21)).toBe("#0000ff");
    expect(colorCss(231)).toBe("#ffffff");
    expect(colorCss(232)).toBe("#080808");
    expect(colorCss(255)).toBe("#eeeeee");
    expect(colorCss(0x1000000 | 0x123abc)).toBe("#123abc");
    expect(colorCss(999)).toBeNull();
  });

  it("maps attributes, composing underline and strikeout", () => {
    expect(runCss(2, -1, 1)).toMatchObject({ color: "var(--ansi-2)", fontWeight: "700" });
    expect(runCss(-1, -1, 2)).toMatchObject({ opacity: ".6" });
    expect(runCss(-1, -1, 4)).toMatchObject({ fontStyle: "italic" });
    expect(runCss(-1, -1, 8 | 32).textDecoration).toBe("underline line-through");
  });

  it("inverse swaps colours and resolves positional defaults", () => {
    expect(runCss(1, 4, 16)).toMatchObject({ color: "var(--ansi-4)", backgroundColor: "var(--ansi-1)" });
    expect(runCss(-1, -1, 16)).toEqual({ color: "var(--term-bg)", backgroundColor: "var(--term-fg)" });
    expect(runCss(1, -1, 16)).toEqual({ color: "var(--term-bg)", backgroundColor: "var(--ansi-1)" });
    expect(runCss(-1, 4, 16)).toEqual({ color: "var(--ansi-4)", backgroundColor: "var(--term-fg)" });
  });
});
