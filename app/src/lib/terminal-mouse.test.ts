import { describe, expect, it } from "vitest";
import { isCtrlLeftClickReport } from "./terminal-mouse";

describe("isCtrlLeftClickReport", () => {
  it("matches a Ctrl+left press, release and drag (SGR)", () => {
    expect(isCtrlLeftClickReport("\x1b[<16;10;5M")).toBe(true);
    expect(isCtrlLeftClickReport("\x1b[<16;10;5m")).toBe(true);
    expect(isCtrlLeftClickReport("\x1b[<48;11;5M")).toBe(true);
  });

  it("matches a Ctrl+left press in the X10 encoding", () => {
    expect(isCtrlLeftClickReport("\x1b[M" + String.fromCharCode(32 + 16, 33 + 9, 33 + 4))).toBe(true);
  });

  it("leaves other clicks, the wheel and keystrokes alone", () => {
    expect(isCtrlLeftClickReport("\x1b[<0;10;5M")).toBe(false);
    expect(isCtrlLeftClickReport("\x1b[<18;10;5M")).toBe(false);
    expect(isCtrlLeftClickReport("\x1b[<80;10;5M")).toBe(false);
    expect(isCtrlLeftClickReport("\x1b[M" + String.fromCharCode(32, 42, 37))).toBe(false);
    expect(isCtrlLeftClickReport("a")).toBe(false);
    expect(isCtrlLeftClickReport("\x1b[<16;10;5Mx")).toBe(false);
  });
});
