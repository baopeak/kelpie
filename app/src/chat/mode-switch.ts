// Switching a session between its terminal UI (TUI) and Kelpie's chat view.
//
// Neither Claude Code, Codex nor OMP lets a second client drive a running TUI's
// conversation, so a switch is a hand-off of the *conversation*, not of the process:
//   1. find the agent-side conversation id (hooks, transcript dir, or thread/list),
//   2. stop the old process cleanly (Ctrl+C ×2, then kill) so it flushes its transcript and
//      we never have two writers on one conversation,
//   3. start the other front-end resuming that id, in the same pane.
import { batch } from "solid-js";
import { ChatController, type Adapter, type AdapterContext } from "./chat-model";
import { desktopTransport } from "./desktop-transport";
import { applyClaudeMessage, claudeArgs, createClaudeAdapter } from "./claude-adapter";
import { codexArgs, createCodexAdapter } from "./codex-adapter";
import { createAcpAdapter } from "./acp-adapter";
import { CORE_AGENTS, acpArgv } from "../lib/agents";
import { type AgentSettings, claudeSettingsFrom, withSettings } from "./agent-settings";
import { accountSync, agentLatestSession, claudeTranscript, createSession, daemon, sendInput } from "../lib/ipc";
import { daemonOwnsQueue } from "../lib/attention";
import { SUB_SESSIONS_API } from "../lib/sub-sessions";
import { store, type PaneTarget } from "../lib/store";
import { disposeView } from "../lib/terminal-host";
import { sleep, uid } from "../lib/platform";
import { activateForSession, activeAccount, homeEnv, isAccountAgent, isSwapAgent, resolveAccountForLaunch, sessionAccount, sessionHome } from "../lib/accounts";
import { t } from "../lib/i18n";
import type { Pane, Project, SessionInfo, SessionKind, Tab } from "../lib/types";
import { confirmDialog } from "../lib/confirm-dialog";

/** Claude Code and Codex have native chat protocols; every other agent with an ACP mode chats
 *  through the generic ACP adapter. */
export const supportsChat = (kind: string) => kind === "claude" || kind === "codex" || acpArgv(kind) !== null;

/** Tells the daemon that the stop of `s` that follows is a switch between views: it does not report it as an exit to the session
 *  that opened `s`, and the new session says it continues. Cleared when the switch does not happen. An older daemon has no such
 *  thing; its error is ignored. */
async function markSwitching(s: SessionInfo, on: boolean) {
  if (store.daemonApi() < SUB_SESSIONS_API) return;
  await daemon("session.update", { handle: s.handle, handover: on }).catch(() => {});
}

/** Panes with a switch in flight (double clicks must not start two front-ends). */
const switching = new Set<string>();

/** Another live session of this agent in the same folder makes "newest conversation" ambiguous. */
function ambiguous(s: SessionInfo): boolean {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  return Object.values(store.sessions).some((o) => !o.side && o.id !== s.id && o.alive && o.kind === s.kind && norm(o.cwd) === norm(s.cwd));
}

async function stopProcess(s: SessionInfo, polite: () => Promise<void>): Promise<boolean> {
  if (!s.alive) return true;
  await polite();
  if (await waitExit(s.id, 3000)) return true;
  await daemon("session.kill", { handle: s.handle }).catch(() => {});
  return waitExit(s.id, 3000);
}

async function waitExit(sessionId: string, ms: number): Promise<boolean> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const s = store.sessions[sessionId];
    if (!s || !s.alive) return true;
    await sleep(100);
  }
  return false;
}

/** A session's own environment (profile variables and its exact account — including Default when
 *  `s.env` carries no home variable, so switching views or reloading never drifts onto a newly
 *  selected active account). */
export const ownEnv = (s: SessionInfo) => (Object.keys(s.env ?? {}).length ? s.env : undefined);

function preservedSessionEnv(s: SessionInfo, picks?: { yolo?: boolean }): Record<string, string> | undefined {
  const acctId = isAccountAgent(s.kind) ? sessionAccount(s)?.id ?? "default" : undefined;
  const base = store.profileLaunch(s.kind, { ...picks, account: acctId }).env ?? {};
  const merged = { ...base, ...(s.env ?? {}) };
  return Object.keys(merged).length ? merged : undefined;
}

