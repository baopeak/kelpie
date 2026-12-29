// Managing sessions as on the computer: the menu of the open session, the turns it can take back, what it runs, the automations and the spending.
import { createResource, createSignal, For, Match, onCleanup, Show, Switch, type JSX } from "solid-js";
import { ago, clock } from "./conn-text";
import { parseDiff, sizeText, type FilesAnswer } from "./files";
import { closeSheet, setSheet, type Act } from "./file-sheets";
import { whyText } from "./files-why";
import { t } from "./i18n";
import { labelOf } from "./inbox-order";
import { openLocal } from "./local-page";
import type { SessionRow } from "./link";
import { leftOf, pageUrl, tokensText, undoable, type Accounts, type Auto, type PlanAccount, type PlanWindow, type Proc, type Spent, type Turn, type TurnPlan, type Usage } from "./manage";
import { askManage, managed, setManaged } from "./manage-state";
import { canBoost, canSeeScreen, canTakeOver, chat, closeSession, connected, now, openId, openScreenPicker, openSession, openTakeoverPicker, over, projects, sessions, toggleBoost } from "./phone-state";

const said = (r: FilesAnswer<unknown>) => (r.ok ? null : whyText(r.code, r.message));

/** A mode that asks about nothing, in any agent's words. */
const UNCHECKED = /bypass|yolo|full-access/i;
/** What a chat runs with (model, effort, mode, whatever its agent offers), each with its choices. */
function chatSettings(s: SessionRow): Act[] {
  const ctrl = chat();
  if (!s.chat || !s.alive || openId() !== s.id || !ctrl) return [];
  return ctrl.state.settings.map((set): Act => {
    const pick = async (value: string) => said(await askManage("setting", { id: s.id, setting: set.id, value, legacy: set.legacy, effort: set.options.find((o) => o.value === value)?.effort }));
    const now = set.options.find((o) => o.value === set.value)?.label ?? set.value;
    return {
      id: `setting-${set.id}`, label: now ? `${set.label}: ${now}` : set.label,
      run: () => setSheet({
        v: "menu", title: set.label,
        acts: set.options.map((o): Act => ({
          id: `pick-${o.value}`, label: o.value === set.value ? `✓ ${o.label}` : o.label, danger: UNCHECKED.test(o.value),
          run: () => {
            if (UNCHECKED.test(o.value)) {
              setSheet({ v: "ask", title: `${o.label}?`, words: t("The agent then does everything without asking, until you choose another mode."), go: o.label, danger: true, run: () => pick(o.value) });
            } else {
              void pick(o.value).then((why) => why && setSheet({ v: "ask", title: set.label, words: why, go: t("Try again"), run: () => pick(o.value) }));
            }
          },
        })),
      }),
    };
  });
}

/** Goes on in the session the computer started in this one's place, once the list here has it. */
async function goTo(id: string) {
  for (let i = 0; i < 40 && !sessions().some((s) => s.id === id); i++) await new Promise((r) => setTimeout(r, 150));
  if (sessions().some((s) => s.id === id)) openSession(id);
}

/** Starts a chat that ended again, with its conversation. */
export async function resumeEnded(id: string): Promise<string | null> {
  const r = await askManage<{ id: string }>("chat_resume", { id });
  if (r.ok) void goTo(r.value.id);
  return said(r);
}

/** The agents that can copy a conversation (`fork` in the daemon's presets); the computer says why when it cannot be done yet. */
const FORKS = ["claude", "codex"];

function forkAsk(s: SessionRow, where: "here" | "worktree") {
  setSheet({
    v: "ask", title: where === "here" ? t("Fork the conversation here?") : t("Fork into a new worktree?"), go: t("Fork"),
    words: where === "here" ? t("A new session goes on with a copy of this conversation, in the same folder. This one stays as it is.") : t("A new session goes on with a copy of this conversation, in a worktree of its own. Uncommitted changes are not copied."),
    run: async () => {
      const r = await askManage<{ id: string }>("fork", { id: s.id, where });
      if (r.ok) void goTo(r.value.id);
      return said(r);
    },
  });
}

