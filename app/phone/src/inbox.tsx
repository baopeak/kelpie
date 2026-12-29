// The inbox: every session across projects, grouped by what it needs from you (the longest waiting first) or by the workspace it
// runs in, as chosen above the list or in Settings.
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { endedAgo } from "./conn-text";
import { intlLocale, msg, t } from "./i18n";
import { groupByWorkspace, groupOf, groupSessions, labelOf, newsRows, shownRows, whereOf, type GroupKey, type News } from "./inbox-order";
import type { SessionRow } from "./link";
import { alertsError, alertsState, canSeeScreen, canStartSessions, connected, discardNotSent, notSent, now, openScreenPicker, openSession, paintedFrom, projects, sessions, setTasksOpen, turnAlertsOn } from "./phone-state";
import { canOpenFiles, openFiles } from "./files-state";
import { Icon, type IconName } from "./icons";
import { searchSessions } from "./manage";
import { canManage, setManaged } from "./manage-state";
import kip from "../../src/assets/brand/kip-peek.svg";
import { alertsCardAway, INBOX_VIEWS, inboxView, order, showStopped, type InboxView } from "./prefs";
import { waitedFor } from "../../src/lib/attention";

/** Messages this phone sent to chats that are gone from the computer's list (closed, or resumed as a new session) and that were
 *  never sent: their text, to copy and send again, until the person lets them go. */
function NotSent() {
  const [notice, setNotice] = createSignal<string | null>(null);
  const copy = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setNotice(t("Copied"));
    } catch {
      setNotice(t("Could not copy: select the text and copy it."));
    }
  };
  return (
    <Show when={notSent().length}>
      <section class="not-sent" data-group="not-sent">
        <div class="group">{t("Not sent")} <span class="count">{notSent().reduce((n, c) => n + c.items.length, 0)}</span></div>
        <p class="muted not-sent-hint">{t("From chats that are no longer running here (closed, or resumed as a new chat). Copy the text to send it again.")}</p>
        <For each={notSent()}>
          {(c) => (
            <div class="chips kept-chips" data-chat={c.chat}>
              <div class="muted">{c.name ?? t("A chat that was closed")}</div>
              <For each={c.items}>
                {(p) => (
                  <div class="chip warn" role="status">
                    {/* Its fate is unknown: it may have reached the agent, so say so before anyone sends it twice. */}
                    <Show when={p.state === "unknown"}><span class="muted">{t("Not sure it was sent")}</span></Show>
                    <span class="chip-text">{p.text}</span>
                    <button class="link-btn" onClick={() => void copy(p.text)}>{t("Copy")}</button>
                    <button class="link-btn" onClick={() => discardNotSent(c.chat, p.cid)}>{t("Discard")}</button>
                  </div>
                )}
              </For>
            </div>
          )}
        </For>
        <Show when={notice()}><div class="notice" role="status">{notice()}</div></Show>
      </section>
    </Show>
  );
}

/** A state in a word: the inbox's headings, and what a row or an open session says it is in. */
export const STATE_WORDS: Record<GroupKey, string> = {
  needs: msg("Needs you"),
  working: msg("Working"),
  done: msg("Done"),
  idle: msg("Idle"),
  stopped: msg("Stopped"),
};

/** Nothing runs: Kip, and where a session comes from. */
const Empty = () => (
  <div class="empty" data-inbox-empty>
    <img src={kip} alt="" />
    <h2>{t("No sessions are running.")}</h2>
    <p class="muted">{canStartSessions() ? t("Tap New session to start an agent in one of your projects.") : t("Sessions you start in Kelpie on your computer show up here.")}</p>
  </div>
);

/** Each state's glyph and the class its tile is drawn with (`exited`, `waiting`, `working`, `idle` as the daemon names them; done is idle and unread). */
const STATE_LOOK: Record<GroupKey, { icon: IconName; cls: string }> = {
  needs: { icon: "needs", cls: "waiting" },
  working: { icon: "working", cls: "working" },
  done: { icon: "done", cls: "idle done" },
  idle: { icon: "idle", cls: "idle" },
  stopped: { icon: "stopped", cls: "exited" },
};

/** The name of an inbox view, here and in Settings. */
export const inboxViewName = (v: InboxView) => (v === "status" ? t("By status") : t("By workspace"));

/** One session in the list. By workspace, the section already says where it runs, so the row says its state in a word instead. */
function SessionItem(props: { s: SessionRow; byWorkspace: boolean }) {
  const group = () => groupOf(props.s);
  const sub = () => {
    const s = props.s;
    return [
      props.byWorkspace ? t(STATE_WORDS[group()]) : "",
      // A stopped session says when it ended (its last activity), not only that it did.
      !s.alive && s.last_activity > 0 ? endedAgo(s.last_activity, now()) : "",
      s.kind,
      props.byWorkspace ? "" : whereOf(s, projects()),
      s.chat ? t("chat") : "",
    ].filter(Boolean).join(" · ");
  };
  return (
    <div class="row" classList={{ "has-news": group() === "needs" || group() === "done" }} data-id={props.s.id} role="button" tabIndex={0} onClick={() => openSession(props.s.id)} onKeyDown={(e) => e.key === "Enter" && openSession(props.s.id)}>
      <span class={`dot ${STATE_LOOK[group()].cls}`} title={t(STATE_WORDS[group()])}><Icon name={STATE_LOOK[group()].icon} size={20} /></span>
      <div class="main">
        <div class="name">{labelOf(props.s)}</div>
        <div class="sub">{sub()}</div>
      </div>
      <span class="trail">
        <Show when={group() === "needs" && props.s.waiting_since}><span class="waited">{waitedFor(props.s.waiting_since!, now())}</span></Show>
        {/* One at work says new things all the time: "new" is for one that has finished, as the bar above the list counts them. */}
        <Show when={group() === "done"}><span class="badge new">{t("new")}</span></Show>
        <Icon name="forward" size={18} class="chev" />
      </span>
    </div>
  );
}

