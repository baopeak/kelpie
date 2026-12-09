// The cache over the native resolver: one round trip for repeated hovers, misses cached too, and
// everything forgotten when the project writes.
import { beforeEach, describe, expect, it, vi } from "vitest";

const { pathResolve, listeners } = vi.hoisted(() => ({ pathResolve: vi.fn(), listeners: [] as ((e: { root: string }) => void)[] }));
vi.mock("./ipc", () => ({
  pathResolve,
  onEvent: vi.fn(async (_name: string, cb: (e: { root: string }) => void) => {
    listeners.push(cb);
    return () => {};
  }),
}));

import { clearResolveCache, resolvePath, resolvePaths } from "./path-resolve";

const hit = (rel: string, is_dir = false) => ({ rel, is_dir });

beforeEach(() => {
  vi.clearAllMocks();
  clearResolveCache();
});

describe("resolvePaths", () => {
  it("answers in the order of the candidates, nulls included", async () => {
    pathResolve.mockResolvedValue([hit("src/a.ts"), null]);
    const out = await resolvePaths("root", undefined, ["src/a.ts", "gone"]);
    expect(out).toEqual([hit("src/a.ts"), null]);
    expect(pathResolve).toHaveBeenCalledWith("root", undefined, ["src/a.ts", "gone"]);
  });

  it("asks once for a candidate asked twice, and caches the miss too", async () => {
    pathResolve.mockResolvedValue([hit("out", true)]);
    await resolvePath("root", "sub", "out/");
    await resolvePath("root", "sub", "out/");
    expect(pathResolve).toHaveBeenCalledTimes(1);
    pathResolve.mockResolvedValue([null]);
    expect(await resolvePath("root", undefined, "nope")).toBeNull();
    expect(await resolvePath("root", undefined, "nope")).toBeNull();
    expect(pathResolve).toHaveBeenCalledTimes(2);
  });

  it("forgets a project's entries when its files change", async () => {
    pathResolve.mockResolvedValue([hit("a.ts")]);
    await resolvePath("root", undefined, "a.ts");
    expect(pathResolve).toHaveBeenCalledTimes(1);
    for (const cb of listeners) cb({ root: "root" });
    await resolvePath("root", undefined, "a.ts");
    expect(pathResolve).toHaveBeenCalledTimes(2);
  });

  it("passes the session's folder through for the resolver's cwd step", async () => {
    pathResolve.mockResolvedValue([null]);
    await resolvePath("root", "output/x", "listen/");
    expect(pathResolve).toHaveBeenCalledWith("root", "output/x", ["listen/"]);
  });

  it("answers the misses when the native call fails rather than caching them", async () => {
    pathResolve.mockRejectedValue(new Error("no host"));
    expect(await resolvePath("root", undefined, "a.ts")).toBeNull();
    await resolvePath("root", undefined, "a.ts");
    expect(pathResolve).toHaveBeenCalledTimes(2);
  });
});
