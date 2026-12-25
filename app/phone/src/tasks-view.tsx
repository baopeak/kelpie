// The task board on the phone: every task across the computer's projects in a list, an approve button where an
// agent's filing waits for one, and a small form to file one. Filing from here is the person's own: the task is
// ready at once.
import { createSignal, For, onMount, Show } from "solid-js";
import { t } from "./i18n";
import { connected } from "./phone-state";
import { approveBoardTask, fileBoardTask, loadBoardTasks, type PhoneTask } from "./phone-state";
import { store } from "./storage";

/** A task half written is kept until it is filed, as a session's first prompt is (new-session.tsx). */
const DRAFT_KEY = "kelpie-draft:task";
interface Draft {
  project?: string;
  title?: string;
  spec?: string;
}

const STATUS_WORD: Record<string, string> = {
  inbox: "Inbox",
  ready: "Ready",
  dispatched: "Dispatched",
  needs_you: "Needs you",
  done: "Done",
  failed: "Failed",
  cancelled: "Cancelled",
};

export function TasksSheet(props: { onClose: () => void }) {
  const [tasks, setTasks] = createSignal<PhoneTask[] | null>(null);
  const [message, setMessage] = createSignal<string | null>(null);
  const kept = store.json<Draft>(DRAFT_KEY, {});
  const [title, setTitle] = createSignal(kept.title ?? "");
  const [spec, setSpec] = createSignal(kept.spec ?? "");
  const [adding, setAdding] = createSignal(!!(kept.title || kept.spec));
  const [project, setProject] = createSignal("");
  const [options, setOptions] = createSignal<{ id: string; name: string }[]>([]);
  const [busy, setBusy] = createSignal(false);
  const keep = () => (title() || spec() ? store.set(DRAFT_KEY, JSON.stringify({ project: project(), title: title(), spec: spec() } satisfies Draft)) : store.del(DRAFT_KEY));

  const refresh = async () => {
    const r = await loadBoardTasks();
    if (!r.ok) setMessage(r.message);
    else {
      setTasks(r.tasks);
      setMessage(null);
    }
  };

  onMount(async () => {
    await refresh();
    const { loadNewOptions } = await import("./phone-state");
    const o = await loadNewOptions();
    if (o.ok) {
      setOptions(o.options.projects);
      setProject((o.options.projects.find((p) => p.id === kept.project) ?? o.options.projects[0])?.id ?? "");
    }
  });

  const approve = async (id: string) => {
    setBusy(true);
    const r = await approveBoardTask(id);
    setBusy(false);
    if (!r.ok) setMessage(r.message ?? t("No answer from your computer. Try again."));
    await refresh();
  };

  const file = async () => {
    if (busy() || !project() || !title().trim() || !spec().trim()) return;
    setBusy(true);
    setMessage(null);
    const r = await fileBoardTask(project(), title(), spec());
    setBusy(false);
    if (!r.ok) {
      setMessage(r.message ?? t("No answer from your computer. Try again."));
      return;
    }
    setTitle("");
    setSpec("");
    keep();
    setAdding(false);
    await refresh();
  };

  return (
    <div class="sheet-back" onClick={props.onClose}>
      <div class="sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("Tasks")} data-tasks-sheet>
        <h2>{t("Tasks")}</h2>
        <Show when={message()}><p class="notice" role="status" data-tasks-error>{message()}</p></Show>
        <Show when={tasks()} fallback={<p class="muted">{t("Asking your computer for the board…")}</p>}>
          {(list) => (
            <>
              <Show when={!list().length && !adding()}><p class="muted">{t("Nothing on the board yet.")}</p></Show>
              <div class="phone-tasks">
                <For each={list()}>
                  {(tk) => (
                    <div class="phone-task" data-task={tk.id}>
                      <div class="row-static">
                        <div class="main">
                          <div class="name">{tk.title}</div>
                          <div class="sub">{[tk.project_name, t(STATUS_WORD[tk.status] ?? "Ready"), tk.note].filter(Boolean).join(" · ")}</div>
                        </div>
                        <Show when={tk.status === "inbox"}>
                          <button class="btn primary" disabled={busy() || !connected()} onClick={() => void approve(tk.id)}>{t("Approve")}</button>
                        </Show>
                      </div>
                    </div>
                  )}
                </For>
              </div>
            </>
          )}
        </Show>
        <Show when={adding()}>
          <label class="row-setting">{t("Project")}
            <select class="field" data-task-project value={project()} onChange={(e) => { setProject(e.currentTarget.value); keep(); }}>
              <For each={options()}>{(p) => <option value={p.id}>{p.name || p.id}</option>}</For>
            </select>
          </label>
          <label class="row-setting">{t("Title")}
            <input class="field" data-task-title value={title()} onInput={(e) => { setTitle(e.currentTarget.value); keep(); }} />
          </label>
          <label class="row-setting">{t("The full brief the implementing agent works from")}
            <textarea class="field" data-task-spec rows="4" value={spec()} onInput={(e) => { setSpec(e.currentTarget.value); keep(); }} />
          </label>
        </Show>
        <div class="actions">
          <Show when={!adding()}>
            <button class="btn primary" disabled={!connected()} onClick={() => setAdding(true)}>{t("Add task")}</button>
          </Show>
          <Show when={adding()}>
            <button class="btn primary" data-task-file disabled={busy() || !connected() || !project()} onClick={() => void file()}>{busy() ? t("Filing…") : t("File the task")}</button>
          </Show>
          <button class="btn" data-tasks-back onClick={() => (adding() ? setAdding(false) : props.onClose())}>{adding() ? t("Back") : t("Close")}</button>
        </div>
      </div>
    </div>
  );
}