/** After the last finger is up, how long the list still stands: the tap it made comes a moment later. */
const SETTLE_MS = 400;

/** One section as drawn: its rows by id, so that news of a session changes its row in place. */
interface Section {
  key: string;
  name: string;
  count: number;
  ids: string[];
}

/** A phone whose alerts are off hears nothing once the app is closed: said here, with the one tap that turns them on, until it is put away. */
function AlertsCard() {
  const state = alertsState;
  const why = () => {
    if (state() === "install_first") return t("On an iPhone, alerts only work in the installed app: add Kelpie to the Home Screen and open it from there.");
    if (state() === "blocked") return t("Alerts are blocked for this app. Allow notifications for it in this phone's settings, then come back.");
    if (state() === "failed") return t("Alerts could not be turned on: {error}", { error: alertsError() ?? "" });
    return t("When a session needs you, this phone says nothing while Kelpie is closed or the phone is locked.");
  };
  return (
    <Show when={connected() && !alertsCardAway.get() && ["off", "asking", "failed", "blocked", "install_first"].includes(state())}>
      <div class="alerts-card" role="status" data-alerts-card={state()}>
        <span class="entry-icon"><Icon name="alert" size={20} /></span>
        <div class="grow">
          <b>{t("Alerts are off on this phone")}</b>
          <p>{why()}</p>
          <div class="actions">
            <Show when={state() !== "blocked" && state() !== "install_first"}><button type="button" class="btn primary" data-alerts-card-on disabled={state() === "asking"} onClick={() => void turnAlertsOn()}>{state() === "asking" ? t("Asking…") : t("Turn on alerts")}</button></Show>
          </div>
        </div>
        <button type="button" class="icon" data-alerts-card-away aria-label={t("Not now")} onClick={() => alertsCardAway.set(true)}><Icon name="close" size={20} /></button>
      </div>
    </Show>
  );
}

