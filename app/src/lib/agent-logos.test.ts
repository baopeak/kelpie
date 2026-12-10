import { describe, expect, it } from "vitest";
import { AGENT_LOGOS } from "./agent-logos";

describe("agent logos", () => {
  it("draws Gemini as a white mark on black in the status bar only", () => {
    expect(AGENT_LOGOS.gemini.chip).toEqual({ bg: "#000", fg: "#fff" });
    expect(AGENT_LOGOS.gemini.gemini).toBe(true);
  });

  it("has a mark for Devin and the other agents with a published one", () => {
    for (const kind of ["devin", "agy", "grok", "qwen", "goose", "cline", "codebuddy", "amp", "kimi", "kiro", "vibe"]) {
      expect(AGENT_LOGOS[kind]?.path, kind).toMatch(/^M/);
    }
  });

  it("joins a multi-colour mark's parts into its single-colour path", () => {
    for (const [kind, logo] of Object.entries(AGENT_LOGOS)) {
      if (logo.parts) expect(logo.parts.map((p) => p.d).join(""), kind).toBe(logo.path);
    }
  });
});
