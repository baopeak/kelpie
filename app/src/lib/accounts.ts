// Several sign-ins per agent, side by side (backend: app/src-tauri/src/accounts.rs). Two
// strategies: claude/codex/omp carry their sign-in per session (`CLAUDE_CONFIG_DIR` /
// `CODEX_HOME` / `OMP_PROFILE`), so accounts can even run at the same time; agy/devin keep one
// machine-wide sign-in, which Kelpie swaps before a session starts — only one account can be
// in use at a time, and running sessions may pick the new one up. The active account per agent
// is a pointer in the settings; switching never touches a home a session started with.
import { invoke } from "@tauri-apps/api/core";
import { store, sessionLabel } from "./store";
import { daemon } from "./ipc";
import { confirmDialog } from "./confirm-dialog";
import { errorText, t } from "./i18n";
import { uid, isMac, isWindows } from "./platform";
import { kindInfo } from "./agents";
import type { AgentAccount, SessionInfo } from "./types";
import { shownName } from "./identity-mask";

export type AccountAgent = "claude" | "codex" | "omp" | "agy" | "devin";
const ALL_AGENTS: AccountAgent[] = ["claude", "codex", "omp", "agy", "devin"];
// Linux agy is not offered: its Secret Service attributes differ from go-keyring's (unverified).
export const ACCOUNT_AGENTS: AccountAgent[] = ALL_AGENTS.filter((a) => a !== "agy" || isMac || isWindows);
export const isAccountAgent = (kind: string): kind is AccountAgent => (ALL_AGENTS as string[]).includes(kind);
export const isSwapAgent = (kind: string): kind is "agy" | "devin" => kind === "agy" || kind === "devin";

const HOME_VAR: Record<"claude" | "codex", string> = { claude: "CLAUDE_CONFIG_DIR", codex: "CODEX_HOME" };

const basename = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").split("/").pop() ?? "";

/** The environment that puts a session on a home-carrying account. omp sessions get the profile's
 *  base name (`OMP_PROFILE`); swap agents carry no home. */
export function homeEnv(agent: string, dir: string): Record<string, string> | undefined {
  if (agent === "claude" || agent === "codex") return { [HOME_VAR[agent]]: dir };
  if (agent === "omp") return { OMP_PROFILE: basename(dir) };
  return undefined;
}

/** The account dir a session environment points at (the reverse of `homeEnv`): the account whose
 *  dir it is, or whose profile name `OMP_PROFILE` carries. */
export function envHome(agent: string, env: Record<string, string> | undefined, accounts?: AgentAccount[]): string | undefined {
  if (!env) return undefined;
  if (agent === "claude" || agent === "codex") return env[HOME_VAR[agent]] || undefined;
  if (agent === "omp") {
    const profile = env.OMP_PROFILE;
    if (!profile) return undefined;
    return (accounts ?? accountsOf("omp")).find((a) => basename(a.dir) === profile)?.dir;
  }
  return undefined;
}

export interface AccountStatus {
  signed_in: boolean;
  email: string | null;
  plan: string | null;
  home: string;
  live?: boolean;
  unknown?: boolean;
}

export const accountStatus = (agent: AccountAgent, dir: string | null) => invoke<AccountStatus>("account_status", { agent, dir });

export const accountsOf = (agent: AccountAgent): AgentAccount[] => (store.state.settings.accounts ?? []).filter((a) => a.agent === agent);

/** The account new sessions of `agent` use; `null` = the agent's own default sign-in. */
export function activeAccount(agent: AccountAgent): AgentAccount | null {
  const id = store.state.settings.activeAccounts?.[agent];
  return (id && accountsOf(agent).find((a) => a.id === id)) || null;
}

/** Environment that puts a session on an account: the chosen one (`id`; "default" = the
 *  agent's own), else the active one. Swap agents only carry a label (`KELPIE_ACCOUNT`): the
 *  sign-in itself is swapped before launch. */
export function accountEnv(kind: string, id?: string | null): Record<string, string> | undefined {
  if (!isAccountAgent(kind)) return undefined;
  if (isSwapAgent(kind)) {
    if (!accountsOf(kind).length) return undefined;
    const acct = id === "default" ? null : id ? accountsOf(kind).find((a) => a.id === id) ?? null : activeAccount(kind);
    return { KELPIE_ACCOUNT: acct?.id ?? "default" };
  }
  const acct = id === "default" ? null : id ? accountsOf(kind).find((a) => a.id === id) ?? null : activeAccount(kind);
  return acct ? homeEnv(kind, acct.dir) : undefined;
}

