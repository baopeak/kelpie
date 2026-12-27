import type { StoreCtx } from "./context";
import { reconcile } from "solid-js/store";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { allPanes, findPane, moveGutter, removePane, replacePane } from "../layout";
import { uid } from "../platform";
import { paneAfterClose, tabAfterClose } from "../recent-focus";
import { disposeView } from "../terminal-host";
import { presetFor } from "../agents";
import { SettingsSection } from "../settings-catalog";
import { accountArgs, accountEnv, resolveAccountForLaunch } from "../accounts";
import { profileLaunchOf } from "../phone-launch";
import { closeBrowser } from "../browser";
import { AgentProfile, Pane, SessionInfo, SessionKind, Settings, Workspace } from "../types";
import { familyRoot, sessionDepthTree } from "../sub-sessions";
import { Flag } from "../merge-line";
import { withAcceptances } from "../merge-review";

export function createLayoutFamily(ctx: StoreCtx) {
  const { state, setState, sessions, setOverlay, setSettingsSection, setSettingsItem } = ctx;
  // The sessions an agent opened (and the ones those opened) belong to the tab of the session at the top: its pane switches
  // between them with the strip under its header, and the tab bar holds no tab per sub-session.

  /** A pane that shows a session of the same family as `sessionId` (preferring one in the session's own project), or null. */
  function familyPaneOf(sessionId: string): { projectId: string; tabId: string; paneId: string } | null {
    const tree = ctx.deps.sessionTree();
    const root = familyRoot(tree, sessionId);
    // Best: in the session's own project, then a pane that shows a sub-session (the root stays in view when a split shows both).
    let found: { projectId: string; tabId: string; paneId: string } | null = null;
    let best = -1;
    for (const [projectId, ws] of Object.entries(state.workspaces)) {
      for (const tab of ws.tabs) {
        for (const p of allPanes(tab.root)) {
          if ((p.kind !== "terminal" && p.kind !== "chat") || !p.sessionId || !sessions[p.sessionId] || familyRoot(tree, p.sessionId) !== root) continue;
          const score = (projectId === sessions[sessionId]?.project_id ? 2 : 0) + (p.sessionId !== root ? 1 : 0);
          if (score > best) {
            best = score;
            found = { projectId, tabId: tab.id, paneId: p.id };
          }
        }
      }
    }
    return found;
  }

  /** Shows `sessionId` in pane `paneId` in place of what it showed (that session keeps running), or focuses the pane that
   *  already shows it: one session is never in two panes. */
  function showInPane(projectId: string, tabId: string, paneId: string, sessionId: string) {
    if (inFloating(sessionId)) {
      ctx.deps.selectFloating(sessionId);
      return ctx.deps.toggleFloating(true);
    }
    const loc = ctx.deps.paneLocation(sessionId);
    if (loc) {
      ctx.deps.switchProject(loc.projectId);
      return ctx.deps.focusPane(loc.projectId, loc.tabId, loc.paneId);
    }
    const s = sessions[sessionId];
    replacePaneIn(projectId, tabId, paneId, { id: paneId, kind: s?.chat ? "chat" : "terminal", sessionId });
    ctx.deps.focusPane(projectId, tabId, paneId);
  }

  /** The floating terminal holds `id`: no pane may show it as well (they would share one terminal view). */
  const inFloating = (id: string) => !!state.floating?.sessions.includes(id);

  /** Sessions `closePane` is closing: their `session.closed` must not put their pane on another session. */
  const { closingFromPane } = ctx;

  /** The session a pane showing sub-session `s` goes back to once `s` is closed: its nearest listed ancestor, when no pane
   *  (nor the floating terminal) shows that one already. */
  function familyFallback(s: SessionInfo): SessionInfo | null {
    const seen = new Set<string>([s.id]);
    for (let id = s.parent; id && !seen.has(id); id = sessions[id]?.parent) {
      seen.add(id);
      const up = sessions[id];
      if (up) return ctx.deps.paneLocation(up.id) || inFloating(up.id) ? null : up;
    }
    return null;
  }

  /** Tabs from before sub-sessions showed in their parent's pane: once per saved state, after the first session list, a tab
   *  that holds only a session of a family another pane also shows is closed (its session keeps running and stays a chip of the
   *  family's strip). Later starts leave alone a tab the user gives a sub-session. Kept: every pane in a split, a renamed or
   *  broadcasting tab (the user arranged those), else the pane of the session nearest the top. */
  function foldFamilyTabs() {
    if (state.subTabsFolded || !ctx.deps.canPersist()) return;
    ctx.deps.update((st) => (st.subTabsFolded = true));
    const tree = ctx.deps.sessionTree();
    type Shown = { projectId: string; tabId: string; alone: boolean; depth: number; order: number };
    const families = new Map<string, Shown[]>();
    let order = 0;
    for (const [projectId, ws] of Object.entries(state.workspaces)) {
      for (const tab of ws.tabs) {
        const panes = allPanes(tab.root);
        for (const p of panes) {
          if ((p.kind !== "terminal" && p.kind !== "chat") || !p.sessionId || !sessions[p.sessionId]) continue;
          const root = familyRoot(tree, p.sessionId);
          const list = families.get(root) ?? [];
          list.push({ projectId, tabId: tab.id, alone: panes.length === 1 && !tab.name && !tab.broadcast, depth: sessionDepthTree(tree, p.sessionId), order: order++ });
          families.set(root, list);
        }
      }
    }
    const drop: { projectId: string; tabId: string; keep: Shown }[] = [];
    for (const shown of families.values()) {
      if (shown.length < 2) continue;
      const keep = shown.find((x) => !x.alone) ?? [...shown].sort((a, b) => a.depth - b.depth || a.order - b.order)[0];
      for (const x of shown) if (x !== keep && x.alone) drop.push({ projectId: x.projectId, tabId: x.tabId, keep });
    }
    if (!drop.length) return;
    ctx.deps.update((st) => {
      for (const d of drop) {
        const w = st.workspaces[d.projectId];
        if (!w) continue;
        w.tabs = w.tabs.filter((t) => t.id !== d.tabId);
        if (w.activeTab === d.tabId) w.activeTab = d.keep.projectId === d.projectId ? d.keep.tabId : (w.tabs[w.tabs.length - 1]?.id ?? null);
      }
    });
    ctx.deps.notify(drop.length === 1
      ? t("A sub-session's tab was folded into its parent's tab: sub-sessions now show there, under the parent's header.")
      : t("{n} sub-session tabs were folded into their parent's tab: sub-sessions now show there, under the parent's header.", { n: drop.length }), undefined, 8000);
  }

  /** Accepts the flags of a pull request's change for its head commit. */
  function acceptFlags(projectId: string, head: string, flags: Flag[]) {
    ctx.deps.update((s) => (s.acceptedFlags = withAcceptances(s.acceptedFlags, projectId, head, flags)));
  }

  function pinTab(projectId: string, tabId: string) {
    ctx.deps.update((s) => {
      const tab = s.workspaces[projectId]?.tabs.find((t) => t.id === tabId);
      if (tab?.preview) tab.preview = false;
    });
  }

  function pinPaneTab(projectId: string, paneId: string) {
    ctx.deps.update((s) => {
      const tab = s.workspaces[projectId]?.tabs.find((t) => t.preview && findPane(t.root, paneId));
      if (tab) tab.preview = false;
    });
  }

  function openFile(projectId: string, path: string, opts: { line?: number; diff?: boolean; staged?: boolean; rev?: Pane["rev"]; base?: string; pin?: boolean } = {}) {
    const kind = opts.diff ? "diff" : "file";
    if (!opts.diff) ctx.deps.recordRecent("file", path, projectId);
    const ws = ctx.deps.workspace(projectId);
    for (const tab of ws.tabs) {
      const pane = allPanes(tab.root).find((p) => p.kind === kind && p.path === path && !!p.staged === !!opts.staged && p.rev?.session === opts.rev?.session && p.rev?.n === opts.rev?.n && p.base === opts.base);
      if (pane) {
        if (opts.line) ctx.deps.setTabRoot(projectId, tab.id, replacePane(tab.root, pane.id, { ...pane, line: opts.line }));
        if (opts.pin && tab.preview) pinTab(projectId, tab.id);
        ctx.deps.focusPane(projectId, tab.id, pane.id);
        return;
      }
    }
    const nextPane: Pane = { id: uid(), kind, path, line: opts.line, staged: opts.staged, rev: opts.rev, base: opts.base };
    // Reuse the workspace's single ephemeral preview tab when browsing files without pinning.
    if (!opts.pin && !opts.diff) {
      const previewTab = ws.tabs.find((t) => t.preview && t.root.type === "leaf" && t.root.pane.kind === "file");
      if (previewTab && previewTab.root.type === "leaf") {
        ctx.deps.setTabRoot(projectId, previewTab.id, replacePane(previewTab.root, previewTab.root.pane.id, nextPane), nextPane.id);
        ctx.deps.focusPane(projectId, previewTab.id, nextPane.id);
        return;
      }
    }
    ctx.deps.addTab(projectId, nextPane, { preview: !opts.pin && !opts.diff });
  }

  /** Closes a pane. Terminal sessions are killed only when `kill` (default for exited ones). `back`: a sub-session shown in its
   *  family's pane is stopped and the pane shows the session above it again (the pane's close button, *Close finished*); a
   *  tab being closed passes no `back`, so it goes. */
  async function closePane(projectId: string, tabId: string, paneId: string, kill = true, opts: { back?: boolean } = {}) {
    const ws = state.workspaces[projectId];
    const tab = ws?.tabs.find((t) => t.id === tabId);
    if (!tab) return;
    const pane = findPane(tab.root, paneId);
    if (pane?.kind === "browser") closeBrowser(pane.id);
    if (pane?.sessionId && kill) {
      const s = sessions[pane.sessionId];
      const back = opts.back && s ? familyFallback(s) : null;
      disposeView(pane.sessionId);
      if (s) {
        closingFromPane.add(s.id);
        setTimeout(() => closingFromPane.delete(s.id), 30_000);
        await ipc.daemon("session.close", { handle: s.handle }).catch(() => {});
      }
      // The pane may be gone, or show another session (a chip clicked meanwhile): that one stays.
      const now = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
      const still = now && findPane(now.root, paneId);
      if (!still || still.sessionId !== pane.sessionId) return;
      if (back && sessions[back.id] && !ctx.deps.paneLocation(back.id) && !inFloating(back.id)) return showInPane(projectId, tabId, paneId, back.id);
    }
    const current = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!current) return;
    const root = removePane(current.root, paneId);
    ctx.deps.update((st) => {
      const w = st.workspaces[projectId];
      if (!root) {
        const index = w.tabs.findIndex((t) => t.id === tabId);
        w.tabs = w.tabs.filter((t) => t.id !== tabId);
        if (w.activeTab === tabId) w.activeTab = tabAfterClose(w.tabs, index);
      } else {
        const t = w.tabs.find((x) => x.id === tabId)!;
        t.root = root;
        if (t.focus === paneId) t.focus = paneAfterClose(tabId, allPanes(root));
      }
    });
  }

  /** Changes a pane's fields without moving focus (a page loading in a background pane). */
  function updatePane(projectId: string, tabId: string, paneId: string, patch: Partial<Pane>) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    const pane = tab && findPane(tab.root, paneId);
    if (tab && pane) ctx.deps.setTabRoot(projectId, tabId, replacePane(tab.root, paneId, { ...pane, ...patch }));
  }

  function replacePaneIn(projectId: string, tabId: string, paneId: string, pane: Pane) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (tab) ctx.deps.setTabRoot(projectId, tabId, replacePane(tab.root, paneId, pane), pane.id);
  }

  /** Moves the gutter after child `index` of a split to `pos` (0–1 along the split). */
  function resizeSplit(projectId: string, tabId: string, splitId: string, index: number, pos: number) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (tab) ctx.deps.setTabRoot(projectId, tabId, moveGutter(tab.root, splitId, index, pos));
  }

  function setRightPanel(panel: Workspace["rightPanel"]) {
    const pid = state.activeProject;
    if (!pid) return;
    ctx.deps.ensureWorkspace(pid);
    ctx.deps.update((s) => {
      const ws = s.workspaces[pid];
      ws.rightPanel = ws.rightPanel === panel ? null : panel;
    });
  }

  function openSettings(section?: SettingsSection, item?: string) {
    if (section) setSettingsSection(section);
    setSettingsItem(item ?? null);
    setOverlay("settings");
  }

  function setCollapsed(projectId: string, folded: boolean) {
    ctx.deps.update((s) => {
      s.collapsed ??= {};
      if (folded) s.collapsed[projectId] = true;
      else delete s.collapsed[projectId];
    });
  }

  /** Lists a repository's quiet worktrees in full (`true`) or folds them under "N more worktrees". */
  function setWorktreesExpanded(projectId: string, expanded: boolean) {
    ctx.deps.update((s) => {
      s.worktreesExpanded ??= {};
      if (expanded) s.worktreesExpanded[projectId] = true;
      else delete s.worktreesExpanded[projectId];
    });
  }

  async function markUnread(sessionId: string, unread: boolean) {
    const s = sessions[sessionId];
    if (s) await ipc.daemon("session.set_unread", { handle: s.handle, unread }).catch((e) => ctx.deps.notify(String(e)));
  }

  async function renameSession(sessionId: string, name: string | null) {
    const s = sessions[sessionId];
    if (s) await ipc.daemon("session.update", { handle: s.handle, name }).catch((e) => ctx.deps.notify(String(e)));
  }

  /** Shows a right-panel view without toggling it off when already shown. */
  function showRightPanel(panel: NonNullable<Workspace["rightPanel"]>) {
    const pid = state.activeProject;
    if (!pid) return;
    ctx.deps.ensureWorkspace(pid);
    ctx.deps.update((s) => (s.workspaces[pid].rightPanel = panel));
  }

  function setSettings(patch: Partial<Settings>) {
    ctx.deps.update((s) => Object.assign(s.settings, patch));
  }

  /** Swaps in a whole settings object (an import, or undoing one); the caller saves with `saveNow`. */
  function replaceSettings(next: Settings) {
    setState("settings", reconcile(JSON.parse(JSON.stringify(next))));
  }

  /** Launch arguments and environment of an agent profile, permission mode included. */
  /** `yolo: false`: without the Yolo flags (chat view asks Allow / Deny itself). */
  function profileLaunch(kind: SessionKind, opts: { yolo?: boolean; account?: string | null } = {}): { args: string[]; env?: Record<string, string> } {
    // Yolo applies to agents without an explicit per-agent permission choice.
    const acct = resolveAccountForLaunch(kind, opts.account);
    const launch = profileLaunchOf(state.settings, kind, presetFor(kind)?.yolo ?? [], accountEnv(kind, acct), opts.yolo !== false);
    const pre = accountArgs(kind).filter((a) => !launch.args.includes(a));
    return { args: [...pre, ...launch.args], env: launch.env };
  }

  /** Edits an agent profile in place (rows bound to it stay mounted); preset agents get one
   *  on first edit. */
  function setProfile(kind: SessionKind, patch: Partial<AgentProfile>) {
    ctx.deps.update((s) => {
      const p = s.settings.profiles.find((x) => x.kind === kind);
      if (p) Object.assign(p, patch);
      else s.settings.profiles.push({ kind, label: presetFor(kind)?.label ?? kind, args: [], ...patch });
    });
  }

  return { familyPaneOf, showInPane, inFloating, familyFallback, foldFamilyTabs, acceptFlags, openFile, pinTab, pinPaneTab, closePane, updatePane, replacePaneIn, resizeSplit, setRightPanel, openSettings, setCollapsed, setWorktreesExpanded, markUnread, renameSession, showRightPanel, setSettings, replaceSettings, profileLaunch, setProfile };
}
