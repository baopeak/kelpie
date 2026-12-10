import type { StoreCtx } from "./context";
import { produce, reconcile } from "solid-js/store";
import * as ipc from "../ipc";
import { basename, normPath, uid } from "../platform";
import { projectColors } from "../theme";
import { WorkStatus, Project, Workspace, WorkspaceMeta } from "../types";

export function createProjects(ctx: StoreCtx) {
  const { state, meta, setMeta, setProjectInfo, canonKey, resolveCanonKey } = ctx;
  const activeProject = () => state.projects.find((p) => p.id === state.activeProject) ?? null;
  const workspace = (projectId: string): Workspace => state.workspaces[projectId] ?? { tabs: [], activeTab: null, rightPanel: null };

  function ensureWorkspace(projectId: string) {
    if (!state.workspaces[projectId]) ctx.deps.update((s) => (s.workspaces[projectId] = { tabs: [], activeTab: null, rightPanel: "files" }));
  }

  const samePath = (a: string, b: string) => normPath(a) === normPath(b);

  /** Adds a folder (or, with `parentId`, a worktree of that project) and returns its id. */
  function addProject(path: string, opts: { parentId?: string; branch?: string; baseBranch?: string; name?: string; open?: boolean; remote?: Project["remote"] } = {}): string {
    const existing = state.projects.find((p) => samePath(p.path, path));
    if (existing) {
      // Adding a remote project again takes what its host has now (tmux installed since, agents).
      const remote = opts.remote;
      if (remote && existing.remote) {
        ctx.deps.update((s) => {
          const p = s.projects.find((x) => x.id === existing.id)!;
          p.remote = { ...p.remote!, tmux: remote.tmux, agents: remote.agents ?? p.remote!.agents };
        });
      }
      if (opts.open !== false) ctx.deps.switchProject(existing.id);
      return existing.id;
    }
    const parent = opts.parentId ? state.projects.find((p) => p.id === opts.parentId) : undefined;
    const project: Project = {
      id: uid(),
      name: opts.name ?? basename(path),
      path,
      // Worktrees share their repository's colour.
      color: parent?.color ?? projectColors[topProjects().length % projectColors.length],
      ...(parent ? { parentId: parent.id, branch: opts.branch, ...(opts.baseBranch ? { baseBranch: opts.baseBranch } : {}) } : {}),
      ...(opts.remote ? { remote: opts.remote } : {}),
    };
    ctx.deps.update((s) => s.projects.push(project));
    ensureWorkspace(project.id);
    resolveCanonKey(project);
    void ctx.deps.resolveNoteKeys([project]);
    ctx.deps.refreshProjectInfo(project.id, 0);
    if (opts.open !== false) ctx.deps.switchProject(project.id);
    return project.id;
  }

  /** Removes a project from the sidebar (files and running sessions are not touched); its
   *  worktree children go with it. */
  function removeProject(id: string) {
    const ids = new Set([id, ...state.projects.filter((p) => p.parentId === id).map((p) => p.id)]);
    ctx.deps.update((s) => {
      s.projects = s.projects.filter((p) => !ids.has(p.id));
      for (const x of ids) {
        delete s.workspaces[x];
        if (s.collapsed) delete s.collapsed[x];
        if (s.worktreesExpanded) delete s.worktreesExpanded[x];
        if (s.promptHistory) delete s.promptHistory[x];
      }
      s.recent = (s.recent ?? []).filter((r) => !ids.has(r.projectId) && !(r.kind === "project" && ids.has(r.id)));
      if (s.activeProject && ids.has(s.activeProject)) s.activeProject = s.projects.find((p) => !p.parentId)?.id ?? s.projects[0]?.id ?? null;
    });
    setProjectInfo(produce((m) => ids.forEach((x) => delete m[x])));
  }

  /** Puts back projects `removeProject` took out, with their workspaces, where they were (Undo). A
   *  project whose folder was added again meanwhile, or whose repository is gone, is skipped. */
  function restoreProjects(entries: { project: Project; workspace?: Workspace; index: number; collapsed?: boolean; worktreesExpanded?: boolean; promptHistory?: string[] }[]) {
    const back: Project[] = [];
    ctx.deps.update((s) => {
      for (const e of [...entries].sort((a, b) => a.index - b.index)) {
        if (s.projects.some((p) => p.id === e.project.id || samePath(p.path, e.project.path))) continue;
        if (e.project.parentId && !s.projects.some((p) => p.id === e.project.parentId)) continue;
        s.projects.splice(Math.max(0, Math.min(e.index, s.projects.length)), 0, e.project);
        if (e.workspace) s.workspaces[e.project.id] = e.workspace;
        if (e.collapsed) (s.collapsed ??= {})[e.project.id] = true;
        if (e.worktreesExpanded) (s.worktreesExpanded ??= {})[e.project.id] = true;
        if (e.promptHistory) (s.promptHistory ??= {})[e.project.id] = e.promptHistory;
        back.push(e.project);
      }
    });
    for (const p of back) {
      ensureWorkspace(p.id);
      resolveCanonKey(p);
      ctx.deps.refreshProjectInfo(p.id, 0);
    }
  }

  /** Projects shown at the top level of the sidebar (worktrees sit under their repository). */
  function topProjects(): Project[] {
    return state.projects.filter((p) => !p.parentId || !state.projects.some((x) => x.id === p.parentId));
  }

  const childrenOf = (id: string) => state.projects.filter((p) => p.parentId === id);

  function setProjectStatus(id: string, status: WorkStatus) {
    ctx.deps.update((s) => {
      const p = s.projects.find((x) => x.id === id);
      if (p) p.status = status;
    });
    // Agents read it back with `kelpied worktree get`.
    const p = state.projects.find((x) => x.id === id);
    if (p) void ipc.daemon("meta.set", { path: p.path, status }).catch(() => {});
  }

  /** The folder's comment / status set by agents or the user (`meta.*`). */
  const metaFor = (project: Project): WorkspaceMeta | undefined => meta[canonKey(project)];

  async function setComment(project: Project, comment: string) {
    await ipc.daemon("meta.set", { path: project.path, comment }).catch((e) => ctx.deps.notify(String(e)));
  }

  async function loadMeta() {
    const map = await ipc.daemon<Record<string, Omit<WorkspaceMeta, "path">>>("meta.list").catch(() => null);
    if (!map) return;
    const next: Record<string, WorkspaceMeta> = {};
    for (const [k, v] of Object.entries(map)) next[ctx.deps.metaKey(k)] = { ...v, path: k };
    setMeta(reconcile(next));
  }

  return { activeProject, workspace, ensureWorkspace, samePath, addProject, removeProject, restoreProjects, topProjects, childrenOf, setProjectStatus, metaFor, setComment, loadMeta };
}