/** The account a running session belongs to (by its environment); `null` = default. */
export function sessionAccount(s: Pick<SessionInfo, "kind" | "env">): AgentAccount | null {
  if (!isAccountAgent(s.kind)) return null;
  if (isSwapAgent(s.kind)) {
    const id = s.env?.KELPIE_ACCOUNT;
    return id && id !== "default" ? accountsOf(s.kind).find((a) => a.id === id) ?? null : null;
  }
  const dir = envHome(s.kind, s.env);
  return dir ? accountsOf(s.kind).find((a) => samePath(a.dir, dir)) ?? null : null;
}

/** A session's config home (for transcript lookups), if it runs on a non-default account. */
export const sessionHome = (s: Pick<SessionInfo, "kind" | "env">): string | undefined =>
  isAccountAgent(s.kind) && !isSwapAgent(s.kind) ? envHome(s.kind, s.env) || undefined : undefined;

/** Every non-default home, so past conversations of all accounts are listed. */
export function accountHomes(): { claude: string[]; codex: string[]; omp: string[] } {
  return { claude: accountsOf("claude").map((a) => a.dir), codex: accountsOf("codex").map((a) => a.dir), omp: accountsOf("omp").map((a) => a.dir) };
}

/** Launch arguments an account needs even before sign-in (Devin's isolated process model). */
export function accountArgs(kind: string): string[] {
  if (kind === "devin" && accountsOf("devin").length) return ["--process-model", "in-process"];
  return [];
}

export function accountLabel(agent: AccountAgent, dir: string | null | undefined): string {
  if (!dir) return t("Default");
  const label = accountsOf(agent).find((a) => samePath(a.dir, dir))?.label;
  return label ? shownName(label) : t("Other account");
}

const samePath = (a: string, b: string) => a.replace(/\\/g, "/").toLowerCase() === b.replace(/\\/g, "/").toLowerCase();

export async function addAccount(agent: AccountAgent, label: string): Promise<AgentAccount> {
  const id = `${label.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 24) || agent}-${uid().slice(0, 6)}`;
  const dir = await invoke<string>("account_create", { agent, id });
  const acct: AgentAccount = { id, agent, label: label.trim() || "Account", dir };
  store.setSettings({ accounts: [...(store.state.settings.accounts ?? []), acct] });
  return acct;
}

/** An existing folder (claude/codex) or profile name (omp) the user already has, listed as an
 *  account. Nothing is created, seeded or — on removal — deleted. */
export async function attachAccount(agent: AccountAgent, label: string, target: string): Promise<AgentAccount> {
  const dir = await invoke<string>("account_attach", { agent, target });
  const id = `${label.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 24) || agent}-${uid().slice(0, 6)}`;
  const acct: AgentAccount = { id, agent, label: label.trim() || "Account", dir, external: true };
  store.setSettings({ accounts: [...(store.state.settings.accounts ?? []), acct] });
  return acct;
}

export async function removeAccount(acct: AgentAccount) {
  // Attached accounts were never Kelpie's: forgetting them must not touch the folder.
  if (!acct.external) await invoke("account_remove", { agent: acct.agent, id: acct.id });
  const active = { ...(store.state.settings.activeAccounts ?? {}) };
  if (active[acct.agent] === acct.id) delete active[acct.agent];
  store.setSettings({ accounts: (store.state.settings.accounts ?? []).filter((a) => a.id !== acct.id), activeAccounts: active });
}

/** The pointer only: which account new sessions use. */
function setActiveAccountPointer(agent: AccountAgent, id: string | null) {
  const active = { ...(store.state.settings.activeAccounts ?? {}) };
  if (id) active[agent] = id;
  else delete active[agent];
  store.setSettings({ activeAccounts: active });
}

/** Which account new sessions of `agent` use. For swap agents this is the machine-wide sign-in:
 *  it is swapped right away (a running agent of the same kind keeps running and may pick it up,
 *  which the confirm says); a refusal leaves the pointer where it was. */
export async function setActiveAccount(agent: AccountAgent, id: string | null) {
  if (!isSwapAgent(agent)) return setActiveAccountPointer(agent, id);
  const running = Object.values(store.sessions).filter((s) => s.alive && s.kind === agent && !s.remote).length;
  if (running) {
    const ok = await confirmDialog(t("{n} running {agent} sessions keep running and may pick up the new account.", { n: running, agent: kindInfo(agent).label }));
    if (!ok) return;
  }
  try {
    await invoke("account_activate", { agent, id });
    setActiveAccountPointer(agent, id);
    // Lazy: usage-ledger imports the store, which imports this module.
    void import("./usage-ledger").then((m) => m.refreshUsage());
  } catch (e) {
    store.notify(t("Could not switch the account: {error}", { error: errorText(e) }), undefined, 10000);
  }
}

/** Puts the machine-wide sign-in on the account a local session will use. Remote sessions are
 *  never switched (the sign-in is the other machine's). Returns false when the switch was refused. */
