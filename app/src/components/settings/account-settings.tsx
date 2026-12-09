// Settings → Accounts: several sign-ins per agent. claude/codex/omp carry theirs per session
// (an account can even run next to another); agy/devin keep one sign-in for the whole machine,
// which the "Switch to this account" button swaps. The active one is used by new sessions,
// running sessions keep theirs.
import { For, Show, createResource, createSignal, onCleanup, onMount } from "solid-js";
import { open } from "@tauri-apps/plugin-dialog";
import { store } from "../../lib/store";
import { t } from "../../lib/i18n";
import { ACCOUNT_AGENTS, accountStatus, accountsOf, activeAccount, addAccount, attachAccount, envHome, isSwapAgent, removeAccount, renameAccount, setActiveAccount, signIn, type AccountAgent } from "../../lib/accounts";
import { kindInfo } from "../../lib/agents";
import type { AgentAccount } from "../../lib/types";
import { Icon, KindGlyph } from "../icons";
import { SettingRow } from "./setting-row";
import { confirmDialog } from "../../lib/confirm-dialog";
import { shownEmail } from "../../lib/identity-mask";

/** Re-reads sign-in state every few seconds while the page is open (a sign-in may be running
 *  in the floating terminal). */
const [tick, setTick] = createSignal(0);

function AccountRow(props: { agent: AccountAgent; account: AgentAccount | null }) {
  const [status] = createResource(() => [props.account?.dir ?? null, tick()] as const, ([dir]) => accountStatus(props.agent, dir).catch(() => null));
  const active = () => (activeAccount(props.agent)?.id ?? null) === (props.account?.id ?? null);
  const swap = () => isSwapAgent(props.agent);
  const running = () =>
    Object.values(store.sessions).filter((s) => {
      if (!s.alive || s.kind !== props.agent) return false;
      if (swap()) return (s.env?.KELPIE_ACCOUNT ?? "default") === (props.account?.id ?? "default");
      return (envHome(props.agent, s.env) ?? null) === (props.account?.dir ?? null);
    }).length;
  const homeLabel = () => {
    if (props.account) return props.account.dir;
    return { claude: "~/.claude", codex: "~/.codex", omp: "~/.omp" }[props.agent as string] ?? "";
  };
  return (
    <div class={`account-row${active() ? " active" : ""}`} data-account={props.account?.id ?? "default"}>
      <div class="account-main">
        <div class="account-name">
          <Show when={props.account} fallback={<span>{t("Default")}</span>}>
            {(a) => <input class="text-input identity-mask" value={a().label} onChange={(e) => renameAccount(a().id, e.currentTarget.value)} />}
          </Show>
          <Show when={active() && !swap()}><span class="badge account-active">{t("Active")}</span></Show>
          <Show when={swap() && status()?.live}><span class="badge account-active">{t("Signed in now")}</span></Show>
        </div>
        <div class="account-sub">
          <Show when={status()} fallback={<span>{t("Checking…")}</span>}>
            {(st) => (
              <Show
                when={!st().unknown}
                fallback={
                  <Show when={st().signed_in} fallback={<span class="account-out">{t("Not signed in")}</span>}>
                    <span class="account-in">{t("Sign-in kept by OMP")}</span>
                  </Show>
                }
              >
                <Show when={st().signed_in} fallback={<span class="account-out">{t("Not signed in")}</span>}>
                  <span class="account-in">{st().email ? t("Signed in as {email}", { email: shownEmail(st().email!) }) : t("Signed in")}{st().plan ? ` · ${st().plan}` : ""}</span>
                </Show>
              </Show>
            )}
          </Show>
          <Show when={running()}><span> · {t("{n} running", { n: running() })}</span></Show>
          <span class="account-home" title={status()?.home}>{homeLabel()}</span>
        </div>
      </div>
      <button class="btn" onClick={() => void signIn(props.agent, props.account)}>{status()?.signed_in ? t("Sign in again") : t("Sign in")}</button>
      <button class="btn" disabled={active()} onClick={() => void setActiveAccount(props.agent, props.account?.id ?? null)}>
        {swap() ? t("Switch to this account") : t("Use for new sessions")}
      </button>
      <Show when={props.account}>
        {(a) => (
          <button
            class="icon-btn"
            title={a().external ? t("Forget this account (nothing is deleted)") : t("Remove account (its sign-in and history go to the trash)")}
            onClick={async () => {
              const sure = a().external
                ? await confirmDialog(t("Forget the {agent} account “{name}”? The folder stays exactly as it is: nothing is deleted.", { agent: kindInfo(props.agent).label, name: a().label }))
                : await confirmDialog(t("Remove the {agent} account “{name}”? Its sign-in, settings and conversation history move to the trash.", { agent: kindInfo(props.agent).label, name: a().label }));
              if (!sure) return;
              void removeAccount(a()).catch((e) => store.notify(t("Could not remove the account: {error}", { error: String(e) })));
            }}
          >
            <Icon name="close" size={13} />
          </button>
        )}
      </Show>
    </div>
  );
}

