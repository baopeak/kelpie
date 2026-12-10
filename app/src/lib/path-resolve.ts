// Resolving the paths agents mention (in a terminal line, a chat reply, the Go to File box) to
// files and folders of the project. One native call does the disk and index work; here is a short
// cache so a line hovered twice — or twenty rows of one wrapped line — costs one round trip.
import { pathResolve, type ResolvedPath } from "./ipc";
import { onEvent } from "./ipc";

const TTL = 10_000;

interface Entry { at: number; value: ResolvedPath | null }
const cache = new Map<string, Entry>();

const key = (root: string, cwd: string | undefined, candidate: string) => `${root}\0${cwd ?? ""}\0${candidate}`;

// A write in the project can bring a printed path into being: cached misses die with it.
onEvent<{ root: string }>("fs-changed", (e) => {
  for (const k of [...cache.keys()]) if (k.startsWith(e.root + "\0")) cache.delete(k);
}).catch(() => {});

/** The cached resolution of one candidate, or the miss. */
export function cachedResolution(root: string, cwd: string | undefined, candidate: string): ResolvedPath | null | undefined {
  const hit = cache.get(key(root, cwd, candidate));
  if (!hit) return undefined;
  if (Date.now() - hit.at > TTL) {
    cache.delete(key(root, cwd, candidate));
    return undefined;
  }
  return hit.value;
}

/** Resolves every candidate (the nulls too, so a missing file is not asked for on every hover) and
 *  keeps them for TTL. Answers line up with `candidates`. */
export async function resolvePaths(root: string, cwd: string | undefined, candidates: string[]): Promise<(ResolvedPath | null)[]> {
  const out: (ResolvedPath | null)[] = new Array(candidates.length).fill(null);
  const ask: string[] = [];
  const at: number[] = [];
  candidates.forEach((c, i) => {
    const hit = cachedResolution(root, cwd, c);
    if (hit === undefined) {
      ask.push(c);
      at.push(i);
    } else {
      out[i] = hit;
    }
  });
  if (!ask.length) return out;
  let found: (ResolvedPath | null)[];
  try {
    found = await pathResolve(root, cwd, ask.slice(0, 16));
  } catch {
    return out;
  }
  const now = Date.now();
  ask.slice(0, 16).forEach((c, j) => {
    cache.set(key(root, cwd, c), { at: now, value: found[j] ?? null });
  });
  at.forEach((i, j) => {
    if (j < found.length) out[i] = found[j] ?? null;
  });
  return out;
}

/** One candidate, cached. */
export async function resolvePath(root: string, cwd: string | undefined, candidate: string): Promise<ResolvedPath | null> {
  return (await resolvePaths(root, cwd, [candidate]))[0];
}

/** Test hook: forget everything. */
export function clearResolveCache() {
  cache.clear();
}
