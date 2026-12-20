// Conversation upkeep and auth reload for coding-CLI agents: compact or clear via slash commands,
// hand off to another agent, or reload the CLI process in place so it drops stale in-memory auth
// and picks up fresh credentials after logging into another account (while keeping the conversation).
import { createSignal } from "solid-js";
import { store, sessionLabel } from "./store";
import { daemon, redact } from "./ipc";
import { isAgentKind, kindInfo } from "./agents";
import { sessionTarget } from "./remote";
import { typeInto } from "./quick-commands";
import { confirmDialog } from "./confirm-dialog";
import { getController, reloadChatSession } from "../chat/mode-switch";
import { accountsOf, activeAccount, checkOutOfBandSignIns, isQuotaAccountAgent, isSwapAgent, refreshAccountQuotas } from "./accounts";
import { t } from "./i18n";
import { sleep } from "./platform";
import type { SessionInfo } from "./types";

/** The agents' own commands (verified against each CLI's command list). */
const COMMANDS: Record<string, { compact: string; clear?: string }> = {
  claude: { compact: "/compact", clear: "/clear" },
  codex: { compact: "/compact", clear: "/new" },
  omp: { compact: "/compact" },
};

export const conversationCommands = (s: SessionInfo) => (s.alive ? COMMANDS[s.kind] : undefined);

const [reloadingIds, setReloadingIds] = createSignal<ReadonlySet<string>>(new Set());

export const isReloadingSession = (sessionId: string | undefined): boolean => !!sessionId && reloadingIds().has(sessionId);

export const canReloadAgent = (s: Pick<SessionInfo, "kind" | "side"> | undefined): boolean =>
  !!s && isAgentKind(s.kind) && !s.side;

function markReloading(id: string, on: boolean) {
  setReloadingIds((prev) => {
    const next = new Set(prev);
    if (on) next.add(id);
    else next.delete(id);
    return next;
  });
}

async function okToInterrupt(s: SessionInfo): Promise<boolean> {
  return s.status !== "working" || confirmDialog(t("{name} is working. Continue anyway?", { name: sessionLabel(s) }));
}

export async function runConversationCommand(s: SessionInfo, which: "compact" | "clear") {
  const cmd = COMMANDS[s.kind]?.[which];
  if (!cmd || !(await okToInterrupt(s))) return;
  if (s.chat) {
    // A chat not shown since the app started has no stream yet: show it, then send.
    const ctrl = getController(s);
    if (!ctrl.state.ready) store.revealSession(s.id);
    const end = Date.now() + 5000;
    while (!ctrl.state.ready && Date.now() < end) await sleep(100);
    if (!ctrl.state.ready) return store.notify(t("{name} is not ready yet.", { name: sessionLabel(s) }));
    ctrl.send(cmd);
  } else await typeInto(s, cmd, true, 250);
}

/** The last lines of a terminal session as plain text (scrollback included), capped in size. */
export async function sessionTranscript(s: SessionInfo, lines = 400, maxChars = 12000): Promise<string> {
  const r = await daemon<{ text: string }>("session.read", { handle: s.handle, lines });
  const text = r.text.trimEnd();
  return text.length > maxChars ? "…\n" + text.slice(text.length - maxChars) : text;
}

/** Starts another agent seeded with this session's recent transcript (this one keeps running). */
export async function handOffSession(s: SessionInfo, kind: string) {
  if (!s.project_id) return store.notify(t("Hand-off needs a project session"));
  const text = await sessionTranscript(s).then(redact).catch(() => "");
  const prompt = `You are taking over a task from another coding agent (${kindInfo(s.kind).label}) working in this folder. Below is the end of its terminal session. Work out what was being done and what is left, then continue.\n\n----- transcript -----\n${text}\n----- end -----`;
  // On the same machine: an agent on a host hands off to one there, next to it.
  await store.newSession(s.project_id, kind, { prompt, where: "right", target: sessionTarget(s) });
}

/** Reloads any coding CLI session (terminal or chat, running or exited) in place so the fresh
 *  process picks up updated auth credentials while keeping the same conversation when resumable. */
