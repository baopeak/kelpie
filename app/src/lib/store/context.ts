import type { Accessor, Setter } from "solid-js";
import type { SetStoreFunction } from "solid-js/store";
import type { AppState, BranchInfo, Project, SessionInfo, WorkspaceMeta, Workspace, Tab } from "../types";
import type { SettingsSection } from "../settings-catalog";

export interface Toast {
  text: string;
  /** `run` gets the click, for actions that open a menu at the button. */
  action?: { label: string; run: (e?: MouseEvent) => void };
}

export type Overlay = null | "cost" | "priorities" | "palette" | "quickopen" | "jump" | "dashboard" | "settings" | "newsession" | "board" | "worktree" | "runs" | "remote" | "hosts" | "update" | "answer" | "finish" | "review" | "try";

/** A pane of a tab (an empty pane a new session takes the place of). */
export type PaneTarget = { tabId: string; paneId: string };

export type StoreFn = (...args: any[]) => any;

export interface StoreDeps {
  update: (fn: (s: AppState) => void) => void;
  notify: (text: string, action?: Toast["action"], ms?: number) => void;
  sessionLabel: (s: SessionInfo) => string;
  workspace: (projectId: string) => Workspace;
  activeTab: (projectId: string) => Tab | undefined;
  focusPane: (projectId: string, tabId: string, paneId: string) => void;
  toggleFloating: (open?: boolean) => void;
  [key: string]: any;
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
