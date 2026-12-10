// Side questions: a small read-only agent that answers about the focused session's folder while
// the main agent keeps working. Pure helpers are here so the entry points, dialog and panel agree.
import { createSignal } from "solid-js";
import { agentPresets, isAgentKind, presetFor } from "./agents";
import { chooseSideAgent } from "./side-questions-core";
export { chooseSideAgent, recentOutputContext, sidePromptText } from "./side-questions-core";
import { store } from "./store";
import type { Selection } from "./mentions";
import type { SessionInfo, Settings } from "./types";

export interface SideQuestionRequest {
  sessionId: string;
  selection?: Selection;
}

const [request, setRequest] = createSignal<SideQuestionRequest | null>(null);
export const sideQuestionRequest = request;
export const openSideQuestion = (sessionId: string, selection?: Selection) => {
  setRequest({ sessionId, selection });
  store.setOverlay("sidequestion");
};
export const closeSideQuestion = () => setRequest(null);

/** An installed agent kind whose CLI has a read-only mode Kelpie trusts. */
export const sideCapableAgents = () => agentPresets().filter((p) => p.installed && (p.read_only?.length ?? 0) > 0).map((p) => p.id);
export const sideCapable = (kind: string) => (presetFor(kind)?.read_only?.length ?? 0) > 0;

/** Whether the entry points are offered for this session. The answering agent may be another one;
 *  only shells, plain commands and remote sessions are excluded. */
export function canAskSideQuestion(s: SessionInfo | undefined): s is SessionInfo {
  return !!s?.alive && !s.remote && !s.side && isAgentKind(s.kind) && sideCapableAgents().length > 0;
}

/** The agent the settings pick for `s`: "same" when possible, else the first installed one that can answer read-only. */
export function sideAgentFor(s: SessionInfo, settings: Pick<Settings, "sideQuestionAgent"> = store.state.settings): string | null {
  return chooseSideAgent(s.kind, settings.sideQuestionAgent ?? "same", sideCapableAgents());
}

export function sideModelFor(kind: string, settings: Pick<Settings, "sideQuestionModels"> = store.state.settings): string | undefined {
  if (settings.sideQuestionModels && kind in settings.sideQuestionModels) {
    return settings.sideQuestionModels[kind]?.trim() || undefined;
  }
  return kind === "claude" ? "haiku" : undefined;
}

/** The live side-question session of `parentId` (at most one; the daemon enforces it). */
export function sideSessionOf(parentId: string | undefined, sessions: Record<string, SessionInfo> = store.sessions): SessionInfo | undefined {
  return parentId ? Object.values(sessions).find((s) => s.side && s.parent === parentId && s.alive) : undefined;
}

/** The main session a selection in a file or diff belongs to: the project's most recently active running local agent. */
export function sideQuestionTarget(projectId: string, sessions: Record<string, SessionInfo> = store.sessions): SessionInfo | undefined {
  return Object.values(sessions)
    .filter((s) => s.project_id === projectId && canAskSideQuestion(s))
    .sort((a, b) => b.last_activity - a.last_activity)[0];
}

