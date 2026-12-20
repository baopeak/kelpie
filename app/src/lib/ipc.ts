// Typed wrappers around the Tauri commands in app/src-tauri/src.
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { locale } from "./i18n";
import type { AttachReply, BranchInfo, MacPermissionId, MacPermissions, Worktree, DirEntry, FileContent, GitStatus, HistoryItem, MemoryStats, RemoteEntry, RemoteMeta, SessionInfo, SessionUsage, SubBoard, UsageReport, UsageTotals, XferChoice, XferJob, XferStart } from "./types";

export const daemon = <T = unknown>(method: string, params: object = {}) =>
  invoke<T>("daemon_call", { method, params });

/** A phone-access decision (approve a phone, raise what one may do, reset phone access, keep unused phones longer). The daemon
 *  accepts these only from the verified app and asks the operating system to verify the person (Windows Hello or the OS
 *  password) before one that raises access takes effect. What that prompt says is the daemon's own text; `lang` only picks its
 *  language. `daemon()` refuses the first three. */
export const mobileSecure = <T = unknown>(method: "mobile.approve" | "mobile.set_permission" | "mobile.reset" | "mobile.set_options" | "mobile.set_tailscale" | "mobile.set_lock" | "mobile.set_screen" | "mobile.reset_lock" | "mobile.set_relay" | "mobile.relay_recreate" | "notify.telegram_bind", params: object) =>
  invoke<T>("mobile_secure_call", { method, params: { ...params, lang: locale() } });

/** The user's answer to a sub-session request (the approval card). `always` also turns the policy to allow. */
export const subAnswer = (id: string, decision: "once" | "session" | "always" | "deny") => daemon<unknown>("sub.answer", { id, decision });
/** Requests still waiting for the user (the daemon keeps them for 5 minutes). */
export const subPending = () => daemon<unknown[]>("sub.pending");
/** The shared notes of the sub-sessions below `leadId` (read-only for the person). */
export const subBoard = (leadId: string) => daemon<SubBoard>("sub.board", { lead_id: leadId });
/** The record of checks a change still owes (API 47): every project's entries, open ones first. */
export const owedList = (project?: string) => daemon<unknown[]>("owed.list", project ? { project } : {});
/** Records a check someone still has to make; `closes_by` says what proves it. */
export const owedOpen = (entry: { project: string; kind: string; what: string; closes_by: string; pr?: number }) => daemon<unknown>("owed.open", entry);
/** Closes a check. The daemon refuses an empty `evidence` (a path, a link, the owner's word). */
export const owedClose = (id: string, evidence: string) => daemon<unknown>("owed.close", { id, evidence });
/** The daemon's policy. The sub-session part: `sub_sessions` off|ask|allow, `sub_max` (0: automatic), read-only `sub_auto_max`. The browser-pane
 *  part: `browser_agents` off|read|act, `browser_eval`, `browser_sites` (origins). */
/** What a Mac allows Kelpie for the screen; null on any other computer, and on a Mac that cannot share its screen. */
export const screenPermissions = () => invoke<MacPermissions | null>("screen_permissions");
/** Opens System Settings where the person allows Kelpie `what`, asking macOS first. */
export const screenOpenPermission = (what: MacPermissionId) => invoke<void>("screen_open_permission", { what });

export const policyGet = () => daemon<unknown>("daemon.policy");
export const subPolicySet = (patch: { sub_sessions?: "off" | "ask" | "allow"; sub_max?: number; sub_heartbeat?: number; board_parallel?: number }) => daemon<unknown>("daemon.set_policy", patch);
export const browserPolicySet = (patch: { browser_agents?: "off" | "read" | "act"; browser_eval?: boolean; browser_sites?: string[] }) => daemon<unknown>("daemon.set_policy", patch);
/** The window-tools part of the policy: `window_agents` off|on, `window_visible` (agents may use the person's own desktop). */
export const windowPolicySet = (patch: { window_agents?: "off" | "on"; window_visible?: boolean }) => daemon<unknown>("daemon.set_policy", patch);
/** The latest things agents did in browser panes, as the daemon logged them: `{entries: [{at, session, label, tool, host, target, ok, error}]}`. */
export const browserAudit = (limit: number) => daemon<unknown>("browser.audit", { limit });

/** Answers a request the daemon sent this window (`preq`): a result, or an error the daemon passes on. */
export const providerReply = (preq: number, result: unknown, error: string | null) => invoke<void>("provider_reply", { preq, result, error });

