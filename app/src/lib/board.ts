// The cross-project task board (crates/kelpied/src/board.rs): work the person, a phone, the CLI or an agent files
// for any project, dispatched as a run when its turn comes. Kept in sync through `task.changed`.
import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { daemon } from "./ipc";
import { store } from "./store";
import { msg } from "./i18n";

export type BoardStatus = "inbox" | "ready" | "dispatched" | "needs_you" | "done" | "failed" | "cancelled";

export interface BoardDispatch {
  run_id: string;
  at: number;
  status: string;
}

export interface BoardTask {
  id: string;
  project_id: string;
  project_name: string;
  cwd: string;
  title: string;
  spec: string;
  template: "single" | "plan_implement_review";
  priority: "low" | "normal" | "high";
  deps: string[];
  approve: boolean;
  approved: boolean;
  created_by: string;
  status: BoardStatus;
  race?: boolean;
  run_id?: string | null;
  race_runs?: string[];
  dispatches: BoardDispatch[];
  result?: { summary: string; branch?: string | null; owed: string[] } | null;
  created_at: number;
  updated_at: number;
  note?: string | null;
}

export const STATUS_ORDER: BoardStatus[] = ["inbox", "needs_you", "ready", "dispatched", "failed", "done", "cancelled"];

export const BOARD_STATUS_LABEL: Record<BoardStatus, string> = {
  inbox: msg("Inbox"),
  ready: msg("Ready"),
  dispatched: msg("Dispatched"),
  needs_you: msg("Needs you"),
  done: msg("Done"),
  failed: msg("Failed"),
  cancelled: msg("Cancelled"),
};

const [tasks, setTasks] = createStore<Record<string, BoardTask>>({});
export const boardTasks = tasks;

export const taskList = () => Object.values(tasks).sort((a, b) => a.created_at - b.created_at);

/** The board grouped by status for the page's sections, in the order they matter to the person (what waits for a
 *  click or an answer first, finished last). */
export function groupByStatus(list: BoardTask[]): [BoardStatus, BoardTask[]][] {
  const out: [BoardStatus, BoardTask[]][] = [];
  for (const status of STATUS_ORDER) {
    const group = list.filter((t) => t.status === status);
    if (group.length) out.push([status, group]);
  }
  return out;
}

/** The rows of one status group: high priority first, then the older ones (they were filed first). */
export function sortGroup(list: BoardTask[]): BoardTask[] {
  const prio = (p: string) => (p === "high" ? 0 : p === "normal" ? 1 : 2);
  return [...list].sort((a, b) => prio(a.priority) - prio(b.priority) || a.created_at - b.created_at);
}

const [loadError, setLoadError] = createSignal<string | null>(null);
export const boardLoadError = loadError;

export async function loadTasks() {
  // A failure must surface: a silent empty board looks like there is no work while there is.
  const list = await daemon<BoardTask[]>("task.list").catch((e) => {
    setLoadError(String(e));
    return null;
  });
  if (!list) return;
  setLoadError(null);
  const map: Record<string, BoardTask> = {};
  for (const t of list) map[t.id] = { ...t, dispatches: t.dispatches ?? [] };
  setTasks(reconcile(map));
}

export const addTask = (spec: { project: string; title: string; spec: string; template?: string; priority?: string; approve?: boolean; race?: boolean }) =>
  daemon<BoardTask>("task.add", spec).catch((e) => {
    store.notify(String(e));
    throw e;
  });

export const taskApprove = (id: string) => daemon("task.approve", { id }).catch((e) => store.notify(String(e)));
export const taskPick = (id: string, run_id: string) => daemon("task.pick", { id, run_id }).catch((e) => store.notify(String(e)));
export const taskRetry = (id: string) => daemon("task.retry", { id }).catch((e) => store.notify(String(e)));
export const taskCancel = (id: string) => daemon("task.cancel", { id }).catch((e) => store.notify(String(e)));
export const taskUpdate = (id: string, edit: { title?: string; spec?: string; priority?: string; deps?: string[] }) =>
  daemon("task.update", { id, ...edit }).catch((e) => store.notify(String(e)));

/** The runs of a race waiting for its pick, labelled by branch and agent as the note names them. */
export function raceChoices(task: BoardTask): { run: string; label: string }[] {
  const runs = [task.run_id, ...(task.race_runs ?? [])].filter((r): r is string => !!r);
  const branches = [...(task.note ?? "").matchAll(/([^:,()]+) \(([^()]+)\)/g)].map((m) => `${m[1].trim().replace(/^or /, "")} (${m[2]})`);
  return runs.map((run, i) => ({ run, label: branches[i] ?? run.slice(0, 8) }));
}

/** Counts per status, in the order the board groups them. */
export function boardCounts(tasks: BoardTask[]): [BoardStatus, number][] {
  const grouped = groupByStatus(tasks);
  return grouped.map(([status, list]) => [status, list.length]);
}

/** A dispatched task's live row for the orchestrator view: its run, and each run task with role, agent and status. */
export interface LiveDispatch {
  id: string;
  title: string;
  project: string;
  run_id: string;
  race: boolean;
  tasks: { role: string; kind: string; model?: string | null; status: string; started_at?: number; finished_at?: number }[];
}

export function liveDispatches(tasks: BoardTask[], runs: { id: string; tasks: { id: string; kind: string; model?: string | null; role?: string | null; status: string; started_at?: number; finished_at?: number }[] }[]): LiveDispatch[] {
  const out: LiveDispatch[] = [];
  for (const task of tasks) {
    if (task.status !== "dispatched" && task.status !== "needs_you") continue;
    const ids = [task.run_id, ...(task.race_runs ?? [])].filter((r): r is string => !!r);
    for (const run_id of ids) {
      const run = runs.find((r) => r.id === run_id);
      if (!run) continue;
      out.push({
        id: task.id,
        title: task.title,
        project: task.project_name,
        run_id,
        race: !!task.race,
        tasks: run.tasks.map((tk) => ({ role: tk.role ?? tk.id, kind: tk.kind, model: tk.model, status: tk.status, started_at: tk.started_at, finished_at: tk.finished_at })),
      });
    }
  }
  return out;
}
