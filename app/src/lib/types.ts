import type { SavedRegistryAgent } from "./agent-setup";
/** Mirrors `SessionInfo` from kelpied (crates/kelpied/src/session.rs). */
type SessionStatus = "idle" | "working" | "waiting" | "exited";
/** shell | custom | claude | codex | omp, or a preset agent id from `agent.presets` (gemini, cursor…). */
export type SessionKind = string;

export interface SessionInfo {
  /** Wall-clock ms since it has been waiting on the user (daemon API 7+). */
  waiting_since?: number;
  handle: number;
  id: string;
  project_id: string | null;
  name: string | null;
  kind: SessionKind;
  cwd: string;
  args: string[];
  env: Record<string, string>;
  agent_session_id: string | null;
  model: string | null;
  created_at: number;
  title: string | null;
  status: SessionStatus;
  unread: boolean;
  alive: boolean;
  exit_code: number | null;
  /** The last agent turn errored, or the process exited with a failure code on its own (absent from older daemons). */
  failed?: boolean;
  /** The last turn ended on the subscription's usage limit (Claude Code reports it; daemon API 12+). */
  limited?: boolean;
  pid: number | null;
  cols: number;
  rows: number;
  seq: number;
  chat: boolean;
  /** Wall-clock ms of the last output/input (0 = never). */
  last_activity: number;
  /** Was running when the daemon stopped (reboot, update, crash); not restarted since. */
  interrupted: boolean;
  /** The app is moving its conversation to the other view (terminal or chat): its process is about to stop on purpose. */
  switching?: boolean;
  /** Runs on another machine over SSH. */
  remote?: { dest: string; port?: number; config?: string; tmux: boolean } | null;
  /** The session whose agent opened this one with Kelpie's sub-session tools (daemon API 30+; absent: nobody's sub-session). */
  parent?: string;
  /** This session is a fork of another session's conversation (daemon API 63+). */
  forked_from?: { session: string; conversation: string; name?: string | null };
  /** How many sessions are above it (0 or absent: none). */
  depth?: number;
  /** What it last reported to its parent (absent until it does). */
  report?: SubReport;
  /** Temporary read-only side question of `parent` (daemon API addition); hidden from ordinary session lists. */
  side?: boolean;
  /** Most recent user prompt submitted to this session (additive, e.g. from mobile). */
  last_prompt?: { text: string; ts: number; source: string } | null;
  /** What it was asked to do, in a few words of the first prompt: its name while neither the person nor the agent gave it one. */
  task?: string;
  /** The person's latest prompt to it, in a few words. */
  doing?: string;
}

/** A sub-session's last report: what its row shows. `auto`: Kelpie worked it out from the session's state (waiting for the user,
 *  idle after work, exited) instead of the agent saying it. */
export interface SubReport {
  /** progress | blocked | needs_user | done | failed from the agent; also idle | exited when `auto`. */
  status: string;
  summary: string;
  /** Wall-clock ms. */
  at: number;
  auto?: boolean;
}

/** A note on a sub-session family's shared board (`sub.board`). Paths are advisory claims, not locks. */
export interface SubBoardPost {
  seq: number;
  from_id: string;
  from_label: string;
  text: string;
  paths: string[];
  /** Wall-clock ms. */
  at: number;
}

/** The app/user view of one lead's shared board. */
export interface SubBoard {
  lead_id: string;
  posts: SubBoardPost[];
}

/** The daemon's `page.open` event (API 35): an agent session asks this window to show a web page in its project. The daemon checked
 *  the address (http/https, no credentials); the window parses it again. */
export interface OpenPageRequest {
  session_id: string;
  project_id: string;
  url: string;
  title: string | null;
}

export type WorkStatus = "todo" | "progress" | "review" | "done";

export interface Project {
  id: string;
  name: string;
  path: string;
  color: string;
  /** Set for a git worktree shown under its repository's project. */
  parentId?: string;
  branch?: string;
  /** The branch this worktree was created from: what Finish merges into (unknown for worktrees added later). */
  baseBranch?: string;
  /** Workspace board column (default todo) and pin. */
  status?: WorkStatus;
  pinned?: boolean;
  /** A folder on another machine, reached over SSH (`path` is then its `ssh://` root). */
  remote?: { dest: string; port?: number; path: string; tmux: boolean; agents?: string[] };
  /** Saved SSH hosts linked to this project, each with the folder its panes start in there
   *  (the hosts themselves live in the SSH vault, shared by every project). */
  hosts?: ProjectHost[];
}