export const listSessions = () => daemon<SessionInfo[]>("session.list");

export interface CreateSession {
  /** The new session's id, when the caller needs it before the session exists (the daemon picks one otherwise). */
  id?: string;
  kind: string;
  cwd: string;
  project_id?: string;
  name?: string;
  args?: string[];
  env?: Record<string, string>;
  agent_session_id?: string;
  cols?: number;
  rows?: number;
  chat_argv?: string[];
  /** First message for an agent (argument or typed once ready). */
  prompt?: string;
  /** Runs on another machine over SSH (cwd is a path there). */
  remote?: { dest: string; port?: number; config?: string; tmux: boolean };
  /** The session this one replaces (a conversation moved between terminal and chat view): it takes over that session's place
   *  among the sub-sessions (its parent, its children, its mail). Daemon API 30+; an older daemon ignores it. */
  lineage_from?: string;
  /** Fork of this Kelpie session's conversation (daemon API 63+). */
  fork_from?: string;
}
export const createSession = (p: CreateSession) => daemon<SessionInfo>("session.create", p);
/** Starts the focused session's temporary read-only side-question agent. */
export const sideQuestion = (p: { parent_id: string; kind: string; model?: string; prompt: string; env?: Record<string, string> }) => daemon<SessionInfo>("session.side_question", p);

export function attachTerminal(handle: number, since: number | null, onData: (seq: number, data: Uint8Array) => void) {
  const channel = new Channel<ArrayBuffer>();
  channel.onmessage = (msg) => {
    const buf = msg instanceof ArrayBuffer ? msg : (msg as unknown as ArrayBuffer);
    const view = new DataView(buf);
    const seq = Number(view.getBigUint64(0, true));
    onData(seq, new Uint8Array(buf, 8));
  };
  return invoke<AttachReply>("term_attach", { handle, since, channel });
}

export const detachTerminal = (handle: number) => invoke<void>("term_detach", { handle });
export const sendInput = (handle: number, data: string, binary = false) =>
  invoke<void>("term_input", { handle, data, binary });

/** The saved app state (`null`: none yet). `restored`: the file was missing or damaged (a power cut) and its previous save was used;
 *  `damaged_copy`: where a copy of the damaged file was kept. */
export type LoadedState = { state: unknown; restored: boolean; damaged_copy: string | null };
export const loadState = () => invoke<LoadedState>("state_load");
export const saveState = (state: unknown) => invoke<void>("state_save", { state });
export const stateBackup = (label: string) => invoke<string | null>("state_backup", { label });
export const loadBookmarks = () => invoke<unknown>("bookmarks_load");
/** Applied to the file as it is now. `at_limit`: `add` was refused, the project has this many. */
export const applyBookmarks = (change: { add?: unknown; remove?: string }) => invoke<{ items: unknown[]; at_limit: number | null }>("bookmarks_apply", change);
/** `text` with recognisable credentials masked (`kelpie_proto::redact`): for anything Kelpie
 *  sends out of a session. */
export const redact = (text: string) => invoke<string[]>("redact_batch", { texts: [text] }).then((r) => r[0] ?? "");
/** Closing Kelpie (src-tauri/src/quit.rs): the window handles `quit-requested` from now on. */
export const quitGuard = () => invoke<void>("quit_guard");
/** A `quit-requested` arrived (the window is not hung). */
export const quitSeen = () => invoke<void>("quit_seen");
/** Exits the app; `stopDaemon` stops the session daemon gracefully first. */
export const quitApp = (stopDaemon: boolean) => invoke<void>("quit_app", { stopDaemon });
export const platformInfo = () => invoke<{ os: string; home: string; data_dir: string; api: number; version: string; security: number; e2e: boolean }>("platform_info");
/** Whether the operating system starts Kelpie at sign-in (its current truth, not app state). */
export const autostartGet = () => invoke<boolean>("autostart_get");
/** Writes or removes the sign-in registration; enabling rewrites the executable path and arguments. */
export const autostartSet = (enabled: boolean, minimized: boolean) => invoke<void>("autostart_set", { enabled, minimized });

