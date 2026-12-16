// Multi-Agent Prompt Broadcast (inspired by muxel / Chloe / Orca): fan out a single prompt to
// multiple live terminal and chat sessions across a project, its worktrees, or all projects, with
// safety defaults for waiting prompts and shells.
import { isAgentKind } from "./agents";
import { visibleSessions } from "./session-visibility";
import type { Project, SessionInfo } from "./types";

export type BroadcastScope = "project" | "repo" | "all";
export type BroadcastFilter = "all" | "agents" | "shells" | "idle";

export interface BroadcastTarget {
  session: SessionInfo;
  id: string;
  label: string;
  projectId: string | null;
  projectName: string;
  isAgent: boolean;
  isChat: boolean;
  isWaiting: boolean;
  isWorking: boolean;
}

export interface BroadcastOutcome {
  id: string;
  label: string;
  ok: boolean;
  error?: string;
}

/** Root repository id for a project or worktree (`parentId ?? id`). */
export function repoRootId(projects: Project[], projectId: string | null): string | null {
  if (!projectId) return null;
  const p = projects.find((x) => x.id === projectId);
  return p ? p.parentId ?? p.id : projectId;
}

/** Returns live visible sessions matching `scope` and `filter`, ordered with active-project agents first. */
export function eligibleBroadcastSessions(
  sessions: SessionInfo[],
  projects: Project[],
  activeProjectId: string | null,
  scope: BroadcastScope,
  filter: BroadcastFilter,
  labelOf: (s: SessionInfo) => string,
): BroadcastTarget[] {
  const byProject = new Map(projects.map((p) => [p.id, p]));
  const activeRepo = repoRootId(projects, activeProjectId);
  const alive = visibleSessions(sessions).filter((s) => s.alive);
  const out: BroadcastTarget[] = [];

  for (const s of alive) {
    if (scope === "project" && activeProjectId && s.project_id !== activeProjectId) continue;
    if (scope === "repo" && activeRepo) {
      const sRepo = repoRootId(projects, s.project_id ?? null);
      if (sRepo !== activeRepo) continue;
    }
    const agent = isAgentKind(s.kind);
    const waiting = s.status === "waiting";
    const working = s.status === "working";
    if (filter === "agents" && !agent) continue;
    if (filter === "shells" && agent) continue;
    if (filter === "idle" && (working || waiting)) continue;

    const proj = s.project_id ? byProject.get(s.project_id) : undefined;
    out.push({
      session: s,
      id: s.id,
      label: labelOf(s),
      projectId: s.project_id ?? null,
      projectName: proj?.name ?? "",
      isAgent: agent,
      isChat: !!s.chat,
      isWaiting: waiting,
      isWorking: working,
    });
  }

  return out.sort((a, b) => {
    const aActive = a.projectId === activeProjectId ? 0 : 1;
    const bActive = b.projectId === activeProjectId ? 0 : 1;
    if (aActive !== bActive) return aActive - bActive;
    if (a.isAgent !== b.isAgent) return a.isAgent ? -1 : 1;
    if (a.isWaiting !== b.isWaiting) return a.isWaiting ? 1 : -1;
    return b.session.last_activity - a.session.last_activity;
  });
}

/** Safe initial selection: live non-waiting agents (waiting sessions stay unchecked until user opts in). */
export function defaultBroadcastSelection(targets: BroadcastTarget[]): string[] {
  const safeAgents = targets.filter((t) => t.isAgent && !t.isWaiting).map((t) => t.id);
  if (safeAgents.length) return safeAgents;
  return targets.filter((t) => !t.isWaiting).map((t) => t.id);
}

/** Checks whether the selected set includes any waiting session or shell session (for UI safety notices). */
export function broadcastSelectionStats(targets: BroadcastTarget[], selectedIds: ReadonlySet<string>) {
  const chosen = targets.filter((t) => selectedIds.has(t.id));
  return {
    total: chosen.length,
    waitingCount: chosen.filter((t) => t.isWaiting).length,
    shellCount: chosen.filter((t) => !t.isAgent).length,
    chatCount: chosen.filter((t) => t.isChat).length,
    chosen,
  };
}

/** Fans out `prompt` to every target in `chosen`; one failure never aborts the rest. */
export async function executeBroadcast(
  chosen: BroadcastTarget[],
  prompt: string,
  opts: { submitShells: boolean; send: (target: BroadcastTarget, text: string, submit: boolean) => Promise<void> },
): Promise<BroadcastOutcome[]> {
  const text = prompt.trim();
  if (!text || !chosen.length) return [];
  const settled = await Promise.allSettled(
    chosen.map(async (target) => {
      const submit = target.isAgent || opts.submitShells;
      await opts.send(target, text, submit);
      return target;
    }),
  );
  return settled.map((res, i) => {
    const target = chosen[i];
    if (res.status === "fulfilled") return { id: target.id, label: target.label, ok: true };
    const reason = res.reason instanceof Error ? res.reason.message : String(res.reason ?? "Failed to send");
    return { id: target.id, label: target.label, ok: false, error: reason };
  });
}
