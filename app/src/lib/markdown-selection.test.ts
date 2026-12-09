import { describe, expect, it } from "vitest";
import { markdownSelectionLines } from "./markdown-selection";

function fakeBlock(line: number, endLine: number) {
  const block: any = { dataset: { line: String(line), endLine: String(endLine) } };
  const inner: any = { closest: (sel: string) => (sel === "[data-line][data-end-line]" ? block : null) };
  const text: any = { nodeType: 3, parentElement: inner };
  return { block, text };
}

function fakeSelection(anchorNode: object, focusNode: object, collapsed = false): Selection {
  return { isCollapsed: collapsed, anchorNode, focusNode, toString: () => (collapsed ? "" : "selected") } as unknown as Selection;
}

describe("markdownSelectionLines", () => {
  const root = { contains: () => true } as unknown as ParentNode;

  it("maps anchor and focus blocks to an inclusive source range", () => {
    const a = fakeBlock(2, 4);
    const f = fakeBlock(7, 9);
    expect(markdownSelectionLines(root, fakeSelection(a.text, f.text))).toEqual({ startLine: 2, endLine: 9 });
  });

  it("normalizes a backwards selection and rejects a collapsed one", () => {
    const a = fakeBlock(2, 4);
    const f = fakeBlock(7, 9);
    expect(markdownSelectionLines(root, fakeSelection(f.text, a.text))).toEqual({ startLine: 2, endLine: 9 });
    expect(markdownSelectionLines(root, fakeSelection(a.text, a.text, true))).toBeNull();
  });
});