export interface LocalStat { abs: string; is_dir: boolean }
export const canonicalPath = (path: string) => invoke<string>("fs_canonical", { path });
export const isDir = (path: string) => invoke<boolean>("fs_is_dir", { path });
export const statLocal = (path: string) => invoke<LocalStat | null>("fs_stat_local", { path });
export const listDir = (root: string, path: string) => invoke<DirEntry[]>("fs_list_dir", { root, path });
export const readFile = (root: string, path: string, maxBytes?: number, asBase64 = false) =>
  invoke<FileContent>("fs_read_file", { root, path, maxBytes, asBase64 });
/** Mints a byte-stream token for a project-relative file (video/audio/pdf in the viewer), bound to this webview. */
export const fileStreamOpen = (root: string, rel: string) =>
  invoke<{ token: string; size: number; mime: string }>("file_stream_open", { root, rel });
/** Drops the token: the viewer closing or switching files. Unknown tokens are fine. */
export const fileStreamClose = (token: string) => invoke<unknown>("file_stream_close", { token });
/** Opens a project-relative file with the OS default app (the same path guard as the reader). */
export const fileOpenDefault = (root: string, rel: string) => invoke<unknown>("file_open_default", { root, rel });
/** `expectedCksum` (POSIX `cksum` of what was read) is checked on a host, where times are whole seconds. `confine`: on a host,
 *  the file after links must be inside the project (the editor's save does not ask for it). */
export const writeFile = (root: string, path: string, content: string, expectedMtime?: number, force = false, expectedCksum?: string, confine?: boolean) =>
  invoke<{ ok: boolean; conflict: boolean; mtime: number }>("fs_write_file", { root, path, content, expectedMtime, force, expectedCksum, confine });
export const createEntry = (root: string, path: string, dir: boolean) => invoke<void>("fs_create", { root, path, dir });
export const renameEntry = (root: string, from: string, to: string) => invoke<void>("fs_rename", { root, from, to });
export const deleteEntry = (root: string, path: string) => invoke<void>("fs_delete", { root, path });
export const revealEntry = (root: string, path: string) => invoke<void>("fs_reveal", { root, path });
export const watchRoot = (root: string) => invoke<void>("fs_watch", { root });
export const unwatchRoot = (root: string) => invoke<void>("fs_unwatch", { root });

export interface QuickOpenHit {
  path: string;
  score: number;
  indices: number[];
  is_dir: boolean;
  mtime?: number;
  size?: number;
  ignored?: boolean;
}
export interface QuickOpenOptions {
  includeIgnored?: boolean;
  subpath?: string;
  withMeta?: boolean;
}
/** Fuzzy file search; `dirs` also returns folders (their path ends in `/`). */
export const quickOpen = (root: string, query: string, limit = 60, dirs = false, opts?: QuickOpenOptions) =>
  invoke<QuickOpenHit[]>("quick_open", {
    root,
    query,
    limit,
    dirs,
    ...(opts?.includeIgnored !== undefined ? { includeIgnored: opts.includeIgnored } : {}),
    ...(opts?.subpath ? { subpath: opts.subpath } : {}),
    ...(opts?.withMeta !== undefined ? { withMeta: opts.withMeta } : {}),
  });

export interface ByteRange { offset: number; total_size: number; bytes_b64: string }
export const readBytesRange = (root: string, path: string, offset: number, length = 16384) =>
  invoke<ByteRange>("fs_read_bytes_range", { root, path, offset, length });

export interface ArchiveEntry { path: string; size: number; compressed_size: number | null; is_dir: boolean }
export interface ArchiveListing { kind: string; total_entries: number; truncated: boolean; entries: ArchiveEntry[] }
export interface ArchiveEntryContent { path: string; content: string; size: number; truncated: boolean; binary: boolean }
export const inspectArchive = (root: string, path: string) => invoke<ArchiveListing>("fs_inspect_archive", { root, path });
export const readArchiveEntry = (root: string, path: string, entry: string) =>
  invoke<ArchiveEntryContent>("fs_read_archive_entry", { root, path, entry });

export interface XlsxSheet { name: string; rows: string[][]; total_rows: number; truncated: boolean }
export interface XlsxWorkbook { sheets: XlsxSheet[] }
export const readXlsx = (root: string, path: string) => invoke<XlsxWorkbook>("fs_read_xlsx", { root, path });

export type DocxBlock =
  | { kind: "heading"; level: number; text: string }
  | { kind: "paragraph"; text: string }
  | { kind: "list_item"; text: string }
  | { kind: "table"; rows: string[][] };
