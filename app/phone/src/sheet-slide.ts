// A sheet's grabber: a finger that starts at the top of a sheet and goes down slides it, and past a third of a hand's width lets it go, as a tap
// beside it would. Only the strip with the grabber listens, and only while the sheet is at its top, so it never takes a scroll.

const STRIP_PX = 56;
const LET_GO_PX = 90;

/** Listens on `doc` for every sheet there is. Returns what stops it. */
export function slideSheets(doc: Document): () => void {
  let at: { sheet: HTMLElement; id: number; x: number; y: number; by: number } | null = null;
  const rest = () => {
    if (at) at.sheet.style.transform = "";
    at = null;
  };
  const start = (e: TouchEvent) => {
    rest();
    const target = e.target as Element | null;
    const sheet = target?.closest?.<HTMLElement>(".sheet");
    if (!sheet || e.touches.length !== 1 || sheet.scrollTop > 0 || target!.closest("button, input, select, textarea, a")) return;
    const t = e.touches[0];
    if (t.clientY - sheet.getBoundingClientRect().top <= STRIP_PX) at = { sheet, id: t.identifier, x: t.clientX, y: t.clientY, by: 0 };
  };
  const move = (e: TouchEvent) => {
    if (!at) return;
    const t = [...e.touches].find((x) => x.identifier === at!.id);
    if (!t || e.touches.length > 1) return rest();
    const down = t.clientY - at.y;
    // Up is the sheet's own scroll, and sideways is nobody's.
    if (!at.by && (down < 0 || Math.abs(t.clientX - at.x) > Math.abs(down))) return rest();
    if (e.cancelable) e.preventDefault();
    at.by = Math.max(down, 0);
    at.sheet.style.transform = at.by ? `translateY(${at.by}px)` : "";
  };
  const end = () => {
    const was = at;
    rest();
    if (was && was.by > LET_GO_PX) was.sheet.parentElement?.click();
  };
  doc.addEventListener("touchstart", start, { passive: true });
  doc.addEventListener("touchmove", move, { passive: false });
  doc.addEventListener("touchend", end, { passive: true });
  doc.addEventListener("touchcancel", rest, { passive: true });
  return () => {
    doc.removeEventListener("touchstart", start);
    doc.removeEventListener("touchmove", move);
    doc.removeEventListener("touchend", end);
    doc.removeEventListener("touchcancel", rest);
  };
}
