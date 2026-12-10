// The orchestrator's live parts of the Priorities page (daemon API 51–54): the machine (what each resource is doing, the
// memory available and what is kept for the system), the commands the gate holds with "Run now", the work that waits in
// the queue, and on each session its memory, its prompt cache and the mail held for it, with Park / Resume and Stop.
// Also the status bar's meter. The ranking itself (tiers, drag, boost, reservations) is the page's own.
import { For, Show, createEffect, createMemo, createSignal, on, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { daemon } from "../lib/ipc";
import { confirmDialog } from "../lib/confirm-dialog";
import { t, formatDuration } from "../lib/i18n";
import { RESOURCES_API, RESOURCE_KINDS, type ResourceKind } from "../lib/resources";
import { deliverNow, floorMb, gb, holds, live, loadLive, resetLive, runNow, type Held } from "../lib/orchestrator";
import { usage } from "../lib/usage-ledger";
import { runList } from "../lib/runs";
import { boardCounts, boardTasks, BOARD_STATUS_LABEL, liveDispatches, loadTasks } from "../lib/board";
import { loadRoster, ROSTER_ROLES, type RosterInfo, type SeatCost } from "../lib/priorities";
import { costText } from "../lib/roster";
import { openRuns } from "./runs-page";
import { Icon } from "./icons";
import type { SessionInfo } from "../lib/types";

const KIND_NAME: Record<ResourceKind, () => string> = { cpu: () => t("CPU"), ram: () => t("Memory"), disk: () => t("Disk"), space: () => t("Disk space"), gpu: () => t("GPU") };
const STATE_NAME = { ok: () => t("ok"), busy: () => t("busy"), saturated: () => t("saturated") };

/** The machine: each resource's state, the memory available, what is kept for the system. */
export function MachineStrip() {
  onMount(() => void loadLive());
  const m = () => live()?.machine;
  return (
    <Show when={live()}>
      {(snap) => (
        <div class="orch-machine">
          <For each={RESOURCE_KINDS.filter((k) => snap().gauges[k] != null)}>
            {(k) => <span class={`orch-gauge g-${snap().gauges[k]}`}>{KIND_NAME[k]()} <b>{STATE_NAME[snap().gauges[k]!]()}</b></span>}
          </For>
          <Show when={m()?.mem_total_mb && m()?.mem_avail_mb !== null}>
            <span class="muted-inline" title={t("Kelpie keeps this much free for the system and the window when it starts work: {floor}", { floor: gb(floorMb(m()!.mem_total_mb!)) })}>
              {t("{avail} of {total} memory free, {floor} kept for the system", { avail: gb(m()!.mem_avail_mb!), total: gb(m()!.mem_total_mb!), floor: gb(floorMb(m()!.mem_total_mb!)) })}
            </span>
          </Show>
        </div>
      )}
    </Show>
  );
}

const sessionName = (id: string) => (store.sessions[id] ? sessionLabel(store.sessions[id]) : id);

/** The commands held now, with why and "Run now". */
export function HoldsList(props: { now: number }) {
  return (
    <Show when={holds().length}>
      <section class="orch-section">
        <h3>{t("Held commands")}</h3>
        <For each={holds()}>
          {(h: Held) => (
            <div class="orch-row" data-hold-id={h.id}>
              <code>{h.command}</code>
              <span class="muted-inline">{t("{session}, waiting {time}: {why}", { session: sessionName(h.session), time: formatDuration(Math.max(0, props.now - h.since)), why: h.why })}</span>
              <button class="link-btn" title={t("Run it now, with the parallelism that fits, without waiting for room")} onClick={() => void runNow(h).catch((e) => store.notify(String(e)))}>{t("Run now")}</button>
            </div>
          )}
        </For>
      </section>
    </Show>
  );
}

/** Run tasks that wait in the queue, with why. */
export function QueueList() {
  const waiting = createMemo(() => runList().flatMap((r) => r.tasks.filter((tk) => tk.status === "pending" && tk.note).map((tk) => ({ run: r.name, task: tk.title, note: tk.note! }))));
  return (
    <Show when={waiting().length}>
      <section class="orch-section">
        <h3>{t("Waiting to start")}</h3>
        <For each={waiting()}>{(w) => <div class="orch-row"><span>{w.run} · {w.task}</span><span class="muted-inline">{w.note}</span></div>}</For>
      </section>
    </Show>
  );
}

/** On a session's line: its memory now and at its peak, its spending, its cache and held mail, and Park / Resume / Stop. */
export function SessionResources(props: { s: SessionInfo }) {
  const res = () => live()?.sessions.find((x) => x.id === props.s.id);
  const use = () => usage()?.sessions[props.s.id];
  const asleep = () => !props.s.alive && (store.state.hibernated ?? []).includes(props.s.id);
  const [delivered, setDelivered] = createSignal(false);
  createEffect(() => {
    use();
    setDelivered(false);
  });
  const heldMail = () => (delivered() ? null : use()?.held_mail);
  const runTask = () => runList().some((r) => r.tasks.some((tk) => tk.session_id === props.s.id));
  const stop = async () => {
    if (runTask() && !(await confirmDialog(t("Stop {name}? Its agent ends and its run task fails.", { name: sessionLabel(props.s) })))) return;
    void daemon("session.kill", { handle: props.s.handle }).catch((e) => store.notify(String(e)));
  };
  return (
    <span class="orch-session">
      <Show when={res()}>
        {(r) => <span class="muted-inline" title={t("Memory its processes hold now, and the most they held")}>{t("{now} (peak {peak})", { now: gb(r().now.private_mb), peak: gb(r().peak_private_mb) })}</span>}
      </Show>
      <Show when={use()?.usd}>{(usd) => <span class="muted-inline">≈ ${usd().toFixed(2)}</span>}</Show>
      <Show when={use()?.cold}><span class="muted-inline" title={t("Idle longer than its agent keeps the conversation cached: its next turn reads it all again")}>{t("cache cold")}</span></Show>
      <Show when={heldMail()}>
        {(n) => (
          <button class="link-btn" title={t("Messages wait until it works again, so it does not re-read its conversation for them")} onClick={() => void deliverNow(props.s.id).then(() => setDelivered(true)).catch((e) => store.notify(String(e)))}>
            {t("Deliver {n} held now", { n: n() })}
          </button>
        )}
      </Show>
      <Show when={props.s.alive} fallback={<Show when={asleep()}><button class="link-btn" onClick={() => void store.resumeSession(props.s.id)}>{t("Resume")}</button></Show>}>
        <Show when={store.resumable(props.s)}>
          <button class="link-btn" title={t("End its agent to free memory; its conversation resumes when you open it")} onClick={() => void store.hibernateSessions([props.s.id])}>{t("Park")}</button>
        </Show>
        <Show when={props.s.parent}>
          <button class="link-btn" title={t("Stop this sub-session's agent")} onClick={() => void stop()}>{t("Stop")}</button>
        </Show>
      </Show>
    </span>
  );
}

/** The status bar's meter: memory free (coloured by its state) and how many commands are held. Opens the Priorities page. */
export function ResourceMeter() {
  // Read again on every connection (a new daemon holds none of the old one's commands), forgotten while there is none.
  createEffect(on(store.connected, (up) => (up ? void loadLive() : resetLive())));
  const m = () => live()?.machine;
  const state = () => live()?.gauges.ram ?? null;
  const memory = () => store.state.settings.memoryMeter && m()?.mem_avail_mb != null;
  return (
    <Show when={store.daemonApi() >= RESOURCES_API && (memory() || holds().length > 0)}>
      <span class={`item clickable orch-meter g-${state() ?? "ok"}`} data-meter="resources" title={memory() ? t("Memory free now; click for priorities and resources") : t("Commands the gate holds until there is room")} onClick={() => store.setOverlay("priorities")}>
        <Show when={memory()}><Icon name="server" size={12} /> {t("{size} free", { size: gb(m()!.mem_avail_mb!) })}</Show>
        <Show when={holds().length}><span class="badge waiting" title={t("Commands the gate holds until there is room")}>{t("{n} held", { n: holds().length })}</span></Show>
      </span>
    </Show>
  );
}

/** The task board at a glance: counts per status and each live dispatch with its run tasks, linking to the board and the run. */
export function BoardSummary(props: { now: number }) {
  onMount(() => void loadTasks());
  const dispatches = createMemo(() => liveDispatches(Object.values(boardTasks), runList()));
  const counts = createMemo(() => boardCounts(Object.values(boardTasks)));
  return (
    <Show when={counts().length}>
      <section class="orch-section">
        <h3>
          {t("Task board")}
          {" · "}
          <button class="link-btn" onClick={() => store.setOverlay("tasks")}>{t("Open the board")}</button>
        </h3>
        <div class="orch-row">
          <For each={counts()}>
            {([status, n]) => <span class="muted-inline">{t(BOARD_STATUS_LABEL[status])} {n}</span>}
          </For>
        </div>
        <For each={dispatches()}>
          {(d) => (
            <div class="orch-row">
              <button class="link-btn" onClick={() => openRuns(false, d.run_id)}>{d.title}</button>
              <span class="muted-inline">{d.project}</span>
              <For each={d.tasks}>
                {(tk) => (
                  <span class="muted-inline" title={tk.model ?? undefined}>
                    {tk.role} · {tk.kind}{tk.model ? ` ${tk.model}` : ""} · {tk.status}
                    <Show when={tk.started_at && !tk.finished_at}> {formatDuration(Math.max(0, props.now - tk.started_at!))}</Show>
                  </span>
                )}
              </For>
            </div>
          )}
        </For>
      </section>
    </Show>
  );
}

/** Per project with work on the board or an open session: what each role would pick now, why seats were skipped, and the cost hints. */
export function RosterPicks() {
  const [infos, setInfos] = createSignal<Record<string, RosterInfo>>({});
  const projects = createMemo(() => {
    const ids = new Set<string>();
    for (const task of Object.values(boardTasks)) ids.add(task.project_id);
    for (const s of Object.values(store.sessions)) if (s.project_id) ids.add(s.project_id);
    return [...ids].sort();
  });
  createEffect(on(projects, (ids) => {
    for (const id of ids) {
      if (!infos()[id]) void loadRoster(id).then((r) => setInfos((m) => ({ ...m, [id]: r }))).catch(() => undefined);
    }
  }));
  return (
    <Show when={projects().length}>
      <section class="orch-section">
        <h3>{t("Roster picks")}</h3>
        <For each={projects()}>
          {(id) => (
            <div class="orch-row">
              <span>{store.state.projects.find((p) => p.id === id)?.name ?? id}</span>
              <Show when={infos()[id]} fallback={<span class="muted-inline">…</span>}>
                {(info) => (
                  <For each={ROSTER_ROLES}>
                    {(role) => {
                      const pick = () => info().picks[role];
                      return (
                        <span class="muted-inline">
                          {t(role)}: {pick()?.seat ? pick()!.seat!.agent + (pick()!.seat!.model ? ` ${pick()!.seat!.model}` : "") : t("none")}
                          <Show when={pick()?.seat == null && (pick()?.skipped.length ?? 0) > 0}>
                            {" "}({pick()!.skipped.map((sk) => sk.reason).join("; ")})
                          </Show>
                          <For each={info().hints?.[role] ?? []}>{(h) => <span class="muted-inline"> — {h}</span>}</For>
                        </span>
                      );
                    }}
                  </For>
                )}
              </Show>
            </div>
          )}
        </For>
      </section>
    </Show>
  );
}

/** What each seat cost per finished task, machine-wide (daemon API 59). */
export function SeatCosts() {
  const [costs, setCosts] = createSignal<SeatCost[]>([]);
  onMount(() => {
    if (store.daemonApi() >= 59) void daemon<{ costs: SeatCost[] }>("usage.seat_costs", {}).then((r) => setCosts(r.costs ?? [])).catch(() => undefined);
  });
  return (
    <Show when={costs().length}>
      <section class="orch-section">
        <h3>{t("Cost per finished task")}</h3>
        <For each={costs()}>
          {(c) => (
            <div class="orch-row">
              <span class="muted-inline">{c.role ?? "?"} · {costText(c)}</span>
            </div>
          )}
        </For>
      </section>
    </Show>
  );
}