export interface ProjectHost {
  hostId: string;
  /** Folder on the host (empty: the host's start folder, else its login folder). */
  path: string;
}

/** Where a session runs when not on this computer: an ssh destination (a saved host's alias or
 *  `user@host`), the folder there, and whether it lives in the host's tmux. */
export interface SessionTarget {
  dest: string;
  port?: number;
  path: string;
  tmux: boolean;
}

export interface Worktree {
  path: string;
  head: string | null;
  branch: string | null;
  bare: boolean;
  detached: boolean;
  prunable: boolean;
}

export type PaneKind = "terminal" | "chat" | "file" | "diff" | "browser" | "empty";

export interface Pane {
  id: string;
  kind: PaneKind;
  /** Daemon session id (stable across daemon restarts), for terminal/chat panes. */
  sessionId?: string;
  /** Project-relative path for file/diff panes. */
  path?: string;
  staged?: boolean;
  /** A file or diff pane showing a turn of an agent session instead of the folder: the snapshot
   *  at the end of turn `n` (a diff compares it with the one before). */
  rev?: { session: string; n: number; prefix?: string };
  /** A diff pane comparing the folder with a branch (a review): the one it forked from. */
  base?: string;
  line?: number;
  /** Browser panes: the page shown. */
  url?: string;
  /** Browser panes an agent asked for or Kelpie opened for an agent's server: the session they were opened for. That session and its
   *  sub-sessions may use the pane with the browser tools; Stop on the pane's banner clears it. */
  openedBy?: string;
  /** Empty panes: the host their launcher starts on (copied from the pane that was split). */
  target?: SessionTarget;
}

export interface LeafNode {
  type: "leaf";
  id: string;
  pane: Pane;
}

export interface SplitNode {
  type: "split";
  id: string;
  /** row = side by side, col = stacked */
  dir: "row" | "col";
  /** Two or more, never a split of the same direction (see lib/layout.ts). */
  children: LayoutNode[];
  /** Share of each child, summing to 1. */
  sizes: number[];
}

export type LayoutNode = LeafNode | SplitNode;

/** A saved layout: its shape and what each pane runs (null = an empty pane) and where (no
 *  target = the project's own machine). */
export type LayoutTemplate =
  | { type: "leaf"; kind: SessionKind | null; target?: SessionTarget }
  | { type: "split"; dir: "row" | "col"; sizes: number[]; children: LayoutTemplate[] };

export interface SavedLayout {
  id: string;
  name: string;
  template: LayoutTemplate;
}

export interface Tab {
  id: string;
  root: LayoutNode;
  focus: string; // pane id
  /** Keystrokes typed in one terminal of this tab go to all of its terminals. */
  broadcast?: boolean;
  /** Tab label set by the user (otherwise the focused pane's title). */
  name?: string;
  /** Ephemeral single-file preview tab: replaced by the next previewed file until pinned or edited. */
  preview?: boolean;
}

type RightPanel = "files" | "git" | "search" | "history" | "issues" | "turns" | "review" | "plan" | "saved" | "processes" | "side" | "notes" | null;

export interface Workspace {
  tabs: Tab[];
  activeTab: string | null;
  rightPanel: RightPanel;
}

export interface AgentProfile {
  kind: SessionKind;
  label: string;
  args: string[];
  /** Extra environment for this agent's sessions. */
  env?: Record<string, string>;
  /** Claude `--permission-mode` / Codex `approval_policy`; empty = the agent's own default. */
  permission?: string;
}

/** A terminal colour theme the person made or imported (see `TerminalTheme` in lib/terminal-themes.ts). */
interface CustomTerminalTheme {
  id: string;
  label: string;
  dark: boolean;
  /** background, foreground, cursor, then ANSI 0–15. */
  colors: [string, string, string, ...string[]];
  selection?: string;
}

