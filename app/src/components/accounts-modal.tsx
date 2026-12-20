// Dedicated Accounts overlay modal (opened from the Column 1 footer button, status-bar popover,
// or Command Palette) and the fast keyboard-first Account Switcher palette.
import { For, Show, createEffect, createMemo, createSignal, onMount } from "solid-js";
import { store } from "../lib/store";
import {
  ACCOUNT_AGENTS,
  accountStatus,
  accountsOf,
  activeAccount,
  isSwapAgent,
  quickAddAccount,
  quotaRefreshing,
  refreshAllAccountQuotas,
  setActiveAccount,
  type AccountAgent,
  type AccountStatus,
} from "../lib/accounts";
import { cachedRemaining, getCachedQuota } from "../lib/quota-cache";
import { kindInfo } from "../lib/agents";
import { canReloadAgent, reloadAgentSession } from "../lib/agent-actions";
import { confirmDialog } from "../lib/confirm-dialog";
import { shownEmail, shownName } from "../lib/identity-mask";
import { t } from "../lib/i18n";
import { Icon, KindGlyph } from "./icons";
import { KeyHints } from "./key-hints";
import { Modal } from "./modal";
import { AccountsManager } from "./settings/account-settings";

export function AccountsModal() {
  const refreshingAny = () => Object.values(quotaRefreshing()).some(Boolean);
  const runningAgents = createMemo(() => Object.values(store.sessions).filter((s) => s.alive && canReloadAgent(s)));
  const reloadAllRunning = async () => {
    const list = runningAgents();
    if (!list.length) return;
    if (!(await confirmDialog(t("Reload {n} running coding CLI session(s) so they pick up updated logins?", { n: list.length })))) return;
    store.setOverlay(null);
    let ok = 0;
    for (const s of list) {
      if (await reloadAgentSession(s, { confirm: false, silent: true })) ok++;
    }
    if (ok > 0) {
      store.notify(ok === 1 ? t("Reloaded 1 coding CLI session with fresh auth.") : t("Reloaded {n} coding CLI sessions with fresh auth.", { n: ok }));
    }
  };
  return (
    <Modal onClose={() => store.setOverlay(null)} boxClass="accounts-modal">
      <div class="accounts-modal-head">
        <div class="accounts-modal-title">
          <Icon name="users" size={17} />
          <div>
            <h2>{t("Accounts")}</h2>
            <div class="dim">{t("Add, inspect, and switch agent accounts")}</div>
          </div>
        </div>
        <div class="accounts-modal-actions">
          <Show when={runningAgents().length > 0}>
            <button
              class="btn mini"
              title={t("Restart running coding CLIs in place to pick up fresh logins while keeping conversations")}
              onClick={() => void reloadAllRunning()}
            >
              <Icon name="restart" size={12} /> {t("Reload CLIs ({n})", { n: runningAgents().length })}
            </button>
          </Show>
          <button
            class="btn mini"
            disabled={refreshingAny()}
            title={t("Refresh live quota for all accounts")}
            onClick={() => void refreshAllAccountQuotas(true)}
          >
            <Icon name="refresh" size={12} /> {refreshingAny() ? t("Refreshing…") : t("Refresh quotas")}
          </button>
          <button class="icon-btn" title={t("Close")} onClick={() => store.setOverlay(null)}>
            <Icon name="close" size={15} />
          </button>
        </div>
      </div>
      <div class="accounts-modal-body">
        <AccountsManager showFilter />
      </div>
      <div class="footer">
        <KeyHints items={[["Esc", t("Close")]]} />
      </div>
    </Modal>
  );
}

interface SwitchItem {
  key: string;
  agent: AccountAgent;
  accountId: string | null;
  label: string;
  searchText: string;
  active: boolean;
  addNew?: boolean;
  hint?: string;
  quota?: number | null;
}

