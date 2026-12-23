// Accounts management shared by the dedicated Accounts modal and Settings → Accounts.
// claude/codex/omp carry their sign-in per session (accounts run side by side); agy/devin keep
// one sign-in for the whole machine, swapped into credential-store slots before launch.
import { For, Show, createMemo, createResource, createSignal, onCleanup, onMount } from "solid-js";
import { open } from "@tauri-apps/plugin-dialog";
import { store } from "../../lib/store";
import { formatTime, t } from "../../lib/i18n";
import {
  ACCOUNT_AGENTS,
  accountStatus,
  accountsOf,
  activeAccount,
  adoptCliChange,
  attachAccount,
  autoPickEnabled,
  autoSwitchAllowed,
  checkOutOfBandSignIns,
  cliChanges,
  copyConfigFromDefault,
  discoverOmpProfiles,
  dismissCliChange,
  envHome,
  isQuotaAccountAgent,
  isSwapAgent,
  moveAccountUp,
  pickBestAccount,
  quickAddAccount,
  quotaRefreshing,
  refreshAccountQuotas,
  refreshAllAccountQuotas,
  removeAccount,
  renameAccount,
  setActiveAccount,
  setAutoPickAccount,
  setAutoSwitchAllowed,
  signIn,
  syncAccountToSystemDefault,
  type AccountAgent,
  type QuotaAccountAgent,
} from "../../lib/accounts";
import { cachedRemaining, getCachedQuota } from "../../lib/quota-cache";
import { chipRows } from "../../lib/quota";
import { kindInfo } from "../../lib/agents";
import type { AgentAccount } from "../../lib/types";
import { Icon, KindGlyph } from "../icons";
import { SettingRow, Toggle } from "./setting-row";
import { confirmDialog } from "../../lib/confirm-dialog";
import { shownEmail, shownName } from "../../lib/identity-mask";

/** Re-reads sign-in state every few seconds while open (a sign-in may be running in the floating terminal). */
const [tick, setTick] = createSignal(0);

function QuotaBadge(props: { agent: AccountAgent; accountId: string | null }) {
  const cached = createMemo(() => getCachedQuota(props.agent, props.accountId));
  const info = createMemo(() => cachedRemaining(cached()));
  const rows = createMemo(() => {
    const c = cached();
    if (!c?.windows?.length) return [];
    return chipRows(c.windows, props.agent);
  });
  const detailTitle = createMemo(() => {
    const c = cached();
    if (!c?.windows?.length) return "";
    const now = Date.now();
    const lines = c.windows.map((w) => {
      const resetPassed = w.resets_at != null && w.resets_at <= now;
      const left = resetPassed ? 100 : Math.max(0, Math.min(100, Math.round(100 - w.used_percent)));
      const head = w.model ? `${w.label} · ${w.model}` : w.label;
      const reset = !resetPassed && w.resets_at ? ` (${t("resets {time}", { time: formatTime(w.resets_at) })})` : "";
      return `${head}: ${left}% left${reset}`;
    });
    lines.push(t("Last observed quota at {time}", { time: formatTime(c.at) }));
    return lines.join("\n");
  });
  return (
    <Show when={info()}>
      {(q) => {
        const text = () => {
          const rs = rows();
          if (rs.length >= 2) {
            const now = Date.now();
            return rs
              .map((w) => {
                const left = w.resets_at != null && w.resets_at <= now ? 100 : Math.max(0, Math.min(100, Math.round(100 - w.used_percent)));
                const tag = w.label === "week" ? t("W") : w.label;
                return `${tag} ${left}%`;
              })
              .join(" · ");
          }
          if (q().resetsAt) return t("{pct}% left · {time}", { pct: q().remaining, time: formatTime(q().resetsAt!) });
          return t("{pct}% left", { pct: q().remaining });
        };
        const cls = () => (q().remaining <= 5 ? " critical" : q().remaining <= 20 ? " warn" : "");
        return (
          <span class={`badge accounts-quota-pill${cls()}`} title={detailTitle()}>
            {text()}
          </span>
        );
      }}
    </Show>
  );
}