export async function reloadAgentSession(
  s: SessionInfo,
  opts: { confirm?: boolean; silent?: boolean } = {},
): Promise<boolean> {
  if (!canReloadAgent(s) || isReloadingSession(s.id)) return false;
  if (opts.confirm !== false && s.alive && !(await okToInterrupt(s))) return false;
  markReloading(s.id, true);
  const name = sessionLabel(s);
  const kept = s.chat ? !!s.agent_session_id : store.resumable(s);
  try {
    // Sync any out-of-band CLI login for machine-wide swap agents (agy/devin) before respawning,
    // and align `KELPIE_ACCOUNT` metadata with the live active account when accounts are configured!
    let swapAcctTag: string | undefined;
    if (!s.remote && isSwapAgent(s.kind)) {
      await checkOutOfBandSignIns(true).catch(() => {});
      if (accountsOf(s.kind).length > 0 || s.env?.KELPIE_ACCOUNT) {
        swapAcctTag = activeAccount(s.kind)?.id ?? "default";
      }
    }
    if (s.chat) {
      const swapNextEnv = swapAcctTag
        ? { ...(store.profileLaunch?.(s.kind, { account: swapAcctTag })?.env ?? {}), KELPIE_ACCOUNT: swapAcctTag }
        : undefined;
      const ok = await reloadChatSession(s.id, { confirm: false, ...(swapNextEnv ? { nextEnv: swapNextEnv } : {}) });
      if (!ok) return false;
    } else {
      if (s.alive) {
        await daemon("session.kill", { handle: s.handle }).catch(() => {});
        const end = Date.now() + 8000;
        while (store.sessions[s.id]?.alive && Date.now() < end) await sleep(100);
        if (store.sessions[s.id]?.alive) {
          store.notify(t("{name} did not stop.", { name }));
          return false;
        }
      }
      if (swapAcctTag && s.env?.KELPIE_ACCOUNT !== swapAcctTag) {
        await daemon("session.update", { handle: s.handle, kelpie_account: swapAcctTag }).catch(() => {});
      }
      await store.resumeSession(s.id);
    }
    if (isQuotaAccountAgent(s.kind)) void refreshAccountQuotas(s.kind, true);
    if (!opts.silent) {
      store.notify(
        kept
          ? t("Reloaded {name} with fresh auth (kept conversation).", { name })
          : t("Reloaded {name} with fresh auth.", { name }),
      );
    }
    return true;
  } catch (e) {
    store.notify(t("Could not reload {name}: {error}", { name, error: String(e) }));
    return false;
  } finally {
    markReloading(s.id, false);
  }
}

/** Reloads all running non-side sessions of `kind` so every open CLI picks up fresh credentials. */
export async function reloadAgentSessions(kind: string, opts: { confirm?: boolean } = {}): Promise<number> {
  const targets = Object.values(store.sessions).filter((s) => s.alive && s.kind === kind && canReloadAgent(s));
  if (!targets.length) {
    store.notify(t("No running {agent} sessions to reload.", { agent: kindInfo(kind).label }));
    return 0;
  }
  if (opts.confirm !== false) {
    const busy = targets.filter((s) => s.status === "working").length;
    const msg = busy
      ? t("Reload {n} {agent} session(s) ({busy} currently working) to pick up fresh auth?", {
          n: targets.length,
          agent: kindInfo(kind).label,
          busy,
        })
      : t("Reload {n} running {agent} session(s) to pick up fresh auth?", {
          n: targets.length,
          agent: kindInfo(kind).label,
        });
    if (!(await confirmDialog(msg))) return 0;
  }
  let ok = 0;
  for (const s of targets) {
    if (await reloadAgentSession(s, { confirm: false, silent: true })) ok++;
  }
  if (ok > 0) {
    store.notify(
      ok === 1
        ? t("Reloaded 1 {agent} session with fresh auth.", { agent: kindInfo(kind).label })
        : t("Reloaded {n} {agent} sessions with fresh auth.", { n: ok, agent: kindInfo(kind).label }),
    );
  }
  return ok;
}

/** Stops the agent and starts it again on the same conversation, in the same pane. */
export async function restartKeepingConversation(s: SessionInfo) {
  await reloadAgentSession(s);
}
