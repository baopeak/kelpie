import { describe, expect, it } from "vitest";
import { chooseSideAgent, recentOutputContext, sidePromptText } from "./side-questions-core";
import { visibleSessions } from "./session-visibility";
import type { SessionInfo } from "./types";

const session = (id: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  handle: 1, id, project_id: "p", name: null, kind: "claude", cwd: "c", args: [], env: {}, agent_session_id: null, model: null,
  created_at: 1, title: null, status: "idle", unread: false, alive: true, exit_code: null, pid: null, cols: 80, rows: 24, seq: 0,
  chat: false, last_activity: 1, interrupted: false, ...extra,
});

describe("side question agent choice", () => {
  it("uses the session's agent for same when it supports read-only", () => {
    expect(chooseSideAgent("claude", "same", ["claude", "codex"])).toBe("claude");
  });

  it("falls back to the first installed supporting agent", () => {
    expect(chooseSideAgent("omp", "same", ["claude", "codex"])).toBe("claude");
    expect(chooseSideAgent("omp", "missing", ["codex"])).toBe("codex");
  });

  it("keeps a fixed capable agent and has no answer when none is capable", () => {
    expect(chooseSideAgent("claude", "codex", ["claude", "codex"])).toBe("codex");
    expect(chooseSideAgent("claude", "codex", ["claude"])).toBe("claude");
    expect(chooseSideAgent("omp", "same", [])).toBeNull();
  });
});

describe("side question prompt", () => {
  it("states the read-only contract and appends selection and output context", () => {
    const question = "Selection from src/a.ts:\n```ts\nthrow x\n```\n\nwhy does this fail?";
    const context = recentOutputContext("first\nError x", 12);
    const prompt = sidePromptText(question, context);
    expect(prompt).toContain("read-only");
    expect(prompt).toContain("why does this fail?");
    expect(prompt).toContain("throw x");
    expect(prompt).toContain("Recent output of the main session (last 12 lines):\nfirst\nError x");
    expect(recentOutputContext("  ", 12)).toBe("");
    expect(recentOutputContext("output", 0)).toBe("");
  });
});

describe("session visibility", () => {
  it("hides side sessions and keeps ordinary ones", () => {
    const list = [session("main"), session("side", { side: true, parent: "main" }), session("child", { parent: "main" })];
    expect(visibleSessions(list).map((s) => s.id)).toEqual(["main", "child"]);
  });
});