export interface Settings {
  fontFamily: string;
  fontSize: number;
  lineHeight: number;
  scrollback: number;
  cursorBlink: boolean;
  /** Terminal cursor shape (saved hosts may override it). */
  cursorStyle: "block" | "underline" | "bar";
  webgl: boolean;
  shellArgs: string[];
  rightPanelWidth: number;
  sidebarWidth: number;
  sidebarCollapsed: boolean;
  notifications: boolean;
  /** Also a desktop notification when a turn finishes (off: only when an agent needs you or fails). */
  notifyFinished: boolean;
  /** Toast once per shortcut when Kelpie keeps a key from the focused terminal. */
  shortcutHints: boolean;
  projectFilter: "all" | "running" | "attention";
  projectSort: "manual" | "recent";
  profiles: AgentProfile[];
  /** Agents' plan usage in the status bar (reads the agents' own sign-in). */
  usageMeters: boolean;
  /** Collapse duplicate status-bar quota meters into one compact chip when the focused terminal runs an agent with its own status line. */
  compactQuotaInCli?: boolean;
  /** Show the pinned last-prompt bar at the top of coding-agent terminal panes. */
  pinnedTerminalPrompt?: boolean;
  /** Per agent kind, whether it has a chip in the status bar; an agent not listed has one when it has data. */
  quotaAgents?: Record<string, boolean>;
  memoryMeter: boolean;
  /** Per-session cost cap in USD (0 = off): a session over it gets a red chip and an inbox entry. */
  costCap: number;
  /** Also press Esc in a session when it first passes the cap (only with an exact transcript match). */
  costCapEsc: boolean;
  quickCommands: QuickCommand[];
  theme: "dark" | "light";
  density: "comfortable" | "compact";
  /** Interface (not terminal) text scale, 0.9 – 1.2. */
  uiScale: number;
  /** Display masking for account names and e-mail addresses (screen sharing, demos). */
  hideIdentity: boolean;
  /** First-run tips; `tipsSeen` holds the ids already dismissed. */
  tips: boolean;
  tipsSeen: string[];
  /** manual: each agent asks as it normally does; yolo: launch with its skip-permission flags. */
  agentPermissions: "manual" | "yolo";
  /** Agent kinds left out of launchers. */
  hiddenAgents: string[];
  /** Side questions: which agent answers ("same" = the focused session's agent when it can), per-agent model, and how many
   *  recent output lines of the main session the question includes (0 = none, at most 200). */
  sideQuestionAgent?: string;
  sideQuestionModels?: Record<string, string>;
  sideQuestionLines?: number;
  /** Agents saved from the ACP registry (Settings → Agent setup → Find more agents); sent to the daemon with the plugin agents. */
  registryAgents?: SavedRegistryAgent[];
  /** Stop finished background agents after `hibernateMinutes` idle; resume when shown again. */
  hibernate: boolean;
  hibernateMinutes: number;
  /** Prevent idle sleep: never, while an agent works, or always. */
  keepAwake: "off" | "agents" | "always";
  /** Sessions not on screen run below normal CPU priority, so typing stays quick when the
   *  machine is busy (Windows). */
  prioritizeVisible: boolean;
  /** The global hotkey that stops a phone seeing this computer's screen (`Ctrl+Alt+Shift+K`). */
  screenStopHotkey: string;
  /** Still regions of a shared screen are sent once more as crisp images over the video. */
  screenCrispText: boolean;
  /** Paired phone records (`mobile.status` device ids) the person said are one phone paired several ways: record id → group id. Only how Settings →
   *  Mobile lists them; each record keeps its own key and permission. Entries go when their record is removed. */
  phoneGroups: Record<string, string>;
  /** Snapshot an agent's working folder when each turn ends (git folders on this computer), for
   *  the Turns panel and undo. */
  checkpoints: boolean;
  /** Programs in a session (agents, scripts) may drive other sessions through `kelpied`
   *  (`terminal send`, `call session.create`…). Off: only their own session. */
  agentsScripting: boolean;
  /** A session the subscription's usage limit stopped types (or sends) “continue” by itself once the limit lifts. The daemon
   *  keeps it (`daemon.set_policy` `auto_continue`), so it works with the window closed. Off: the banner's button does it. */
  autoContinue: boolean;
  /** A short chime with desktop notifications. */
  notificationSound: boolean;
  /** Look for a newer Kelpie on GitHub Releases (30 s after start, then every hour). */
  updateChecks: boolean;
  /** A release the user chose to skip; newer ones are offered again. */
  skippedUpdate?: string;
  /** The last release the window said was out, so each is announced once. */
  announcedUpdate?: string;
  /** Terminal colour theme id (lib/terminal-themes.ts); "default" follows the app theme. */
  terminalTheme: string;
  /** The person's own terminal colour themes (lib/theme-io.ts checks them; ids start with `custom:`). */
  customThemes: CustomTerminalTheme[];
  /** Editor soft wrap. */
  wordWrap: boolean;
  /** Agent for AI actions (commit message, pull request text). */
  aiAgent: "claude" | "codex";
  /** New agent sessions in a git folder: offer an isolated worktree (ask, off unless ticked),
   *  start in one (always, ticked unless unticked) or never offer it. Branch named from the first prompt. */
  autoWorktree?: "ask" | "always" | "never";
  /** Global floating terminal (not tied to a project). */
  floatingTerminal: boolean;
  /** Kip, the mascot: in the sidebar footer (agent status) and on empty screens. */
  mascot: boolean;
  /** Kip's animations: always, as the OS's animation setting says, or never. */
  mascotMotion: "on" | "system" | "off";
  /** Layouts saved from a tab, offered in the layout menu and the launcher. */
  layouts: SavedLayout[];
  /** After the session daemon restarts (reboot, update, crash): resume sessions when they are
   *  shown, all at once, or leave them stopped until you restart them. */
  resumeSessions: "shown" | "all" | "off";
  /** When Kelpie closes: stop the session daemon (sessions come back interrupted and resume) or keep it running in the
   *  background. Missing means stop. Updates never stop it. */
  daemonOnClose: "stop" | "keep";
  /** Ask before that stop when something still runs ("Don't ask again" turns it off). */
  askBeforeStop: boolean;
  /** With automatic startup on, the window opens minimized at sign-in. The registration itself is the operating system's. */
  startMinimized: boolean;
  /** Extra Claude Code / Codex / OMP / Antigravity / Devin sign-ins (lib/accounts.ts). */
  accounts: AgentAccount[];
  /** Account new sessions use, by agent; absent = the agent's default sign-in. */
  activeAccounts: Partial<Record<"claude" | "codex" | "omp" | "agy" | "devin", string>>;
  /** When enabled for an agent, new sessions automatically pick the account with the highest remaining cached quota. */
  autoPickAccount?: Partial<Record<"claude" | "codex" | "agy" | "devin", boolean>>;
  /** Export active Claude / Codex / OMP accounts into local Kelpie shell panes and floating terminals (default: true). */
  shellSyncAccounts?: boolean;
  /** Automatically switch an idle session to the highest-quota alternative account when it hits a usage limit. */
  autoSwitchOnLimit?: boolean;
  /** Which account automatic switching takes: the one with the most quota left (default) or the next in list order. */
  autoSwitchOrder?: "most" | "list";
  /** Accounts automatic switching never moves to, as quota cache keys (`agent`, `agent:id`). */
  autoSwitchSkip?: string[];
  /** Reusable parameterized prompt & workflow templates (Prompt Library). */
  promptTemplates?: PromptTemplate[];
  /** Per-project persistent Markdown scratchpad / context notes (referenced via `@notepad`). */
  projectNotes?: Record<string, string>;
  /** `ssh -F` file for remote projects (empty: ssh's default, ~/.ssh/config). */
  sshConfig: string;
  /** Saved hosts logged in as root where starting Claude Code in Yolo mode (it then asks for
   *  permissions) no longer explains why first. */
  rootYoloOk?: string[];
  /** Interface language (lib/i18n.ts); "system" follows the OS. */
  language: "system" | "en" | "vi";
  /** Voice dictation (lib/voice.ts): speech model id, Whisper language ("auto" detects), microphone (null: the default). */
  voice: { model: string | null; language: string; device: string | null };
  /** Ctrl/Cmd+click on a localhost link in a terminal opens it in a browser pane. */
  localhostInBrowser: boolean;
  /** A web page an agent starts gets a tab in the background. */
  agentWebTabs: boolean;
  /** Issue trackers and GitLab (tokens are in the OS credential store, not here). */
  integrations: { linear: boolean; jira: { url: string; email: string } | null; gitlabHosts: string[] };
}