export function Inbox() {
  // A search looks at the stopped ones too.
  const [query, setQuery] = createSignal("");
  const searching = () => query().trim() !== "";
  /** Only the sessions with news of one kind, while the person looks at those. */
  const [news, setNews] = createSignal<News | null>(null);
  const counts = createMemo(() => ({ needs: newsRows(sessions(), "needs").length, done: newsRows(sessions(), "done").length }));
  const [finding, setFinding] = createSignal(false);
  const shown = createMemo(() => (news() ? { rows: newsRows(sessions(), news()), hidden: 0 } : searching() ? { rows: searchSessions(sessions(), projects(), query()), hidden: 0 } : shownRows(sessions(), showStopped.get())));
  // Agents at work move their sessions up the list all the time: not while a finger is on it, or it would land on another row.
  const [touched, setTouched] = createSignal(false);
  let settle: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(settle));
  const finger = (e: TouchEvent) => {
    clearTimeout(settle);
    if (e.touches.length) setTouched(true);
    else settle = setTimeout(() => setTouched(false), SETTLE_MS);
  };
  const byWorkspace = () => inboxView.get() === "workspace";
  const current = createMemo((): Section[] => {
    const ids = (rows: SessionRow[]) => ({ count: rows.length, ids: rows.map((s) => s.id) });
    return byWorkspace()
      ? groupByWorkspace(shown().rows, projects(), order.get(), intlLocale()).map((w) => ({ key: w.key, name: w.name ?? t("Other folders"), ...ids(w.rows) }))
      : groupSessions(shown().rows, order.get(), intlLocale()).map((g) => ({ key: g.key, name: t(STATE_WORDS[g.key]), ...ids(g.rows) }));
  });
  const drawn = createMemo<{ byWorkspace: boolean; news: News | null; sections: Section[] }>((was) => (touched() && was && was.byWorkspace === byWorkspace() && was.news === news() ? was : { byWorkspace: byWorkspace(), news: news(), sections: current() }));
  const rows = createMemo(() => new Map(sessions().map((s) => [s.id, s])));
  /** The files of a workspace, through one of its sessions (one that runs, when there is one). */
  const browse = (ids: string[]) => openFiles({ v: "tree", path: "" }, ids.find((id) => rows().get(id)?.alive) ?? ids[0]);
  const Rows = (p: { section: Section; byWorkspace: boolean }) => (
    <div class="rows">
      <For each={p.section.ids}>
        {(id) => {
          // One that is gone while a finger holds the list is drawn as it last was.
          const row = createMemo<SessionRow | undefined>((was) => rows().get(id) ?? was);
          return <Show when={row()}>{(s) => <SessionItem s={s()} byWorkspace={p.byWorkspace} />}</Show>;
        }}
      </For>
    </div>
  );
  const Sections = (p: { byWorkspace: boolean }) => (
    <For each={drawn().sections.map((g) => g.key)} fallback={news() ? <p class="muted center">{t("Nothing new here now.")}</p> : searching() ? <p class="muted center">{t("No session goes with that.")}</p> : <Empty />}>
      {(key) => {
        const section = createMemo<Section>((was) => drawn().sections.find((g) => g.key === key) ?? was!);
        return (
          <section class={p.byWorkspace ? "workspace" : undefined} data-group={p.byWorkspace ? undefined : key} data-workspace={p.byWorkspace ? key : undefined}>
            <div class="group">
              <span class="group-name">{section().name}</span> <span class="count">{section().count}</span>
              <Show when={p.byWorkspace && canOpenFiles()}>
                <button type="button" class="group-files" data-workspace-files={key} disabled={!connected()} onClick={() => browse(section().ids)}><Icon name="folder" size={18} />{t("Files")}</button>
              </Show>
            </div>
            <Rows section={section()} byWorkspace={p.byWorkspace} />
          </section>
        );
      }}
    </For>
  );
  return (
    <div class="inbox" classList={{ painted: paintedFrom() !== null }} onTouchStart={finger} onTouchEnd={finger} onTouchCancel={finger}>
      <AlertsCard />
      {/* One row of ways elsewhere, so that the sessions start near the top. */}
      <div class="ways">
        <Show when={canSeeScreen()}>
          <button class="way" data-see-screen disabled={!connected()} onClick={openScreenPicker}><Icon name="monitor" size={20} /><span>{t("Screen")}</span></button>
        </Show>
        <button class="way" data-open-tasks disabled={!connected()} onClick={() => setTasksOpen(true)}><Icon name="done" size={20} /><span>{t("Tasks")}</span></button>
        <Show when={canManage()}>
          <button class="way" data-open-autos disabled={!connected()} onClick={() => setManaged({ v: "autos" })}><Icon name="refresh" size={20} /><span>{t("Automations")}</span></button>
          <button class="way" data-open-usage disabled={!connected()} onClick={() => setManaged({ v: "usage" })}><Icon name="working" size={20} /><span>{t("Usage")}</span></button>
        </Show>
      </div>
      <div class="view-row">
        <div class="view-switch" role="group" aria-label={t("Inbox view")} data-inbox-view={inboxView.get()}>
          <For each={INBOX_VIEWS}>
            {(v) => <button classList={{ on: inboxView.get() === v }} data-view={v} aria-pressed={inboxView.get() === v} onClick={() => inboxView.set(v)}>{inboxViewName(v)}</button>}
          </For>
        </div>
        <button class="icon" data-inbox-find aria-label={t("Find a session")} aria-expanded={finding()} onClick={() => { setQuery(""); setNews(null); setFinding(!finding()); }}><Icon name={finding() ? "close" : "search"} size={21} /></button>
      </div>
      <Show when={finding()}>
        <input class="field inbox-search" type="search" data-inbox-search ref={(el) => queueMicrotask(() => el.focus())} placeholder={t("Find a session")} aria-label={t("Find a session")} value={query()} onInput={(e) => setQuery(e.currentTarget.value)} autocapitalize="off" autocomplete="off" spellcheck={false} enterkeyhint="search" />
      </Show>
      {/* What is new, always in the same place and in sight as the list scrolls: the rows themselves stay where they are. */}
      <Show when={sessions().length && !finding()}>
        <div class="news" role="group" aria-label={t("What is new")} data-news={news() ?? "all"}>
          <button type="button" classList={{ on: !news() }} aria-pressed={!news()} data-news-all onClick={() => setNews(null)}>{t("All")}</button>
          <button type="button" class="for-you" classList={{ on: news() === "needs", some: counts().needs > 0 }} aria-pressed={news() === "needs"} data-news-needs={counts().needs} onClick={() => setNews(news() === "needs" ? null : "needs")}>{t("Needs you")} <b>{counts().needs}</b></button>
          <button type="button" class="finished" classList={{ on: news() === "done", some: counts().done > 0 }} aria-pressed={news() === "done"} data-news-done={counts().done} onClick={() => setNews(news() === "done" ? null : "done")}>{t("Just finished")} <b>{counts().done}</b></button>
        </div>
      </Show>
      <Show when={drawn().byWorkspace} fallback={<Sections byWorkspace={false} />}>
        <Sections byWorkspace />
      </Show>
      <Show when={shown().hidden}>
        <button class="stopped-hidden" data-stopped-hidden={shown().hidden} onClick={() => showStopped.set(true)}>
          <span>{t("{n} stopped hidden", { n: shown().hidden })}</span>
          <span class="show">{t("Show")}</span>
        </button>
      </Show>
      <NotSent />
    </div>
  );
}
