import type { StoreCtx } from "./context";
import { createMemo, createSignal } from "solid-js";
import { reconcile } from "solid-js/store";
import * as ipc from "../ipc";
import { NEW_SESSION_API } from "../attention";
import { loadMissedPhoneStarts, PHONE_STARTS_READ, type AuditRead } from "../phone-starts";
import { t } from "../i18n";
import { kindInfo } from "../agents";
import { SessionInfo } from "../types";
import { SUB_SESSIONS_API, buildSessionTree, dispatchRequest, folderName, setSubPolicy, subRequests, toSubPolicy, toSubRequest, type SubRequest } from "../sub-sessions";
import { OWED_API, replaceOwed } from "../owed";
import { PRIORITY_API, applyPriorities, loadPriorities } from "../priorities";

export function createSessions(ctx: StoreCtx) {
  const { state, sessions, setSessions, setSessionsKnown } = ctx;
  const byHandle = (handle: number) => Object.values(sessions).find((s) => s.handle === handle);

  async function refreshSessions() {
    const list = await ipc.listSessions();
    const map: Record<string, SessionInfo> = {};
    for (const s of list) map[s.id] = s;
    setSessions(reconcile(map));
    setSessionsKnown(true);
    // Places kept for sessions the daemon no longer has go (the list is its whole list).
    const kept = state.sessionSince;
    if (kept && ctx.deps.canPersist() && Object.keys(kept).some((id) => !map[id])) {
      ctx.deps.update((st) => {
        for (const id of Object.keys(st.sessionSince ?? {})) if (!map[id]) delete st.sessionSince![id];
      });
    }
  }

  // ---------- the order of sessions ----------
  /** Where a session sorts among its project's (and among its parent's children): its creation time, or, for one that took over
   *  another's conversation (a switch between terminal and chat), the place of the session it replaced. Nothing else moves a
   *  session: not its activity, its status, the panes that show it, or the sessions opened after it. */
  const sessionSince = (s: SessionInfo) => state.sessionSince?.[s.id] ?? s.created_at;

  /** Session `toId` takes over `fromId`'s conversation: it keeps `fromId`'s place. Called before `toId` is listed, so its row
   *  never shows at the bottom first. */
  function inheritPlace(fromId: string, toId: string) {
    const from = sessions[fromId];
    if (!from || fromId === toId) return;
    const since = sessionSince(from);
    setTakeovers((m) => ({ ...m, [toId]: fromId }));
    ctx.deps.update((st) => {
      st.sessionSince = { ...(st.sessionSince ?? {}), [toId]: since };
    });
  }

  /** The place kept for `id` goes (the session it was kept for was never created, or closed). */
  function forgetPlace(id: string) {
    if (Object.entries(takeovers()).some(([to, from]) => to === id || from === id)) {
      setTakeovers((m) => Object.fromEntries(Object.entries(m).filter(([to, from]) => to !== id && from !== id)));
    }
    if (state.sessionSince?.[id] !== undefined) ctx.deps.update((st) => void delete st.sessionSince![id]);
  }

  /** The session `fromId` is no longer being replaced (it stayed listed: its close failed): its row stops sharing the new
   *  session's place. */
  function endTakeover(fromId: string) {
    if (Object.values(takeovers()).includes(fromId)) {
      setTakeovers((m) => Object.fromEntries(Object.entries(m).filter(([, from]) => from !== fromId)));
    }
  }

  /** Switches between terminal and chat under way: the new session's id and the id of the session it replaces, while both are
   *  listed. For that moment only one of the two has the pane (first the old, then the new), so the sidebar gives both its place
   *  and neither row jumps. Kept in memory only: a switch ends with the old session closed. */
  const [takeovers, setTakeovers] = createSignal<Record<string, string>>({});

  // ---------- sub-sessions ----------
  /** Which sessions nest under which, children in their stable order. Read only through `parent`, the ids and the order, so a
   *  status tick re-runs nothing here. */
  const sessionTree = createMemo(() => buildSessionTree(Object.values(sessions).filter((s) => !s.side), sessionSince));

  /** Inbox entry of each open request, to mark it read when the request is gone. */
  const requestInbox = new Map<string, string>();
  /** The Activity entries of requests still open: the panel lists the request itself, so it does not list these as well. */
  const [pendingEntries, setPendingEntries] = createSignal<string[]>([]);

  /** An open request is in the Activity feed (kept when the window is hidden or closed); `notifyUser` also raises a desktop
   *  notification when the window is not looking. */
  function announceRequest(r: SubRequest, notifyUser: boolean) {
    if (requestInbox.has(r.id)) return;
    const asker = sessions[r.session];
    const who = asker ? ctx.deps.sessionLabel(asker) : r.from_label || t("A session");
    const title = t("{name} wants to open a sub-session", { name: who });
    const body = [kindInfo(r.agent).label, folderName(r.cwd), r.worktree ? t("new worktree") : "", r.skips_prompts ? t("runs without asking") : ""].filter(Boolean).join(" · ") + (r.task ? ` — ${r.task.replace(/\s+/g, " ").slice(0, 120)}` : "");
    const item = ctx.deps.addInbox({ kind: "waiting", title, body, sessionId: asker?.id, projectId: asker?.project_id ?? undefined });
    requestInbox.set(r.id, item);
    setPendingEntries((l) => [...l, item]);
    if (notifyUser && !document.hasFocus()) void ctx.deps.desktopNotify(title, body, "waiting");
  }

  function requestGone(id: string) {
    const item = requestInbox.get(id);
    requestInbox.delete(id);
    if (item) {
      ctx.deps.markInbox(item);
      setPendingEntries((l) => l.filter((x) => x !== item));
    }
  }

  /** The requests open now and the policy, read when the window connects (a request asked while it was away is still open). */
  async function loadSubState() {
    if (ctx.deps.daemonApi() < SUB_SESSIONS_API) {
      setSubPolicy(null);
      return;
    }
    const asked = Date.now();
    const [pending, policy] = await Promise.all([ipc.subPending().catch(() => null), ipc.policyGet().catch(() => null)]);
    setSubPolicy(toSubPolicy(policy));
    if (!pending) return;
    const list = pending.map(toSubRequest).filter((r): r is SubRequest => !!r);
    // A request that came while the question was on its way is newer than the list: kept.
    dispatchRequest({ type: "replace", list, keepFrom: asked });
    for (const r of list) announceRequest(r, true);
    // Requests the list left out are over (timed out, or the daemon restarted): their Activity entries are read.
    for (const id of [...requestInbox.keys()]) if (!subRequests().some((r) => r.id === id)) requestGone(id);
  }

  /** The ranking of work, read when the window connects (an older daemon has none). */
  async function loadPriorityState() {
    if (ctx.deps.daemonApi() < PRIORITY_API) return applyPriorities(null);
    const p = await loadPriorities().catch(() => null);
    if (p) applyPriorities(p);
  }

  /** The checks still owed, read when the window connects (an older daemon has none). */
  async function loadOwed() {
    if (ctx.deps.daemonApi() < OWED_API) {
      replaceOwed([]);
      return;
    }
    const list = await ipc.owedList().catch(() => null);
    if (list) replaceOwed(list);
  }

  /** What a phone's start says under its title, in Activity and in the desktop notification. */
  const PHONE_START_BODY = () => t("Started from a phone with this computer's settings for the agent.");

  /** A phone's start in Activity: "{phone} started {agent} in {project}", which it opens. `what` is the audit log's own words, for a start
   *  whose session is gone by now (its agent and project are no longer known here). Returns the title. */
  function addPhoneStart(phone: string | undefined, sessionId: string | undefined, kind: string | undefined, projectId: string | null | undefined, what?: string): string {
    const project = state.projects.find((x) => x.id === projectId);
    const who = phone || t("A phone");
    const title =
      kind || !what
        ? t("{phone} started {agent} in {project}", { phone: who, agent: kindInfo(kind ?? "").label, project: project?.name ?? t("a project") })
        : t("{phone} started {what}", { phone: who, what });
    ctx.deps.addInbox({ kind: "phone", title, body: PHONE_START_BODY(), sessionId, projectId: projectId ?? undefined });
    return title;
  }

  /** Starts by phones while no window was open (the live notice reaches an open one only): read back from the phones' audit log when the
   *  window connects, each put in Activity once, without a popup. `seen` is the remembered time as it was when the window connected. */
  async function loadPhoneStarts(seen: number | undefined) {
    if (ctx.deps.daemonApi() < NEW_SESSION_API) return;
    await loadMissedPhoneStarts(seen, {
      audit: () => ipc.daemon<AuditRead>("mobile.audit", { ...PHONE_STARTS_READ }).catch(() => null),
      names: async () => {
        const status = await ipc.daemon<{ devices?: { id: string; name: string }[] }>("mobile.status").catch(() => null);
        return (id) => status?.devices?.find((d) => d.id === id)?.name;
      },
      shown: () => new Set((state.inbox ?? []).filter((i) => i.kind === "phone" && i.sessionId).map((i) => i.sessionId!)),
      add: (s, phone) => {
        const session = s.sessionId ? sessions[s.sessionId] : undefined;
        addPhoneStart(phone, s.sessionId, session?.kind, session?.project_id, s.what);
      },
      cutOff: () =>
        ctx.deps.addInbox({
          kind: "phone",
          title: t("Phones may have started more sessions than Activity lists"),
          body: t("Some sessions phones started while Kelpie was closed may not be listed here. See Settings → Mobile → What phones did."),
        }),
      remember: (newest) => ctx.deps.update((st) => (st.phoneStartsSeen = Math.max(st.phoneStartsSeen ?? 0, newest))),
    });
  }

  return { byHandle, refreshSessions, sessionSince, inheritPlace, forgetPlace, endTakeover, takeovers, setTakeovers, sessionTree, requestInbox, pendingEntries, setPendingEntries, announceRequest, requestGone, loadSubState, loadPriorityState, loadOwed, PHONE_START_BODY, addPhoneStart, loadPhoneStarts };
}
