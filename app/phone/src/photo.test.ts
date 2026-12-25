import { expect, it } from "vitest";
import type { Outcome } from "./link";
import { fitSide, pathInText, sendPhoto } from "./photo";

it("scales a large picture down and leaves a small one", () => {
  expect(fitSide(4032, 3024)).toEqual({ w: 2000, h: 1500 });
  expect(fitSide(390, 844)).toEqual({ w: 390, h: 844 });
});

it("quotes a path with a space", () => {
  expect([pathInText("C:\\a\\b.jpg"), pathInText("C:\\Users\\An Binh\\b.jpg")]).toEqual(["C:\\a\\b.jpg", '"C:\\Users\\An Binh\\b.jpg"']);
});

it("sends pieces one after the other and gives the path, or why there is none", async () => {
  const log: [number, string, boolean][] = [];
  const port = (answer: (last: boolean) => Outcome) => ({ chunk: async (_p: string, seq: number, data: string, last: boolean) => (log.push([seq, atob(data), last]), answer(last)) });
  const bytes = new TextEncoder().encode("abcde");
  expect(await sendPhoto(port((last) => ({ t: "ack", ...(last ? { text: "/x.jpg" } : {}) })), "p", bytes, 2)).toEqual({ ok: true, path: "/x.jpg" });
  expect(log).toEqual([[0, "ab", false], [1, "cd", false], [2, "e", true]]);
  expect(await sendPhoto(port(() => ({ t: "error", code: "remote", message: "no" })), "p", bytes, 2)).toEqual({ ok: false, code: "remote", message: "no" });
  expect(await sendPhoto(port(() => ({ t: "offline" })), "p", bytes)).toEqual({ ok: false, code: "offline" });
});