function AgentAccounts(props: { agent: AccountAgent }) {
  const [name, setName] = createSignal<string | null>(null);
  const [attach, setAttach] = createSignal<string | null>(null);
  const add = async () => {
    const label = name()?.trim();
    if (!label) return;
    setName(null);
    try {
      const acct = await addAccount(props.agent, label);
      void signIn(props.agent, acct);
    } catch (e) {
      store.notify(t("Could not add the account: {error}", { error: String(e) }));
    }
  };
  const attachProfile = async () => {
    const target = attach()?.trim();
    if (!target) return;
    setAttach(null);
    try {
      await attachAccount(props.agent, target, target);
    } catch (e) {
      store.notify(t("Could not attach the profile: {error}", { error: String(e) }));
    }
  };
  const attachFolder = async () => {
    const dir = await open({ directory: true, multiple: false, title: t("Use an existing folder") });
    if (!dir) return;
    const label = dir.replace(/\\/g, "/").replace(/\/+$/, "").split("/").pop() ?? dir;
    try {
      await attachAccount(props.agent, label, dir);
    } catch (e) {
      store.notify(t("Could not attach the folder: {error}", { error: String(e) }));
    }
  };
  return (
    <div class="accounts-agent" data-agent={props.agent}>
      <div class="accounts-head"><KindGlyph kind={props.agent} size={16} /> {kindInfo(props.agent).label}</div>
      <Show when={isSwapAgent(props.agent)}>
        <p class="dim">
          {props.agent === "devin"
            ? t("Devin keeps one sign-in for the whole computer (the CLI and Devin's other apps on it): switching changes it everywhere, and only one account can be in use at a time.")
            : t("{agent} keeps one sign-in for the whole computer (CLI, app and IDE): switching changes it everywhere, and only one account can be in use at a time.", { agent: kindInfo(props.agent).label })}
        </p>
      </Show>
      <AccountRow agent={props.agent} account={null} />
      <For each={accountsOf(props.agent)}>{(a) => <AccountRow agent={props.agent} account={a} />}</For>
      <Show
        when={name() !== null}
        fallback={
          <div class="accounts-add-row">
            <button class="btn accounts-add" onClick={() => setName("")}><Icon name="plus" size={13} /> {t("Add {agent} account", { agent: kindInfo(props.agent).label })}</button>
            <Show when={props.agent === "claude" || props.agent === "codex"}>
              <button class="btn accounts-add" onClick={() => void attachFolder()}>{t("Use an existing folder…")}</button>
            </Show>
            <Show when={props.agent === "omp" && attach() === null}>
              <button class="btn accounts-add" onClick={() => setAttach("")}>{t("Use an existing profile…")}</button>
            </Show>
          </div>
        }
      >
        <div class="layout-custom">
          <input class="text-input" placeholder={t("Name, e.g. Work")} value={name()!} ref={(el) => queueMicrotask(() => el.focus())}
            onInput={(e) => setName(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === "Enter") void add(); if (e.key === "Escape") setName(null); }} />
          <button class="btn primary" disabled={!name()!.trim()} onClick={() => void add()}>{t("Add and sign in")}</button>
        </div>
      </Show>
      <Show when={attach() !== null}>
        <div class="layout-custom">
          <input class="text-input" placeholder={t("Profile name, e.g. work")} value={attach()!} ref={(el) => queueMicrotask(() => el.focus())}
            onInput={(e) => setAttach(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === "Enter") void attachProfile(); if (e.key === "Escape") setAttach(null); }} />
          <button class="btn primary" disabled={!attach()!.trim()} onClick={() => void attachProfile()}>{t("Attach")}</button>
        </div>
      </Show>
    </div>
  );
}

export function AccountSettings() {
  onMount(() => {
    const timer = setInterval(() => setTick((n) => n + 1), 3000);
    onCleanup(() => clearInterval(timer));
  });
  return (
    <SettingRow id="accounts" wide>
      <div class="accounts">
        <For each={ACCOUNT_AGENTS}>{(agent) => <AgentAccounts agent={agent} />}</For>
      </div>
    </SettingRow>
  );
}
