// Sending a prepared prompt (review notes, a hand-off, a failed commit) to an agent: one of
// the project's running agents, or a new session that starts with it.
import { store, sessionLabel } from "./store";
import { visibleSessions } from "./session-visibility";
import { t } from "./i18n";
import { focusedSession, typeInto } from "./quick-commands";
import { openComposer } from "./composer-state";
import { pathMention, type Selection } from "./mentions";
import { addQuote, quotesFor, type NewQuoteInput } from "./quote-tray";
import { redact } from "./ipc";
import { getController } from "../chat/mode-switch";
import { isAgentKind, kindInfo, launchableAgents } from "./agents";
import { openContextMenu, type MenuItem } from "../components/context-menu";
import type { SessionInfo } from "./types";

/** Running agent sessions of a project, most recently active first. */
function agentSessions(projectId: string): SessionInfo[] {
  return visibleSessions(Object.values(store.sessions))
    .filter((s) => s.project_id === projectId && s.alive && isAgentKind(s.kind))
    .sort((a, b) => b.last_activity - a.last_activity);
}

/** `submit` false leaves the text at the prompt for the user to read and send (terminals only).
 *  `reveal` false keeps the current workspace/project focus (used by multi-session Broadcast). */
export async function sendToSession(s: SessionInfo, text: string, submit = true, reveal = true) {
  if (s.chat) await getController(s).send(text);
  else await typeInto(s, text, submit, 250);
  if (reveal) store.revealSession(s.id);
}

/** A new session of `kind` in the project that starts with `text` as its first prompt, credentials masked first. */
export async function startWithPrompt(projectId: string, kind: string, text: string): Promise<SessionInfo | undefined> {
  return store.newSession(projectId, kind, { prompt: await redact(text) });
}

/** Menu at the pointer: running agents first, then "New … session" for each launchable agent.
 *  Credentials in `text` (a diff line, an issue body) are masked before it reaches the agent. */
export function chooseAgentAndSend(e: MouseEvent, projectId: string, text: string, onSent?: () => void) {
  const running: MenuItem[] = agentSessions(projectId).map((s) => ({
    label: t("Send to {name}", { name: sessionLabel(s) }),
    run: () => void redact(text).then((safe) => sendToSession(s, safe)).then(onSent),
  }));
  const fresh: MenuItem[] = launchableAgents(store.state.settings.hiddenAgents).map((kind) => ({
    label: t("New {agent} session", { agent: kindInfo(kind).label }),
    run: () => void startWithPrompt(projectId, kind, text).then((s) => s && onSent?.()),
  }));
  openContextMenu(e, running.length ? [...running, null, ...fresh] : fresh);
}

/** Menu at the pointer to pick the session whose composer takes `selection` (as `@selection`, so
 *  the user adds the instruction before sending): a running agent, or a new session. */
export function sendSelectionToAgent(e: MouseEvent, projectId: string, selection: Selection) {
  const draft = "@selection ";
  const running: MenuItem[] = agentSessions(projectId).map((s) => ({
    label: t("Send to {name}", { name: sessionLabel(s) }),
    run: () => openComposer(s.id, { draft, selection }),
  }));
  const fresh: MenuItem[] = launchableAgents(store.state.settings.hiddenAgents).map((kind) => ({
    label: t("New {agent} session", { agent: kindInfo(kind).label }),
    run: () => void store.newSession(projectId, kind).then((s) => s && openComposer(s.id, { draft, selection })),
  }));
  openContextMenu(e, running.length ? [...running, null, ...fresh] : fresh);
}

/** The same menu for a path of the project (a folder in the tree): the composer opens with
 *  `@path ` ready for the instruction. */
export function sendPathToAgent(e: MouseEvent, projectId: string, rel: string) {
  const draft = `${pathMention(rel)} `;
  const running: MenuItem[] = agentSessions(projectId).map((s) => ({
    label: t("Send to {name}", { name: sessionLabel(s) }),
    run: () => openComposer(s.id, { draft }),
  }));
  const fresh: MenuItem[] = launchableAgents(store.state.settings.hiddenAgents).map((kind) => ({
    label: t("New {agent} session", { agent: kindInfo(kind).label }),
    run: () => void store.newSession(projectId, kind).then((s) => s && openComposer(s.id, { draft })),
  }));
  openContextMenu(e, running.length ? [...running, null, ...fresh] : fresh);
}

/** Opens the composer of the focused session (else the project's latest agent) with `draft`. */
export function composeWith(projectId: string, draft: string) {
  const focused = focusedSession();
  const target = focused?.alive && focused.project_id === projectId ? focused : agentSessions(projectId)[0];
  if (!target) return store.notify(t("Focus or start a session to compose a prompt in"));
  openComposer(target.id, { draft });
}

/** Stages a snippet in the project's unified quote tray and notifies with a quick Composer action. */
export function stageQuoteForPrompt(projectId: string, input: NewQuoteInput) {
  const res = addQuote(projectId, input);
  if (res.reason === "full") {
    store.notify(t("Quote tray is full (20 quotes max). Clear or send staged quotes first."));
    return;
  }
  if (res.reason === "duplicate") {
    store.notify(t("That snippet is already staged in the quote tray."));
    return;
  }
  if (!res.quote) return;
  const count = quotesFor(projectId).length;
  store.notify(
    count === 1 ? t("Staged 1 quote for prompt.") : t("Staged {n} quotes for prompt.", { n: count }),
    { label: t("Compose"), run: () => composeWith(projectId, "") },
  );
}