export interface DocxDocument { blocks: DocxBlock[]; truncated: boolean }
export const readDocx = (root: string, path: string) => invoke<DocxDocument>("fs_read_docx", { root, path });

export interface SqliteHeaderInfo {
  valid: boolean;
  file_size: number;
  page_size: number;
  page_count: number;
  encoding: string;
  cli_available: boolean;
}
export interface SqliteInspectResult {
  header: SqliteHeaderInfo;
  tables: string[];
  selected_table: string | null;
  columns: string[];
  rows: unknown[][];
  total_rows: number | null;
  offset: number;
  limit: number;
  note: string | null;
}
export const inspectSqlite = (root: string, path: string, table?: string, offset = 0, limit = 100) =>
  invoke<SqliteInspectResult>("fs_inspect_sqlite", { root, path, table: table ?? null, offset, limit });

export interface ResolvedPath { rel: string; is_dir: boolean }
/** Where each candidate path is in the project (absolute inside it, under `cwd`, under the root,
 *  or by index suffix), or null. At most 16 candidates; never outside the project. */
export const pathResolve = (root: string, cwd: string | undefined, candidates: string[]) =>
  invoke<(ResolvedPath | null)[]>("path_resolve", { root, cwd: cwd ?? null, candidates });
/** Opens the item itself in the OS file manager (a folder opens; unlike `revealEntry`'s select-in-parent). */
export const openEntry = (root: string, path: string) => invoke<void>("fs_open", { root, path });

/** Saves bytes (base64) in the temp folder under a known extension; the path of the file. */
export const writeTempFile = (label: string, ext: string, base64: string) => invoke<string>("fs_write_temp", { label, ext, base64 });
/** A picture file (dropped on the composer) as base64 with its type. */
export const readImage = (path: string) => invoke<{ mime: string; base64: string }>("fs_read_image", { path });

export interface TextHit { path: string; line: number; column: number; text: string }
export const searchText = (root: string, query: string, regex: boolean, caseSensitive: boolean, folder?: string) =>
  invoke<{ hits: TextHit[]; truncated: boolean; files_searched: number }>("search_text", { root, query, regex, caseSensitive, folder });

export const gitStatus = (root: string) => invoke<GitStatus>("git_status", { root });
export const gitWorktrees = (root: string) => invoke<Worktree[]>("git_worktrees", { root });
/** `existing`: check out the local branch `branch` in the new worktree instead of creating it from `base`. */
export const gitWorktreeAdd = (root: string, path: string, branch: string, base?: string, existing?: boolean) => invoke<void>("git_worktree_add", { root, path, branch, base, existing });
export const gitWorktreePrune = (root: string) => invoke<void>("git_worktree_prune", { root });
export const gitShowFile = (root: string, rev: string, path: string) => invoke<string | null>("git_show_file", { root, rev, path });
export const gitHead = (root: string) => invoke<string>("git_head", { root });
export const gitOrphanCommits = (root: string) => invoke<number>("git_orphan_commits", { root });
export const processesAlive = (pids: number[]) => invoke<number[]>("processes_alive", { pids });
export const gitWorktreeRemove = (root: string, path: string, force = false) => invoke<void>("git_worktree_remove", { root, path, force });
export const gitBranchInfo = (root: string) => invoke<BranchInfo>("git_branch_info", { root });
export const gitFileVersions = (root: string, path: string, staged: boolean, base?: string) =>
  invoke<{ original: string | null; modified: string | null }>("git_file_versions", { root, path, staged, base });

/** What one worktree changed against the branch it will be merged into (git_finish.rs). */
export interface ReviewChanges {
  path: string;
  ok: boolean;
  error: string | null;
  branch: string | null;
  files: string[];
  truncated: boolean;
  commits: number;
  uncommitted: number;
  added: number;
  deleted: number;
  /** The change touches `.kelpie.yaml`. */
  config_changed: boolean;
}
/** `names_only`: just which files changed (the overlap watch), no line or commit counts. */
export const reviewChanges = (targets: { path: string; base: string; names_only?: boolean }[], force = false) => invoke<ReviewChanges[]>("review_changes", { targets, force });

