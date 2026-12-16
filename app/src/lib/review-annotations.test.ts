import { describe, expect, it } from "vitest";
import {
  canSaveAnnotation,
  encodeAnnotation,
  formatAnnotationLine,
  formatReviewAnnotationsPrompt,
  parseAnnotation,
} from "./review-annotations";
import type { ReviewNote } from "./types";

const mkNote = (overrides: Partial<ReviewNote>): ReviewNote => ({
  id: "n1",
  path: "plans/demo/plan.md",
  line: 10,
  side: "new",
  text: "Add caching layer",
  note: "Keep it simple",
  at: 1,
  ...overrides,
});

describe("review-annotations", () => {
  it("round-trips comment, replace and remove annotations cleanly", () => {
    expect(encodeAnnotation("comment", "  Check edge cases  ")).toBe("Check edge cases");
    expect(parseAnnotation("Check edge cases")).toEqual({ kind: "comment", body: "Check edge cases" });

    const rep = encodeAnnotation("replace", "Use Map instead of plain object");
    expect(rep).toBe("[suggest] Use Map instead of plain object");
    expect(parseAnnotation(rep)).toEqual({ kind: "replace", body: "Use Map instead of plain object" });

    const cut = encodeAnnotation("remove", "Out of scope for v1");
    expect(cut).toBe("[cut] Out of scope for v1");
    expect(parseAnnotation(cut)).toEqual({ kind: "remove", body: "Out of scope for v1" });

    const emptyCut = encodeAnnotation("remove", "   ");
    expect(parseAnnotation(emptyCut)).toEqual({ kind: "remove", body: "Remove this section / cut from scope" });
  });

  it("allows saving remove annotations without extra text, while requiring text for comment and replace", () => {
    expect(canSaveAnnotation("comment", "")).toBe(false);
    expect(canSaveAnnotation("replace", "  ")).toBe(false);
    expect(canSaveAnnotation("remove", "")).toBe(true);
    expect(canSaveAnnotation("replace", "new code")).toBe(true);
  });

  it("keeps plain comment prompts compatible and adds typed guidance when suggest/cut notes exist", () => {
    const plainPrompt = formatReviewAnnotationsPrompt([
      mkNote({ path: "src/a.ts", line: 12, text: "foo()", note: "rename to bar" }),
    ]);
    expect(plainPrompt).toContain("Please address these review notes on the current changes.");
    expect(plainPrompt).toContain("src/a.ts\n- line 12 (`foo()`): rename to bar");

    const typedPrompt = formatReviewAnnotationsPrompt([
      mkNote({ id: "1", path: "plans/demo/plan.md", line: 30, text: "## Telemetry", note: encodeAnnotation("remove", "Not needed") }),
      mkNote({ id: "2", path: "plans/demo/plan.md", line: 8, text: "Use polling", note: encodeAnnotation("replace", "Use WebSocket push") }),
    ]);
    expect(typedPrompt).toContain("[Cut / remove]");
    expect(typedPrompt).toContain("[Suggested replacement]");
    // Sorted by line number within a file.
    const idx8 = typedPrompt.indexOf("line 8");
    const idx30 = typedPrompt.indexOf("line 30");
    expect(idx8).toBeGreaterThan(-1);
    expect(idx30).toBeGreaterThan(idx8);
  });

  it("formats removed-side diff lines clearly", () => {
    const line = formatAnnotationLine(
      mkNote({ path: "src/x.ts", line: 4, side: "old", text: "", note: encodeAnnotation("comment", "why deleted?") }),
      true,
    );
    expect(line).toBe("- src/x.ts:4 (removed line): why deleted?");
  });
});
