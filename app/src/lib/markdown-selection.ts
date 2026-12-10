/** Maps a DOM selection inside a line-annotated rendered markdown view back to source lines. */

export interface MarkdownLineRange {
  startLine: number;
  endLine: number;
}

function blockOf(root: ParentNode, node: Node | null): HTMLElement | null {
  if (!node || !root.contains(node)) return null;
  const el = node.nodeType === 1 ? (node as Element) : node.parentElement;
  return el?.closest<HTMLElement>("[data-line][data-end-line]") ?? null;
}

/** The first and last source lines touched by `selection`, or null when it is outside `root`.
 *  Blocks carry 1-based `data-line` and inclusive `data-end-line`. */
export function markdownSelectionLines(root: ParentNode, selection: Selection | null): MarkdownLineRange | null {
  if (!selection || selection.isCollapsed || !selection.toString().trim()) return null;
  const a = blockOf(root, selection.anchorNode);
  const f = blockOf(root, selection.focusNode);
  if (!a || !f) return null;
  const first = Math.min(Number(a.dataset.line), Number(f.dataset.line));
  const last = Math.max(Number(a.dataset.endLine), Number(f.dataset.endLine));
  if (!Number.isFinite(first) || !Number.isFinite(last)) return null;
  return { startLine: first, endLine: last };
}