/** An agent sign-in Kelpie can start sessions on (lib/accounts.ts). */
export interface AgentAccount {
  id: string;
  agent: "claude" | "codex" | "omp" | "agy" | "devin";
  label: string;
  /** The account's home (`CLAUDE_CONFIG_DIR` / `CODEX_HOME` / the omp profile dir) or, for the
   *  machine-wide agents (agy/devin), its metadata folder. */
  dir: string;
  /** Attached from an existing folder/profile: never created, seeded or deleted by Kelpie. */
  external?: boolean;
}

export interface QuickCommand {
  id: string;
  label: string;
  text: string;
  /** terminal: type into the focused shell (or a new one); agent: send as a prompt to the focused agent. */
  action: "terminal" | "agent";
  enter: boolean;
  /** null = every project. */
  projectId: string | null;
}

/** A reusable parameterized prompt / workflow template (Prompt Library). */
export interface PromptTemplate {
  id: string;
  title: string;
  description?: string;
  /** Template body supporting `{{var}}`, `{{var:default}}` and workspace vars (`{{project}}`, `{{branch}}`, `{{cwd}}`, `{{file}}`). */
  body: string;
  tags?: string[];
  /** Optional suggested agent kind ("claude", "codex", "agy", etc.). */
  agent?: string;
  /** "builtin" | "user" | "project" (loaded from `.kelpie/prompts/*.md`). */
  source?: "builtin" | "user" | "project";
  /** Relative path when loaded from a project file. */
  path?: string;
}

