// Where the person was, latest last: closing a tab or a pane goes back there. Kept for this window only; after a restart nothing is
// remembered and the neighbour of what was closed is taken.
const KEPT = 200;
let visits: { tab: string; pane: string }[] = [];

export function visited(tab: string, pane: string) {
  visits = visits.filter((v) => v.tab !== tab || v.pane !== pane);
  visits.push({ tab, pane });
  if (visits.length > KEPT) visits.shift();
}

/** The tab to show after the active one at `index` closed, among those `left`. */
export function tabAfterClose(left: readonly { id: string }[], index: number): string | null {
  const ids = new Set(left.map((t) => t.id));
  for (let i = visits.length - 1; i >= 0; i--) if (ids.has(visits[i].tab)) return visits[i].tab;
  return left[Math.max(0, Math.min(index - 1, left.length - 1))]?.id ?? null;
}

/** The pane of `tab` that takes the keyboard after the focused one closed, among those `left` (never empty). */
export function paneAfterClose(tab: string, left: readonly { id: string }[]): string {
  const ids = new Set(left.map((p) => p.id));
  for (let i = visits.length - 1; i >= 0; i--) if (visits[i].tab === tab && ids.has(visits[i].pane)) return visits[i].pane;
  return left[0].id;
}
