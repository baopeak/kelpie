// What a phone asks of the computer that only this window knows how to do: the accounts and what is left of their plans, changing an account,
// starting a stopped chat again, and forking a conversation. The daemon sends each as a request (`phone.ask`, `daemon/manage.rs`) and passes the
// answer on to the phone. It is the window's own code that runs, so a refusal is in the words the window would show.
import { invoke } from "@tauri-apps/api/core";
import { ACCOUNT_AGENTS, accountsOf, activeAccount, isAccountAgent, isQuotaAccountAgent, refreshAccountQuotas, refreshAllAccountQuotas, sessionAccount, setActiveAccount, switchRefusal, switchSessionAccount, type AccountAgent } from "./accounts";
import { loadAgentPresets } from "./agents";
import { forkBlocker, forkSession } from "./fork";
import { errorText, t } from "./i18n";
import { shownName } from "./identity-mask";
import { onEvent } from "./ipc";
import { getCachedQuota } from "./quota-cache";
import { store } from "./store";
import type { SessionInfo } from "./types";

interface Ask {
  op: string;
  id?: string;
  agent?: string;
  account?: string | null;
  where?: string;
  refresh?: boolean;
}

/** A quota read takes this long at most here: what is known by then is what the phone gets. */
const QUOTA_WAIT_MS = 15_000;
/** A chat nobody looks at on this screen talks to its agent all the same, for the phone that does (`attachUnseen`). */
const ATTACH_AFTER_MS = 1500;

/** Runs one of the window's own actions, which say what went wrong in a notice: that notice is the reason when it did not work. */
async function done<T>(run: () => Promise<T>): Promise<NonNullable<T>> {
  const before = store.toast();
  const got = await run();
  if (got) return got as NonNullable<T>;
  const said = store.toast();
  throw new Error(said && said !== before ? said.text : t("That did not work on the computer."));
}

function sessionOf(ask: Ask): SessionInfo {
  const s = store.sessions[ask.id ?? ""];
  if (!s) throw new Error(t("That session is gone."));
  return s;
}

/** The account an ask names; `null` is the machine's own sign-in ("Default"). */
function accountOf(agent: AccountAgent, id: string | null | undefined) {
  if (!id) return null;
  const found = accountsOf(agent).find((a) => a.id === id);
  if (!found) throw new Error(t("That account is not on this computer any more."));
  return found;
}

function accountsShown(agent: AccountAgent) {
  const active = activeAccount(agent)?.id ?? null;
  return [{ id: null, label: t("Default") }, ...accountsOf(agent).map((a) => ({ id: a.id as string | null, label: shownName(a.label) }))].map((a) => {
    const q = isQuotaAccountAgent(agent) ? getCachedQuota(agent, a.id) : null;
    return { ...a, active: a.id === active, plan: q?.plan ?? null, expired: !!q?.expired, at: q?.at ?? null, windows: (q?.windows ?? []).map(({ label, model, used_percent, resets_at }) => ({ label, model: model ?? null, used: used_percent, resets_at })) };
  });
}

async function accounts(ask: Ask) {
  const s = ask.id ? sessionOf(ask) : null;
  const agents = s ? [s.kind].filter(isAccountAgent) : ACCOUNT_AGENTS;
  const refresh = s ? (isQuotaAccountAgent(s.kind) ? refreshAccountQuotas(s.kind, !!ask.refresh) : null) : refreshAllAccountQuotas(!!ask.refresh);
  await Promise.race([refresh, new Promise((r) => setTimeout(r, QUOTA_WAIT_MS))]);
  const list = agents.map((agent) => ({ agent, accounts: accountsShown(agent) }));
  return {
    // An agent nobody signed in to here has nothing to show.
    agents: s ? list : list.filter((a) => a.accounts.length > 1 || a.accounts.some((x) => x.windows.length || x.expired)),
    session: s ? { account: sessionAccount(s)?.id ?? null } : null,
  };
}

/** The session in `s`'s place once it was started again: a chat goes on under a new id. */
async function successor(s: SessionInfo, run: () => Promise<unknown>): Promise<string | null> {
  const had = new Set(Object.keys(store.sessions));
  await run();
  const now = Object.values(store.sessions).find((x) => !had.has(x.id) && x.kind === s.kind && x.alive && x.cwd === s.cwd);
  if (now) attach(now);
  return now?.id ?? (store.sessions[s.id]?.alive ? s.id : null);
}

function attach(s: SessionInfo) {
  if (s.chat) setTimeout(() => void import("../chat/mode-switch").then((m) => store.sessions[s.id]?.alive && m.getController(s).attachUnseen(s.handle)), ATTACH_AFTER_MS);
}

export async function answerPhone(ask: Ask): Promise<unknown> {
  switch (ask.op) {
    case "accounts":
      return accounts(ask);
    case "account_use": {
      if (!isAccountAgent(ask.agent ?? "")) throw new Error("unknown agent");
      const agent = ask.agent as AccountAgent;
      const target = accountOf(agent, ask.account);
      await setActiveAccount(agent, target?.id ?? null);
      if ((activeAccount(agent)?.id ?? null) !== (target?.id ?? null)) throw new Error(store.toast()?.text ?? t("That did not work on the computer."));
      return {};
    }
    case "account_switch": {
      const s = sessionOf(ask);
      if (!isAccountAgent(s.kind)) throw new Error(switchRefusal(s, null) ?? "");
      const target = accountOf(s.kind, ask.account);
      const refusal = switchRefusal(s, target);
      if (refusal) throw new Error(refusal);
      // The phone has asked already, also about a turn that is stopped by it.
      const id = await successor(s, () => done(() => switchSessionAccount(s, target, { confirmIfWorking: false, continueAfter: true })));
      return { id: id ?? s.id };
    }
    case "chat_resume": {
      const s = sessionOf(ask);
      if (s.alive) return { id: s.id };
      return { id: await done(() => successor(s, () => store.resumeSession(s.id))) };
    }
    case "fork": {
      const s = sessionOf(ask);
      const where = ask.where === "worktree" ? "worktree" : "here";
      await loadAgentPresets();
      const blocker = forkBlocker(s, { latest: true, worktree: where === "worktree" });
      if (blocker) throw new Error(blocker);
      const info = await done(() => forkSession(s, where));
      attach(info);
      return { id: info.id };
    }
    default:
      throw new Error("unknown request");
  }
}

let started = false;
/** Listens for what phones ask (once). */
export function initPhoneAsk() {
  if (started) return;
  started = true;
  void onEvent<{ preq: number; params: Ask }>("phone-ask", (r) => {
    void answerPhone(r.params).then(
      (result) => invoke("provider_reply", { preq: r.preq, result, error: null }),
      (e) => invoke("provider_reply", { preq: r.preq, result: null, error: errorText(e) }),
    ).catch(() => {});
  });
}