/** The menu of a session: its name, its life, and what it did. */
export function sessionMenu(s: SessionRow) {
  const acts: Act[] = [
    ...(canSeeScreen() ? [{ id: "session-screen", label: t("See the computer's screen"), run: openScreenPicker }] : []),
    ...(s.alive && canBoost() ? [{ id: "session-boost", label: s.boosted ? t("End boost") : t("Boost for 1 hour"), run: () => void toggleBoost(s.id) }] : []),
    ...(ACCOUNT_KINDS.includes(s.kind) ? [{ id: "session-account", label: t("Account and what is left"), run: () => setManaged({ v: "account", id: s.id }) }] : []),
    ...(FORKS.includes(s.kind) ? [
      { id: "session-fork", label: t("Fork here"), run: () => forkAsk(s, "here") },
      { id: "session-fork-worktree", label: t("Fork into a new worktree"), run: () => forkAsk(s, "worktree") },
    ] : []),
    { id: "session-turns", label: t("Turns and undo"), run: () => setManaged({ v: "turns", id: s.id }) },
    { id: "session-procs", label: t("Programs and local pages"), run: () => setManaged({ v: "procs", id: s.id }) },
    {
      id: "session-rename", label: t("Rename"),
      run: () => setSheet({ v: "ask", title: t("Rename the session"), value: s.name ?? labelOf(s), go: t("Rename"), run: async (name) => said(await askManage("rename", { id: s.id, name })) }),
    },
  ];
  if (s.alive) {
    acts.push({
      id: "session-stop", label: t("Stop the session"), danger: true,
      run: () => setSheet({
        v: "ask", title: t("Stop {name}?", { name: labelOf(s) }), go: t("Stop"), danger: true,
        words: s.chat ? t("The agent and everything it runs end. You can resume the chat from here while Kelpie is open on the computer.") : t("The agent and everything it runs end. You can start it again from here, and an agent goes on with its conversation."),
        run: async () => said(await askManage("stop", { id: s.id })),
      }),
    });
  } else if (s.chat) {
    acts.push({ id: "session-resume", label: t("Resume the chat"), run: () => void resumeEnded(s.id).then((why) => why && setSheet({ v: "ask", title: t("Resume the chat"), words: why, go: t("Try again"), run: () => resumeEnded(s.id) })) });
  } else {
    acts.push({ id: "session-restart", label: t("Start it again"), run: () => setSheet({ v: "ask", title: t("Start {name} again?", { name: labelOf(s) }), words: t("An agent goes on with the conversation it had."), go: t("Start it again"), run: async () => said(await askManage("restart", { id: s.id })) }) });
  }
  acts.push({
    id: "session-close", label: t("Close the session"), danger: true,
    run: () => setSheet({
      v: "ask", title: t("Close {name}?", { name: labelOf(s) }), go: t("Close the session"), danger: true,
      words: t("It ends and leaves the list here and on the computer, and its turns can no longer be undone. The files stay as they are."),
      run: async () => {
        const r = await askManage("close", { id: s.id });
        if (r.ok) closeSession();
        return said(r);
      },
    }),
  });
  // Read as the menu shows: a chat still loading has its settings a moment later.
  setSheet({ v: "menu", title: labelOf(s), get acts() { return [...chatSettings(s), ...acts]; } });
}

function Trouble(props: { of: FilesAnswer<unknown> | undefined; retry: () => void }) {
  return (
    <Show when={props.of && !props.of.ok ? props.of : null} fallback={<div class="load-bar" />}>
      {(e) => <><p class="err wraps" role="alert">{said(e())}</p><button class="btn" onClick={props.retry}>{t("Try again")}</button></>}
    </Show>
  );
}

// ---- turns ----

function TurnDiff(props: { id: string; n: number; path: string }) {
  const [got, { refetch }] = createResource(() => askManage<{ diff: string; cut: boolean }>("turn_diff", { id: props.id, n: props.n, path: props.path }));
  const lines = () => { const g = got(); return g?.ok ? parseDiff(g.value.diff) : []; };
  return (
    <Show when={got()?.ok} fallback={<Trouble of={got()} retry={() => void refetch()} />}>
      <Show when={lines().length} fallback={<p class="muted">{t("No lines to compare: the file is not text, or only its mode changed.")}</p>}>
        <pre class="code turn-diff" data-turn-diff={props.path}><For each={lines().slice(0, 400)}>{(l) => <span class={`d-${l.kind}`}>{l.kind === "add" ? "+" : l.kind === "del" ? "−" : " "}{l.text}{"\n"}</span>}</For></pre>
        <Show when={lines().length > 400 || (got() as { value?: { cut: boolean } }).value?.cut}><p class="muted">{t("This difference is too long to show whole.")}</p></Show>
      </Show>
    </Show>
  );
}

