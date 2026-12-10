import type { StoreCtx } from "./context";
import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import * as ipc from "../ipc";
import { olderVersion } from "../version";
import { ANSWER_API, nextWaiting, setAnswering } from "../attention";
import { t } from "../i18n";
import { RecentItem, ReviewNote } from "../types";
import { confirmDialog } from "../confirm-dialog";
import { createHandOver, type ShutdownAnswer } from "../hand-over";
import { priorities, weightOf } from "../priorities";

export function createRecents(ctx: StoreCtx) {
  const { state, sessions, setOverlay, setProjectInfo } = ctx;
  const MAX_RECENT = 40;
  function recordRecent(kind: RecentItem["kind"], id: string, projectId: string) {
    ctx.deps.update((s) => {
      // A file's id is project-relative, so the project is part of its identity.
      const same = (r: RecentItem) => r.kind === kind && r.id === id && r.projectId === projectId;
      s.recent = [{ kind, id, projectId, at: Date.now() }, ...(s.recent ?? []).filter((r) => !same(r))].slice(0, MAX_RECENT);
    });
  }

  // Branch summaries: debounced and single-flight per project. Watcher events arrive every
  // ~150 ms while an agent writes files; each would otherwise queue a `git status`.
  const infoJobs = new Map<string, { timer: number; running: boolean; again: boolean }>();
  function refreshProjectInfo(projectId: string, delay = 300) {
    let job = infoJobs.get(projectId);
    if (!job) infoJobs.set(projectId, (job = { timer: 0, running: false, again: false }));
    clearTimeout(job.timer);
    job.timer = window.setTimeout(() => void runProjectInfo(projectId), delay);
  }
  async function runProjectInfo(projectId: string) {
    const job = infoJobs.get(projectId)!;
    if (job.running) {
      job.again = true;
      return;
    }
    const p = state.projects.find((x) => x.id === projectId);
    if (!p) return;
    job.running = true;
    try {
      const info = await ipc.gitBranchInfo(p.path).catch(() => null);
      if (info && state.projects.some((x) => x.id === projectId)) setProjectInfo(projectId, reconcile(info));
    } finally {
      job.running = false;
      if (job.again) {
        job.again = false;
        void runProjectInfo(projectId);
      }
    }
  }

  /** The connected daemon is from an older release: it keeps serving the sessions it runs (an
   *  update never stops them) and hands over to this release's daemon once none is running. */
  let olderDaemon = false;
  /** The older daemon lacks a security fix this release made: ask until the user switches. */
  const [daemonNeedsSwitch, setDaemonNeedsSwitch] = createSignal(false);
  /** The connected daemon's API level: features needing newer RPCs hide on an older daemon. */
  const [daemonApi, setDaemonApi] = createSignal(0);
  /** The daemon program: the `kelpied` an agent is told to run (`kelpied review add …`). */
  const [daemonExe, setDaemonExe] = createSignal<string | null>(null);
  /** Review notes the daemon keeps (API 13), by `metaKey` of the worktree folder. */
  const [daemonNotes, setDaemonNotes] = createStore<Record<string, ReviewNote[]>>({});
  /** The key the daemon files each project's notes under (its worktree's folder), by project id. */
  const [noteKeys, setNoteKeys] = createStore<Record<string, string>>({});

  /** File transfers the old daemon still copies: a hand-over (an update) waits for them. 0 when none, or unknown. */
  const [handOverHeldFor, setHandOverHeldFor] = createSignal(0);
  const runningTransfers = () => ipc.daemon<{ transfers?: number }>("daemon.info", {}).then((i) => i.transfers ?? 0).catch(() => 0);
  /** The wait for those transfers, tied to the daemon connection it started on (see `hand-over.ts`). */
  const handOver = createHandOver({
    transfers: runningTransfers,
    shutdown: (when) => ipc.daemon<ShutdownAnswer>("daemon.shutdown", when === "idle" ? { kill_sessions: false, if_idle: true } : { kill_sessions: false, if_no_transfers: true }),
    setHeld: setHandOverHeldFor,
    idleAgain: () => handOverIfIdle(),
    handedOver: () => {
      olderDaemon = false;
      setDaemonNeedsSwitch(false);
    },
  });

  async function switchDaemon() {
    if (!(await confirmDialog(t("Switch to the new session daemon now? Running sessions stop for a moment; agents that can resume continue their conversation.")))) return;
    const transfers = await runningTransfers();
    if (transfers && !(await confirmDialog(t("{n} file transfers are running. Switch anyway? They stop and show Interrupted, with Resume, on the new daemon. Cancel waits until they have finished.", { n: transfers })))) {
      ctx.deps.notify(t("The session daemon switches once {n} file transfers have finished", { n: transfers }), { label: t("Switch now"), run: () => void switchDaemon() });
      return handOver.switchWhenFinished(transfers);
    }
    // Switch anyway: whatever waited is over.
    handOver.reset();
    olderDaemon = false;
    setDaemonNeedsSwitch(false);
    void ipc.daemon("daemon.shutdown", { kill_sessions: false }).catch(() => {});
  }

  /** Updates keep the daemon — and every session — running; the updated app connects to it.
   *  An older daemon is replaced as soon as no session runs on it, or now if the user asks (it
   *  stops gracefully: sessions come back interrupted and agents resume their conversation; the
   *  app starts the new daemon on its own). */
  async function checkDaemonApi() {
    olderDaemon = false;
    setDaemonNeedsSwitch(false);
    // A new connection (another daemon, or the same one again): a wait for the previous one's transfers is over.
    handOver.reset();
    clearTimeout(handOverTimer);
    const [info, app] = await Promise.all([ipc.daemon<{ api?: number; version?: string; security?: number; exe?: string }>("daemon.info", {}), ipc.platformInfo()]).catch(() => [null, null]);
    // A daemon that predates API levels says none: level 1.
    setDaemonApi(info ? info.api ?? 1 : 0);
    setDaemonExe(info?.exe ?? null);
    // Only an older daemon: a dev app and an installed Kelpie may share one, and must not keep
    // offering to restart each other's.
    if (!info || !app || ((info.api ?? 1) >= app.api && !(info.version && olderVersion(info.version, app.version)))) return;
    olderDaemon = true;
    handOverIfIdle();
    const fix = (info.security ?? 1) < app.security;
    setDaemonNeedsSwitch(fix);
    ctx.deps.notify(
      fix
        ? t("The session daemon from Kelpie {version} lacks a security fix in this release. Switch when you can: running sessions stop for a moment and agents resume.", { version: info.version ?? "?" })
        : t("Your sessions keep running on the session daemon from Kelpie {version}; the new one takes over once they have all stopped.", { version: info.version ?? "?" }),
      { label: t("Switch now"), run: () => void switchDaemon() },
      15000,
    );
  }

  /** The quick-answer popover for session `id` (daemons that can answer safely); otherwise the
   *  session itself. */
  function openAnswer(id: string) {
    const s = sessions[id];
    if (s && !s.chat && daemonApi() >= ANSWER_API && s.waiting_since) {
      setAnswering(id);
      setOverlay("answer");
    } else ctx.deps.revealSession(id);
  }

  /** Shows the session that has waited longest on the user, then the next one on each call. */
  function revealNextWaiting() {
    const next = nextWaiting(Object.values(sessions), lastWaitingShown, (id) => weightOf(priorities(), id));
    if (!next) return ctx.deps.notify(t("No session is waiting for you"));
    lastWaitingShown = next.id;
    ctx.deps.revealSession(next.id);
  }
  let lastWaitingShown: string | null = null;

  /** Replaces an older daemon once nothing runs on it. A session can be down for a moment
   *  (restarted to keep its conversation, switched between terminal and chat, resumed at start),
   *  so it waits for things to settle and asks the daemon itself rather than trusting this
   *  window's list; `if_idle` lets newer daemons refuse when something started meanwhile. */
  let handOverTimer: ReturnType<typeof setTimeout> | undefined;
  function handOverIfIdle() {
    if (!olderDaemon) return;
    clearTimeout(handOverTimer);
    handOverTimer = setTimeout(async () => {
      if (!olderDaemon) return;
      const list = await ipc.listSessions().catch(() => null);
      if (!list || list.some((s) => s.alive)) return;
      // File transfers hold it too: the old daemon would cut them off.
      const transfers = await runningTransfers();
      if (!olderDaemon) return;
      if (transfers) {
        if (!handOverHeldFor()) ctx.deps.notify(t("The new session daemon takes over once {n} file transfers have finished", { n: transfers }), { label: t("Switch now"), run: () => void switchDaemon() });
        return handOver.wait(transfers);
      }
      // Refused when a session or a transfer started meanwhile: a session asks again when it changes, a transfer is waited for.
      void handOver.handOver("idle");
    }, 10_000);
  }

  return { recordRecent, infoJobs, refreshProjectInfo, runProjectInfo, daemonNeedsSwitch, setDaemonNeedsSwitch, daemonApi, setDaemonApi, daemonExe, setDaemonExe, daemonNotes, setDaemonNotes, noteKeys, setNoteKeys, handOverHeldFor, setHandOverHeldFor, runningTransfers, handOver, switchDaemon, checkDaemonApi, openAnswer, revealNextWaiting, handOverIfIdle };
}
