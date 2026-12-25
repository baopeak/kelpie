import { describe, expect, it } from "vitest";
import { dropShown, nextRequest, readPage, type Said } from "./older";

const user = (text: string): Said => ({ kind: "user", text });
const agent = (text: string): Said => ({ kind: "assistant", text });

describe("older text", () => {
  it("asks above the screen, then above what came, and stops at the beginning", () => {
    const rows = Array.from({ length: 20 }, (_, i) => `row ${i}`);
    expect(nextRequest(rows, [])).toEqual({ above: rows.slice(0, 8), skip: 20 });
    const page = readPage({ source: "rows", rows: [["a"], ["b", [[1, 2, -1, 0]]]], more: true })!;
    expect(page).toMatchObject({ rows: ["a", "b"], styles: [null, [[1, 2, -1, 0]]] });
    expect(nextRequest(rows, [page])).toEqual({ above: ["a", "b", ...rows.slice(0, 6)], skip: 22 });
    expect(nextRequest(rows, [readPage({ source: "rows", rows: [["a"]], more: false })!])).toBeNull();
    expect(nextRequest(rows, [readPage({ source: "conversation", entries: [], before: 77 })!])).toEqual({ before: 77 });
    expect(nextRequest(rows, [readPage({ source: "conversation", entries: [], before: null })!])).toBeNull();
    expect(readPage({ source: "none" })).toBeNull();
    expect(readPage(undefined)).toBeNull();
  });

  it("leaves out the last messages the screen already shows, wrapped and without their Markdown", () => {
    const entries = [user("first question here"), agent("An older answer, long gone."), user("fix the login page"), { kind: "tool", text: "Read src/a.ts" } as Said, agent("The **login** page is `fixed` now, see the diff.")];
    const screen = ["❯ fix the login page", "", "● Read 1 file", "● The login page is", "  fixed now, see the diff."];
    expect(dropShown(entries, screen)).toEqual(entries.slice(0, 2));
  });

  it("keeps a message whose beginning is off the screen, and all before it", () => {
    const entries = [user("fix the login page"), agent("Beginning that scrolled away. The end is on the screen.")];
    expect(dropShown(entries, ["The end is on the screen."])).toEqual(entries);
  });

  it("does not take a short text for one on the screen, nor the same text said twice", () => {
    expect(dropShown([user("ok")], ["looks ok to me"])).toEqual([user("ok")]);
    const twice = [user("run the tests again"), agent("All of them passed this time."), user("run the tests again")];
    expect(dropShown(twice, ["❯ run the tests again"])).toEqual(twice.slice(0, 2));
  });
});