function TurnBody(props: { id: string; turn: Turn; done: () => void }) {
  const [plan, { refetch }] = createResource(() => askManage<TurnPlan>("turn", { id: props.id, n: props.turn.n }));
  const [open, setOpen] = createSignal<string | null>(null);
  const undo = (p: TurnPlan, all: boolean) => {
    const { clean, changed } = undoable(p);
    const paths = all ? [...clean, ...changed] : clean;
    setSheet({
      v: "ask", title: t("Undo {n} files?", { n: paths.length }), go: t("Undo"), danger: true,
      words: all ? t("They go back to how they were before this turn. What was changed in them since is lost.") : t("They go back to how they were before this turn."),
      run: async () => {
        const r = await askManage<{ applied: boolean }>("undo", { id: props.id, n: props.turn.n, paths, confirm: all ? changed : [] });
        if (!r.ok) return said(r);
        if (!r.value.applied) {
          void refetch();
          return t("Files changed in the meantime: nothing was undone. Look again.");
        }
        props.done();
        return null;
      },
    });
  };
  const ready = () => { const p = plan(); return p?.ok ? p.value : null; };
  return (
    <div class="turn-body">
      <Show when={ready()} fallback={<Trouble of={plan()} retry={() => void refetch()} />}>
        {(p) => (
          <>
            <For each={p().items}>
              {(i) => (
                <>
                  <button class="turn-file" data-turn-file={i.path} aria-expanded={open() === i.path} onClick={() => setOpen(open() === i.path ? null : i.path)}>
                    <span class="wraps">{i.path}</span>
                    <Show when={i.action === "skip"} fallback={<Show when={i.state !== "clean"}><small class="err">{t("changed since")}</small></Show>}><small class="muted">{t("nothing to undo")}</small></Show>
                  </button>
                  <Show when={open() === i.path}><TurnDiff id={props.id} n={props.turn.n} path={i.path} /></Show>
                </>
              )}
            </For>
            <Show when={!p().owner_working} fallback={<p class="muted">{t("The agent is working: a turn can be undone once it is idle.")}</p>}>
              <div class="actions">
                <Show when={undoable(p()).clean.length}><button class="btn danger" data-undo disabled={!connected()} onClick={() => undo(p(), false)}>{t("Undo {n} files", { n: undoable(p()).clean.length })}</button></Show>
                <Show when={undoable(p()).changed.length}><button class="btn danger" data-undo-all disabled={!connected()} onClick={() => undo(p(), true)}>{t("Undo all, also what changed since")}</button></Show>
              </div>
            </Show>
          </>
        )}
      </Show>
    </div>
  );
}

const WHY_NONE: Record<string, () => string> = {
  side: () => t("A side question keeps no turns."),
  remote: () => t("This session runs on another machine: its turns are not kept here."),
  shell: () => t("A shell has no turns."),
  "not-git": () => t("This folder is not in a Git repository, so its turns are not kept."),
  off: () => t("Keeping turns is turned off on the computer."),
  slow: () => t("Keeping turns takes too long in this repository, so the computer stopped."),
};

function Turns(props: { id: string }) {
  const [got, { refetch }] = createResource(() => askManage<{ turns: Turn[]; why?: string | null }>("turns", { id: props.id }));
  const [open, setOpen] = createSignal<number | null>(null);
  const answer = () => { const g = got(); return g?.ok ? g.value : null; };
  const done = () => {
    setOpen(null);
    void refetch();
  };
  return (
    <Show when={answer()} fallback={<Trouble of={got()} retry={() => void refetch()} />}>
      {(a) => (
        <For each={[...a().turns].reverse()} fallback={<p class="muted">{WHY_NONE[a().why ?? ""]?.() ?? t("No turn has changed a file yet.")}</p>}>
          {(turn) => (
            <div class="turn">
              <button class="turn-head" data-turn={turn.n} aria-expanded={open() === turn.n} onClick={() => setOpen(open() === turn.n ? null : turn.n)}>
                <b>{turn.kind === "undo" ? t("Undo of turn {n}", { n: turn.undo_of ?? "?" }) : t("Turn {n}", { n: turn.n })}</b>
                <span class="muted">{clock(turn.at)} · {t("{n} files", { n: turn.files })} · +{turn.added} −{turn.removed}</span>
              </button>
              <Show when={open() === turn.n}><TurnBody id={props.id} turn={turn} done={done} /></Show>
            </div>
          )}
        </For>
      )}
    </Show>
  );
}