export interface FinishInspect {
  /** The branch the worktree's HEAD is on, read by the backend; null on a detached HEAD. */
  branch: string | null;
  uncommitted: { path: string; status: string; size: number }[];
  /** Folders holding a git repository of their own. */
  embedded: string[];
  conflicts: string[];
  operation: string | null;
  /** The branch's commits would conflict with the base in these files. */
  merge_conflicts: string[];
  base_checkout: string | null;
  base_checkout_dirty: boolean;
}
export const finishInspect = (root: string, worktree: string, base: string) => invoke<FinishInspect>("finish_inspect", { root, worktree, base });
/** Commits exactly `paths`; `extra` lists changed files that were not among them (then nothing is committed). */
export const finishWipCommit = (worktree: string, branch: string, message: string, paths: string[]) => invoke<{ commit: string | null; extra: string[] }>("finish_wip_commit", { worktree, branch, message, paths });
/** Cancel belongs to one worktree's Finish; `finishReset` forgets it when a Finish begins or ends. */
export const finishCancel = (worktree: string) => invoke<void>("finish_cancel", { worktree });
export const finishReset = (worktree: string) => invoke<void>("finish_reset", { worktree });
export const finishRestoreBranch = (root: string, branch: string, tip: string, worktree?: string) => invoke<void>("finish_restore_branch", { root, branch, tip, worktree });

export type FinishStrategy = "squash" | "merge" | "rebase";
export interface CheckResult { command: string; ok: boolean; code: number | null; output: string }
export type Integrated =
  | { state: "merged"; commit: string; tip: string; checkout_updated: string | null; branch_deleted: boolean; branch_note: string | null; checks: CheckResult[] }
  | { state: "nothing"; tip: string; branch_deleted: boolean; branch_note: string | null }
  | { state: "conflict"; files: string[] }
  | { state: "check_failed"; checks: CheckResult[]; cleanup_error: string | null }
  | { state: "base_moved" }
  | { state: "checkout_dirty"; path: string; files: string[] }
  | { state: "worktree_changed"; files: string[] }
  | { state: "config_blocked"; files: string[] }
  | { state: "cancelled" };
export const finishIntegrate = (args: { root: string; worktree: string; branch: string; base: string; strategy: FinishStrategy; message: string; checks: string[]; copy: string[]; link: string[]; allow_config_change: boolean; delete_branch: boolean }) =>
  invoke<Integrated>("finish_integrate", { args });
export const gitStage = (root: string, paths: string[], stage: boolean) => invoke<void>("git_stage", { root, paths, stage });
export const gitDiscard = (root: string, paths: string[], untracked: string[]) => invoke<void>("git_discard", { root, paths, untracked });
export const gitCommit = (root: string, message: string, amend = false) => invoke<string>("git_commit", { root, message, amend });

export type RemoteAction = "push" | "pull" | "sync" | "force_push";
export const gitRemote = (root: string, action: RemoteAction) => invoke<string>("git_remote", { root, action });
export const gitRepoState = (root: string) => invoke<{ operation: "merge" | "rebase" | "cherry-pick" | "revert" | null; has_remote: boolean }>("git_repo_state", { root });
export const gitAbort = (root: string) => invoke<string>("git_abort", { root });
export const gitBranchDelete = (root: string, branch: string, force = false) => invoke<void>("git_branch_delete", { root, branch, force });
export const gitRefs = (root: string) => invoke<{ name: string; kind: "local" | "remote" | "tag" }[]>("git_refs", { root });
export const gitContext = (root: string, kind: "staged" | "branch" | "worktree", base?: string, max?: number) => invoke<string>("git_context", { root, kind, base, max });
/** A local branch; `worktree` is the folder of another worktree that has it checked out. Times are Unix seconds. */
export interface GitBranch { name: string; current: boolean; worktree: string | null; time: number }
export interface GitCommit { hash: string; short: string; author: string; time: number; subject: string }
export interface GitStash { name: string; oid: string; time: number; subject: string }
/** A switch happens only from a clean worktree; otherwise nothing changed and this says why. */
export type SwitchResult = { result: "switched" } | { result: "dirty"; files: number } | { result: "in_worktree"; path: string } | { result: "operation"; operation: string } | { result: "orphans"; commits: number };
export const gitBranches = (root: string) => invoke<GitBranch[]>("git_branches", { root });
export const gitSwitchBranch = (root: string, branch: string) => invoke<SwitchResult>("git_switch_branch", { root, branch });
export const gitLog = (root: string) => invoke<GitCommit[]>("git_log", { root });
export const gitStashes = (root: string) => invoke<GitStash[]>("git_stashes", { root });
/** `oid` is the stash's commit from the list: the action is refused when `stash` points elsewhere now. */
export const gitStashAction = (root: string, stash: string, oid: string, action: "apply" | "drop") => invoke<string>("git_stash_action", { root, stash, oid, action });
export interface PullRequest { number: number; title: string; url: string; state: "OPEN" | "CLOSED" | "MERGED"; draft: boolean; base: string; checks: "passing" | "failing" | "pending" | "none"; provider?: "github" | "gitlab";
  /** GitHub only: its own merge state, the head commit, and each check with whether the base branch requires it. */
  mergeable?: "MERGEABLE" | "CONFLICTING" | "UNKNOWN"; merge_state?: string; head?: string; check_list?: { name: string; state: "passing" | "failing" | "pending"; required: boolean }[] }