export interface HistoryItem {
  agent: "claude" | "codex" | "omp";
  id: string;
  /** Folder as the agent recorded it; resume launches here. */
  cwd: string;
  /** `cwd` in canonical form (long names), for matching projects. */
  folder: string;
  title: string | null;
  first_prompt: string | null;
  updated_at: number;
  /** null until the background count reaches this transcript. */
  turns: number | null;
  /** Config home of the account it belongs to (null = the agent's default). */
  home: string | null;
}

export interface UsageWindow {
  label: string;
  used_percent: number;
  resets_at: number | null;
  /** The model a window is for ("Opus"), when it is not the whole agent's; older apps' cached windows have none. */
  model?: string | null;
}

export interface ProviderUsage {
  windows: UsageWindow[];
  error: string | null;
  /** The plan the provider names ("Pro", "max"), when it says. */
  plan?: string | null;
  /** When the numbers were current (ms), for a source that reports them rather than being asked (Claude Code's status
   *  line, Antigravity's CLI run at most every 15 minutes). */
  updated_at?: number | null;
  /** The same for every sign-in to one subscription (Claude): two accounts with it have the same limits. */
  subscription?: string | null;
}

/** `usage_fetch`: Claude and Codex always; other agents whose provider says its limits (gemini, agy, devin, copilot, cursor,
 *  kimi), by agent kind, when the app has them. */
export interface UsageReport {
  claude: ProviderUsage;
  codex: ProviderUsage;
  [kind: string]: ProviderUsage | undefined;
}

/** A conversation's numbers from its transcript (app core `session_usage`). */
export interface SessionUsage {
  context_used: number;
  /** Absent when the agent does not say (OMP) or the model has no known window. */
  context_window: number | null;
  tokens_in: number;
  tokens_out: number;
  /** Whole conversation; null when any of it has no price (unknown model, Codex). */
  cost: number | null;
  /** The agent's own number (OMP) instead of an estimate at API prices (Claude). */
  cost_exact: boolean;
  model: string | null;
  /** The totals cover the whole transcript (false while a background count runs). */
  totals: boolean;
}

/** One cell of the usage report: a local day of one agent, project and model. */
export interface UsageRow {
  day: number;
  agent: string;
  project: string;
  model: string;
  tokens_in: number;
  tokens_out: number;
  cost: number;
  unpriced: number;
}

export interface UsageTotals {
  rows: UsageRow[];
  files: number;
  pending: number;
}

export interface MemoryStats {
  app: number;
  daemon: number;
  sessions: number;
  session_processes: number;
}

/** Notification inbox / activity feed entry. */
export interface InboxItem {
  id: string;
  at: number;
  /** `phone`: a phone started a session here. `resources`: the computer ran short of CPU, memory or disk space. */
  kind: "finished" | "waiting" | "automation" | "worktree" | "error" | "cost" | "phone" | "resources";
  title: string;
  body: string;
  sessionId?: string;
  projectId?: string;
  read: boolean;
}

/** A review note on a diff line, sent to an agent in a batch. */
export interface ReviewNote {
  id: string;
  path: string;
  /** 1-based line number on `side`. */
  line: number;
  side: "new" | "old";
  /** The line as it read when the note was made (context for the agent). */
  text: string;
  note: string;
  at: number;
  /** The agent that wrote it (`kelpied review add`); none for the user's own. */
  by?: string;
}

/** Folder comment / board status shared with agents through the daemon (`meta.*`). */
export interface WorkspaceMeta {
  path: string;
  comment: string | null;
  status: WorkStatus | null;
  updated_at: number;
}