/** Environment of a new chat: an explicit account, a history item's home, else `resolveAccountForLaunch` (auto-pick or active). */
function chatEnv(kind: SessionKind, opts: { account?: string; home?: string | null }): Record<string, string> | undefined {
  const chosen = opts.home === null ? "default" : resolveAccountForLaunch(kind, opts.account);
  const env = store.profileLaunch(kind, { account: chosen }).env ?? {};
  if (opts.home && isAccountAgent(kind)) Object.assign(env, homeEnv(kind, opts.home) ?? {});
  return Object.keys(env).length ? env : undefined;
}

/** `settings`: what the conversation ran with so far (Claude only: Codex's app-server and OMP
 *  restore the conversation's own settings themselves). */
function chatArgv(kind: SessionKind, resumeId: string | null, settings: AgentSettings = {}): string[] {
  const profile = store.profileLaunch(kind, { yolo: false }).args;
  // Able to switch to bypass from the mode picker: it still starts in the mode it is given, asking by default. (On a host
  // that logs in as root the daemon leaves the flag out: Claude refuses it there.)
  if (kind === "claude") return claudeArgs(resumeId, [...withSettings(kind, profile, settings), "--allow-dangerously-skip-permissions"]);
  if (kind === "codex") return codexArgs(profile);
  const acp = acpArgv(kind);
  if (!acp) throw new Error(`${kind} has no chat mode`);
  return acp;
}

/** Claude's mode, model and effort as its transcript last recorded them, else its own flags. */
async function claudeSettings(s: SessionInfo, conv: string | null): Promise<AgentSettings> {
  const lines = conv ? await claudeTranscript(conv, s.cwd, sessionHome(s)).catch(() => [] as string[]) : [];
  return claudeSettingsFrom(lines, s.args ?? []);
}

/** What chat view's pickers are set to. */
function chatSettings(ctrl: ChatController | undefined): AgentSettings {
  const value = (id: string) => ctrl?.state.settings.find((x) => x.id === id)?.value ?? null;
  return { model: value("model"), effort: value("effort"), mode: value("mode") };
}

const controllers = new Map<string, ChatController>();

/** One controller per chat session, kept across pane remounts (project switches). */
export function getController(s: SessionInfo): ChatController {
  let c = controllers.get(s.id);
  if (c) return c;
  const make = (ctx: AdapterContext): Adapter =>
    s.kind === "claude" ? createClaudeAdapter(ctx, { onBypassRefused: () => void restartInBypass(s.id) }) : s.kind === "codex" ? createCodexAdapter(ctx) : createAcpAdapter(ctx);
  c = new ChatController(s.id, s.cwd, s.agent_session_id, make, { transport: desktopTransport(), daemonQueue: () => daemonOwnsQueue(store.daemonApi()) });
  if (s.kind === "claude" && s.agent_session_id) {
    const resumeId = s.agent_session_id;
    const createdAt = s.created_at;
    // History from before chat mode comes from Claude's own transcript; turns made in chat
    // mode are replayed from the daemon log, so only take lines older than this process.
    c.loadHistory = async () => {
      let lines = await claudeTranscript(resumeId, s.cwd, sessionHome(s)).catch(() => []);
      // A fresh fork has no transcript of its own yet: the turns it was copied from are the original's.
      if (!lines.length && s.forked_from) {
        lines = await claudeTranscript(s.forked_from.conversation, s.cwd, sessionHome(s)).catch(() => []);
      }
      return (ctx) => {
        c!.seed(claudeSettingsFrom(lines));
        const live = { msgId: null as string | null };
        // In one go, as a replay: what watches the whole list would otherwise run for every line.
        batch(() => {
          for (const line of lines) {
            let m: any;
            try { m = JSON.parse(line); } catch { continue; }
            if (m.timestamp && Date.parse(m.timestamp) >= createdAt) break;
            if (m.type === "user" || m.type === "assistant") applyClaudeMessage(ctx, m, live, true);
          }
        });
        if (ctx.state.items.length) ctx.upsert({ kind: "system", id: "history-mark", text: t("↑ earlier in this conversation · continued in chat view ↓"), tone: "info" });
      };
    };
  }
  controllers.set(s.id, c);
  return c;
}

