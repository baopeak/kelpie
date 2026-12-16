import { describe, expect, it, vi } from "vitest";
import {
  broadcastSelectionStats,
  defaultBroadcastSelection,
  eligibleBroadcastSessions,
  executeBroadcast,
} from "./broadcast";
import type { Project, SessionInfo } from "./types";

const project = (id: string, name: string, parentId?: string): Project => ({
  id,
  name,
  path: `/${name}`,
  color: "#5b9cf6",
  parentId,
});

const session = (id: string, kind: SessionInfo["kind"], project_id: string, extra: Partial<SessionInfo> = {}): SessionInfo => ({
  id,
  handle: Number(id.replace(/\D/g, "")) || 1,
  name: null,
  kind,
  cwd: `/${project_id}`,
  args: [],
  env: {},
  agent_session_id: null,
  model: null,
  created_at: 1,
  title: null,
  project_id,
  alive: true,
  unread: false,
  exit_code: null,
  pid: null,
  cols: 80,
  rows: 24,
  seq: 1,
  chat: false,
  interrupted: false,
  status: "idle",
  last_activity: 100,
  ...extra,
});

describe("broadcast", () => {
  const projects = [
    project("repo1", "kelpie"),
    project("wt1", "feat-a", "repo1"),
    project("repo2", "other"),
  ];
  const sessions = [
    session("s1", "claude", "repo1", { last_activity: 300 }),
    session("s2", "codex", "wt1", { status: "waiting", last_activity: 400 }),
    session("s3", "shell", "repo1", { last_activity: 200 }),
    session("s4", "claude", "repo2", { chat: true, status: "working", last_activity: 500 }),
    session("s5", "claude", "repo1", { alive: false }),
  ];

  it("filters by project, repo+worktrees, all projects, and session kind/idle", () => {
    const label = (s: SessionInfo) => `${s.kind}-${s.id}`;
    expect(eligibleBroadcastSessions(sessions, projects, "repo1", "project", "all", label).map((t) => t.id)).toEqual(["s1", "s3"]);
    expect(eligibleBroadcastSessions(sessions, projects, "repo1", "repo", "agents", label).map((t) => t.id)).toEqual(["s1", "s2"]);
    expect(eligibleBroadcastSessions(sessions, projects, "repo1", "all", "agents", label).map((t) => t.id)).toEqual(["s1", "s4", "s2"]);
    expect(eligibleBroadcastSessions(sessions, projects, "repo1", "all", "shells", label).map((t) => t.id)).toEqual(["s3"]);
    expect(eligibleBroadcastSessions(sessions, projects, "repo1", "all", "idle", label).map((t) => t.id)).toEqual(["s1", "s3"]);
  });

  it("excludes waiting sessions from default selection for safety", () => {
    const targets = eligibleBroadcastSessions(sessions, projects, "repo1", "repo", "all", (s) => s.id);
    expect(defaultBroadcastSelection(targets)).toEqual(["s1"]);
    const stats = broadcastSelectionStats(targets, new Set(["s1", "s2", "s3"]));
    expect(stats.total).toBe(3);
    expect(stats.waitingCount).toBe(1);
    expect(stats.shellCount).toBe(1);
  });

  it("fans out to all chosen targets, respects submitShells, and isolates per-target failures", async () => {
    const targets = eligibleBroadcastSessions(sessions, projects, "repo1", "project", "all", (s) => s.id);
    const send = vi.fn(async (target: { id: string }, _text: string, _submit: boolean) => {
      if (target.id === "s1") throw new Error("pipe closed");
    });

    const outcomes = await executeBroadcast(targets, "  run tests  ", { submitShells: false, send });
    expect(send).toHaveBeenCalledTimes(2);
    // Agent gets submit=true; shell gets submit=false when submitShells is false.
    expect(send).toHaveBeenNthCalledWith(1, targets[0], "run tests", true);
    expect(send).toHaveBeenNthCalledWith(2, targets[1], "run tests", false);
    expect(outcomes).toEqual([
      { id: "s1", label: "s1", ok: false, error: "pipe closed" },
      { id: "s3", label: "s3", ok: true },
    ]);
  });
});