export interface Automation {
  id: string;
  name: string;
  enabled: boolean;
  kind: string;
  prompt: string;
  cwd: string;
  project_id: string | null;
  args: string[];
  /** Session environment, incl. the account home (CLAUDE_CONFIG_DIR / CODEX_HOME). */
  env?: Record<string, string>;
  every: "hourly" | "daily" | "weekdays" | "weekly";
  /** HH:MM local time (hourly: the minute). */
  time: string;
  /** 0 = Sunday. */
  weekday: number;
  last_run: number;
  last_session: string | null;
  last_error: string | null;
  next_run: number;
  /** When the run finishes: "review" moves the folder's card to the Review column. */
  deliver?: "review" | null;
  /** Runs on an event instead of the clock (`every` / `time` / `weekday` are then unused). */
  trigger?: AutomationTrigger | null;
  /** agent: a new session; quick: a saved prompt typed into an idle session of the agent; shell: a program, no shell. */
  action?: "agent" | "quick" | "shell";
  shell?: { program: string; argv: string[]; approved_hash?: string | null } | null;
  quick_label?: string | null;
  /** Records what it would do and does nothing. */
  dry_run?: boolean;
  last_note?: string | null;
  cap_day?: string;
  cap_count?: number;
}

export type AutomationEventKind = "file" | "turn" | "commit" | "pr_checks_failed" | "finished";

interface AutomationTrigger {
  event: AutomationEventKind;
  /** file: comma-separated patterns relative to the folder. */
  glob: string;
  daily_cap: number;
}

/** What the window tells the daemon (`automation.event`). */
export interface AutomationEvent {
  kind: "file" | "pr_checks_failed" | "finished";
  root: string;
  files?: string[];
  branch?: string;
  commit?: string;
  number?: number;
}

export interface AutomationState {
  paused: boolean;
  /** Why saving is refused (a damaged automations file, or a newer list found beside an older one). */
  error: string | null;
  /** What the user can do about it: dismiss the notice, or restore / keep the newer list. */
  fix?: "dismiss" | "restore" | null;
}

export interface RecentItem {
  kind: "session" | "project" | "file";
  /** Session id, project id, or project-relative path for files. */
  id: string;
  projectId: string;
  at: number;
}

export interface AppState {
  /** 2: projects may be worktrees (parentId/branch) with a board status.
   *  3: splits have any number of children (`children` / `sizes`). */
  version: 3;
  projects: Project[];
  activeProject: string | null;
  workspaces: Record<string, Workspace>;
  settings: Settings;
  recent: RecentItem[];
  /** Projects whose session list is folded in the sidebar. */
  collapsed: Record<string, boolean>;
  /** Repositories whose quiet worktrees are listed in full instead of under "N more worktrees". */
  worktreesExpanded?: Record<string, boolean>;
  /** Shortcut overrides by command id: a chord like "mod+alt+p", or "" for none. */
  keymap: Record<string, string>;
  /** The setup, tabs, copy and link of `.kelpie.yaml` (canonical text) the user agreed to run, by repository path. */
  approvedSetups: Record<string, string>;
  /** The `check:` commands the user agreed to run, by repository path (a different list needs approval again). */
  approvedChecks?: Record<string, string[]>;
  /** Sessions Kelpie stopped to save memory (hibernation, sleeping worktrees): resumed when shown. */
  hibernated: string[];
  inbox: InboxItem[];
  /** The newest phone start (the audit log's time) already in Activity or seen: those newer are added when the window connects
   *  (`phone-starts.ts`). Unset until it is first remembered. */
  phoneStartsSeen?: number;
  /** Changes of pull requests a person accepted for one head commit (a new commit asks again); the oldest are dropped. */
  acceptedFlags?: FlagAcceptance[];
  /** Tabs of sub-sessions were folded into their parent's tab (done once, when sub-sessions moved into the parent's pane). */
  subTabsFolded?: boolean;
  /** The sidebar place (a creation time, ms) of a session that took over another's conversation (a switch between terminal and
   *  chat): the replaced session's, so the conversation keeps its row's place. Only such sessions are listed; dropped when they
   *  close. */
  sessionSince?: Record<string, number>;
  /** Diff review notes by project id: only those of a daemon older than API 13 (it keeps them from there). */
  reviewNotes: Record<string, ReviewNote[]>;
  /** Prompts sent from the composer, newest first, by project id. */
  promptHistory?: Record<string, string[]>;
  /** Floating terminal: its sessions (tab order) and the one shown. */
  floating: { sessions: string[]; active: string | null; open: boolean };
}

export interface BranchInfo {
  is_repo: boolean;
  branch: string | null;
  dirty: boolean;
  ahead: number;
  behind: number;
}

