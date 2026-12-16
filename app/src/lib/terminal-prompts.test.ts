import { describe, expect, it } from "vitest";
import { extractPromptText, railPositions } from "./terminal-prompts";

describe("extractPromptText", () => {
  it("strips agent and shell prompt prefixes and collapses whitespace", () => {
    expect(extractPromptText("› Lên mạng nghiên cứu kĩ   các video")).toBe("Lên mạng nghiên cứu kĩ các video");
    expect(extractPromptText("❯ Fix the build")).toBe("Fix the build");
    expect(extractPromptText("PS D:\\Works\\Kelpie> cargo test")).toBe("cargo test");
    expect(extractPromptText("user@host:~/app$ git status")).toBe("git status");
    expect(extractPromptText("   ›   ")).toBe("");
  });

  it("caps long prompts at 160 characters with an ellipsis", () => {
    const out = extractPromptText("a".repeat(200));
    expect(out.length).toBe(160);
    expect(out.endsWith("…")).toBe(true);
  });
});

describe("railPositions", () => {
  it("computes clamped vertical ratios and ignores alt-screen entries without line numbers", () => {
    const ticks = railPositions(
      [
        { id: 1, line: 0, text: "first", ts: 1, source: "kbd" },
        { id: 2, line: null, text: "alt-screen", ts: 2, source: "phone" },
        { id: 3, line: 50, text: "middle", ts: 3, source: "composer" },
        { id: 4, line: 120, text: "clamped", ts: 4, source: "kbd" },
      ],
      101,
    );
    expect(ticks.map((t) => [t.id, t.ratio])).toEqual([
      [1, 0],
      [3, 0.5],
      [4, 1],
    ]);
    expect(railPositions([{ id: 1, line: 0, text: "x", ts: 1, source: "kbd" }], 1)).toEqual([]);
  });
});