function AccountRow(props: { agent: AccountAgent; account: AgentAccount | null; filter: string }) {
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
  const matchesFilter = () => {
    const q = props.filter.trim().toLowerCase();
    if (!q) return true;
    const hay = [
      kindInfo(props.agent).label,
      props.agent,
      props.account?.label ?? t("Default"),
      status()?.email ?? "",
      status()?.plan ?? "",
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  };
  return (
    <Show when={matchesFilter()}>
      <div class={`account-row${active() ? " active" : ""}`} data-account={props.account?.id ?? "default"}>
        <div class="account-main">
          <div class="account-name">
            <Show when={props.account} fallback={<span>{t("Default")}</span>}>
              {(a) => <input class="text-input identity-mask" value={a().label} onChange={(e) => renameAccount(a().id, e.currentTarget.value)} />}
            </Show>
            <Show when={active() && !swap()}><span class="badge account-active">{t("Active")}</span></Show>
            <Show when={swap() && status()?.live}><span class="badge account-active">{t("Signed in now")}</span></Show>
            <QuotaBadge agent={props.agent} accountId={props.account?.id ?? null} />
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
            <Show when={homeLabel()}><span class="account-home" title={status()?.home}>{homeLabel()}</span></Show>
          </div>
        </div>
        <div class="account-actions">
          <Show when={store.state.settings.autoSwitchOnLimit && isQuotaAccountAgent(props.agent) && accountsOf(props.agent).length > 0}>
            <label class="accounts-autopick" title={t("Automatic switching may move a session to this account")}>
              <span>{t("Auto-switch")}</span>
              <Toggle
                on={autoSwitchAllowed(props.agent, props.account?.id ?? null)}
                label={t("Automatic switching may move a session to this account")}
                onChange={(v) => setAutoSwitchAllowed(props.agent, props.account?.id ?? null, v)}
              />
            </label>
            <Show when={store.state.settings.autoSwitchOrder === "list" && props.account && accountsOf(props.agent)[0]?.id !== props.account.id}>
              <button class="icon-btn mini" title={t("Move up in the switching order")} onClick={() => moveAccountUp(props.account!.id)}>
                <Icon name="up" size={13} />
              </button>
            </Show>
          </Show>
          <button class="btn mini" onClick={() => void signIn(props.agent, props.account)}>{status()?.signed_in ? t("Sign in again") : t("Sign in")}</button>
          <button class="btn mini" disabled={active()} onClick={() => void setActiveAccount(props.agent, props.account?.id ?? null)}>
            {swap() ? t("Switch") : t("Use for new sessions")}
          </button>
          <Show when={(props.agent === "claude" || props.agent === "codex") ? props.account : null}>
            {(a) => (
              <>
                <Show when={status()?.signed_in}>
                  <button
                    class="icon-btn mini"
                    title={t("Sync this account to ~/.{agent} for external terminals and IDEs", { agent: props.agent })}
                    onClick={() => void syncAccountToSystemDefault(props.agent as "claude" | "codex", a())}
                  >
                    <Icon name="terminal" size={13} />
                  </button>
                </Show>
                <button
                  class="icon-btn mini"
                  title={t("Sync MCP servers, skills and settings from Default (never copies sign-ins or history)")}
                  onClick={() => void copyConfigFromDefault(a())}
                >
                  <Icon name="copy" size={13} />
                </button>
              </>
            )}
          </Show>
          <Show when={props.account}>
            {(a) => (
              <button
                class="icon-btn mini"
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
      </div>
    </Show>
  );
}

function AgentAccounts(props: { agent: AccountAgent; filter: string; ompFound: string[]; onOmpChanged: () => void }) {
  const [attach, setAttach] = createSignal<string | null>(null);
  const swap = () => isSwapAgent(props.agent);
  const cliChange = () => cliChanges()[props.agent];
  const attachProfile = async (profile?: string) => {
    const target = (profile ?? attach())?.trim();
    if (!target) return;
    setAttach(null);
    try {
      await attachAccount(props.agent, target, target);
      props.onOmpChanged();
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
  const showGroup = () => {
    const q = props.filter.trim().toLowerCase();
    if (!q) return true;
    if (kindInfo(props.agent).label.toLowerCase().includes(q) || props.agent.includes(q)) return true;
    return accountsOf(props.agent).some((a) => a.label.toLowerCase().includes(q));
  };
  return (
    <Show when={showGroup() || !!cliChange()}>
      <div class="accounts-agent" data-agent={props.agent}>
        <div class="accounts-head">
          <KindGlyph kind={props.agent} size={16} />
          <span>{kindInfo(props.agent).label}</span>
          <span class={`accounts-kind-pill${swap() ? " swap" : ""}`}>
            {swap() ? t("One sign-in per computer") : t("Runs side by side")}
          </span>
          <span style={{ flex: 1 }} />
          <Show when={isQuotaAccountAgent(props.agent) && accountsOf(props.agent).length > 0}>
            <label class="accounts-autopick" title={t("Automatically pick the account with the highest remaining quota for new sessions")}>
              <span>{t("Auto-pick best")}</span>
              <Toggle
                on={autoPickEnabled(props.agent as QuotaAccountAgent)}
                label={t("Auto-pick highest quota account for {agent}", { agent: kindInfo(props.agent).label })}
                onChange={(v) => setAutoPickAccount(props.agent as QuotaAccountAgent, v)}
              />
            </label>
            <button
              class="btn mini"
              title={t("Switch to the account with the highest remaining quota")}
              onClick={() => void pickBestAccount(props.agent as QuotaAccountAgent)}
            >
              {t("Pick best")}
            </button>
          </Show>
          <Show when={isQuotaAccountAgent(props.agent)}>
            <button
              class="icon-btn mini"
              disabled={!!quotaRefreshing()[props.agent as QuotaAccountAgent]}
              title={t("Refresh quotas for all {agent} accounts", { agent: kindInfo(props.agent).label })}
              onClick={() => void refreshAccountQuotas(props.agent as QuotaAccountAgent, true)}
            >
              <Icon name="refresh" size={12} />
            </button>
          </Show>
        </div>
        <Show when={swap()}>
          <p class="dim">
            {props.agent === "devin"
              ? t("Devin keeps one sign-in for the whole computer: Kelpie snapshots every account into secure slots so you can switch or add accounts without logging out, and loads each account's quota independently.")
              : t("{agent} keeps one sign-in for the whole computer: Kelpie snapshots every account into secure slots so you can add accounts without logging out, switch without closing running CLIs, and load quota for every account.", { agent: kindInfo(props.agent).label })}
          </p>
        </Show>
        <Show when={cliChange()}>
          {(rep) => (
            <div class="accounts-cli-banner" role="status">
              <Icon name="alert" size={14} />
              <div class="accounts-cli-text">
                {t("New {agent} account detected ({email}). Save to Accounts?", {
                  agent: kindInfo(props.agent).label,
                  email: shownEmail(rep().live_email ?? ""),
                })}
              </div>
              <div class="accounts-cli-actions">
                <button class="btn mini primary" onClick={() => void adoptCliChange(props.agent, "new")}>{t("Save as new account")}</button>
                <button class="btn mini" onClick={() => void adoptCliChange(props.agent, "update")}>{t("Update current slot")}</button>
                <button class="icon-btn mini" title={t("Dismiss")} onClick={() => dismissCliChange(props.agent)}><Icon name="close" size={12} /></button>
              </div>
            </div>
          )}
        </Show>
        <AccountRow agent={props.agent} account={null} filter={props.filter} />
        <For each={accountsOf(props.agent)}>{(a) => <AccountRow agent={props.agent} account={a} filter={props.filter} />}</For>
        <Show when={props.agent === "omp" && props.ompFound.length > 0}>
          <div class="accounts-omp-discover">
            <span class="dim">{t("Found in ~/.omp/profiles:")}</span>
            <For each={props.ompFound}>
              {(name) => (
                <button class="btn mini" onClick={() => void attachProfile(name)}>
                  <Icon name="plus" size={11} /> {t("Attach “{name}”", { name: shownName(name) })}
                </button>
              )}
            </For>
          </div>
        </Show>
        <div class="accounts-add-row">
          <button class="btn accounts-add" onClick={() => void quickAddAccount(props.agent)}>
            <Icon name="plus" size={13} /> {t("Add {agent} account", { agent: kindInfo(props.agent).label })}
          </button>
          <Show when={props.agent === "claude" || props.agent === "codex"}>
            <button class="btn accounts-add" onClick={() => void attachFolder()}>{t("Use an existing folder…")}</button>
          </Show>
          <Show when={props.agent === "omp" && attach() === null}>
            <button class="btn accounts-add" onClick={() => setAttach("")}>{t("Use an existing profile…")}</button>
          </Show>
        </div>
        <Show when={attach() !== null}>
          <div class="layout-custom">
            <input
              class="text-input"
              placeholder={t("Profile name, e.g. work")}
              value={attach()!}
              ref={(el) => queueMicrotask(() => el.focus())}
              onInput={(e) => setAttach(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void attachProfile();
                if (e.key === "Escape") setAttach(null);
              }}
            />
            <button class="btn primary" disabled={!attach()!.trim()} onClick={() => void attachProfile()}>{t("Attach")}</button>
          </div>
        </Show>
      </div>
    </Show>
  );
}

async function setAutoSwitch(on: boolean) {
  const sure =
    !on ||
    (await confirmDialog(
      t("Switch accounts automatically at the usage limit? Use it only with your own accounts. The providers' terms do not clearly allow rotating several subscriptions, and they may restrict an account."),
    ));
  // Set either way: a refused question puts the toggle back.
  store.setSettings({ autoSwitchOnLimit: on && sure });
}

export function AccountsManager(props: { showFilter?: boolean }) {
  const [filter, setFilter] = createSignal("");
  const [ompFound, setOmpFound] = createSignal<string[]>([]);
  const loadOmp = () => void discoverOmpProfiles().then(setOmpFound);
  const totalAccounts = createMemo(() => (store.state.settings.accounts ?? []).length);
  onMount(() => {
    const timer = setInterval(() => setTick((n) => n + 1), 3000);
    onCleanup(() => clearInterval(timer));
    void checkOutOfBandSignIns(true);
    loadOmp();
    void refreshAllAccountQuotas();
  });
  return (
    <div class="accounts">
      <div class="accounts-global-toggles">
        <label class="accounts-autopick" title={t("Export active Claude Code, Codex and OMP accounts to local shell panes and floating terminals")}>
          <span>{t("Use active accounts in shell terminals")}</span>
          <Toggle
            on={store.state.settings.shellSyncAccounts !== false}
            label={t("Use active accounts in shell terminals")}
            onChange={(v) => store.setSettings({ shellSyncAccounts: v })}
          />
        </label>
        <label class="accounts-autopick" title={t("When a session hits its usage limit, move it to another account and continue the same conversation there")}>
          <span>{t("Auto-switch on usage limit")}</span>
          <Toggle
            on={!!store.state.settings.autoSwitchOnLimit}
            label={t("Auto-switch on usage limit")}
            onChange={(v) => void setAutoSwitch(v)}
          />
        </label>
        <Show when={store.state.settings.autoSwitchOnLimit}>
          <label class="accounts-autopick">
            <span>{t("Switch to")}</span>
            <select
              class="select mini"
              value={store.state.settings.autoSwitchOrder ?? "most"}
              onChange={(e) => store.setSettings({ autoSwitchOrder: e.currentTarget.value as "most" | "list" })}
            >
              <option value="most">{t("The account with the most left")}</option>
              <option value="list">{t("The next account in the list")}</option>
            </select>
          </label>
        </Show>
      </div>
      <Show when={props.showFilter || totalAccounts() >= 3}>
        <div class="accounts-filter">
          <Icon name="search" size={14} />
          <input
            class="text-input"
            placeholder={t("Filter accounts by agent or name…")}
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
          />
          <Show when={filter()}>
            <button class="icon-btn mini" title={t("Clear")} onClick={() => setFilter("")}><Icon name="close" size={12} /></button>
          </Show>
        </div>
      </Show>
      <For each={ACCOUNT_AGENTS}>
        {(agent) => <AgentAccounts agent={agent} filter={filter()} ompFound={agent === "omp" ? ompFound() : []} onOmpChanged={loadOmp} />}
      </For>
    </div>
  );
}

export function AccountSettings() {
  return (
    <SettingRow id="accounts" wide>
      <AccountsManager />
    </SettingRow>
  );
}