export interface DirEntry {
  name: string;
  path: string;
  is_dir: boolean;
  is_symlink: boolean;
  size: number;
  ignored: boolean;
}

export interface FileContent {
  text: string | null;
  base64: string | null;
  size: number;
  mtime: number;
  truncated: boolean;
  binary: boolean;
  /** A host's file read whole: the POSIX `cksum` of its bytes, for a save to compare (text may be decoded lossily). */
  cksum?: string | null;
}

export interface GitFile {
  path: string;
  orig_path: string | null;
  index: string;
  worktree: string;
}

export interface GitStatus {
  is_repo: boolean;
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: GitFile[];
  truncated: boolean;
}

export interface AttachReply {
  mode: "delta" | "reset";
  raw: boolean;
  seq: number;
  cols: number;
  rows: number;
  data: string; // base64
}

/** One name in a folder listing of a host (`sftp.list`) or of this computer (`local.list`). Mirrors `files::Entry`. */
export interface RemoteEntry {
  name: string;
  kind: "file" | "dir" | "link" | "other";
  size: number;
  /** Seconds since the epoch. */
  mtime: number;
  /** Permission bits (`0o7777`); null on this computer under Windows. */
  mode: number | null;
  uid: number | null;
  gid: number | null;
  /** The uid / gid as text (SFTP v3 sends no names); names only from a server that adds them. */
  owner: string | null;
  group: string | null;
  link_target: string | null;
  /** False for a name that is not UTF-8 on the host: shown dimmed, never selected. */
  readable_name: boolean;
  hidden: boolean;
}

/** What `stat` / `lstat` say about a path (`files::Meta`). */
export type RemoteMeta = Omit<RemoteEntry, "name" | "owner" | "group" | "link_target" | "readable_name" | "hidden">;

/** One end of a transfer: this computer (no `dest`) or a host. */
interface XferEnd {
  dest?: string;
}

type XferState = "queued" | "scanning" | "running" | "waiting" | "paused" | "reconnecting" | "interrupted" | "failed" | "done" | "cancelled";
/** Host to host: direct when the first host logs in to the second by itself, else through this computer ("relay"). */
export type XferRoute = "auto" | "relay";
type XferPolicy = "ask" | "replace" | "skip" | "keep_both" | "newer" | "skip_identical";
export type XferChoice = "replace" | "skip" | "keep_both" | "newer" | "skip_identical" | "overwrite" | "save_copy" | "discard";

/** A file waiting for the person's answer (`files::queue::Question`). */
export interface XferQuestion {
  id: number;
  path: string;
  src: RemoteMeta;
  dst: RemoteMeta;
  identical: boolean;
  /** A file and a folder of the same name: only skip or keep both. */
  kind_clash: boolean;
  /** The target changed after it was approved, or since the file was opened for editing. */
  changed: boolean;
}

/** A transfer job as the daemon reports it (`files::queue::Job`). */
export interface XferJob {
  id: string;
  kind: "copy" | "delete" | "chmod";
  src: XferEnd;
  dst: XferEnd;
  items: string[];
  dst_dir: string;
  conflict: XferPolicy;
  preserve: boolean;
  mode: number | null;
  dirs_only_x: boolean;
  expect: { size: number; mtime: number } | null;
  /** Host to host: how it should travel, how it did, and why it did not go direct. */
  route: XferRoute;
  route_used: "direct" | "relay" | null;
  route_reason: string | null;
  state: XferState;
  attempt: number;
  next_s: number;
  totals: { files: number; bytes: number; done_files: number; done_bytes: number; skipped: number; failed: number };
  speed_bps: number;
  eta_s: number | null;
  current: string | null;
  questions: XferQuestion[];
  error: string | null;
  failures: { path: string; error: string }[];
  walk: { folder_links: number; broken_links: number; unreadable_names: number; special: number; unlistable: number };
  /** Names the target could not hold, as [wanted, saved as]. */
  renamed: [string, string][];
  created: number;
  updated: number;
  finished: number | null;
}

/** Which page a phone paired on, from the code the desktop issued: this computer's Tailscale origin, its own HTTPS listener, the app the relay hosts, or a
 *  page over plain HTTP. */
export type MobilePageKind = "ts" | "own" | "hosted" | "plain";

/** What a device in `mobile.status` says of its page (absent below `HOSTED_API`; null for a phone paired before pages were recorded). */
export interface MobileDevicePage {
  page?: string | null;
  page_kind?: MobilePageKind | null;
}