// ---- programs ----

function Procs(props: { id: string }) {
  const [got, { refetch }] = createResource(() => askManage<{ procs: Proc[] }>("procs", { id: props.id }));
  const [note, setNote] = createSignal<{ text: string; opened?: boolean } | null>(null);
  const answer = () => { const g = got(); return g?.ok ? g.value : null; };
  const show = async (url: string) => {
    const r = await askManage("open_page", { id: props.id, url });
    setNote(r.ok ? { text: t("{url} is open in Kelpie on the computer.", { url }), opened: true } : { text: said(r)! });
  };
  const project = () => sessions().find((s) => s.id === props.id)?.project_id ?? null;
  const stop = (p: Proc) => setSheet({
    v: "ask", title: t("Stop {name}?", { name: p.name }), words: t("Process {pid}. What it has not saved is lost.", { pid: p.pid }), go: t("Stop"), danger: true,
    run: async () => {
      const r = await askManage("kill", { id: props.id, pid: p.pid, start_time: p.start_time, exe: p.exe ?? undefined });
      if (r.ok) void refetch();
      return said(r);
    },
  });
  return (
    <>
      <Show when={note()}>
        {(n) => (
          <div class="notice" role="status" data-page-note>
            {n().text}
            <Show when={n().opened && canTakeOver()}><button class="btn small" onClick={() => { const at = project(); setManaged(null); openTakeoverPicker(at); }}>{t("Use it from here")}</button></Show>
            <Show when={n().opened && !canTakeOver()}><p class="muted">{t("To use the page on this phone, allow it to control browser panes in Settings → Mobile on the computer.")}</p></Show>
          </div>
        )}
      </Show>
      <Show when={answer()} fallback={<Trouble of={got()} retry={() => void refetch()} />}>
        {(a) => (
          <For each={[...a().procs].sort((x, y) => y.ports.length - x.ports.length)} fallback={<p class="muted">{t("This session runs no other program now.")}</p>}>
            {(p) => (
              <div class="proc" data-proc={p.pid}>
                <div class="main"><b>{p.name}</b><span class="muted">{sizeText(p.mem)}</span></div>
                <For each={p.ports}>{(at) => <button class="btn small" data-port={at.port} disabled={!connected()} onClick={() => void openLocal(pageUrl(at), props.id, () => show(pageUrl(at)))}>{t("Open {at}", { at: `${at.host}:${at.port}` })}</button>}</For>
                <button class="btn small danger" data-kill={p.pid} disabled={!connected()} onClick={() => stop(p)}>{t("Stop")}</button>
              </div>
            )}
          </For>
        )}
      </Show>
      <button class="btn" onClick={() => void refetch()}>{t("Look again")}</button>
    </>
  );
}

// ---- the computer ----

const ACCOUNT_KINDS = ["claude", "codex", "omp", "agy", "devin"];

/** "5h", "week" as the computer names a plan's windows. */
function windowText(w: PlanWindow): string {
  const m = /^(\d+)([hdw])$/.exec(w.label);
  const name = w.label === "week" ? t("Week") : w.label === "month" ? t("Month") : m ? (m[2] === "h" ? t("{n} hours", { n: m[1] }) : m[2] === "d" ? t("{n} days", { n: m[1] }) : t("{n} weeks", { n: m[1] })) : w.label;
  return w.model ? `${name} · ${w.model}` : name;
}

/** The plans' own meters, account by account, as the window reads them, and the way to another account: for the agent's new sessions, or with
 *  `id` for that session, which then goes on under the other account. */