export const ghPrStatus = (root: string) => invoke<PullRequest | null>("gh_pr_status", { root });
export const ghDefaultBranch = (root: string) => invoke<string | null>("gh_default_branch", { root });
export const ghPrCreate = (root: string, title: string, body: string, base: string, draft: boolean) => invoke<string>("gh_pr_create", { root, title, body, base, draft });
export const worktreeMaterialize = (root: string, worktree: string, copy: string[], link: string[]) =>
  invoke<{ copied: string[]; linked: string[]; skipped: { path: string; reason: string }[] }>("worktree_materialize", { root, worktree, copy, link });
/** What `worktreeMaterialize` would bring into one fresh worktree, and how large the copies are. */
export interface MaterializeEstimate { copy_bytes: number; copy_entries: number; copied: string[]; linked: string[]; skipped: { path: string; reason: string }[] }
export const worktreeMaterializeEstimate = (root: string, copy: string[], link: string[]) => invoke<MaterializeEstimate>("worktree_materialize_estimate", { root, copy, link });
export const editorsList = () => invoke<{ id: string; label: string }[]>("editors_list");
export const editorOpen = (editor: string, path: string) => invoke<void>("editor_open", { editor, path });
/** One-shot agent answer (no terminal), e.g. a commit message. */
export const agentRun = (kind: string, prompt: string, cwd: string, env?: Record<string, string>, timeoutS?: number) =>
  daemon<{ text: string }>("agent.run", { kind, prompt, cwd, env, timeout_s: timeoutS }).then((r) => r.text);

/** `count`: also refresh prompt counts in the background (`agent-history-counted` when done). */
export const agentHistoryList = (count = true, homes?: { claude: string[]; codex: string[]; omp?: string[] }) => invoke<HistoryItem[]>("agent_history_list", { count, homes });
/** Usage of the given accounts (config homes / swap ids; absent = the agents' default/live sign-in). */
/** `manual`: the person asked (Refresh); bypasses auto-poll caches. */
export const usageFetch = (claudeDir?: string, codexDir?: string, manual = false, agyId?: string | null, devinId?: string | null) =>
  invoke<UsageReport>("usage_fetch", { claudeDir, codexDir, agyId: agyId ?? null, devinId: devinId ?? null, manual });
/** Usage of one account for any quota-bearing multi-account agent (`claude` / `codex` / `agy` / `devin`). */
export const usageFetchAccount = (agent: "claude" | "codex" | "agy" | "devin", dir?: string | null, id?: string | null, manual = false) =>
  invoke<import("./types").ProviderUsage>("usage_fetch_account", { agent, dir: dir ?? null, id: id ?? null, manual });
export interface AccountUsageReq { key: string; agent: "claude" | "codex" | "agy" | "devin"; dir?: string | null; id?: string | null }
export interface AccountUsageResp { key: string; usage: import("./types").ProviderUsage }
/** Parallel batch usage fetch across multiple configured accounts. */
export const usageFetchAccounts = (requests: AccountUsageReq[], manual = false) =>
  invoke<AccountUsageResp[]>("usage_fetch_accounts", { requests, manual });
export const accountSync = (agent: string, dir?: string | null) =>
  invoke<number>("account_sync", { agent, dir: dir ?? null });
export const accountSyncSystemDefault = (agent: "claude" | "codex", dir?: string | null) =>
  invoke<string | null>("account_sync_system_default", { agent, dir: dir ?? null });
export const memoryStats = (daemonPid: number | null) => invoke<MemoryStats>("memory_stats", { daemonPid });
export const agentLatestSession = (kind: string, cwd: string, home?: string) =>
  invoke<{ id: string; path: string } | null>("agent_latest_session", { kind, cwd, home });
