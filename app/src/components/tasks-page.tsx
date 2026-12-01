// The cross-project task board: everything filed for any project, grouped by status. The person's actions are
// approve (an agent's filing), retry, cancel and edit while it is still in the inbox or ready; dispatching is the
// daemon's. A dispatched row opens its run on the Runs page.
import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { store } from "../lib/store";
import { t } from "../lib/i18n";
import { onEvent } from "../lib/ipc";
import { addTask, boardLoadError, boardTasks, BOARD_STATUS_LABEL, groupByStatus, loadTasks, raceChoices, sortGroup, taskApprove, taskCancel, taskPick, taskRetry, taskUpdate, type BoardTask } from "../lib/board";
import { openRuns } from "./runs-page";
import { Icon } from "./icons";
import { confirmDialog } from "../lib/confirm-dialog";

export function openTasks() {
  store.setOverlay("tasks");
}

function Row(props: { task: BoardTask }) {
  const tk = () => props.task;
  const [editing, setEditing] = createSignal(false);
  const [title, setTitle] = createSignal(tk().title);
  const [spec, setSpec] = createSignal(tk().spec);
  const editable = () => tk().status === "inbox" || tk().status === "ready";
  const save = async () => {
    await taskUpdate(tk().id, { title: title(), spec: spec() });
    setEditing(false);
    void loadTasks();
  };
  return (
    <div class={`run-task board-task st-${tk().status}`} data-task={tk().id}>
      <div class="run-task-head">
        <span class="run-task-title">{tk().title}</span>
        <span class={`run-status st-${tk().status}`}>{t(BOARD_STATUS_LABEL[tk().status])}</span>
      </div>
      <div class="run-task-meta">
        <span class="mono">{tk().id}</span>
        <span>{tk().project_name}</span>
        <Show when={tk().priority !== "normal"}><span>{tk().priority === "high" ? t("high priority") : t("low priority")}</span></Show>
        <Show when={tk().created_by.startsWith("session:")}><span title={tk().created_by}>{t("filed by an agent")}</span></Show>
        <Show when={tk().dispatches.length}><span>{t("{n} dispatches", { n: String(tk().dispatches.length) })}</span></Show>
        <Show when={tk().template === "single"}><span>{t("single")}</span></Show>
      </div>
      <Show when={tk().note}><div class="run-task-summary queued">{tk().note}</div></Show>
      <Show when={tk().result?.summary}>
        <div class="run-task-summary">
          {tk().result!.summary.split("\n")[0]}
          <Show when={tk().result?.branch}><span class="mono"> <Icon name="branch" size={11} /> {tk().result!.branch}</span></Show>
        </div>
      </Show>
      <Show when={!editing()}>
        <div class="run-task-actions">
          <Show when={tk().status === "inbox"}>
            <button class="btn primary" onClick={() => void taskApprove(tk().id).then(() => loadTasks())}>{t("Approve")}</button>
          </Show>
          <Show when={tk().status === "failed" || tk().status === "needs_you"}>
            <button class="btn" onClick={() => void taskRetry(tk().id).then(() => loadTasks())}><Icon name="restart" size={12} /> {t("Retry")}</button>
          </Show>
          <Show when={tk().run_id}>
            <button class="btn" onClick={() => openRuns(false, tk().run_id!)}>{t("Open run")}</button>
          </Show>
          <Show when={tk().race && tk().status === "needs_you" && tk().note?.startsWith("pick the result")}>
            <For each={raceChoices(tk())}>
              {(c) => (
                <button class="btn primary" title={c.run} onClick={() => void taskPick(tk().id, c.run).then(() => loadTasks())}>
                  {t("Use {branch}", { branch: c.label })}
                </button>
              )}
            </For>
          </Show>
          <Show when={editable()}>
            <button class="btn" onClick={() => { setTitle(tk().title); setSpec(tk().spec); setEditing(true); }}>{t("Edit")}</button>
          </Show>
          <Show when={tk().status !== "done" && tk().status !== "failed" && tk().status !== "cancelled"}>
            <button class="btn" onClick={async () => { if (await confirmDialog(t("Cancel this task? Its run, if one is going, is cancelled too."))) void taskCancel(tk().id).then(() => loadTasks()); }}>{t("Cancel")}</button>
          </Show>
        </div>
      </Show>
      <Show when={editing()}>
        <div class="board-edit">
          <input class="text-input" value={title()} onInput={(e) => setTitle(e.currentTarget.value)} />
          <textarea class="text-input" rows={4} value={spec()} onInput={(e) => setSpec(e.currentTarget.value)} />
          <div class="run-task-actions">
            <button class="btn primary" onClick={() => void save()}>{t("Save")}</button>
            <button class="btn" onClick={() => setEditing(false)}>{t("Back")}</button>
          </div>
        </div>
      </Show>
    </div>
  );
}

