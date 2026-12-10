import type { StoreCtx } from "./context";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { allPanes } from "../layout";
import { CORE_AGENTS, isAgentKind, presetFor } from "../agents";
import { SessionInfo } from "../types";

export function createHibernation(ctx: StoreCtx) {
  const { state, sessions, connected } = ctx;
  /** Agents that can be stopped and later resumed into the same conversation. */
  function resumable(s: SessionInfo) {
    if (s.side || s.chat || !isAgentKind(s.kind)) return false;
    if (s.agent_session_id) return true;
    return !CORE_AGENTS.includes(s.kind) && !!presetFor(s.kind)?.resume_latest;
  }

  /** Hibernated while on screen (sleeping the open project): they wake only once the user has
   *  looked away and come back, not at once. */
  const sleptInView = new Set<string>();

  async function hibernateSessions(ids: string[]) {
    for (const id of ids) if (ctx.deps.isSessionVisible(id)) sleptInView.add(id);
    const stopped: string[] = [];
    for (const id of ids) {
      const s = sessions[id];
      if (!s?.alive) continue;
      await ipc.daemon("session.kill", { handle: s.handle }).then(() => stopped.push(id), () => {});
    }
    if (stopped.length) ctx.deps.update((st) => (st.hibernated = [...new Set([...(st.hibernated ?? []), ...stopped])]));
    return stopped.length;
  }

  /** Stops a worktree's running agents; they resume when the worktree is opened again. */
  async function sleepProject(projectId: string) {
    const ids = Object.values(sessions).filter((s) => s.project_id === projectId && s.alive && resumable(s)).map((s) => s.id);
    const n = await hibernateSessions(ids);
    ctx.deps.notify(n === 0 ? t("No resumable agents running here") : n === 1 ? t("{n} agent stopped; it resumes when you open this worktree", { n }) : t("{n} agents stopped; they resume when you open this worktree", { n }));
  }

  /** Periodic pass: finished agents in background projects, idle for the configured time. */
  function hibernateIdle() {
    if (!state.settings.hibernate) return;
    const limit = Math.max(1, state.settings.hibernateMinutes ?? 30) * 60_000;
    const now = Date.now();
    const ids = Object.values(sessions)
      .filter((s) => s.alive && s.status === "idle" && resumable(s) && s.project_id !== state.activeProject && !ctx.deps.isSessionVisible(s.id))
      .filter((s) => s.last_activity > 0 && now - s.last_activity >= limit)
      .map((s) => s.id);
    if (ids.length) void hibernateSessions(ids);
  }

  /** Resumes hibernated sessions that are on screen. */
  function wakeVisible() {
    const pid = state.activeProject;
    const tab = pid ? ctx.deps.activeTab(pid) : undefined;
    if (!tab || !connected() || !(state.hibernated ?? []).length) return;
    const shown = new Set(allPanes(tab.root).map((p) => p.sessionId).filter((id): id is string => !!id && state.hibernated.includes(id)));
    if (state.floating?.open && state.floating.active && state.hibernated.includes(state.floating.active)) shown.add(state.floating.active);
    for (const id of [...sleptInView]) if (!shown.has(id)) sleptInView.delete(id);
    for (const id of shown) {
      const s = sessions[id];
      if (!s) {
        ctx.deps.update((st) => (st.hibernated = st.hibernated.filter((x) => x !== id)));
        continue;
      }
      // Still stopping (re-checked when `alive` flips), or slept while being looked at.
      if (s.alive || sleptInView.has(id)) continue;
      ctx.deps.update((st) => (st.hibernated = st.hibernated.filter((x) => x !== id)));
      void ctx.deps.resumeSession(id);
    }
  }

  return { resumable, hibernateSessions, sleepProject, hibernateIdle, wakeVisible };
}
