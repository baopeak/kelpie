import type { StoreCtx } from "./context";
import { normPath } from "../platform";
import { Project, ProjectHost } from "../types";
import { remember } from "../prompt-history";

export function createPromptHistory(ctx: StoreCtx) {
  const { state, setLastSwitchMs } = ctx;
  const promptsFor = (projectId: string): string[] => state.promptHistory?.[projectId] ?? [];

  function rememberPrompt(projectId: string, text: string) {
    ctx.deps.update((s) => {
      s.promptHistory ??= {};
      s.promptHistory[projectId] = remember(s.promptHistory[projectId], text);
    });
  }

  /** Remembers the `setup:` / `tabs:` / `copy:` / `link:` of a `.kelpie.yaml` (their canonical text) the user agreed to run for this repository. */
  function approveSetup(repoPath: string, key: string) {
    ctx.deps.update((s) => {
      s.approvedSetups ??= {};
      s.approvedSetups[normPath(repoPath)] = key;
    });
  }

  /** Remembers the `check:` commands the user agreed to run for this repository (separately: approving checks never approves setup). */
  function approveChecks(repoPath: string, check: string[]) {
    ctx.deps.update((s) => {
      s.approvedChecks ??= {};
      s.approvedChecks[normPath(repoPath)] = [...check];
    });
  }

  function togglePin(id: string) {
    ctx.deps.update((s) => {
      const p = s.projects.find((x) => x.id === id);
      if (p) p.pinned = !p.pinned;
    });
  }

  /** Links a saved host to a project (or changes its folder there); the host stays in the vault. */
  function linkHost(projectId: string, link: ProjectHost) {
    ctx.deps.update((s) => {
      const p = s.projects.find((x) => x.id === projectId);
      if (!p) return;
      p.hosts = [...(p.hosts ?? []).filter((h) => h.hostId !== link.hostId), link];
    });
  }

  function unlinkHost(projectId: string, hostId: string) {
    ctx.deps.update((s) => {
      const p = s.projects.find((x) => x.id === projectId);
      if (p?.hosts) p.hosts = p.hosts.filter((h) => h.hostId !== hostId);
    });
  }

  function renameProject(id: string, name: string) {
    ctx.deps.update((s) => {
      const p = s.projects.find((x) => x.id === id);
      if (p) p.name = name;
    });
  }

  /** Moves a project among its siblings (top-level projects, or worktrees of one repository). */
  function moveProject(id: string, delta: number) {
    ctx.deps.update((s) => {
      const me = s.projects.find((p) => p.id === id);
      if (!me) return;
      // A worktree whose repository is gone sits at the top level: move it among those.
      const parentOf = (p: Project) => (p.parentId && s.projects.some((x) => x.id === p.parentId) ? p.parentId : null);
      const siblings = s.projects.filter((p) => parentOf(p) === parentOf(me));
      const other = siblings[siblings.indexOf(me) + delta];
      if (!other) return;
      const i = s.projects.indexOf(me);
      const j = s.projects.indexOf(other);
      s.projects[i] = other;
      s.projects[j] = me;
    });
  }

  /** Drag-and-drop ordering: `id` lands right before or after `target` among its siblings — the same parent rule
   *  as moveProject, so a drop on a row of another level (or on itself) changes nothing. */
  function reorderProject(id: string, targetId: string, place: "before" | "after") {
    if (id === targetId) return;
    ctx.deps.update((s) => {
      const me = s.projects.find((p) => p.id === id);
      const target = s.projects.find((p) => p.id === targetId);
      if (!me || !target) return;
      const parentOf = (p: Project) => (p.parentId && s.projects.some((x) => x.id === p.parentId) ? p.parentId : null);
      if (parentOf(me) !== parentOf(target)) return;
      s.projects = s.projects.filter((p) => p.id !== id);
      const at = s.projects.indexOf(target);
      s.projects.splice(place === "before" ? at : at + 1, 0, me);
    });
  }

  function switchProject(id: string) {
    if (state.activeProject === id) return;
    const t0 = performance.now();
    setLastSwitchMs(null);
    ctx.deps.ensureWorkspace(id);
    ctx.deps.update((s) => (s.activeProject = id));
    ctx.deps.recordRecent("project", id, id);
    void ctx.deps.refreshProjectInfo(id);
    // Measure until the new project's panes have painted.
    requestAnimationFrame(() => requestAnimationFrame(() => setLastSwitchMs(Math.round(performance.now() - t0))));
  }

  return { promptsFor, rememberPrompt, approveSetup, approveChecks, togglePin, linkHost, unlinkHost, renameProject, moveProject, reorderProject, switchProject };
}
