import { describe, expect, it, vi } from "vitest";

vi.mock("./ipc", () => ({ daemon: vi.fn() }));
vi.mock("./store", () => ({ store: { notify: vi.fn() } }));
vi.mock("./i18n", () => ({ msg: (s: string) => s }));

import { boardCounts, groupByStatus, liveDispatches, raceChoices, sortGroup, type BoardTask } from "./board";

function task(id: string, status: BoardTask["status"], priority: BoardTask["priority"] = "normal", created = 1): BoardTask {
  return {
    id, project_id: "p", project_name: "P", cwd: "/x", title: id, spec: "s", template: "plan_implement_review",
    priority, deps: [], approve: false, approved: false, created_by: "person", status,
    dispatches: [], created_at: created, updated_at: created,
  };
}

describe("groupByStatus", () => {
  it("groups in the order that matters to the person and drops empty groups", () => {
    const list = [task("a", "done"), task("b", "inbox"), task("c", "needs_you"), task("d", "ready"), task("e", "done")];
    const groups = groupByStatus(list);
    expect(groups.map(([s]) => s)).toEqual(["inbox", "needs_you", "ready", "done"]);
    expect(groups[0][1].map((t) => t.id)).toEqual(["b"]);
    expect(groups[3][1].map((t) => t.id)).toEqual(["a", "e"]);
  });
  it("is empty for an empty board", () => {
    expect(groupByStatus([])).toEqual([]);
  });
});

describe("sortGroup", () => {
  it("orders high priority first, then age", () => {
    const list = [task("old-normal", "ready", "normal", 1), task("high", "ready", "high", 5), task("new-normal", "ready", "normal", 2), task("low", "ready", "low", 0)];
    expect(sortGroup(list).map((t) => t.id)).toEqual(["high", "old-normal", "new-normal", "low"]);
  });
});

describe("raceChoices", () => {
  it("labels the race runs by the branches and agents the note names", () => {
    const t = { ...task("r", "needs_you"), run_id: "run-first", race_runs: ["run-second"], note: "pick the result: kelpie/a (claude) or kelpie/b (codex)" };
    expect(raceChoices(t)).toEqual([
      { run: "run-first", label: "kelpie/a (claude)" },
      { run: "run-second", label: "kelpie/b (codex)" },
    ]);
  });
  it("falls back to the run id when the note names nothing", () => {
    const t = { ...task("r", "needs_you"), run_id: "run-first-xyz", race_runs: [], note: "something else" };
    expect(raceChoices(t)).toEqual([{ run: "run-first-xyz", label: "run-firs" }]);
  });
});

describe("boardCounts", () => {
  it("counts per status in the board's group order", () => {
    const list = [task("a", "done"), task("b", "inbox"), task("c", "done"), task("d", "ready")];
    expect(boardCounts(list)).toEqual([["inbox", 1], ["ready", 1], ["done", 2]]);
  });
});

describe("liveDispatches", () => {
  const run = { id: "r1", tasks: [{ id: "implement", kind: "codex" as never, model: null, role: "implement", status: "running", started_at: 10, finished_at: 0 }] };
  it("follows the dispatched and waiting tasks' runs, a race's pair included", () => {
    const single = { ...task("s", "dispatched"), run_id: "r1" };
    const race = { ...task("r", "needs_you"), run_id: "r1", race: true, race_runs: ["r2"] };
    const runs = [run, { ...run, id: "r2" }];
    const out = liveDispatches([single, race, task("x", "done")], runs);
    expect(out.map((d) => [d.id, d.run_id])).toEqual([["s", "r1"], ["r", "r1"], ["r", "r2"]]);
    expect(out[0].tasks[0]).toMatchObject({ role: "implement", kind: "codex", status: "running" });
  });
  it("skips a dispatch whose run is gone", () => {
    const gone = { ...task("g", "dispatched"), run_id: "missing" };
    expect(liveDispatches([gone], [])).toEqual([]);
  });
});
