import { afterEach, describe, expect, it, vi } from "vitest";
import { basename, sleep, utf8Bytes } from "./platform";

describe("basename", () => {
  it("takes the last part of Windows and POSIX paths", () => {
    expect(basename("C:\\work\\project\\file.txt")).toBe("file.txt");
    expect(basename("/home/me/project/file.txt")).toBe("file.txt");
  });

  it("ignores a trailing slash and keeps a root as the root", () => {
    expect(basename("/home/me/project/")).toBe("project");
    expect(basename("C:\\work\\project\\\\")).toBe("project");
    expect(basename("/")).toBe("/");
    expect(basename("C:\\\\")).toBe("C:");
  });
});

describe("sleep", () => {
  afterEach(() => vi.useRealTimers());

  it("finishes after the requested time", async () => {
    vi.useFakeTimers();
    let done = false;
    const waiting = sleep(250).then(() => { done = true; });
    await vi.advanceTimersByTimeAsync(249);
    expect(done).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await waiting;
    expect(done).toBe(true);
  });
});

describe("utf8Bytes", () => {
  it("counts UTF-8 bytes, not UTF-16 units", () => {
    expect(utf8Bytes("ascii")).toBe(5);
    expect(utf8Bytes("tiếng Việt")).toBe(14);
    expect(utf8Bytes("🙂")).toBe(4);
  });
});
