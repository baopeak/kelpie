// Several sign-ins per agent, side by side (backend: app/src-tauri/src/accounts.rs). Two
// strategies: claude/codex/omp carry their sign-in per session (`CLAUDE_CONFIG_DIR` /
// `CODEX_HOME` / `OMP_PROFILE`), so accounts can even run at the same time; agy/devin keep one
// machine-wide sign-in, which Kelpie swaps before a session starts — only one account can be
// in use at a time, and running sessions may pick the new one up. The active account per agent
// is a pointer in the settings; switching never touches a home a session started with.
import { createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { store, sessionLabel } from "./store";
import { accountSync, accountSyncSystemDefault, daemon, sendInput, usageFetchAccount, usageFetchAccounts } from "./ipc";
import { confirmDialog } from "./confirm-dialog";
import { errorText, t } from "./i18n";
import { sleep, uid, isMac, isWindows } from "./platform";
import { kindInfo } from "./agents";
import type { AgentAccount, ProviderUsage, SessionInfo } from "./types";
import { shownEmail, shownName } from "./identity-mask";
import { cachedRemaining, clearCachedQuota, getCachedQuota, markQuotaExpired, quotaCacheKey, rankAccountsByQuota, setCachedQuota } from "./quota-cache";
import { resetTime } from "./limit-time";
import { continueTime } from "./continue-timers";

export type AccountAgent = "claude" | "codex" | "omp" | "agy" | "devin";
export type QuotaAccountAgent = "claude" | "codex" | "agy" | "devin";
const ALL_AGENTS: AccountAgent[] = ["claude", "codex", "omp", "agy", "devin"];
// Linux agy is not offered: its Secret Service attributes differ from go-keyring's (unverified).
export const ACCOUNT_AGENTS: AccountAgent[] = ALL_AGENTS.filter((a) => a !== "agy" || isMac || isWindows);
export const QUOTA_ACCOUNT_AGENTS: QuotaAccountAgent[] = (["claude", "codex", "agy", "devin"] as QuotaAccountAgent[]).filter(
  (a) => a !== "agy" || isMac || isWindows,
);
export const isAccountAgent = (kind: string): kind is AccountAgent => (ALL_AGENTS as string[]).includes(kind);
export const isQuotaAccountAgent = (kind: string): kind is QuotaAccountAgent => (QUOTA_ACCOUNT_AGENTS as string[]).includes(kind);
export const isSwapAgent = (kind: string): kind is "agy" | "devin" => kind === "agy" || kind === "devin";

export interface ActivateReport {
  switched: boolean;
  running_processes: number;
}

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

/** Environment variables injected into local Kelpie shell panes and floating terminals so typing
 *  `claude`, `codex` or `omp` by hand matches the active / auto-picked accounts in the UI. */
export function shellAccountEnv(): Record<string, string> | undefined {
  if (store.state.settings.shellSyncAccounts === false) return undefined;
  const out: Record<string, string> = {};
  for (const kind of ["claude", "codex", "omp"] as const) {
    const chosen = resolveAccountForLaunch(kind);
    const env = accountEnv(kind, chosen);
    if (env) Object.assign(out, env);
  }
  return Object.keys(out).length ? out : undefined;
}

/** Synchronizes a managed Claude Code or Codex account into the system default home (`~/.claude`
 *  or `~/.codex`) so terminals and IDE extensions outside Kelpie immediately use that account. */
export async function syncAccountToSystemDefault(agent: "claude" | "codex", acct: AgentAccount | null): Promise<void> {
  try {
    const email = await accountSyncSystemDefault(agent, acct?.dir ?? null);
    clearCachedQuota(agent, null);
    const label = acct ? shownName(acct.label) : t("Default");
    store.notify(
      email
        ? t("Synced {agent} system default to “{account}” ({email}).", { agent: kindInfo(agent).label, account: label, email: shownEmail(email) })
        : t("Synced {agent} system default to “{account}”.", { agent: kindInfo(agent).label, account: label }),
    );
    void refreshAccountQuotas(agent, true);
  } catch (e) {
    store.notify(t("Could not sync system default: {error}", { error: errorText(e) }), undefined, 8000);
  }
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

/** Picks a clean, unique label from a signed-in email: local part first, full email on collision,
 *  or numbered fallback if no email is available. */
export function autoAccountLabel(email: string | null | undefined, existingLabels: string[], fallbackPrefix: string): string {
  const taken = new Set(existingLabels.map((l) => l.trim().toLowerCase()).filter(Boolean));
  const clean = email?.trim() ?? "";
  const at = clean.indexOf("@");
  if (at > 0) {
    const local = clean.slice(0, at);
    if (!taken.has(local.toLowerCase())) return local;
    if (!taken.has(clean.toLowerCase())) return clean;
    for (let n = 2; n < 100; n++) {
      const cand = `${clean} (${n})`;
      if (!taken.has(cand.toLowerCase())) return cand;
    }
    return clean;
  }
  const base = fallbackPrefix.trim() || "Account";
  for (let n = 2; n < 100; n++) {
    const cand = `${base} ${n}`;
    if (!taken.has(cand.toLowerCase())) return cand;
  }
  return `${base} ${Date.now() % 1000}`;
}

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

/** Whether new sessions of `agent` automatically route to the highest-quota account. */
export function autoPickEnabled(agent: QuotaAccountAgent): boolean {
  return !!store.state.settings.autoPickAccount?.[agent];
}

export function setAutoPickAccount(agent: QuotaAccountAgent, on: boolean) {
  const next = { ...(store.state.settings.autoPickAccount ?? {}) };
  if (on) next[agent] = true;
  else delete next[agent];
  store.setSettings({ autoPickAccount: next });
}

/** Returns the configured account (Default or extra) with the highest remaining cached quota. */
export function bestAccountByQuota(agent: QuotaAccountAgent): { id: string | null; account: AgentAccount | null; remaining: number | null } | null {
  const extras = accountsOf(agent);
  if (!extras.length) return null;
  const candidates: { item: AgentAccount | null; cached: ReturnType<typeof getCachedQuota> }[] = [
    { item: null, cached: getCachedQuota(agent, null) },
    ...extras.map((a) => ({ item: a, cached: getCachedQuota(agent, a.id) })),
  ];
  const ranked = rankAccountsByQuota(candidates);
  const top = ranked[0];
  if (!top) return null;
  return { id: top.item?.id ?? null, account: top.item, remaining: top.remaining };
}

/** Resolves which account id a new session should use, honoring explicit choice first, then
 *  `autoPickAccount` when enabled and multiple accounts exist, otherwise the active account. */
export function resolveAccountForLaunch(kind: string, explicitId?: string | null): string | null | undefined {
  if (explicitId) return explicitId;
  if (isQuotaAccountAgent(kind) && autoPickEnabled(kind) && accountsOf(kind).length > 0) {
    const best = bestAccountByQuota(kind);
    if (best && best.remaining !== null) return best.id ?? "default";
  }
  return undefined;
}

/** Switches `agent` to the account with the highest remaining cached quota. */
export async function pickBestAccount(agent: QuotaAccountAgent): Promise<void> {
  const best = bestAccountByQuota(agent);
  if (!best) return;
  await setActiveAccount(agent, best.id);
  const name = best.account ? shownName(best.account.label) : t("Default");
  store.notify(
    best.remaining !== null
      ? t("Switched {agent} to “{account}” ({pct}% left).", { agent: kindInfo(agent).label, account: name, pct: best.remaining })
      : t("Switched {agent} to “{account}”.", { agent: kindInfo(agent).label, account: name }),
  );
}

/** Which account new sessions of `agent` use. For swap agents this updates the machine-wide sign-in
 *  immediately without requiring running CLIs to be closed (already-running sessions keep their
 *  in-memory token until restarted). */
export async function setActiveAccount(agent: AccountAgent, id: string | null) {
  if (!isSwapAgent(agent)) return setActiveAccountPointer(agent, id);
  try {
    const rep = await invoke<ActivateReport>("account_activate", { agent, id });
    setActiveAccountPointer(agent, id);
    const label = id ? shownName(accountsOf(agent).find((a) => a.id === id)?.label ?? id) : t("Default");
    const runningInKelpie = Object.values(store.sessions).filter((s) => s.alive && s.kind === agent && !s.side);
    if (rep?.running_processes || runningInKelpie.length) {
      store.notify(
        t("Switched {agent} to “{account}”. {n} running session(s) keep their current sign-in until restarted.", {
          agent: kindInfo(agent).label,
          account: label,
          n: Math.max(rep?.running_processes ?? 0, runningInKelpie.length),
        }),
        runningInKelpie.length
          ? {
              label: t("Reload ({n})", { n: runningInKelpie.length }),
              run: () => void import("./agent-actions").then((m) => m.reloadAgentSessions(agent, { confirm: false })),
            }
          : undefined,
        8000,
      );
    }
    // Lazy: usage-ledger imports the store, which imports this module.
    void import("./usage-ledger").then((m) => m.refreshUsage());
    if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
  } catch (e) {
    store.notify(t("Could not switch the account: {error}", { error: errorText(e) }), undefined, 10000);
  }
}

/** Puts the machine-wide sign-in on the account a local session will use. Remote sessions are
 *  never switched (the sign-in is the other machine's). Returns false when the switch was refused. */
export async function activateForSession(agent: AccountAgent, id: string | null): Promise<boolean> {
  try {
    await invoke<ActivateReport>("account_activate", { agent, id });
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
 *  the agent's own default sign-in. Supports both Terminal and Chat views across all 5 account agents. */
export function switchRefusal(s: Pick<SessionInfo, "kind" | "chat" | "remote" | "agent_session_id" | "env">, target: AgentAccount | null): string | null {
  if (!isAccountAgent(s.kind)) return t("Only Claude Code, Codex, OMP, Antigravity and Devin sessions can change account.");
  if (s.remote) return t("A session on another machine keeps its account.");
  const current = sessionAccount(s);
  if ((current?.id ?? null) === (target?.id ?? null)) return t("The session is already on that account.");
  return null;
}

interface TranscriptMove {
  refusal: string | null;
  files: number;
  bytes: number;
}

const accountTranscript = (s: Pick<SessionInfo, "kind" | "cwd" | "agent_session_id" | "env">, target: AgentAccount | null, apply: boolean, convOverride?: string | null) =>
  invoke<TranscriptMove>("account_transcript", {
    agent: s.kind,
    from: sessionHome(s) ?? null,
    to: target?.dir ?? null,
    cwd: s.cwd,
    conversation: convOverride ?? s.agent_session_id ?? null,
    apply,
  });

async function stopTerminalPolitely(s: SessionInfo): Promise<boolean> {
  if (!s.alive) return true;
  await sendInput(s.handle, "\x03").catch(() => {});
  const softEnd = Date.now() + 350;
  while (store.sessions[s.id]?.alive && Date.now() < softEnd) await sleep(60);
  if (store.sessions[s.id]?.alive) {
    await daemon("session.kill", { handle: s.handle }).catch(() => {});
  }
  const hardEnd = Date.now() + 8000;
  while (store.sessions[s.id]?.alive && Date.now() < hardEnd) await sleep(100);
  return !store.sessions[s.id]?.alive;
}

/** Moves a session (Terminal or Chat view) to another account in place:
 *  - Only asks for confirmation when the agent is actively working (1-click instant switch when idle or rate-limited).
 *  - Syncs shared MCP/skills/settings and carries over conversation transcripts for Claude/Codex.
 *  - Always recovers the session via `resumeSession` if a terminal restart fails.
 *  - `continueAfter`: a session the usage limit stopped gets `continue` in the resumed conversation, unless
 *    "Continue after a usage limit" is off. `auto`: Kelpie switched by itself, so the notice offers the way back. */
export async function switchSessionAccount(
  s: SessionInfo,
  target: AgentAccount | null,
  opts: { confirmIfWorking?: boolean; continueAfter?: boolean; auto?: boolean } = {},
): Promise<boolean> {
  const name = sessionLabel(s);
  const previous = sessionAccount(s) ?? null;
  const carryOn = !!opts.continueAfter && !!s.limited && (store.state.settings.autoContinue ?? true);
  // A chat goes on under a new session id.
  let liveId = s.id;
  const chatOpts = { onReplaced: (id: string) => (liveId = id), ...(carryOn ? { prompt: "continue" } : {}) };
  const restartOpts = carryOn ? { continue: true } : {};
  const announce = () => {
    if (!opts.auto) return store.notify(t("{name} now runs on the account “{account}”.", { name, account: who }));
    store.notify(
      t("{name} hit its usage limit: switched from “{from}” to “{account}”.", { name, from: previous ? shownName(previous.label) : t("Default"), account: who }),
      {
        label: t("Switch back"),
        run: () => {
          const live = store.sessions[liveId];
          if (live) void switchSessionAccount(live, previous);
        },
      },
      15000,
    );
  };
  const refusal = switchRefusal(s, target);
  if (refusal) {
    store.notify(refusal, undefined, 8000);
    return false;
  }
  const who = target ? shownName(target.label) : t("Default");
  const modeSwitch = s.chat ? await import("../chat/mode-switch") : null;
  const working = s.chat ? !!modeSwitch?.isChatBusy(s.id) : s.status === "working";
  const conv = (s.chat ? modeSwitch?.chatConversationId(s.id) : null) ?? (s.agent_session_id && s.agent_session_id !== "latest" ? s.agent_session_id : null);

  // Pre-flight check for Claude / Codex before stopping anything: verifies target sign-in and transcript safety.
  if ((s.kind === "claude" || s.kind === "codex") && target?.dir) {
    await accountSync(s.kind, target.dir).catch(() => {});
  }
  if ((s.kind === "claude" || s.kind === "codex") && conv) {
    // An idle session's conversation is copied now, so a copy that fails (a full disk) leaves the session and its
    // "continue" timer alone. What it still writes while stopping is copied after that.
    try {
      const plan = await accountTranscript(s, target, !working, conv);
      if (plan?.refusal) {
        store.notify(t(plan.refusal), undefined, 10000);
        return false;
      }
    } catch (e) {
      store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
      return false;
    }
  } else if (s.kind === "claude" || s.kind === "codex") {
    // Even without a saved conversation yet, refuse switching onto an unsigned target folder.
    const st = await accountStatus(s.kind, target?.dir ?? null).catch(() => null);
    if (st && !st.signed_in) {
      store.notify(t("That account is not signed in. Sign in to it first (Settings → Accounts)."), undefined, 10000);
      return false;
    }
  }

  if (opts.confirmIfWorking !== false && working && s.alive) {
    if (!(await confirmDialog(t("{name} is working. Interrupt it and switch to “{account}”?", { name, account: who })))) return false;
  }

  if (isSwapAgent(s.kind)) {
    const agent = s.kind;
    try {
      await invoke<ActivateReport>("account_activate", { agent, id: target?.id ?? null });
      setActiveAccountPointer(agent, target?.id ?? null);
    } catch (e) {
      store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
      return false;
    }
    const nextEnv = { ...(store.profileLaunch(agent, { account: target?.id ?? "default" }).env ?? {}), KELPIE_ACCOUNT: target?.id ?? "default" };
    if (s.chat && modeSwitch) {
      const ok = await modeSwitch.reloadChatSession(s.id, { confirm: false, nextEnv, ...chatOpts });
      if (ok) {
        announce();
        if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
      }
      return ok;
    }
    if (!(await stopTerminalPolitely(s))) {
      store.notify(t("{name} did not stop.", { name }));
      return false;
    }
    try {
      await daemon("session.set_env_restart", { handle: s.handle, env: { KELPIE_ACCOUNT: target?.id ?? "default" }, ...restartOpts });
      announce();
      if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
      return true;
    } catch (e) {
      await store.resumeSession(s.id).catch(() => {});
      store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
      return false;
    }
  }

  const agent = s.kind as "claude" | "codex" | "omp";
  const nextBaseEnv = store.profileLaunch(agent, { account: target?.id ?? "default" }).env ?? {};
  const nextChatEnv = Object.keys(nextBaseEnv).length ? nextBaseEnv : null;

  if (s.chat && modeSwitch) {
    const ok = await modeSwitch.reloadChatSession(s.id, {
      confirm: false,
      nextEnv: nextChatEnv,
      ...chatOpts,
      prepareAfterStop: async (stoppedConv) => {
        const finalConv = stoppedConv ?? conv;
        if ((agent === "claude" || agent === "codex") && finalConv) {
          const res = await accountTranscript(s, target, true, finalConv);
          if (res?.refusal) throw new Error(res.refusal);
        }
      },
    });
    if (ok) {
      announce();
      if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
    }
    return ok;
  }

  if (!(await stopTerminalPolitely(s))) {
    store.notify(t("{name} did not stop.", { name }));
    return false;
  }
  try {
    if ((agent === "claude" || agent === "codex") && conv) {
      const moved = await accountTranscript(s, target, true, conv);
      if (moved?.refusal) throw new Error(moved.refusal);
    }
    const restartEnv =
      agent === "omp"
        ? { OMP_PROFILE: target ? basename(target.dir) : null }
        : { [HOME_VAR[agent]]: target?.dir ?? null };
    await daemon("session.set_env_restart", { handle: s.handle, env: restartEnv, ...restartOpts });
    announce();
    if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
    return true;
  } catch (e) {
    await store.resumeSession(s.id).catch(() => {});
    store.notify(t("Could not switch {name}: {error}", { name, error: errorText(e) }), undefined, 10000);
    return false;
  }
}

const AUTO_SWITCH_COOLDOWN_MS = 5 * 60_000;
/** An alternative with less left than this would stop again almost at once. */
const AUTO_SWITCH_MIN_LEFT = 15;
/** How long an account counts as used up when nothing says when its limit lifts. */
const UNKNOWN_LIMIT_MS = 30 * 60_000;
/** After a reset time the limit may still answer for a moment. */
const RESET_MARGIN_MS = 30_000;
const lastAutoSwitchAt = new Map<string, number>();
/** Accounts a session was stopped on, until their limit lifts: never switched back to before that, whatever a stale quota says. */
const usedUpUntil = new Map<string, number>();
/** Sessions waiting for an account to come back, and when Kelpie looks again. */
const rechecks = new Map<string, { at: number; timer: ReturnType<typeof setTimeout> }>();

/** Whether automatic switching may move a session to this account (`null`: Default). */
export const autoSwitchAllowed = (agent: string, id: string | null) => !(store.state.settings.autoSwitchSkip ?? []).includes(quotaCacheKey(agent, id));

export function setAutoSwitchAllowed(agent: string, id: string | null, on: boolean) {
  const key = quotaCacheKey(agent, id);
  const rest = (store.state.settings.autoSwitchSkip ?? []).filter((k) => k !== key);
  store.setSettings({ autoSwitchSkip: on ? rest : [...rest, key] });
}

/** Moves an account one place up among its agent's accounts (the order "Use in list order" follows; Default stays first). */
export function moveAccountUp(id: string) {
  const all = [...(store.state.settings.accounts ?? [])];
  const at = all.findIndex((a) => a.id === id);
  let above = at - 1;
  while (above >= 0 && all[above].agent !== all[at].agent) above--;
  if (at < 0 || above < 0) return;
  [all[above], all[at]] = [all[at], all[above]];
  store.setSettings({ accounts: all });
}

/** Looks again at a session still stopped by its limit at `at`. False when it already waits for that time. */
function recheckAt(s: SessionInfo, at: number): boolean {
  const waiting = rechecks.get(s.id);
  if (waiting?.at === at) return false;
  if (waiting) clearTimeout(waiting.timer);
  const timer = setTimeout(() => {
    rechecks.delete(s.id);
    const live = store.sessions[s.id];
    if (!live?.alive || !live.limited || !isQuotaAccountAgent(live.kind)) return;
    void refreshAccountQuotas(live.kind, true).then(() => {
      const still = store.sessions[s.id];
      if (still?.alive && still.limited) void autoSwitchLimitedSession(still);
    });
  }, Math.max(0, at - Date.now()));
  rechecks.set(s.id, { at, timer });
  return true;
}

/** When `settings.autoSwitchOnLimit` is enabled and an idle local session hits a usage limit, moves it to another account
 *  (the one with the most left, or the next in list order) and continues there. When every account is used up it waits
 *  for the first one to come back; the daemon's own timer still covers the session's current account. */
export async function autoSwitchLimitedSession(s: SessionInfo): Promise<boolean> {
  const { settings } = store.state;
  if (!settings.autoSwitchOnLimit || s.remote || s.status === "working" || !isQuotaAccountAgent(s.kind)) return false;
  const agent = s.kind;
  const now = Date.now();
  const cooled = (lastAutoSwitchAt.get(s.id) ?? -Infinity) + AUTO_SWITCH_COOLDOWN_MS;
  if (now < cooled) {
    recheckAt(s, cooled);
    return false;
  }
  const currentId = sessionAccount(s)?.id ?? null;
  const own = getCachedQuota(agent, currentId);
  usedUpUntil.set(quotaCacheKey(agent, currentId), resetTime(own ? { windows: own.windows, error: null } : null, now, s.model) ?? now + UNKNOWN_LIMIT_MS);
  const others = [null, ...accountsOf(agent)]
    .filter((a) => (a?.id ?? null) !== currentId && autoSwitchAllowed(agent, a?.id ?? null))
    .map((item) => ({ item, cached: getCachedQuota(agent, item?.id ?? null), usedUp: usedUpUntil.get(quotaCacheKey(agent, item?.id ?? null)) ?? 0 }));
  const ready = others.filter((o) => o.usedUp <= now && (cachedRemaining(o.cached, now)?.remaining ?? 0) >= AUTO_SWITCH_MIN_LEFT);
  const best = settings.autoSwitchOrder === "list" ? ready[0] : rankAccountsByQuota(ready, now)[0];
  if (best) {
    lastAutoSwitchAt.set(s.id, now);
    return switchSessionAccount(s, best.item, { confirmIfWorking: false, continueAfter: true, auto: true });
  }
  const back = others
    .filter((o) => !o.cached?.expired)
    .map((o) => Math.max(o.usedUp, cachedRemaining(o.cached, now)?.resetsAt ?? 0))
    .filter((at) => at > now);
  if (back.length) {
    const at = Math.min(...back);
    if (recheckAt(s, at + RESET_MARGIN_MS)) {
      store.notify(t("Every {agent} account is at its usage limit. Kelpie looks again at {time}.", { agent: kindInfo(agent).label, time: continueTime(at) }), undefined, 10000);
    }
  }
  return false;
}

/** Signs in in the floating terminal: the agent's own login flow, on that account. Swap agents
 *  snapshot the previous live credential into its slot first (never revoking it via logout) and
 *  run `agy login` / `devin auth login` directly so adding an account never requires manual logout
 *  or shutting down running CLIs. */
export async function signIn(agent: AccountAgent, acct: AgentAccount | null, opts: { activate?: boolean } = {}): Promise<string | null> {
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
      if (opts.activate !== false) {
        setActiveAccountPointer(agent, acct?.id ?? null);
      }
    } catch (e) {
      store.notify(t("Could not prepare the sign-in: {error}", { error: errorText(e) }), undefined, 10000);
      return null;
    }
    if (agent === "devin") {
      args = ["devin", "auth", "login", "--process-model", "in-process"];
    } else {
      args = ["agy", "login"];
      env = { AGY_CLI_DISABLE_AUTO_UPDATE: "true" };
    }
  }
  if (!store.state.settings.floatingTerminal) store.setSettings({ floatingTerminal: true });
  return store.newFloating("custom", { args, env, name: t("Sign in · {name}", { name: acct?.label ?? t("Default") }) });
}

/** 1-step add & sign-in: creates a temporary slot, launches sign-in in the floating terminal,
 *  polls until signed in, auto-labels from the account email, closes the sign-in tab, and
 *  activates (or for swap agents with `activate` off, restores the previous active account so
 *  the user is never logged out of their existing account). Cancelling restores the previous slot. */
export async function quickAddAccount(
  agent: AccountAgent,
  opts: { activate?: boolean; onDone?: (acct: AgentAccount) => void } = {},
): Promise<AgentAccount | null> {
  const placeholder = agent === "omp" ? `profile-${uid().slice(0, 4).toLowerCase()}` : t("Signing in…");
  let acct: AgentAccount;
  try {
    acct = await addAccount(agent, placeholder);
  } catch (e) {
    store.notify(t("Could not add the account: {error}", { error: errorText(e) }), undefined, 8000);
    return null;
  }
  const wantActivate = !!opts.activate;
  const floatingId = await signIn(agent, acct, { activate: wantActivate });
  if (floatingId === null && isSwapAgent(agent)) {
    // Prepare failed (e.g., swap-slot conflict): clean up the empty slot we just made.
    await removeAccount(acct).catch(() => {});
    return null;
  }
  const deadline = Date.now() + 5 * 60_000;
  let busy = false;
  const cleanupCancelled = async () => {
    if (isSwapAgent(agent)) {
      const restored = await invoke<string | null>("account_cancel_sign_in", { agent, id: acct.id }).catch(() => null);
      if (restored) setActiveAccountPointer(agent, restored === "default" ? null : restored);
    }
    const stillThere = accountsOf(agent).find((a) => a.id === acct.id);
    if (stillThere && stillThere.label === placeholder) {
      await removeAccount(stillThere).catch(() => {});
    }
  };
  const pollTimer = window.setInterval(() => {
    if (busy) return;
    const stillExists = accountsOf(agent).some((a) => a.id === acct.id);
    const floatingClosed = floatingId ? !(store.state.floating?.sessions ?? []).includes(floatingId) : false;
    if (!stillExists || Date.now() > deadline || floatingClosed) {
      clearInterval(pollTimer);
      if (stillExists) void cleanupCancelled();
      return;
    }
    busy = true;
    const check = isSwapAgent(agent)
      ? invoke<boolean>("account_complete_sign_in", { agent, id: acct.id, activate: wantActivate }).then((captured) =>
          captured ? accountStatus(agent, acct.dir) : null,
        )
      : accountStatus(agent, acct.dir).then((st) => (st.signed_in ? st : null));
    void check
      .then((st) => {
        if (!st?.signed_in) return;
        clearInterval(pollTimer);
        const others = accountsOf(agent)
          .filter((a) => a.id !== acct.id)
          .map((a) => a.label);
        const label = autoAccountLabel(st.email, others, kindInfo(agent).label);
        renameAccount(acct.id, label);
        const updated: AgentAccount = { ...acct, label };
        if (floatingId) void store.closeFloating(floatingId).catch(() => {});
        opts.onDone?.(updated);
        if (wantActivate) {
          setActiveAccountPointer(agent, acct.id);
          store.notify(t("Signed in and switched {agent} to “{account}”.", { agent: kindInfo(agent).label, account: shownName(label) }));
        } else {
          store.notify(
            t("Added {agent} account “{account}”.", { agent: kindInfo(agent).label, account: shownName(label) }),
            { label: t("Use now"), run: () => void setActiveAccount(agent, acct.id) },
            8000,
          );
        }
        if (isQuotaAccountAgent(agent)) void refreshAccountQuotas(agent, true);
      })
      .catch(() => {})
      .finally(() => {
        busy = false;
      });
  }, 1500);
  return acct;
}

// ---------- Out-of-band CLI sign-in detection ----------

export interface CliChangeReport {
  status: "ok" | "matched_existing" | "new_email";
  live_email: string | null;
  live_plan: string | null;
  owner_id: string | null;
  owner_email: string | null;
  matched_id: string | null;
}

const [cliChanges, setCliChanges] = createSignal<Partial<Record<AccountAgent, CliChangeReport>>>({});
const dismissedCliEmails = new Set<string>();
const notifiedCliEmails = new Set<string>();
let lastCliCheck = 0;

export { cliChanges };

export function dismissCliChange(agent: AccountAgent) {
  const cur = cliChanges()[agent];
  if (cur?.live_email) dismissedCliEmails.add(`${agent}:${cur.live_email.toLowerCase()}`);
  setCliChanges((prev) => {
    const next = { ...prev };
    delete next[agent];
    return next;
  });
}

/** Saves or reconciles an out-of-band CLI sign-in for a swap agent. */
export async function adoptCliChange(agent: AccountAgent, mode: "new" | "update", customLabel?: string): Promise<void> {
  const cur = cliChanges()[agent];
  try {
    if (mode === "new") {
      const others = accountsOf(agent).map((a) => a.label);
      const label = customLabel?.trim() || autoAccountLabel(cur?.live_email, others, kindInfo(agent).label);
      const acct = await addAccount(agent, label);
      await invoke("account_adopt_live", { agent, mode: "new", targetId: acct.id });
      setActiveAccountPointer(agent, acct.id);
      setCliChanges((prev) => {
        const next = { ...prev };
        delete next[agent];
        return next;
      });
      const runningInKelpie = Object.values(store.sessions).filter((s) => s.alive && s.kind === agent && !s.side);
      const reloadAction = runningInKelpie.length
        ? {
            label: t("Reload ({n})", { n: runningInKelpie.length }),
            run: () => void import("./agent-actions").then((m) => m.reloadAgentSessions(agent, { confirm: false })),
          }
        : undefined;
      store.notify(t("Saved {agent} account “{account}”.", { agent: kindInfo(agent).label, account: shownName(label) }), reloadAction, reloadAction ? 8000 : undefined);
    } else {
      await invoke("account_adopt_live", { agent, mode: "update", targetId: null });
      setCliChanges((prev) => {
        const next = { ...prev };
        delete next[agent];
        return next;
      });
      const runningInKelpie = Object.values(store.sessions).filter((s) => s.alive && s.kind === agent && !s.side);
      const reloadAction = runningInKelpie.length
        ? {
            label: t("Reload ({n})", { n: runningInKelpie.length }),
            run: () => void import("./agent-actions").then((m) => m.reloadAgentSessions(agent, { confirm: false })),
          }
        : undefined;
      store.notify(t("Updated the current {agent} slot.", { agent: kindInfo(agent).label }), reloadAction, reloadAction ? 8000 : undefined);
    }
    void import("./usage-ledger").then((m) => m.refreshUsage());
  } catch (e) {
    store.notify(t("Could not save the account: {error}", { error: errorText(e) }), undefined, 10000);
  }
}

const lastKnownSlotEmails = new Map<string, string>();

/** Checks swap agents for sign-ins made directly in the CLI outside Kelpie, and monitors Claude /
 *  Codex account folders for in-terminal `/login` email changes so stale quota caches are cleared. */
export async function checkOutOfBandSignIns(force = false): Promise<void> {
  const now = Date.now();
  if (!force && now - lastCliCheck < 10_000) return;
  lastCliCheck = now;

  // 1. Monitor Claude / Codex account homes for `/login` email changes or sign-outs.
  for (const agent of ["claude", "codex"] as const) {
    const slots: { id: string | null; dir: string | null }[] = [
      { id: null, dir: null },
      ...accountsOf(agent).map((a) => ({ id: a.id, dir: a.dir })),
    ];
    for (const slot of slots) {
      const slotKey = `${agent}:${slot.id ?? "default"}`;
      try {
        const st = await accountStatus(agent, slot.dir);
        if (!st.signed_in) {
          if (lastKnownSlotEmails.has(slotKey)) {
            lastKnownSlotEmails.delete(slotKey);
            markQuotaExpired(agent, slot.id, "not signed in");
          }
          continue;
        }
        const email = st.email?.trim().toLowerCase() ?? "";
        if (!email) continue;
        const prev = lastKnownSlotEmails.get(slotKey);
        if (prev && prev !== email) {
          clearCachedQuota(agent, slot.id);
          void refreshAccountQuotas(agent, true);
        }
        lastKnownSlotEmails.set(slotKey, email);
      } catch {
        /* ignore transient fs errors */
      }
    }
  }

  // 2. Reconcile machine-wide swap agents (agy / devin).
  const swapAgents = ACCOUNT_AGENTS.filter(isSwapAgent);
  for (const agent of swapAgents) {
    const knownIds = accountsOf(agent).map((a) => a.id);
    try {
      const rep = await invoke<CliChangeReport>("account_detect_cli_change", { agent, knownIds });
      if (rep.status === "matched_existing" && rep.matched_id) {
        const targetId = rep.matched_id === "default" ? null : rep.matched_id;
        await invoke("account_adopt_live", { agent, mode: "match", targetId });
        setActiveAccountPointer(agent, targetId);
        setCliChanges((prev) => {
          const next = { ...prev };
          delete next[agent];
          return next;
        });
        const matchedAcct = targetId ? accountsOf(agent).find((a) => a.id === targetId) : null;
        const name = matchedAcct ? shownName(matchedAcct.label) : t("Default");
        store.notify(t("Detected {agent} sign-in ({email}) — switched to “{account}”.", { agent: kindInfo(agent).label, email: shownEmail(rep.live_email ?? ""), account: name }));
      } else if (rep.status === "new_email" && rep.live_email) {
        const key = `${agent}:${rep.live_email.toLowerCase()}`;
        if (dismissedCliEmails.has(key)) continue;
        setCliChanges((prev) => ({ ...prev, [agent]: rep }));
        if (!notifiedCliEmails.has(key)) {
          notifiedCliEmails.add(key);
          store.notify(
            t("New {agent} account detected ({email}). Save to Accounts?", { agent: kindInfo(agent).label, email: shownEmail(rep.live_email) }),
            { label: t("Save as new account"), run: () => void adoptCliChange(agent, "new") },
            12000,
          );
        }
      } else {
        setCliChanges((prev) => {
          if (!prev[agent]) return prev;
          const next = { ...prev };
          delete next[agent];
          return next;
        });
      }
    } catch {
      /* ignore transient detection errors */
    }
  }
}

// ---------- OMP profile discovery & per-session config copy ----------

/** Scans `~/.omp/profiles/` for profiles not yet added to Kelpie Accounts. */
export async function discoverOmpProfiles(): Promise<string[]> {
  try {
    const found = await invoke<string[]>("account_discover_omp_profiles");
    const existing = new Set(accountsOf("omp").map((a) => basename(a.dir).toLowerCase()));
    return found.filter((p) => !existing.has(p.toLowerCase()));
  } catch {
    return [];
  }
}

/** Copies MCP servers & settings from Default into a per-session account (never credentials). */
export async function copyConfigFromDefault(acct: AgentAccount): Promise<void> {
  try {
    const n = await invoke<number>("account_copy_config", { agent: acct.agent, dir: acct.dir });
    store.notify(
      n > 0
        ? t("Copied settings from Default to “{account}”.", { account: shownName(acct.label) })
        : t("No settings found in Default to copy."),
    );
  } catch (e) {
    store.notify(t("Could not copy settings: {error}", { error: errorText(e) }), undefined, 8000);
  }
}

// ---------- Background multi-account quota refresh ----------

const lastMultiQuotaFetch: Partial<Record<string, number>> = {};
const [quotaRefreshing, setQuotaRefreshing] = createSignal<Partial<Record<QuotaAccountAgent, boolean>>>({});
export { quotaRefreshing };

function applyAccountUsageResult(agent: QuotaAccountAgent, accountId: string | null, u: ProviderUsage | null | undefined) {
  if (u?.windows?.length) {
    setCachedQuota(agent, accountId, { windows: u.windows, at: u.updated_at ?? Date.now(), plan: u.plan, subscription: u.subscription ?? undefined });
  } else if (u?.error && (u.error.startsWith("not signed in") || u.error.startsWith("sign-in expired"))) {
    markQuotaExpired(agent, accountId, u.error);
  }
}

/** Refreshes cached quota in parallel for all configured accounts of any quota-bearing agent
 *  (`claude`, `codex`, `agy`, `devin`), rate-limited per agent unless `force` is true. */
export async function refreshAccountQuotas(agent: QuotaAccountAgent, force = false): Promise<void> {
  const now = Date.now();
  const minGap = agent === "claude" ? 20_000 : 30_000;
  if (!force && now - (lastMultiQuotaFetch[agent] ?? 0) < minGap) return;
  lastMultiQuotaFetch[agent] = now;
  setQuotaRefreshing((prev) => ({ ...prev, [agent]: true }));
  const list: { id: string | null; dir: string | null }[] = [
    { id: null, dir: null },
    ...accountsOf(agent).map((a) => ({ id: a.id, dir: a.dir })),
  ];
  try {
    if (typeof usageFetchAccounts === "function") {
      const reqs = list.map((item) => ({
        key: item.id ?? "default",
        agent,
        dir: isSwapAgent(agent) ? null : item.dir,
        id: isSwapAgent(agent) ? item.id ?? "default" : null,
      }));
      const resps = await Promise.resolve(usageFetchAccounts(reqs, force)).catch(() => null);
      if (Array.isArray(resps)) {
        for (const r of resps) {
          applyAccountUsageResult(agent, r.key === "default" ? null : r.key, r.usage);
        }
        return;
      }
    }
    await Promise.all(
      list.map(async (item) => {
        try {
          const u = await usageFetchAccount(agent, isSwapAgent(agent) ? null : item.dir, isSwapAgent(agent) ? item.id ?? "default" : null, force);
          applyAccountUsageResult(agent, item.id, u);
        } catch {
          /* per-account failure is quiet */
        }
      }),
    );
  } finally {
    setQuotaRefreshing((prev) => ({ ...prev, [agent]: false }));
  }
}

/** Refreshes cached quota for all configured accounts across every quota-bearing agent. */
export async function refreshAllAccountQuotas(force = false): Promise<void> {
  await Promise.all(QUOTA_ACCOUNT_AGENTS.map((a) => refreshAccountQuotas(a, force)));
}