export const claudeTranscript = (sessionId: string, cwd?: string, home?: string) =>
  invoke<string[]>("agent_claude_transcript", { sessionId, cwd, home });
/** Writes one past conversation (a Sessions panel row) to `path` as redacted Markdown. `skipped`:
 *  transcript lines that could not be read; `truncated`: the file stops at the size cap. */
export const agentSessionExport = (a: { agent: string; id: string; cwd?: string; home?: string | null; title?: string | null; path: string }) =>
  invoke<{ path: string; skipped: number; truncated: boolean }>("agent_session_export", a);
/** Context, tokens and cost of one conversation, from its transcript. Null without an exact match. */
export const sessionUsage = (a: { kind: string; agentSessionId: string; transcriptPath?: string; cwd?: string; home?: string }) =>
  invoke<SessionUsage | null>("session_usage", a);
/** Cost and tokens of every transcript, by local day/agent/project/model (`usage-scanned` follows a pass). */
export const usageReport = (tzOffsetMin: number, homes?: { claude: string[]; codex: string[]; omp?: string[] }) =>
  invoke<UsageTotals>("usage_report", { tzOffsetMin, homes });

export function onEvent<T>(name: string, cb: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(name, (e) => cb(e.payload));
}

export function b64ToBytes(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}


/** From this daemon API level the daemon browses hosts over SFTP and this computer (`sftp.*`, `local.*`). */
export const FILES_API = 31;

export const sftpList = (dest: string, path: string, hidden = false) => daemon<RemoteEntry[]>("sftp.list", { dest, path, hidden });
/** `lstat` is the path itself; `stat` follows a link (null when its target is gone). */
export const sftpStat = (dest: string, path: string) => daemon<{ lstat: RemoteMeta; stat: RemoteMeta | null }>("sftp.stat", { dest, path });
/** `~` (the default) is the login folder. */
export const sftpRealpath = (dest: string, path = "~") => daemon<{ path: string }>("sftp.realpath", { dest, path }).then((r) => r.path);
export const sftpMkdir = (dest: string, path: string) => daemon<boolean>("sftp.mkdir", { dest, path });
/** Refuses an existing `to`. */
export const sftpRename = (dest: string, from: string, to: string) => daemon<boolean>("sftp.rename", { dest, from, to });
/** From this daemon API level a host's pane can make a new empty file (`sftp.create`, refused when the name is taken). */
export const CREATE_API = 44;
export const sftpCreate = (dest: string, path: string) => daemon<boolean>("sftp.create", { dest, path });
/** From this daemon API level a remote project gets live updates: `sftp.stat_many` (null for a path that cannot be read). */
export const LIVE_API = 45;
export const sftpStatMany = (dest: string, paths: string[]) => daemon<(RemoteMeta | null)[]>("sftp.stat_many", { dest, paths });
/** Not recursive: a recursive change is a transfer job (`xferStart` with kind `chmod`). */
export const sftpChmod = (dest: string, paths: string[], mode: number) => daemon<boolean>("sftp.chmod", { dest, paths, mode });
/** `""` lists the drives on Windows. */
export const localList = (path: string, hidden = false) => daemon<RemoteEntry[]>("local.list", { path, hidden });
export const localHome = () => daemon<{ path: string }>("local.home").then((r) => r.path);

/** From this daemon API level the daemon runs the transfer queue (`xfer.*`, the `xfer.updated` / `xfer.removed` events). */
export const XFER_API = 32;
/** From this daemon API level a host-to-host copy may go direct (`route: "auto"`); below it, it goes through this computer. */
export const ROUTE_API = 33;

export const xferStart = (job: XferStart) => daemon<{ id: string }>("xfer.start", job).then((r) => r.id);
/** `notice`: the saved transfer list could not be read (it was kept aside, or saving is off until a restart). */
export const xferList = () => daemon<{ jobs: XferJob[]; notice: string | null }>("xfer.list");
export const xferControl = (id: string, action: "pause" | "resume" | "cancel" | "retry" | "clear") => daemon<boolean>("xfer.control", { id, action });
/** `all`: the choice also answers the rest of this transfer (never other transfers). */
export const xferAnswer = (id: string, choice: XferChoice, all = false, question?: number) => daemon<boolean>("xfer.answer", { id, choice, all, question });
export const xferClearFinished = () => daemon<boolean>("xfer.clear_finished");