function Plans(props: { id?: string }) {
  const [refresh, setRefresh] = createSignal(0);
  const [got] = createResource(refresh, (n) => askManage<Accounts>("accounts", { id: props.id, refresh: n > 0 }));
  const answer = () => { const g = got.latest; return g?.ok ? g.value : null; };
  const row = () => sessions().find((s) => s.id === props.id);
  const current = (a: PlanAccount, all: Accounts) => (props.id ? (all.session?.account ?? null) === a.id : a.active);
  const choose = (agent: string, a: PlanAccount) => {
    const id = props.id;
    setSheet({
      v: "ask", title: id ? t("Move this session to {account}?", { account: a.label }) : t("Use {account} for new sessions?", { account: a.label }), go: t("Change account"),
      words: id
        ? row()?.status === "working" ? t("The agent is working: its turn is stopped. Then it starts again on the other account with its conversation.") : t("The agent starts again on the other account with its conversation.")
        : t("Sessions that run now stay on the account they have."),
      run: async () => {
        const r = id ? await askManage<{ id: string }>("account_switch", { id, account: a.id }) : await askManage("account_use", { agent, account: a.id });
        if (r.ok && id) {
          setManaged(null);
          const next = (r.value as { id: string }).id;
          if (next !== id) void goTo(next);
        } else if (r.ok) setRefresh((n) => n + 1);
        return said(r);
      },
    });
  };
  return (
    <Show when={answer()} fallback={<Trouble of={got()} retry={() => setRefresh((n) => n + 1)} />}>
      {(all) => (
        <>
          <For each={all().agents} fallback={<p class="muted">{t("No plan's meter is known on the computer.")}</p>}>
            {(g) => (
              <For each={g.accounts}>
                {(a) => (
                  <div class="spent" data-plan={`${g.agent}:${a.id ?? "default"}`}>
                    <b>{g.agent} · {a.label}{current(a, all()) ? " ✓" : ""}</b>
                    <Show when={a.plan}><span class="muted">{a.plan}</span></Show>
                    <Show when={a.expired}><span class="err">{t("Signed out: sign in again on the computer.")}</span></Show>
                    <For each={a.windows}>
                      {(w) => (
                        <div class="plan-window" classList={{ low: leftOf(w, now()) <= 15 }}>
                          <span>{windowText(w)}: {t("{n}% left", { n: leftOf(w, now()) })}</span>
                          <Show when={w.resets_at !== null && w.resets_at > now()}><span class="muted">{t("Starts again {time}", { time: new Date(w.resets_at!).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" }) })}</span></Show>
                          <div class="plan-bar"><i style={{ width: `${leftOf(w, now())}%` }} /></div>
                        </div>
                      )}
                    </For>
                    <Show when={!current(a, all()) && !a.expired}>
                      <button class="btn small" data-account={a.id ?? "default"} disabled={!connected()} onClick={() => choose(g.agent, a)}>{props.id ? t("Move this session here") : t("Use for new sessions")}</button>
                    </Show>
                  </div>
                )}
              </For>
            )}
          </For>
          <button class="btn" data-plans-again disabled={got.loading || !connected()} onClick={() => setRefresh((n) => n + 1)}>{got.loading ? t("Looking…") : t("Look again")}</button>
        </>
      )}
    </Show>
  );
}

function UsageBody() {
  const [got, { refetch }] = createResource(() => askManage<Usage>("usage"));
  const answer = () => { const g = got(); return g?.ok ? g.value : null; };
  const spent = (s: Spent) => `${tokensText(s.tokens)} · $${s.usd.toFixed(2)}`;
  const used = (u: Usage) => Object.entries(u.projects).filter(([, p]) => p.today.tokens > 0 || p.window.tokens > 0).sort((a, b) => b[1].today.tokens - a[1].today.tokens);
  return (
    <Show when={answer()} fallback={<Trouble of={got()} retry={() => void refetch()} />}>
      {(u) => (
        <>
          <p class="muted">{t("Tokens and their estimated cost at API prices, as Kelpie counted them in its own sessions. This is not your subscription's meter.")}</p>
          <For each={Object.entries(u().agents)} fallback={<p class="muted">{t("Nothing counted yet.")}</p>}>
            {([agent, a]) => (
              <div class="spent" data-usage={agent}>
                <b>{agent}</b>
                <Show when={(a.limited_until ?? 0) > now()}><span class="err">{t("At its usage limit until {time}", { time: clock(a.limited_until!) })}</span></Show>
                <span>{t("Today")}: {spent(a.today)}</span><span>{t("Last 7 days")}: {spent(a.week)}</span>
              </div>
            )}
          </For>
          <For each={used(u())}>
            {([id, p]) => (
              <div class="spent">
                <b>{projects()[id] ?? t("Other folders")}</b>
                <span>{t("Today")}: {spent(p.today)}</span>
                <Show when={p.window.end}><span>{t("This 5-hour window")}: {spent({ tokens: p.window.tokens, usd: p.window.usd })}</span></Show>
              </div>
            )}
          </For>
        </>
      )}
    </Show>
  );
}

function Autos() {
  const [got, { refetch }] = createResource(() => askManage<{ autos: Auto[]; paused: boolean }>("autos"));
  const [note, setNote] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const answer = () => { const g = got.latest; return g?.ok ? g.value : null; };
  const act = async (op: string, body: Record<string, unknown>, done?: string) => {
    setBusy(true);
    const r = await askManage(op, body);
    setBusy(false);
    setNote(said(r) ?? done ?? null);
    void refetch();
  };
  const when = (a: Auto) => (a.on_event ? t("Runs on an event") : a.enabled && a.next_run ? t("Next: {time}", { time: new Date(a.next_run).toLocaleString([], { dateStyle: "short", timeStyle: "short" }) }) : "");
  return (
    <>
      <Show when={note()}><div class="notice" role="status" data-auto-note>{note()}</div></Show>
      <Show when={answer()} fallback={<Trouble of={got()} retry={() => void refetch()} />}>
        {(a) => (
          <>
            <For each={a().autos} fallback={<p class="muted">{t("No automations. You make them in Kelpie on your computer.")}</p>}>
              {(it) => (
                <div class="auto" data-auto={it.id}>
                  <b>{it.name}</b>
                  <span class="muted">{[it.agent, projects()[it.project_id ?? ""], when(it), it.last_run ? t("Last run {ago}", { ago: ago(it.last_run, now()) }) : ""].filter(Boolean).join(" · ")}</span>
                  <Show when={it.last_error}><span class="err wraps">{it.last_error}</span></Show>
                  <Show when={it.needs_approval}><span class="muted">{t("Its command has to be approved on the computer first.")}</span></Show>
                  <div class="auto-acts">
                    <button class="btn small" data-auto-run disabled={busy() || !connected() || it.needs_approval} onClick={() => void act("auto_run", { auto: it.id }, t("Started: {name}", { name: it.name }))}>{t("Run now")}</button>
                    <button class="btn small" data-auto-on={it.enabled ? "1" : "0"} disabled={busy() || !connected()} onClick={() => void act("auto_enable", { auto: it.id, on: !it.enabled })}>{it.enabled ? t("Turn off") : t("Turn on")}</button>
                  </div>
                </div>
              )}
            </For>
            <Show when={a().autos.length}>
              <button class="btn" data-autos-pause disabled={busy() || !connected()} onClick={() => void act("autos_pause", { on: !a().paused })}>{a().paused ? t("Resume all automations") : t("Pause all automations")}</button>
            </Show>
          </>
        )}
      </Show>
    </>
  );
}

export function ManageSheet() {
  const close = () => {
    closeSheet();
    setManaged(null);
  };
  const Shown = (p: { title: string; children: JSX.Element }) => {
    onCleanup(over.opened(close));
    return (
      <div class="sheet-back" onClick={close}>
        <div class="sheet manage" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={p.title} data-manage={managed()?.v}>
          <h2>{p.title}</h2>
          {p.children}
          <button class="btn" data-manage-close onClick={close}>{t("Close")}</button>
        </div>
      </div>
    );
  };
  return (
    <Show when={managed()} keyed>
      {(m) => (
        <Switch>
          <Match when={m.v === "turns" && m}>{(at) => <Shown title={t("Turns and undo")}><Turns id={(at() as { id: string }).id} /></Shown>}</Match>
          <Match when={m.v === "procs" && m}>{(at) => <Shown title={t("Programs and local pages")}><Procs id={(at() as { id: string }).id} /></Shown>}</Match>
          <Match when={m.v === "account" && m}>{(at) => <Shown title={t("Account and what is left")}><Plans id={(at() as { id: string }).id} /></Shown>}</Match>
          <Match when={m.v === "usage"}><Shown title={t("Usage")}><h3>{t("Plans and accounts")}</h3><Plans /><h3>{t("What Kelpie counted")}</h3><UsageBody /></Shown></Match>
          <Match when={m.v === "autos"}><Shown title={t("Automations")}><Autos /></Shown></Match>
        </Switch>
      )}
    </Show>
  );
}
