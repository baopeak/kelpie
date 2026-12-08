// Forking a conversation: a new session that continues a copy of another session's
// conversation (Claude's `--fork-session`, Codex's `fork`). The daemon owns the launch flags
// and the lineage (`forked_from` on the spec, daemon API 63); this module decides what the
// menu may offer and starts the fork.
import { store, sessionLabel } from "./store";
import { createSession, gitStatus } from "./ipc";
import { presetFor, kindInfo } from "./agents";
import { createAgentWorktree } from "./worktrees";
import { t } from "./i18n";
import { uid } from "./platform";
import { forkChat, ownEnv } from "../chat/mode-switch";
import type { SessionInfo } from "./types";

/** Daemon API that carries `fork_from` / `forked_from` and reports `fork` on presets. */
export const FORK_API = 63;

/** Why `s` cannot be forked right now, or null when it can. `latest`: the click was on the
 *  conversation's latest turn (a fork copies everything up to there); `worktree`: the fork
 *  would go into a new worktree. */
export function forkBlocker(s: SessionInfo, opts: { latest: boolean; worktree: boolean }): string | null {
  if (store.daemonApi() < FORK_API) return t("Update Kelpie's session daemon to fork conversations");
  if (s.remote) return t("Not available for sessions on another machine");
  if (!presetFor(s.kind)?.fork) return t("{agent} cannot fork a conversation", { agent: kindInfo(s.kind).label });
  if (!s.agent_session_id || s.agent_session_id === "latest") return t("Finish one turn first: the conversation id is not known yet");
  if (!opts.latest) return t("Forks copy the whole conversation, up to its latest turn");
  if (opts.worktree) {
    const src = store.state.projects.find((p) => p.id === s.project_id);
    if (!src || src.remote || store.projectInfo[src.id]?.is_repo !== true) return t("Not a git repository");
    if (src.parentId && !store.projectInfo[src.id]?.branch) return t("The worktree is on a detached HEAD");
  }
  return null;
}

export interface ForkMenuItem {
  label: string;
  run: () => void;
  disabled?: boolean;
  title?: string;
}

/** The two fork entries of a context menu, disabled with the reason when a fork cannot start. */
export function forkMenuItems(s: SessionInfo, latest: boolean): ForkMenuItem[] {
  const item = (where: "here" | "worktree", label: string, enabledTitle: string | null): ForkMenuItem => {
    const blocker = forkBlocker(s, { latest, worktree: where === "worktree" });
    return {
      label,
      disabled: !!blocker,
      title: blocker ?? enabledTitle ?? undefined,
      run: () => void forkSession(s, where),
    };
  };
  return [
    item("here", t("Fork here"), s.chat && s.kind === "codex" ? t("Opens in the terminal view") : null),
    item("worktree", t("Fork into a new worktree"), t("Uncommitted changes are not copied")),
  ];
}

/** Starts the fork: a session of the same agent continuing a copy of `s`'s conversation, in
 *  the same folder ("here") or in a new worktree of the repository. */
export async function forkSession(s: SessionInfo, where: "here" | "worktree") {
  const name = t("{name} (fork)", { name: sessionLabel(s) });
  let projectId = s.project_id ?? undefined;
  let cwd = s.cwd;
  let worktreeCreated = false;
  try {
    if (where === "worktree") {
      const src = store.state.projects.find((p) => p.id === s.project_id);
      const repo = src && (src.parentId ? store.state.projects.find((p) => p.id === src.parentId) : src);
      if (!src || !repo) throw new Error(t("Not a git repository"));
      // A fork of a session in a worktree branches from that worktree's branch; otherwise from the repository's HEAD.
      const base = src.parentId ? store.projectInfo[src.id]?.branch ?? undefined : undefined;
      const worktree = await createAgentWorktree(repo, `fork ${sessionLabel(s)}`, s.kind, base);
      worktreeCreated = true;
      projectId = worktree.id;
      cwd = worktree.path;
    }
    if (!projectId) throw new Error(t("Not a git repository"));
    let info: SessionInfo | undefined;
    if (s.chat && s.kind === "claude") {
      info = await forkChat(s, { cwd, projectId, name });
    } else {
      // A Codex chat cannot fork in chat view: the fork opens in the terminal with the profile's flags.
      const args = s.chat && s.kind === "codex" ? store.profileLaunch("codex").args : s.args;
      info = await createSession({ kind: s.kind, cwd, project_id: projectId, name, args, env: ownEnv(s), fork_from: s.id, cols: 120, rows: 32 });
      store.setSessions(info.id, info);
      store.placePane(projectId, { id: uid(), kind: "terminal", sessionId: info.id }, "tab");
    }
    store.switchProject(projectId);
    if (where === "worktree") {
      const status = await gitStatus(s.cwd).catch(() => null);
      if (status?.files.length) store.notify(t("Uncommitted changes in {name} were not copied to the new worktree.", { name: sessionLabel(s) }), undefined, 8000);
    }
    return info;
  } catch (e) {
    const note = worktreeCreated ? ` ${t("The new worktree was created and is kept.")}` : "";
    store.notify(t("Could not fork: {error}", { error: String(e) }) + note, undefined, 8000);
  }
}

/** The session a fork was copied from: the recorded session, else whichever session now
 *  carries that conversation (a view switch replaces the session), else nothing. */
export function forkOrigin(s: SessionInfo): SessionInfo | undefined {
  const ff = s.forked_from;
  if (!ff) return undefined;
  return store.sessions[ff.session] ?? Object.values(store.sessions).find((o) => o.agent_session_id === ff.conversation);
}
