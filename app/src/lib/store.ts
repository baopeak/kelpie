// Central app state. Fine-grained Solid stores: a status change on one of 20 sessions
// re-renders only the dots/cards bound to that session.
import { createEffect, createRoot, createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import * as ipc from "./ipc";
import { t } from "./i18n";
import { migrateLayout } from "./layout";
import { isMac } from "./platform";
import { resetStreams } from "./terminal-host";
import { kindInfo, kindShortName } from "./agents";
import type { SettingsSection } from "./settings-catalog";
import type { AppState, BranchInfo, Project, SessionInfo, Workspace, WorkspaceMeta } from "./types";
import { defaultSettings } from "./default-settings";
import { createPersistence } from "./store/persistence";
import { createRecents } from "./store/recents";
import { createSessions } from "./store/sessions";
import { createInbox } from "./store/inbox";
import { createProjects } from "./store/projects";
import { createReviewNotes } from "./store/review-notes";
import { createPromptHistory } from "./store/prompt-history";
import { createLayout } from "./store/layout";
import { createLayoutFamily } from "./store/layout-family";
import { visited } from "./recent-focus";
import { createHibernation } from "./store/hibernation";
import { createResume } from "./store/resume";
import { createFloating } from "./store/floating";
import type { Overlay, StoreDeps, Toast } from "./store/context";
export type { Overlay, PaneTarget, Toast } from "./store/context";

/** app-state.json format; older files are migrated (after a backup) on load. */
const STATE_VERSION = 3;
const emptyState = (): AppState => ({
  version: STATE_VERSION, projects: [], activeProject: null, workspaces: {}, settings: { ...defaultSettings }, recent: [], collapsed: {}, keymap: {}, approvedSetups: {},
  hibernated: [], inbox: [], reviewNotes: {}, floating: { sessions: [], active: null, open: false },
});

/** Same key the daemon uses for workspace notes (crates/kelpied/src/meta.rs `key`). */
export function metaKey(path: string): string {
  let k = path.trim().replace(/\\/g, "/");
  while (k.length > 1 && k.endsWith("/") && !k.endsWith(":/")) k = k.slice(0, -1);
  return isMac || !/^\//.test(k) ? k.toLowerCase() : k;
}

function createAppStore() {
  const [state, setState] = createStore<AppState>(emptyState());
  /** Daemon sessions keyed by stable session id. */
  const [sessions, setSessions] = createStore<Record<string, SessionInfo>>({});
  /** Branch / dirty summary per project (sidebar subtitle). */
  const [projectInfo, setProjectInfo] = createStore<Record<string, BranchInfo>>({});
  const [connected, setConnected] = createSignal(false);
  /** The session list was read from the daemon since it last connected (false until then, and after a failed read). */
  const [sessionsKnown, setSessionsKnown] = createSignal(false);
  const [overlay, setOverlay] = createSignal<Overlay>(null);
  const [loaded, setLoaded] = createSignal(false);
  const [toast, setToast] = createSignal<Toast | null>(null);
  /** Per-tab zoomed pane (transient, not persisted). */
  const [zoomed, setZoomed] = createSignal<Record<string, string>>({});
  const [lastSwitchMs, setLastSwitchMs] = createSignal<number | null>(null);
  const [settingsSection, setSettingsSection] = createSignal<SettingsSection>("agents");
  /** Setting row to scroll to and highlight when the page opens (from search). */
  const [settingsItem, setSettingsItem] = createSignal<string | null>(null);
  /** Folder comments / statuses from the daemon, by `metaKey(path)`. */
  const [meta, setMeta] = createStore<Record<string, WorkspaceMeta>>({});
  /** Each project's folder as the daemon keys notes: canonical (long names, no symlinks). */
  const [canonKeys, setCanonKeys] = createStore<Record<string, string>>({});
  const canonKey = (p: Project) => canonKeys[p.id] ?? metaKey(p.path);
  function resolveCanonKey(p: Project) {
    void ipc.canonicalPath(p.path).then((c) => setCanonKeys(p.id, metaKey(c)), () => {});
  }

  // Filled before first use as the slices are constructed in their original order.
  const deps = {} as StoreDeps;
  deps.sessionLabel = sessionLabel;
  deps.metaKey = metaKey;
  const ctx = {
    state, setState, sessions, setSessions, setProjectInfo, connected, sessionsKnown, setSessionsKnown, overlay, setOverlay, loaded, setToast,
    zoomed, setZoomed, setLastSwitchMs, setSettingsSection, setSettingsItem, meta, setMeta, canonKey, resolveCanonKey,
    deps, persistBlocked: { current: false }, closingFromPane: new Set<string>(),
  };
  const assignDeps = <T extends Partial<StoreDeps>>(slice: T) => Object.assign(ctx.deps, slice);
  const persistence = createPersistence(ctx);
  assignDeps(persistence);
  const { persist, update, saveNow, canPersist, notify, toggleZoom } = persistence;
  const recents = createRecents(ctx);
  assignDeps(recents);
  const { recordRecent, refreshProjectInfo, daemonNeedsSwitch, daemonApi, daemonExe, handOverHeldFor, switchDaemon, openAnswer, revealNextWaiting } = recents;
  const sessionsSlice = createSessions(ctx);
  assignDeps(sessionsSlice);
  const { refreshSessions, sessionSince, inheritPlace, forgetPlace, endTakeover, takeovers, sessionTree, pendingEntries } = sessionsSlice;
  const inbox = createInbox(ctx);
  assignDeps(inbox);
  const { addInbox, markInbox, clearInbox, unreadInbox, desktopNotify, legacyNotify, onDaemonEvent } = inbox;
  const projects = createProjects(ctx);
  assignDeps(projects);
  const { activeProject, workspace, addProject, removeProject, restoreProjects, topProjects, childrenOf, setProjectStatus, metaFor, setComment, loadMeta } = projects;
  const reviewNotes = createReviewNotes(ctx);
  assignDeps(reviewNotes);
  const { notesFor, addNote, noteKeyFor, clearNotesAt, removeNotes } = reviewNotes;
  const promptHistory = createPromptHistory(ctx);
  assignDeps(promptHistory);
  const { promptsFor, rememberPrompt, approveSetup, approveChecks, togglePin, linkHost, unlinkHost, renameProject, moveProject, reorderProject, switchProject } = promptHistory;
  const layout = createLayout(ctx);
  assignDeps(layout);
  const { activeTab, addTab, selectTab, cycleTab, focusPane, placePane, paneLocation, isSessionVisible, registryAgent, startSession, newSession, splitPicker, arrangeTab, tileCandidates, canTile, canSpread, tileTab, spreadTab, launchGrid, saveLayout, deleteLayout, renameLayout, applyLayout, equalizeTab, dropPane, moveTab, movePaneToTab, mergeTab, setBroadcast, renameTab, focusedSession, focusSessionInput, goToSession, revealSession } = layout;
  const layoutFamily = createLayoutFamily(ctx);
  assignDeps(layoutFamily);
  const { showInPane, familyFallback, foldFamilyTabs, acceptFlags, openFile, pinTab, pinPaneTab, closePane, updatePane, replacePaneIn, resizeSplit, setRightPanel, openSettings, setCollapsed, setWorktreesExpanded, markUnread, renameSession, showRightPanel, setSettings, replaceSettings, profileLaunch, setProfile } = layoutFamily;
  // Every way to another tab or pane counts (a click, a shortcut, an opened file), so it is read from the state.
  createEffect(() => {
    const tab = state.activeProject ? activeTab(state.activeProject) : undefined;
    if (tab) visited(tab.id, tab.focus);
  });
  const hibernation = createHibernation(ctx);
  assignDeps(hibernation);
  const { resumable, hibernateSessions, sleepProject, hibernateIdle, wakeVisible } = hibernation;
  const resume = createResume(ctx);
  assignDeps(resume);
  const { setChatResumer, resumeSession, resumeInterrupted } = resume;
  const floating = createFloating(ctx);
  assignDeps(floating);
  const { newFloating, toggleFloating, selectFloating, closeFloating, setShortcut, onConnected } = floating;

  // ---------- boot ----------
  async function init() {
    // Never let a default state silently replace a file we could not read or whose format we
    // do not own: keep a copy first, and do not save at all when that is impossible.
    let saved: any = null;
    let problem: "unreadable" | "unknown" | null = null;
    let problemDetail = "";
    let restored: { copy: string | null } | null = null;
    try {
      const loaded = await ipc.loadState();
      saved = loaded.state;
      if (loaded.restored) restored = { copy: loaded.damaged_copy };
    } catch (e) {
      problem = "unreadable";
      problemDetail = String(e);
    }
    const version = saved && typeof saved === "object" ? saved.version : undefined;
    if (saved !== null && !problem && !(Number.isInteger(version) && version >= 1)) problem = "unknown";
    let migrate = false;
    if (restored && !problem) {
      // The previous save was used instead of a file a sudden shutdown damaged: nothing was lost but the last changes.
      notify(restored.copy ? t("Kelpie restored the app state from the previous save because the saved file was damaged. A copy of the damaged file was kept at {path}.", { path: restored.copy }) : t("Kelpie restored the app state from the previous save because the saved file was missing or damaged."), undefined, 12000);
    }
    if (problem) {
      const copy = await ipc.stateBackup("unreadable").catch(() => null);
      if (copy) notify(problem === "unreadable" ? t("Saved app state could not be read ({error}); a copy was kept at {path}. Starting fresh.", { error: problemDetail, path: copy }) : t("Saved app state has an unknown format; a copy was kept at {path}. Starting fresh.", { path: copy }), undefined, 12000);
      else {
        ctx.persistBlocked.current = true;
        notify(problem === "unreadable" ? t("Saved app state could not be read ({error}) and could not be backed up; changes in this session will not be saved.", { error: problemDetail }) : t("Saved app state has an unknown format and could not be backed up; changes in this session will not be saved."), undefined, 15000);
      }
      saved = null;
    } else if (saved && version !== STATE_VERSION) {
      const copy = await ipc.stateBackup(`v${version}`).catch(() => null);
      if (version > STATE_VERSION) {
        // Written by a newer Kelpie: use what we understand, never write it back in our format.
        ctx.persistBlocked.current = true;
        notify(t("App state was written by a newer version of Kelpie; changes in this session will not be saved."), undefined, 12000);
      } else if (!copy) {
        ctx.persistBlocked.current = true;
        notify(t("App state could not be backed up before updating its format; changes in this session will not be saved."), undefined, 12000);
      } else migrate = true;
    }
    if (saved) {
      // v1 → v2 only added optional fields; v2 → v3 turned binary splits into n-ary ones.
      for (const ws of Object.values<Workspace>(saved.workspaces ?? {})) for (const tab of ws.tabs ?? []) tab.root = migrateLayout(tab.root);
      setState(reconcile({ ...emptyState(), ...saved, version: STATE_VERSION, settings: { ...defaultSettings, ...saved.settings } }));
    }
    setLoaded(true);
    performance.mark("kelpie:state");
    if (migrate) persist();
    setInterval(hibernateIdle, 60_000);
    // Sidebar subtitles; git calls are capped at 3 in flight by the backend.
    for (const p of state.projects) {
      refreshProjectInfo(p.id, 0);
      resolveCanonKey(p);
    }
    void ipc.onEvent<{ root: string; git: boolean }>("fs-changed", (e) => {
      if (!e.git) return;
      const p = state.projects.find((x) => x.path === e.root);
      if (p) refreshProjectInfo(p.id);
    });
    await ipc.onEvent("daemon-event", onDaemonEvent);
    await ipc.onEvent<{ connected: boolean; error?: string }>("daemon-status", async (s) => {
      if (!s.connected) {
        // Views must forget their stream before anything can re-attach.
        resetStreams();
        setConnected(false);
        setSessionsKnown(false);
        // Phones' starts up to now reached this window live: only those after it are read back on the next connection.
        if (state.phoneStartsSeen !== undefined) update((st) => (st.phoneStartsSeen = Math.max(st.phoneStartsSeen ?? 0, Date.now())));
        if (s.error) notify(s.error);
        return;
      }
      resetStreams();
      // Fresh handles first, then flip `connected` so panes attach to the right sessions.
      if (await refreshSessions().then(() => true, () => false)) foldFamilyTabs();
      setConnected(true);
      void onConnected();
    });
    // The connection may predate our listener.
    try {
      await refreshSessions();
      foldFamilyTabs();
      setConnected(true);
      void onConnected();
    } catch {
      /* connection event will follow */
    }
  }

  return {
    state, sessions, connected, sessionsKnown, overlay, setOverlay, loaded, toast, notify, lastSwitchMs,
    init, activeProject, workspace, activeTab, addProject, removeProject, restoreProjects, renameProject, moveProject, reorderProject, switchProject,
    addTab, selectTab, cycleTab, focusPane, placePane, newSession, startSession, revealSession, goToSession, focusSessionInput, focusedSession, sessionSince, inheritPlace, forgetPlace, endTakeover, takeovers, openFile, pinTab, pinPaneTab, acceptFlags, closePane,
    arrangeTab, tileCandidates, canTile, canSpread, tileTab, spreadTab, launchGrid, saveLayout, deleteLayout, renameLayout, applyLayout, equalizeTab, dropPane, setBroadcast, renameTab,
    splitPicker, moveTab, movePaneToTab, mergeTab,
    resumeSession, resumeInterrupted, setChatResumer,
    replacePaneIn, updatePane, resizeSplit, setRightPanel, showRightPanel, setSettings, replaceSettings, saveNow, canPersist, zoomed, toggleZoom,
    topProjects, childrenOf, setProjectStatus, togglePin, approveSetup, approveChecks, linkHost, unlinkHost,
    projectInfo, refreshProjectInfo, recordRecent, setCollapsed, setWorktreesExpanded, markUnread, renameSession, profileLaunch, setShortcut, setProfile,
    registryAgent, settingsSection, setSettingsSection, settingsItem, openSettings, paneLocation, isSessionVisible, refreshSessions, setSessions,
    addInbox, markInbox, clearInbox, unreadInbox, desktopNotify, meta, metaFor, setComment, loadMeta,
    pendingEntries, daemonNeedsSwitch, switchDaemon, handOverHeldFor, daemonApi, daemonExe, legacyNotify, openAnswer, revealNextWaiting, sessionTree, showInPane, familyFallback,
    notesFor, addNote, removeNotes, noteKeyFor, clearNotesAt, promptsFor, rememberPrompt, resumable, sleepProject, hibernateIdle, hibernateSessions, wakeVisible,
    newFloating, toggleFloating, selectFloating, closeFloating,
  };
}

export const store = createRoot(createAppStore);

/** What a session is about, without its agent's name: the person's name for it, else the agent's title, else what it was asked to do.
 *  `null` when nothing tells. */
export function sessionTopic(s: Pick<SessionInfo, "name" | "title" | "kind" | "task">): string | null {
  if (s.name) return s.name;
  const title = s.title?.replace(/^[⠀-⣿✳✶✻✽·*◐◑◒◓⠂⠐]\s*/u, "").trim();
  const kind = kindShortName(s.kind);
  const redundant = title && [s.kind, kind.toLowerCase(), kindInfo(s.kind).label.toLowerCase()].includes(title.toLowerCase());
  if (title && !redundant && title.length < 48 && !/^[A-Z]:\\|\.exe$/i.test(title)) return title;
  return s.task || null;
}

export function sessionLabel(s: SessionInfo): string {
  const topic = sessionTopic(s);
  const kind = kindShortName(s.kind);
  if (!topic) return kind;
  return s.name || s.kind === "shell" ? topic : `${kind} · ${topic}`;
}
