import type { StoreCtx } from "./context";
import { produce, reconcile } from "solid-js/store";
import { isPermissionGranted, requestPermission, sendNotification } from "@tauri-apps/plugin-notification";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { NOTIFY_API, createRepeatGuard, describeNotify, worthPopup, type NotifyEvent } from "../notify-events";
import { t } from "../i18n";
import { uid } from "../platform";
import { peekView } from "../terminal-host";
import { isAgentKind } from "../agents";
import { InboxItem, SessionInfo, WorkspaceMeta } from "../types";
import { dispatchRequest, toSubRequest } from "../sub-sessions";
import { crashed, exitState, hasLiveChildren } from "../crash-resume";
import { applyOwedChanged } from "../owed";
import { applyPriorities, type Priorities } from "../priorities";

export function createInbox(ctx: StoreCtx) {
  const { state, sessions, setSessions, setMeta, canonKey } = ctx;
  /** A short two-note chime for desktop notifications (no audio file to ship). */
  function chime() {
    try {
      const ctx = new AudioContext();
      const t = ctx.currentTime;
      for (const [i, f] of [880, 1320].entries()) {
        const o = ctx.createOscillator();
        const g = ctx.createGain();
        o.frequency.value = f;
        g.gain.setValueAtTime(0.0001, t + i * 0.12);
        g.gain.exponentialRampToValueAtTime(0.12, t + i * 0.12 + 0.02);
        g.gain.exponentialRampToValueAtTime(0.0001, t + i * 0.12 + 0.35);
        o.connect(g).connect(ctx.destination);
        o.start(t + i * 0.12);
        o.stop(t + i * 0.12 + 0.4);
      }
      setTimeout(() => void ctx.close(), 1000);
    } catch {
      /* no audio device */
    }
  }
  const MAX_INBOX = 200;
  function addInbox(item: Omit<InboxItem, "id" | "at" | "read">): string {
    const id = uid();
    ctx.deps.update((s) => {
      s.inbox = [{ ...item, id, at: Date.now(), read: false }, ...(s.inbox ?? [])].slice(0, MAX_INBOX);
    });
    return id;
  }

  function markInbox(id: string | "all", read = true) {
    ctx.deps.update((s) => {
      for (const i of s.inbox ?? []) if (id === "all" || i.id === id) i.read = read;
    });
  }

  function clearInbox() {
    ctx.deps.update((s) => (s.inbox = []));
  }

  const unreadInbox = () => (state.inbox ?? []).filter((i) => !i.read).length;

  /** The same popup at most once a minute. */
  const popupOnce = createRepeatGuard(60_000);

  /** Desktop notification (plus the optional chime) when the window is not looking at it, for what
   *  is worth interrupting the user (worthPopup); everything still lands in the inbox. */
  async function desktopNotify(title: string, body: string, kind: InboxItem["kind"]) {
    if (!state.settings.notifications || !worthPopup(kind, state.settings.notifyFinished)) return;
    if (!popupOnce(`${title}\n${body}`)) return;
    if (state.settings.notificationSound) chime();
    try {
      let ok = await isPermissionGranted();
      if (!ok) ok = (await requestPermission()) === "granted";
      if (ok) sendNotification({ title, body });
    } catch {
      /* notifications unavailable */
    }
  }

  /** A daemon from before API 12 does not classify status changes: this window does. Newer ones
   *  send `notify.event`, also while no window is open. */
  const legacyNotify = () => ctx.deps.daemonApi() > 0 && ctx.deps.daemonApi() < NOTIFY_API;

  async function maybeNotify(prev: SessionInfo | undefined, next: SessionInfo) {
    if (!prev || next.side) return;
    // A turn that ended (or a process that died) in an error, reported once when it happens.
    const failed = !!next.failed && !prev.failed;
    if (!failed) {
      if (prev.status !== "working") return;
      if (next.status !== "idle" && next.status !== "waiting") return;
    }
    const visible = document.hasFocus() && ctx.deps.isSessionVisible(next.id);
    if (visible) return;
    const project = state.projects.find((p) => p.id === next.project_id);
    const title = `${ctx.deps.sessionLabel(next)}${next.remote ? " @" + next.remote.dest : ""}${project ? " · " + project.name : ""}`;
    const kind = failed ? "error" : next.status === "waiting" ? "waiting" : "finished";
    const body = failed
      ? next.alive ? t("Stopped with an error") : t("Exited with code {code}", { code: next.exit_code ?? "" })
      : kind === "waiting" ? t("Needs your input") : t("Finished");
    addInbox({ kind, title, body, sessionId: next.id, projectId: next.project_id ?? undefined });
    await desktopNotify(title, body, kind);
  }

  /** An event from the daemon's single source: the inbox entry and the desktop notification.
   *  What a focused window already shows never arrives (the daemon knows through `ui.focus`). */
  function onNotifyEvent(ev: NotifyEvent) {
    const s = ev.session ? sessions[ev.session] : undefined;
    if (s?.side) return;
    const projectId = ev.project_id ?? s?.project_id ?? undefined;
    const project = state.projects.find((p) => p.id === projectId);
    const d = describeNotify(ev, { label: s ? ctx.deps.sessionLabel(s) : undefined, host: s?.remote?.dest, projectName: project?.name });
    addInbox({ kind: d.kind, title: d.title, body: d.body, sessionId: ev.session ?? undefined, projectId });
    void desktopNotify(d.title, d.body, d.kind);
  }

  function onDaemonEvent(msg: { event: string; params: any }) {
    const p = msg.params;
    switch (msg.event) {
      case "sub.request": {
        const r = toSubRequest(p);
        if (r && dispatchRequest({ type: "request", request: r })) ctx.deps.announceRequest(r, true);
        break;
      }
      case "sub.request_done":
        if (typeof p?.id === "string") {
          dispatchRequest({ type: "done", id: p.id });
          ctx.deps.requestGone(p.id);
        }
        break;
      case "session.updated": {
        const prev = sessions[p.id];
        // Read before the update below, which changes `prev` in place.
        const before = exitState(prev);
        setSessions(p.id, reconcile(p as SessionInfo));
        if (legacyNotify()) void maybeNotify(prev, p);
        // Background projects are not watched: an agent finishing a turn may have committed
        // or switched branch, so refresh that project's subtitle.
        if (prev?.status === "working" && p.status !== "working" && p.project_id) ctx.deps.refreshProjectInfo(p.project_id, 1000);
        if (prev?.alive && !p.alive) ctx.deps.handOverIfIdle();
        // Agents only: a shell or a command that opened sub-sessions and exits with an error is not run again.
        // Devin CLI crashes (`thoát ngang`) also auto-resume into their exact tracked session id with backoff.
        if (crashed(before, p) && isAgentKind(p.kind) && (hasLiveChildren(p.id, sessions) || (p.kind === "devin" && !p.side))) {
          ctx.deps.resumeAfterCrash(p);
        }
        break;
      }
      case "session.closed": {
        const s = ctx.deps.byHandle(p.handle);
        if (s) {
          // Closed by the agent that opened it (or by the daemon): the pane that showed it shows the session above it again,
          // without taking the keyboard. A close from the window (`closePane`) decides about its pane itself.
          const shown = !ctx.closingFromPane.delete(s.id) && ctx.deps.paneLocation(s.id);
          const back = shown && ctx.deps.familyFallback(s);
          setSessions(produce((m) => delete m[s.id]));
          ctx.deps.forgetPlace(s.id);
          if (shown && back) ctx.deps.updatePane(shown.projectId, shown.tabId, shown.paneId, { kind: back.chat ? "chat" : "terminal", sessionId: back.id });
          if (state.floating?.sessions.includes(s.id)) {
            ctx.deps.update((st) => {
              st.floating.sessions = st.floating.sessions.filter((x) => x !== s.id);
              if (st.floating.active === s.id) st.floating.active = st.floating.sessions[0] ?? null;
            });
          }
          if (state.recent?.some((r) => r.kind === "session" && r.id === s.id)) ctx.deps.update((st) => (st.recent = st.recent.filter((r) => !(r.kind === "session" && r.id === s.id))));
        }
        ctx.deps.handOverIfIdle();
        break;
      }
      case "session.resync": {
        const s = ctx.deps.byHandle(p.handle);
        if (s?.chat) {
          window.dispatchEvent(new CustomEvent("kelpie:chat-resync", { detail: s.id }));
          break;
        }
        const v = s && peekView(s.id);
        if (v && v.handle === p.handle) void v.attach(p.handle);
        break;
      }
      case "chat.resolved":
        // A phone (or the other window) answered the agent's request first.
        window.dispatchEvent(new CustomEvent("kelpie:chat-resolved", { detail: p }));
        break;
      // The daemon's queue of messages for a chat, and its offer of the next one to this window.
      case "chat.queue":
        window.dispatchEvent(new CustomEvent("kelpie:chat-queue", { detail: p }));
        break;
      case "chat.turn_ready":
        window.dispatchEvent(new CustomEvent("kelpie:chat-turn-ready", { detail: p }));
        break;
      case "meta.updated": {
        const m = p as WorkspaceMeta;
        setMeta(ctx.deps.metaKey(m.path), m.comment || m.status ? reconcile(m) : undefined!);
        // An agent moving its card (`kelpied worktree set --status`) moves it on the board.
        const project = state.projects.find((x) => canonKey(x) === ctx.deps.metaKey(m.path));
        if (project && m.status && project.status !== m.status) ctx.deps.update((s) => (s.projects.find((x) => x.id === project.id)!.status = m.status!));
        break;
      }
      case "notes.changed":
        ctx.deps.applyNotes(p.path, p.notes);
        break;
      case "owed.changed":
        if (typeof p.project === "string") applyOwedChanged(p.project, p.owed);
        break;
      case "policy.resources.changed":
        applyPriorities(p as Priorities);
        break;
      case "automation.ran": {
        if (legacyNotify()) {
          const title = t("Automation · {name}", { name: p.name });
          const body = p.error ? t("Failed: {error}", { error: p.error }) : t("Started");
          addInbox({ kind: p.error ? "error" : "automation", title, body, sessionId: p.session_id ?? undefined, projectId: (p.session_id && sessions[p.session_id]?.project_id) || undefined });
          void desktopNotify(title, body, p.error ? "error" : "automation");
        }
        window.dispatchEvent(new CustomEvent("kelpie:automations"));
        break;
      }
      case "notify.event":
        onNotifyEvent(p as NotifyEvent);
        break;
      case "resources.changed":
        // Read by lib/orchestrator.ts (the store must not import it: it imports the store's readers).
        window.dispatchEvent(new CustomEvent("kelpie:resources", { detail: p }));
        break;
      case "gate.holds":
        window.dispatchEvent(new CustomEvent("kelpie:holds", { detail: p }));
        break;
      case "usage.changed":
        // Read by lib/usage-ledger.ts (the store must not import it: it imports the store).
        window.dispatchEvent(new CustomEvent("kelpie:usage-changed", { detail: p }));
        break;
      case "resources.pressure":
        // Read by lib/resource-pressure.ts (the store must not import it: it imports the store).
        window.dispatchEvent(new CustomEvent("kelpie:pressure", { detail: p }));
        break;
      case "page.open":
        // Read by lib/agent-web-pages.ts (the store must not import it: it imports the store).
        window.dispatchEvent(new CustomEvent("kelpie:open-page", { detail: p }));
        break;
      case "mobile.session_started": {
        // A phone started an agent here: said, and kept in Activity. The session is in the sidebar; it opens in a tab only when asked (Show).
        const text = ctx.deps.addPhoneStart(p.name, p.id, p.kind, p.project_id);
        ctx.deps.notify(text, { label: t("Show"), run: () => ctx.deps.revealSession(p.id) }, 10000);
        // And by the operating system when the window is not looking, as the person's notification settings allow.
        if (!document.hasFocus()) void desktopNotify(text, ctx.deps.PHONE_START_BODY(), "phone");
        // Its audit line went in before this was sent: reading the log back later does not show it again.
        ctx.deps.update((s) => (s.phoneStartsSeen = Math.max(s.phoneStartsSeen ?? 0, Date.now())));
        break;
      }
      case "scheduled.updated":
        // Read by lib/limits.ts (the store must not import it: it imports the store).
        window.dispatchEvent(new CustomEvent("kelpie:scheduled", { detail: p }));
        break;
      case "automation.changed":
        window.dispatchEvent(new CustomEvent("kelpie:automations"));
        break;
      case "session.turn":
        // Read by lib/session-usage.ts (the store must not import it: it imports the store).
        window.dispatchEvent(new CustomEvent("kelpie:session-turn", { detail: p }));
        break;
      case "checkpoint.updated":
        window.dispatchEvent(new CustomEvent("kelpie:checkpoint", { detail: p }));
        break;
      case "checkpoint.disabled":
        // Said once per repository (the daemon remembers it).
        ctx.deps.notify(t("Turn snapshots are off for {repo}: they took over a second, twice in a row. Turn them on again in the Turns panel.", { repo: p.repo }));
        break;
      case "session.clipboard": {
        // OSC 52: only the terminal the user is looking at may set the clipboard, and we say so.
        const s = ctx.deps.byHandle(p.handle);
        if (s && document.hasFocus() && ctx.deps.isSessionVisible(s.id) && typeof p.text === "string") {
          void writeText(p.text);
          ctx.deps.notify(t("Clipboard set by {name}", { name: ctx.deps.sessionLabel(s) }));
        }
        break;
      }
    }
  }

  return { addInbox, markInbox, clearInbox, unreadInbox, popupOnce, desktopNotify, legacyNotify, maybeNotify, onNotifyEvent, onDaemonEvent };
}