export function disposeController(sessionId: string) {
  controllers.get(sessionId)?.detach();
  controllers.delete(sessionId);
}

/** Starts a conversation directly in chat mode: a new one, or `resume` (an agent conversation
 *  id) in that conversation's own folder `cwd`. `prompt`: its first message, sent as the person's own once the view is attached. */
export async function newChat(projectId: string, kind: SessionKind, where: "tab" | "right" | "down" = "tab", opts: { resume?: string; cwd?: string; account?: string; home?: string | null; into?: PaneTarget; prompt?: string; name?: string } = {}) {
  const project = store.state.projects.find((p) => p.id === projectId);
  if (!project) return;
  try {
    const chosenAccount = opts.home === null ? "default" : resolveAccountForLaunch(kind, opts.account);
    if (isSwapAgent(kind) && (store.state.settings.accounts ?? []).some((a) => a.agent === kind)) {
      const id = chosenAccount === "default" ? null : chosenAccount ?? activeAccount(kind)?.id ?? null;
      if (!(await activateForSession(kind, id))) return;
    }
    const env = chatEnv(kind, { ...opts, account: chosenAccount ?? undefined });
    const acctDir = env?.CLAUDE_CONFIG_DIR ?? env?.CODEX_HOME;
    if (acctDir && (kind === "claude" || kind === "codex")) {
      await accountSync(kind, acctDir).catch(() => {});
    }
    const resume = opts.resume ?? null;
    const info = await createSession({
      kind, cwd: opts.cwd ?? project.path, project_id: projectId, name: opts.name,
      agent_session_id: resume ?? undefined,
      chat_argv: chatArgv(kind, kind === "claude" ? resume : null),
      env,
    });
    store.setSessions(info.id, info);
    if (opts.prompt) getController(info).sendWhenAttached(opts.prompt);
    store.placePane(projectId, { id: uid(), kind: "chat", sessionId: info.id }, where, opts.into);
    return info;
  } catch (e) {
    store.notify(t("Could not start {agent} chat: {error}", { agent: kind, error: String(e) }));
  }
}

/** Starts a fork of `s`'s conversation in chat view (Claude only): the daemon adds the fork
 *  flags, so the chat argv carries no resume id of the app's own. */
export async function forkChat(s: SessionInfo, opts: { cwd: string; projectId: string; name: string }) {
  const settings = await claudeSettings(s, s.agent_session_id);
  const info = await createSession({
    kind: s.kind, cwd: opts.cwd, project_id: opts.projectId, name: opts.name,
    chat_argv: chatArgv("claude", null, settings),
    env: ownEnv(s),
    fork_from: s.id,
  });
  store.setSessions(info.id, info);
  store.placePane(opts.projectId, { id: uid(), kind: "chat", sessionId: info.id }, "tab");
  return info;
}

export async function switchToChat(project: Project, _tab: Tab, pane: Pane) {
  if (switching.has(pane.id)) return;
  switching.add(pane.id);
  try {
    await doSwitchToChat(project, pane);
  } finally {
    switching.delete(pane.id);
  }
}

