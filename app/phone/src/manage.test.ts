import { describe, expect, it } from "vitest";
import type { SessionRow } from "./link";
import { commandHits, commandsFor, manageAnswer, pageUrl, searchSessions, slashWord, tokensText, undoable } from "./manage";

const row = (id: string, more: Partial<SessionRow>): SessionRow => ({ id, name: null, kind: "claude", title: null, status: "idle", unread: false, alive: true, chat: false, project_id: null, cwd: "D:\\w", last_activity: 0, waiting_since: null, ...more });

describe("commands", () => {
  it("are offered only while the box holds nothing but the beginning of one", () => {
    expect(slashWord("/", 1)).toBe("");
    expect(slashWord("/comp", 5)).toBe("comp");
    expect(slashWord("/tmp/x", 6)).toBeNull();
    expect(slashWord("see /comp", 9)).toBeNull();
    expect(slashWord("/model opus", 11)).toBeNull();
  });
  it("come from the chat's agent, without those of its terminal, and from a list for a terminal", () => {
    expect(commandsFor("claude", [{ name: "compact" }, { name: "login", tuiOnly: true }]).map((c) => c.name)).toEqual(["compact"]);
    expect(commandsFor("claude", null).map((c) => c.name)).toContain("rewind");
    expect(commandsFor("shell", null)).toEqual([]);
  });
  it("that begin with what is typed come first", () => {
    expect(commandHits([{ name: "recompile" }, { name: "Compact" }, { name: "model" }], "comp").map((c) => c.name)).toEqual(["Compact", "recompile"]);
  });
});

describe("sessions", () => {
  const rows = [row("a", { name: "Sửa đăng nhập", project_id: "p" }), row("b", { name: "Docs", kind: "codex", alive: false })];
  it("are found by every word, without marks, by name, agent or project", () => {
    const find = (q: string) => searchSessions(rows, { p: "Kho Web" }, q).map((s) => s.id);
    expect([find("sua dang"), find("web CLAUDE"), find("codex"), find("docs web"), find(" ")]).toEqual([["a"], ["a"], ["b"], [], ["a", "b"]]);
  });
});

it("an undo takes what can be put back, and tells apart what changed since", () => {
  expect(undoable({ owner_working: false, items: [
    { path: "a", action: "restore", state: "clean" }, { path: "b", action: "delete", state: "modified" }, { path: "c", action: "skip", state: "clean" }, { path: "d", action: "restore", state: "shared" },
  ] })).toEqual({ clean: ["a"], changed: ["b", "d"] });
});

it("numbers, addresses and answers", () => {
  expect([tokensText(950), tokensText(12_300), tokensText(1_240_000), tokensText(52_000_000)]).toEqual(["950", "12K", "1.2M", "52M"]);
  expect([pageUrl({ host: "localhost", port: 5173 }), pageUrl({ host: "fe80::1", port: 80 })]).toEqual(["http://localhost:5173/", "http://[fe80::1]:80/"]);
  expect(manageAnswer({ t: "ack" })).toEqual({ ok: false, code: "error" });
  expect(manageAnswer({ t: "ack", manage: { a: 1 } })).toEqual({ ok: true, value: { a: 1 } });
  expect(manageAnswer({ t: "offline" })).toEqual({ ok: false, code: "offline" });
});