function AddForm() {
  const [project, setProject] = createSignal("");
  const [title, setTitle] = createSignal("");
  const [spec, setSpec] = createSignal("");
  const [template, setTemplate] = createSignal("plan_implement_review");
  const [priority, setPriority] = createSignal("normal");
  const [hold, setHold] = createSignal(false);
  const [race, setRace] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const submit = async () => {
    if (busy()) return;
    setBusy(true);
    try {
      await addTask({ project: project(), title: title(), spec: spec(), template: template(), priority: priority(), approve: hold(), race: race() && template() === "single" });
      setTitle("");
      setSpec("");
      void loadTasks();
    } catch {
      // the notice is already shown
    } finally {
      setBusy(false);
    }
  };
  return (
    <div class="board-add">
      <div class="inline-fields">
        <select class="text-input" value={project()} onChange={(e) => setProject(e.currentTarget.value)}>
          <option value="" disabled>{t("Project")}</option>
          <For each={store.state.projects}>{(p) => <option value={p.id}>{p.name}</option>}</For>
        </select>
        <select class="text-input" value={template()} onChange={(e) => setTemplate(e.currentTarget.value)}>
          <option value="plan_implement_review">{t("Plan, implement, review")}</option>
          <option value="single">{t("Single implementer")}</option>
        </select>
        <select class="text-input" value={priority()} onChange={(e) => setPriority(e.currentTarget.value)}>
          <option value="normal">{t("normal priority")}</option>
          <option value="high">{t("high priority")}</option>
          <option value="low">{t("low priority")}</option>
        </select>
        <label class="muted-inline"><input type="checkbox" checked={hold()} onChange={(e) => setHold(e.currentTarget.checked)} /> {t("wait for my approval")}</label>
        <Show when={template() === "single"}>
          <label class="muted-inline" title={t("Two implement agents work the same spec, each in its own worktree; you pick the better result")}><input type="checkbox" checked={race()} onChange={(e) => setRace(e.currentTarget.checked)} /> {t("race two agents")}</label>
        </Show>
      </div>
      <input class="text-input" placeholder={t("Title")} value={title()} onInput={(e) => setTitle(e.currentTarget.value)} />
      <textarea class="text-input" rows={5} placeholder={t("The full brief the implementing agent works from")} value={spec()} onInput={(e) => setSpec(e.currentTarget.value)} />
      <div class="run-task-actions">
        <button class="btn primary" disabled={!project() || !title().trim() || !spec().trim() || busy()} onClick={() => void submit()}>{t("File the task")}</button>
      </div>
    </div>
  );
}

export function TasksPage() {
  let el!: HTMLDivElement;
  const [adding, setAdding] = createSignal(false);
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented && document.activeElement?.closest(".tasks-page")) {
      store.setOverlay(null);
    }
  };
  let un: (() => void) | undefined;
  onMount(() => {
    window.addEventListener("keydown", onKey);
    el.focus();
    void loadTasks();
    void onEvent<{ event: string }>("daemon-event", (msg) => { if (msg.event === "task.changed") void loadTasks(); }).then((u) => (un = u));
  });
  onCleanup(() => {
    window.removeEventListener("keydown", onKey);
    un?.();
  });
  const groups = () => groupByStatus(Object.values(boardTasks));
  return (
    <div class="runs-page tasks-page" ref={el} tabIndex={-1}>
      <div class="board-head">
        <button class="settings-back" onClick={() => store.setOverlay(null)} title={t("Back (Esc)")}><Icon name="back" size={14} /></button>
        <h2>{t("Tasks")}</h2>
        <span class="muted-inline">{t("Work filed for any project; what an agent files waits for your approval before it is dispatched as a run.")}</span>
        <span style={{ flex: 1 }} />
        <button class="btn primary" onClick={() => setAdding(!adding())}><Icon name="plus" size={13} /> {t("Add task")}</button>
      </div>
      <div class="tasks-body">
        <Show when={boardLoadError()}>
          {(err) => <div class="board-error">{t("The task board could not be read: {error}", { error: err() })}</div>}
        </Show>
                <Show when={adding()}><AddForm /></Show>
        <Show when={!groups().length && !adding()}>
          <p class="muted">{t("Nothing on the board yet.")}</p>
        </Show>
        <For each={groups()}>
          {([status, list]) => (
            <section class="board-group">
              <h3>{t(BOARD_STATUS_LABEL[status])} ({list.length})</h3>
              <For each={sortGroup(list)}>{(tk) => <Row task={tk} />}</For>
            </section>
          )}
        </For>
      </div>
    </div>
  );
}