/** A paired phone held at its app lock that asks the person to allow setting up its passkey (`lock_asks` in `mobile.status`, daemon API 61). Allow is
 *  `mobile.reset_lock`, verified; Not now is `mobile.lock_ask_dismiss`. `at`: when it asked (ms); `expires_in`: seconds it still waits. */
export interface MobileLockAsk {
  id: string;
  name: string;
  at: number;
  expires_in: number;
  /** The phone's key as the pairing prompt showed it (four groups of four); the phone's waiting screen shows the same. */
  fingerprint: string;
}

/** A phone waiting for the person to type its code (`pending` in `mobile.status`, and the `mobile.pair_request` event). */
export interface MobilePairRequest {
  id: string;
  name: string;
  kind: "app" | "pwa";
  fingerprint: string;
  want: "read" | "write" | "control";
  address: string;
  /** The page its code was for (absent below `HOSTED_API`). */
  origin_kind?: MobilePageKind;
}

/** The app the relay hosts at its own origin, as `relay.hosted` in `mobile.status` says (absent below `HOSTED_API`). */
interface MobileHostedStatus {
  /** A phone can pair on it now. */
  available: boolean;
  /** `https://<relay host>`; null for a relay that is not `wss://`. */
  origin: string | null;
  /** The app's version, from its `version.json`. */
  version: string | null;
  /** Why it cannot be used, in plain words; null when it can. */
  reason: string | null;
  /** The install page's QR code (an SVG, no secret in it). */
  install_qr: string | null;
}

/** What `HOSTED_API` adds to `relay` in `mobile.status`. */
export interface MobileRelayHosted {
  /** The relay's protocol on the connection that is up (2: several page origins); null while not connected. */
  version: number | null;
  hosted: MobileHostedStatus;
  /** Phones paired on the hosted app at the relay's present origin: a new relay address cuts them off. */
  hosted_devices: number;
}

/** What `HOSTED_API` adds to `mobile.status` itself. */
export interface MobileHostedFields {
  /** This network's listeners are on. */
  lan: boolean;
  /** Nothing in the store was set up by a person: a new setup gets the hosted app over the relay. */
  new_store: boolean;
}

/** The screen without Tailscale, as `mobile.status` says it (`screen`). `doubted`: the stored setting failed its integrity check and counts as off until it
 *  is set again. The relay WebSocket's use is counted per calendar month on this computer. */
export interface MobileScreenStatus {
  remote: boolean;
  methods: { tailscale: boolean; p2p: boolean; relay_turn: boolean; relay_ws: boolean };
  relay_ws_kbps: number;
  relay_ws_month_mb: number;
  relay_ws_used_mb: number;
  /** TURN through the relay (API 43): the caps (MB) and what was used, and why there is none now (null: nothing in the way). */
  turn_session_mb?: number;
  turn_day_mb?: number;
  turn_month_mb?: number;
  turn_used_day_mb?: number;
  turn_used_month_mb?: number;
  turn?: string | null;
  doubted: boolean;
  /** The answer to "May phones see and control this computer's screen?" (API 60): null while it was never given. */
  control?: boolean | null;
}

/** `mobile.pair_start`'s answer. */
export interface MobilePairStart {
  url: string;
  qr: string;
  expires_in: number;
  kind: "app" | "pwa";
  tls: boolean;
  tailscale: boolean;
  relay: boolean;
  passkey: boolean;
  /** A code for the hosted app (absent below `HOSTED_API`). */
  hosted?: boolean;
}

export interface XferStart {
  kind?: "copy" | "delete" | "chmod";
  src: XferEnd;
  dst?: XferEnd;
  items: string[];
  dst_dir?: string;
  conflict?: XferPolicy;
  preserve?: boolean;
  mode?: number;
  /** chmod: the bits the person changed (only these take `mode`'s value). */
  mask?: number;
  dirs_only_x?: boolean;
  /** One file's upload replaces the target only while it is still this size and time (an edited file). */
  expect?: { size: number; mtime: number };
  route?: XferRoute;
}

/** One flagged file of a pull request's change that a person accepted, for one head commit of one project. */
export interface FlagAcceptance { project: string; head: string; path: string; what: string }

/** What a Mac allows Kelpie for the screen (`screen_permissions`): Screen Recording and Accessibility. */
export type MacPermissions = { screen: boolean; accessibility: boolean };
export type MacPermissionId = keyof MacPermissions;