export async function activateForSession(agent: AccountAgent, id: string | null): Promise<boolean> {
  try {
    await invoke("account_activate", { agent, id });
    setActiveAccountPointer(agent, id);
    return true;
  } catch (e) {
    store.notify(t("Could not switch the account: {error}", { error: errorText(e) }), undefined, 10000);
    return false;
  }
}

export function renameAccount(id: string, label: string) {
  if (!label.trim()) return;
  store.setSettings({ accounts: (store.state.settings.accounts ?? []).map((a) => (a.id === id ? { ...a, label: label.trim() } : a)) });
}

/** Why a session cannot move to another account (`null`: it can). `target`: an account id; null =
 *  the agent's own default sign-in. */
export function switchRefusal(s: Pick<SessionInfo, "kind" | "chat" | "remote" | "agent_session_id" | "env">, target: AgentAccount | null): string | null {
  if (s.kind !== "claude" && s.kind !== "codex") return t("Only Claude Code and Codex sessions can change account.");
  if (s.chat) return t("A chat view session cannot change account: open it in the terminal first.");
  if (s.remote) return t("A session on another machine keeps its account.");
  if (!s.agent_session_id) return t("This session has no conversation yet, so there is nothing to carry over.");
  const current = sessionAccount(s);
  if ((current?.id ?? null) === (target?.id ?? null)) return t("The session is already on that account.");
  return null;
}

interface TranscriptMove {
  refusal: string | null;
  files: number;
  bytes: number;
}

const accountTranscript = (s: SessionInfo, target: AgentAccount | null, apply: boolean) =>
  invoke<TranscriptMove>("account_transcript", { agent: s.kind, from: sessionHome(s) ?? null, to: target?.dir ?? null, cwd: s.cwd, conversation: s.agent_session_id, apply });

/** Moves a terminal session to another account: copies its conversation into that account's home,
 *  stops the agent and starts it again there on the same conversation. Refuses, with the reason,
 *  when the conversation cannot be carried over; nothing is stopped before that is known. */
export async function switchSessionAccount(s: SessionInfo, target: AgentAccount | null) {
  const name = sessionLabel(s);
  const refusal = switchRefusal(s, target);
  if (refusal) return store.notify(refusal, undefined, 8000);
  const agent = s.kind as "claude" | "codex";
  try {
    const plan = await accountTranscript(s, target, false);
    if (plan.refusal) return store.notify(t(plan.refusal), undefined, 10000);
    const who = target?.label ?? t("Default");
    if (!(await confirmDialog(t("Switch {name} to the account “{account}”? The agent restarts and continues the same conversation there.", { name, account: who })))) return;
    if (s.alive) {
      await daemon("session.kill", { handle: s.handle });
      const end = Date.now() + 8000;
      while (store.sessions[s.id]?.alive && Date.now() < end) await new Promise((r) => setTimeout(r, 100));
      if (store.sessions[s.id]?.alive) return store.notify(t("{name} did not stop.", { name }));
    }
    try {
      await accountTranscript(s, target, true);
      await daemon("session.set_env_restart", { handle: s.handle, env: { [HOME_VAR[agent]]: target?.dir ?? null } });
    } catch (e) {
      // The session goes on where it was.
      await store.resumeSession(s.id);
      return store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
    }
    store.notify(t("{name} now runs on the account “{account}”.", { name, account: who }));
  } catch (e) {
    store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
  }
}

/** Signs in in the floating terminal: the agent's own login flow, on that account. Swap agents
 *  are prepared first (the live sign-in is captured, then cleared so the login starts fresh). */
export async function signIn(agent: AccountAgent, acct: AgentAccount | null) {
  let args: string[];
  let env: Record<string, string> | undefined;
  if (agent === "claude") {
    args = ["claude", "auth", "login"];
    env = acct ? homeEnv(agent, acct.dir) : undefined;
  } else if (agent === "codex") {
    args = ["codex", "login"];
    env = acct ? homeEnv(agent, acct.dir) : undefined;
  } else if (agent === "omp") {
    args = ["omp", "login"];
    env = acct ? homeEnv(agent, acct.dir) : undefined;
  } else {
    try {
      await invoke("account_prepare_sign_in", { agent, id: acct?.id ?? null });
      // The machine-wide sign-in belongs to this account now: the pointer and the next
      // launch must agree with it.
      setActiveAccountPointer(agent, acct?.id ?? null);
    } catch (e) {
      return store.notify(t("Could not prepare the sign-in: {error}", { error: errorText(e) }), undefined, 10000);
    }
    args = agent === "devin" ? ["devin", "auth", "login", "--process-model", "in-process"] : ["agy"];
  }
  if (!store.state.settings.floatingTerminal) store.setSettings({ floatingTerminal: true });
  void store.newFloating("custom", { args, env, name: t("Sign in · {name}", { name: acct?.label ?? t("Default") }) });
}
