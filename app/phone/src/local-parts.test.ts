import { expect, it } from "vitest";
import { localParts } from "./files";

it("reads the port and the place out of a local address", () => {
  expect(localParts("http://localhost:5173/a/b?c=1#d")).toEqual({ port: 5173, path: "/a/b?c=1#d" });
  expect(localParts("http://[::]:8000")).toEqual({ port: 8000, path: "/" });
  expect(localParts("https://127.0.0.1")).toEqual({ port: 443, path: "/" });
  expect(localParts("http://localhost:x")).toBeNull();
});
