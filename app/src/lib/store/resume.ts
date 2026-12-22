import type { StoreCtx } from "./context";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { normPath } from "../platform";
import { isAgentKind } from "../agents";
import { accountHomes, sessionHome } from "../accounts";
import { SessionInfo } from "../types";
import { CrashResumes, chatResumable, hasLiveChildren, resumeKey } from "../crash-resume";

export function createResume(ctx: StoreCtx) {
  const { state, sessions } = ctx;
  /** Set by chat/mode-switch.ts: starts a chat front-end resuming a stopped chat session. */
  let chatResumer: ((s: SessionInfo) => Promise<void>) | null = null;
  const setChatResumer = (fn: (s: SessionInfo) => Promise<void>) => (chatResumer = fn);
  const resuming = new Set<string>();

  /** The conversation a stopped Claude / Codex / OMP session was in when it never reported its
   *  id (Codex does so only after a turn): the newest transcript of that folder written since
   *  the session started that no other session owns. */
  async function findConversation(s: SessionInfo): Promise<string | null> {
    // Transcripts read here are this computer's: a session on a host resumes by re-attaching to
    // its tmux instead.
    if (!["claude", "codex", "omp"].includes(s.kind) || s.remote) return null;
    const [items, folder] = await Promise.all([ipc.agentHistoryList(false, accountHomes()).catch(() => []), ipc.canonicalPath(s.cwd).catch(() => s.cwd)]);
    const owned = new Set(Object.values(sessions).map((x) => x.agent_session_id).filter(Boolean));
    const home = sessionHome(s) ?? null;
    const hit = items
      .filter((h) => h.agent === s.kind && (h.home ?? null) === home && normPath(h.folder) === normPath(folder) && h.updated_at >= s.created_at - 5000 && !owned.has(h.id))
      .sort((a, b) => b.updated_at - a.updated_at)[0];
    return hit?.id ?? null;
  }

  /** Restarts a stopped session. Agents continue their conversation; chat sessions get a new
   *  chat front-end in the same pane. */
  async function resumeSession(id: string) {
    const s = sessions[id];
    if (!s || s.alive || resuming.has(id)) return;
    resuming.add(id);
    try {
      if (s.chat) {
        await chatResumer?.(s);
        return;
      }
      if (!s.agent_session_id && isAgentKind(s.kind)) {
        const conv = await findConversation(s);
        if (conv) await ipc.daemon("session.update", { handle: s.handle, agent_session_id: conv }).catch(() => {});
      }
      await ipc.daemon("session.restart", { handle: s.handle });
    } catch (e) {
      ctx.deps.notify(t("Could not resume {name}: {error}", { name: ctx.deps.sessionLabel(s), error: String(e) }));
    } finally {
      resuming.delete(id);
    }
  }

  const crashResumes = new CrashResumes();
  /** The pending resume of each conversation: a new crash (after a resume by hand) replaces it. */
  const crashTimers = new Map<string, ReturnType<typeof setTimeout>>();

  /** `s` crashed while sub-sessions it opened still run (or a Devin CLI session crashed unexpectedly): resumed after a
   *  pause, a few times at most (`crash-resume.ts`). A chat is resumed in a new chat session, which takes over its
   *  sub-sessions and the reports waiting for it. */
  function resumeAfterCrash(s: SessionInfo) {
    const withSubs = hasLiveChildren(s.id, sessions);
    // A terminal agent needs its conversation's id too (or an agent that resumes the folder's latest): else it would be guessed.
    if (s.chat ? !chatResumable(s) : !ctx.deps.resumable(s)) {
      if (withSubs) {
        ctx.deps.notify(t("{name} stopped with an error while its sub-sessions run: resume it to read their reports", { name: ctx.deps.sessionLabel(s) }), undefined, 10_000);
      }
      return;
    }
    const key = resumeKey(s);
    clearTimeout(crashTimers.get(key));
    crashTimers.delete(key);
    const delay = crashResumes.next(key, Date.now());
    if (delay === null) {
      ctx.deps.notify(t("{name} stopped with an error again: it is no longer resumed by itself", { name: ctx.deps.sessionLabel(s) }), undefined, 10_000);
      return;
    }
    const n = Math.round(delay / 1000);
    ctx.deps.notify(
      withSubs
        ? t("{name} stopped with an error while its sub-sessions run: resuming it in {n} s", { name: ctx.deps.sessionLabel(s), n })
        : t("{name} stopped with an error: resuming it in {n} s", { name: ctx.deps.sessionLabel(s), n }),
      undefined,
      8000,
    );
    crashTimers.set(key, setTimeout(() => {
      crashTimers.delete(key);
      // Still stopped, still eligible, and not stopped since by a daemon restart (resumed per the setting).
      const now = sessions[s.id];
      if (now && !now.alive && !now.interrupted && !now.switching && (hasLiveChildren(s.id, sessions) || (now.kind === "devin" && !now.side))) {
        void resumeSession(s.id);
      }
    }, delay));
  }

  /** Sessions the daemon restored after it stopped while they ran (reboot, update, crash):
   *  resume them when shown, all now, or leave them for the Resume button. */
  function resumeInterrupted() {
    const mode = state.settings.resumeSessions ?? "shown";
    const ids = Object.values(sessions).filter((s) => s.interrupted && !s.alive && !s.side).map((s) => s.id);
    if (!ids.length || mode === "off") return;
    if (mode === "all") {
      // Staggered: twenty agents starting in the same instant fight over disk and CPU.
      ids.forEach((id, i) => setTimeout(() => void resumeSession(id), i * 400));
      ctx.deps.notify(ids.length === 1 ? t("Resuming {n} session stopped by a restart", { n: ids.length }) : t("Resuming {n} sessions stopped by a restart", { n: ids.length }));
      return;
    }
    ctx.deps.update((st) => (st.hibernated = [...new Set([...(st.hibernated ?? []), ...ids])]));
    ctx.deps.wakeVisible();
  }

  return { setChatResumer, findConversation, resumeSession, resumeAfterCrash, resumeInterrupted };
}
