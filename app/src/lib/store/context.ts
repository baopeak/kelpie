import type { Accessor, Setter } from "solid-js";
import type { SetStoreFunction, Store } from "solid-js/store";
import type { AppState, BranchInfo, InboxItem, LayoutNode, Pane, Project, RecentItem, ReviewNote, SessionInfo, SessionKind, WorkspaceMeta, Workspace, Tab } from "../types";
import type { SettingsSection } from "../settings-catalog";
import type { SessionTree, SubRequest } from "../sub-sessions";

export interface Toast {
  text: string;
  /** `run` gets the click, for actions that open a menu at the button. */
  action?: { label: string; run: (e?: MouseEvent) => void };
}

export type Overlay = null | "accounts" | "account-switch" | "prompt-library" | "broadcast" | "cost" | "priorities" | "palette" | "quickopen" | "jump" | "dashboard" | "settings" | "newsession" | "board" | "worktree" | "runs" | "tasks" | "remote" | "hosts" | "update" | "answer" | "finish" | "review" | "try" | "sidequestion";

/** A pane of a tab (an empty pane a new session takes the place of). */
export type PaneTarget = { tabId: string; paneId: string };

/** Cross-slice calls, filled as the slices are constructed in their original order. */
export interface StoreDeps {
  update: (fn: (s: AppState) => void) => void;
  notify: (text: string, action?: Toast["action"], ms?: number) => void;
  canPersist: () => boolean;
  toggleZoom: (tabId: string, paneId: string) => void;
  sessionLabel: (s: SessionInfo) => string;
  metaKey: (path: string) => string;

  workspace: (projectId: string) => Workspace;
  ensureWorkspace: (projectId: string) => void;
  loadMeta: () => Promise<void>;
  switchProject: (id: string) => void;

  recordRecent: (kind: RecentItem["kind"], id: string, projectId: string) => void;
  refreshProjectInfo: (projectId: string, delay?: number) => void;
  daemonApi: Accessor<number>;
  checkDaemonApi: () => Promise<void>;
  handOverIfIdle: () => void;
  daemonNotes: Store<Record<string, ReviewNote[]>>;
  setDaemonNotes: SetStoreFunction<Record<string, ReviewNote[]>>;
  noteKeys: Store<Record<string, string>>;
  setNoteKeys: SetStoreFunction<Record<string, string>>;

  addInbox: (item: Omit<InboxItem, "id" | "at" | "read">) => string;
  markInbox: (id: string | "all", read?: boolean) => void;
  desktopNotify: (title: string, body: string, kind: InboxItem["kind"]) => Promise<void>;

  byHandle: (handle: number) => SessionInfo | undefined;
  forgetPlace: (id: string) => void;
  sessionTree: Accessor<SessionTree>;
  announceRequest: (r: SubRequest, notifyUser: boolean) => void;
  requestGone: (id: string) => void;
  loadSubState: () => Promise<void>;
  loadPriorityState: () => Promise<void>;
  loadOwed: () => Promise<void>;
  PHONE_START_BODY: () => string;
  addPhoneStart: (phone: string | undefined, sessionId: string | undefined, kind: string | undefined, projectId: string | null | undefined, what?: string) => string;
  loadPhoneStarts: (seen: number | undefined) => Promise<void>;

  useDaemonNotes: () => boolean;
  resolveNoteKeys: (projects: Project[]) => Promise<void>;
  applyNotes: (path: string, notes: ReviewNote[]) => void;
  loadNotes: () => Promise<void>;
  moveNotesToDaemon: () => Promise<void>;

  activeTab: (projectId: string) => Tab | undefined;
  addTab: (projectId: string, pane: Pane, opts?: { background?: boolean; preview?: boolean }) => Tab;
  setTabRoot: (projectId: string, tabId: string, root: LayoutNode, focus?: string) => void;
  focusPane: (projectId: string, tabId: string, paneId: string) => void;
  paneLocation: (sessionId: string) => { projectId: string; tabId: string; paneId: string } | null;
  isSessionVisible: (sessionId: string) => boolean;
  revealSession: (sessionId: string, opts?: { pulse?: boolean }) => void;

  familyPaneOf: (sessionId: string) => { projectId: string; tabId: string; paneId: string } | null;
  showInPane: (projectId: string, tabId: string, paneId: string, sessionId: string) => void;
  familyFallback: (s: SessionInfo) => SessionInfo | null;
  updatePane: (projectId: string, tabId: string, paneId: string, patch: Partial<Pane>) => void;
  profileLaunch: (kind: SessionKind, opts?: { yolo?: boolean; account?: string | null }) => { args: string[]; env?: Record<string, string> };

  resumable: (s: SessionInfo) => boolean;
  wakeVisible: () => void;
  resumeSession: (id: string) => Promise<void>;
  resumeAfterCrash: (s: SessionInfo) => void;
  resumeInterrupted: () => void;

  selectFloating: (id: string) => void;
  toggleFloating: (open?: boolean) => void;
}

export interface StoreCtx {
  state: AppState;
  setState: SetStoreFunction<AppState>;
  sessions: Record<string, SessionInfo>;
  setSessions: SetStoreFunction<Record<string, SessionInfo>>;
  setProjectInfo: SetStoreFunction<Record<string, BranchInfo>>;
  connected: Accessor<boolean>;
  sessionsKnown: Accessor<boolean>;
  setSessionsKnown: Setter<boolean>;
  overlay: Accessor<Overlay>;
  setOverlay: Setter<Overlay>;
  loaded: Accessor<boolean>;
  setToast: Setter<Toast | null>;
  zoomed: Accessor<Record<string, string>>;
  setZoomed: Setter<Record<string, string>>;
  setLastSwitchMs: Setter<number | null>;
  setSettingsSection: Setter<SettingsSection>;
  setSettingsItem: Setter<string | null>;
  meta: Record<string, WorkspaceMeta>;
  setMeta: SetStoreFunction<Record<string, WorkspaceMeta>>;
  canonKey: (p: Project) => string;
  resolveCanonKey: (p: Project) => void;
  /** Cross-slice callbacks, filled as the slices are constructed in their original order. */
  deps: StoreDeps;
  /** Set when saving could destroy data we could not back up or do not understand. */
  persistBlocked: { current: boolean };
  closingFromPane: Set<string>;
}