async function doSwitchToChat(project: Project, pane: Pane) {
  const s = pane.sessionId ? store.sessions[pane.sessionId] : undefined;
  if (!s || !supportsChat(s.kind)) return;
  if (s.alive && s.status === "working" && !(await confirmDialog(t("The agent is working. Interrupt it and continue in chat view?")))) return;
  let conv = s.agent_session_id;
  if (!conv && ambiguous(s)) {
    store.notify(t("This {agent} session has not reported its conversation id yet and other {agent} sessions run in this folder — finish one turn first, then switch.", { agent: s.kind }));
    return;
  }
  if (!conv && (s.kind === "claude" || s.kind === "omp")) conv = (await agentLatestSession(s.kind, s.cwd, sessionHome(s)).catch(() => null))?.id ?? null;
  if (s.kind !== "codex" && !conv) {
    store.notify(t("No conversation to continue yet — starting a new chat."));
  }
  store.notify(t("Switching {agent} to chat view…", { agent: s.kind }));
  await markSwitching(s, true);
  const stopped = await stopProcess(s, async () => {
    await sendInput(s.handle, "\x03");
    await sleep(300);
    await sendInput(s.handle, "\x03");
  });
  if (!stopped) {
    await markSwitching(s, false);
    store.notify(t("The terminal session did not stop; not starting a second writer."));
    return;
  }
  // The new session keeps the replaced one's place in the sidebar from the moment it is listed (its id is known before).
  const id = newSessionId();
  try {
    // Read after the TUI stopped: a mode switched just before is in the transcript by now.
    const settings = s.kind === "claude" ? await claudeSettings(s, conv) : {};
    store.inheritPlace(s.id, id);
    const info = await createSession({
      id, kind: s.kind, cwd: s.cwd, project_id: s.project_id ?? project.id, name: s.name ?? undefined,
      // Codex without a known thread id resumes the newest thread of this folder.
      agent_session_id: conv ?? (s.kind === "codex" ? "latest" : undefined),
      chat_argv: chatArgv(s.kind, s.kind === "claude" ? conv : null, settings),
      env: ownEnv(s),
      // The conversation keeps its place among the sub-sessions: its parent, its children and its mail follow it.
      lineage_from: s.id,
    });
    store.setSessions(info.id, info);
    // Where the session is now: the pane may show another sub-session since (a chip clicked while the agent stopped).
    const loc = store.paneLocation(s.id);
    if (loc) store.replacePaneIn(loc.projectId, loc.tabId, loc.paneId, { id: loc.paneId, kind: "chat", sessionId: info.id });
    disposeView(s.id);
    // Not closed, it stays listed as a stopped session: it no longer shares the new one's place.
    await daemon("session.close", { handle: s.handle }).catch(() => store.endTakeover(s.id));
  } catch (e) {
    store.forgetPlace(id);
    await markSwitching(s, false);
    store.notify(t("Chat mode failed: {error}", { error: String(e) }));
  }
}

/** `command`: typed into the terminal UI once it is ready (a command chat view cannot run). */
export async function switchToTerminal(project: Project, _tab: Tab, pane: Pane, command?: string) {
  if (switching.has(pane.id)) return;
  switching.add(pane.id);
  try {
    await doSwitchToTerminal(project, pane, command);
  } finally {
    switching.delete(pane.id);
  }
}

async function doSwitchToTerminal(project: Project, pane: Pane, command?: string) {
  const c = pane.sessionId ? store.sessions[pane.sessionId] : undefined;
  if (!c) return;
  const ctrl = controllers.get(c.id);
  if (ctrl?.state.busy && !(await confirmDialog(t("The agent is working. Interrupt it and continue in the terminal?")))) return;
  let conv = ctrl?.state.conversationId ?? c.agent_session_id;
  if (conv === "latest") conv = null;
  await markSwitching(c, true);
  const stopped = await stopProcess(c, async () => {
    // The daemon's queue stops taking and writing messages before the interrupt, so no turn slips in between the
    // interrupt and the end of stdin. (An older daemon has no queue: the call fails and nothing is lost.)
    await daemon("chat.queue_op", { handle: c.handle, op: "hold" }).catch(() => {});
    ctrl?.interrupt();
    await sleep(200);
    await daemon("chat.close_stdin", { handle: c.handle }).catch(() => {});
  });
  if (!stopped) {
    await daemon("chat.queue_op", { handle: c.handle, op: "hold", held: false }).catch(() => {});
    await markSwitching(c, false);
    store.notify(t("The chat process did not stop; not starting a second writer."));
    return;
  }
  const id = newSessionId();
  try {
    // The terminal front-end gets the profile's flags back (chat argv used its own form), with
    // what chat view's pickers are set to in place of the profile's own model / effort / mode.
    const picks = chatSettings(ctrl);
    const acctId = isAccountAgent(c.kind) ? sessionAccount(c)?.id ?? "default" : undefined;
    const launch = store.profileLaunch(c.kind, { ...(picks.mode ? { yolo: false } : {}), account: acctId });
    const args = withSettings(c.kind, launch.args, picks);
    // Only agents whose terminal UI is known to resume an ACP / chat conversation by its id get
    // it; for the others the id may mean nothing to the CLI, so their terminal starts fresh.
    const resumes = CORE_AGENTS.includes(c.kind);
    store.inheritPlace(c.id, id);
    const info = await createSession({ id, kind: c.kind, cwd: c.cwd, project_id: c.project_id ?? project.id, name: c.name ?? undefined, agent_session_id: resumes ? conv ?? undefined : undefined, args, env: preservedSessionEnv(c, picks.mode ? { yolo: false } : undefined), cols: 120, rows: 32, prompt: command, lineage_from: c.id });
    store.setSessions(info.id, info);
    // Where the session is now: the pane may show another sub-session since (a chip clicked while the agent stopped).
    const loc = store.paneLocation(c.id);
    if (loc) store.replacePaneIn(loc.projectId, loc.tabId, loc.paneId, { id: loc.paneId, kind: "terminal", sessionId: info.id });
    disposeController(c.id);
    // Not closed, it stays listed as a stopped session: it no longer shares the new one's place.
    await daemon("session.close", { handle: c.handle }).catch(() => store.endTakeover(c.id));
  } catch (e) {
    store.forgetPlace(id);
    await markSwitching(c, false);
    store.notify(t("Terminal mode failed: {error}", { error: String(e) }));
  }
}