export function AccountSwitchModal() {
  let input!: HTMLInputElement;
  let list!: HTMLDivElement;
  const [query, setQuery] = createSignal("");
  const [sel, setSel] = createSignal(0);
  const [statuses, setStatuses] = createSignal<Record<string, AccountStatus>>({});

  onMount(() => {
    input.focus();
    void refreshAllAccountQuotas();
    for (const agent of ACCOUNT_AGENTS) {
      void accountStatus(agent, null)
        .then((st) => setStatuses((prev) => ({ ...prev, [`${agent}:default`]: st })))
        .catch(() => {});
      for (const a of accountsOf(agent)) {
        void accountStatus(agent, a.dir)
          .then((st) => setStatuses((prev) => ({ ...prev, [`${agent}:${a.id}`]: st })))
          .catch(() => {});
      }
    }
  });

  const items = createMemo<SwitchItem[]>(() => {
    const q = query().trim().toLowerCase();
    const stMap = statuses();
    const rows: SwitchItem[] = [];
    for (const agent of ACCOUNT_AGENTS) {
      const agentName = kindInfo(agent).label;
      const curId = activeAccount(agent)?.id ?? null;
      const all: { id: string | null; label: string }[] = [
        { id: null, label: t("Default") },
        ...accountsOf(agent).map((a) => ({ id: a.id, label: shownName(a.label) })),
      ];
      for (const entry of all) {
        const st = stMap[`${agent}:${entry.id ?? "default"}`];
        const email = st?.email ? shownEmail(st.email) : "";
        const qInfo = cachedRemaining(getCachedQuota(agent, entry.id));
        const parts = [agentName];
        if (email) parts.push(email);
        if (st?.plan) parts.push(st.plan);
        if (qInfo) parts.push(t("{pct}% left", { pct: qInfo.remaining }));
        if (isSwapAgent(agent) && st?.live) parts.push(t("Signed in now"));
        rows.push({
          key: `${agent}:${entry.id ?? "default"}`,
          agent,
          accountId: entry.id,
          label: `${agentName} · ${entry.label}`,
          searchText: `${agentName} ${agent} ${entry.label} ${email} ${st?.plan ?? ""}`.toLowerCase(),
          active: curId === entry.id,
          hint: parts.slice(1).join(" · "),
          quota: qInfo?.remaining ?? null,
        });
      }
    }
    for (const agent of ACCOUNT_AGENTS) {
      const agentName = kindInfo(agent).label;
      rows.push({
        key: `add:${agent}`,
        agent,
        accountId: null,
        label: t("Add {agent} account…", { agent: agentName }),
        searchText: `add new ${agentName} ${agent}`.toLowerCase(),
        active: false,
        addNew: true,
        hint: t("Sign in and add automatically"),
      });
    }
    return q ? rows.filter((r) => r.searchText.includes(q)) : rows;
  });

  createEffect(() => {
    const n = items().length;
    if (sel() >= n) setSel(Math.max(0, n - 1));
  });
  createEffect(() => list?.querySelector(`[data-index="${sel()}"]`)?.scrollIntoView({ block: "nearest" }));

  const choose = (item?: SwitchItem) => {
    if (!item) return;
    store.setOverlay(null);
    if (item.addNew) {
      void quickAddAccount(item.agent, { activate: true });
      return;
    }
    void setActiveAccount(item.agent, item.accountId);
  };

  return (
    <Modal onClose={() => store.setOverlay(null)} escapeCloses={false} boxClass="palette account-switch-modal">
      <div class="palette-input">
        <Icon name="users" size={15} />
        <input
          ref={input}
          placeholder={t("Switch account by agent, name or email…")}
          value={query()}
          onInput={(e) => {
            setQuery(e.currentTarget.value);
            setSel(0);
          }}
          onKeyDown={(e) => {
            const n = items().length;
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setSel((s) => (s + 1) % Math.max(1, n));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setSel((s) => (s - 1 + Math.max(1, n)) % Math.max(1, n));
            } else if (e.key === "Enter") {
              e.preventDefault();
              choose(items()[sel()]);
            } else if (e.key === "Escape") {
              e.preventDefault();
              store.setOverlay(null);
            }
          }}
        />
      </div>
      <div class="items" ref={list}>
        <For each={items()}>
          {(item, i) => (
            <div
              class={`item${i() === sel() ? " sel" : ""}`}
              data-index={i()}
              onPointerMove={() => setSel(i())}
              onClick={() => choose(item)}
            >
              <Show when={!item.addNew} fallback={<Icon name="plus" size={14} />}>
                <KindGlyph kind={item.agent} size={15} />
              </Show>
              <span class="label">
                {item.label}
                <Show when={item.active}>
                  {" "}
                  <span class="badge account-active">{t("Active")}</span>
                </Show>
              </span>
              <Show when={item.hint}>
                <span class="hint">{item.hint}</span>
              </Show>
            </div>
          )}
        </For>
        <Show when={items().length === 0}>
          <div class="muted">{t("No matching accounts")}</div>
        </Show>
      </div>
      <KeyHints items={[["Enter", t("Switch")], ["Esc", t("Close")], ["↑↓", t("Move")]]} />
    </Modal>
  );
}