/** An id for a session that replaces another, known before the daemon creates it (where `crypto.randomUUID` is missing, a
 *  time-and-random one). */
function newSessionId(): string {
  return globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

/** A chat session stopped by a daemon restart (or hibernation): a new chat front-end resuming
 *  its conversation takes its place in the same pane, on the same account and environment. */
async function resumeChat(s: SessionInfo, overrideEnv?: Record<string, string> | null) {
  const conv = s.agent_session_id && s.agent_session_id !== "latest" ? s.agent_session_id : null;
  try {
    await replaceChat(s, conv, s.kind === "claude" ? await claudeSettings(s, conv) : {}, overrideEnv);
  } catch (e) {
    store.notify(t("Could not resume the {agent} chat: {error}", { agent: s.kind, error: String(e) }));
  }
}

/** A new chat front-end for `s`'s conversation `conv` (a new conversation when there is none yet), in its pane, on the
 *  same account and environment (or `overrideEnv` when switching accounts in chat view). The old process must have stopped. */
async function replaceChat(s: SessionInfo, conv: string | null, settings: AgentSettings, overrideEnv?: Record<string, string> | null, prompt?: string): Promise<string> {
  const id = newSessionId();
  store.inheritPlace(s.id, id);
  const env = overrideEnv === undefined ? preservedSessionEnv(s) : (overrideEnv && Object.keys(overrideEnv).length ? overrideEnv : undefined);
  const info = await createSession({
    id, kind: s.kind, cwd: s.cwd, project_id: s.project_id ?? undefined, name: s.name ?? undefined,
    agent_session_id: conv ?? (s.kind === "codex" ? "latest" : undefined),
    chat_argv: chatArgv(s.kind, s.kind === "claude" ? conv : null, settings),
    env,
    lineage_from: s.id,
  }).catch((e) => {
    store.forgetPlace(id);
    throw e;
  });
  store.setSessions(info.id, info);
  if (prompt && conv) {
    const ctrl = getController(info);
    ctrl.sendWhenAttached(prompt);
    // A pane on screen attaches at once; in a background tab nothing would.
    setTimeout(() => ctrl.attachUnseen(info.handle), 1500);
    // The old chat's own "continue" timer goes quietly: this message takes its place.
    await daemon("session.cancel_scheduled", { handle: s.handle }).catch(() => {});
  }
  const loc = store.paneLocation(s.id);
  if (loc) store.replacePaneIn(loc.projectId, loc.tabId, loc.paneId, { id: loc.paneId, kind: "chat", sessionId: info.id });
  disposeController(s.id);
  // Not closed, it stays listed as a stopped session: it no longer shares the new one's place.
  await daemon("session.close", { handle: s.handle }).catch(() => store.endTakeover(s.id));
  return info.id;
}

/** Conversations already started again for bypass: one that is refused again (a host where the flag is left out) is not
 *  started over and over. */
const restartedForBypass = new Set<string>();

/** Bypass was picked in a Claude chat whose process was started unable to switch to it: it stops cleanly and Claude
 *  continues the same conversation, started in bypass. */
async function restartInBypass(sessionId: string) {
  const s = store.sessions[sessionId];
  const ctrl = controllers.get(sessionId);
  if (!s || !ctrl || switching.has(sessionId)) return;
  const conv = ctrl.state.conversationId ?? (s.agent_session_id && s.agent_session_id !== "latest" ? s.agent_session_id : null);
  const key = conv ?? sessionId;
  if (restartedForBypass.has(key)) {
    store.notify(t("Claude cannot bypass permissions here."), undefined, 7000);
    return;
  }
  if (ctrl.state.busy && !(await confirmDialog(t("Claude is working. Stop it and continue in bypass mode?")))) return;
  switching.add(sessionId);
  try {
    store.notify(t("Starting Claude again in bypass mode…"));
    await markSwitching(s, true);
    const stopped = await stopProcess(s, async () => {
      // As for a switch to the terminal: no queued message slips in between the interrupt and the end of stdin.
      await daemon("chat.queue_op", { handle: s.handle, op: "hold" }).catch(() => {});
      ctrl.interrupt();
      await sleep(200);
      await daemon("chat.close_stdin", { handle: s.handle }).catch(() => {});
    });
    if (!stopped) {
      await daemon("chat.queue_op", { handle: s.handle, op: "hold", held: false }).catch(() => {});
      await markSwitching(s, false);
      store.notify(t("The chat process did not stop; not starting a second writer."));
      return;
    }
    restartedForBypass.add(key);
    await replaceChat(s, conv, { ...chatSettings(ctrl), mode: "bypassPermissions" });
  } catch (e) {
    await markSwitching(s, false);
    store.notify(t("Could not resume the {agent} chat: {error}", { agent: s.kind, error: String(e) }));
  } finally {
    switching.delete(sessionId);
  }
}

store.setChatResumer(resumeChat);

export const isChatBusy = (sessionId: string): boolean => !!controllers.get(sessionId)?.state.busy;
export const chatConversationId = (sessionId: string): string | null => {
  const s = store.sessions[sessionId];
  const conv = controllers.get(sessionId)?.state.conversationId ?? s?.agent_session_id ?? null;
  return conv && conv !== "latest" ? conv : null;
};

/** Reloads a chat coding-CLI session in place so the freshly spawned process reads updated auth
 *  credentials (or `nextEnv` when switching accounts) while continuing the same conversation in the same pane. */
export async function reloadChatSession(
  sessionId: string,
  opts: { confirm?: boolean; nextEnv?: Record<string, string> | null; prepareAfterStop?: (conv: string | null) => Promise<void>; prompt?: string; onReplaced?: (id: string) => void } = {},
): Promise<boolean> {
  const s = store.sessions[sessionId];
  if (!s || !s.chat || switching.has(sessionId)) return false;
  const ctrl = controllers.get(sessionId);
  const conv = ctrl?.state.conversationId ?? (s.agent_session_id && s.agent_session_id !== "latest" ? s.agent_session_id : null);
  if (!s.alive) {
    if (opts.prepareAfterStop) await opts.prepareAfterStop(conv);
    await resumeChat(s, opts.nextEnv);
    return true;
  }
  if (opts.confirm !== false && ctrl?.state.busy && !(await confirmDialog(t("{name} is working. Reload it to refresh auth anyway?", { name: s.name || s.kind })))) {
    return false;
  }
  switching.add(sessionId);
  try {
    await markSwitching(s, true);
    const stopped = await stopProcess(s, async () => {
      await daemon("chat.queue_op", { handle: s.handle, op: "hold" }).catch(() => {});
      ctrl?.interrupt();
      await sleep(200);
      await daemon("chat.close_stdin", { handle: s.handle }).catch(() => {});
    });
    if (!stopped) {
      await daemon("chat.queue_op", { handle: s.handle, op: "hold", held: false }).catch(() => {});
      await markSwitching(s, false);
      store.notify(t("The chat process did not stop; not starting a second writer."));
      return false;
    }
    if (opts.prepareAfterStop) await opts.prepareAfterStop(conv);
    const id = await replaceChat(s, conv, ctrl ? chatSettings(ctrl) : (s.kind === "claude" ? await claudeSettings(s, conv) : {}), opts.nextEnv, opts.prompt);
    opts.onReplaced?.(id);
    return true;
  } catch (e) {
    await markSwitching(s, false);
    store.notify(t("Could not reload {agent}: {error}", { agent: s.kind, error: String(e) }));
    return false;
  } finally {
    switching.delete(sessionId);
  }
}
