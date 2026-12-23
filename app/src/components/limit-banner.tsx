// The strip above a pane whose agent the subscription's usage limit stopped: continue by itself
// when the limit lifts, move to another account, or hand the work to another agent. Shown only
// then (the daemon sets `limited`, for terminals and chats), and loaded on first use.
//
// With "Continue after a usage limit" on, the daemon sets the timer itself from the time the limit
// message names; when it names none, the usage meter's time is used, once. Cancel stops it, and
// nothing sets it again for this stop.
import { Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { accountsOf, autoSwitchLimitedSession, isAccountAgent, isQuotaAccountAgent, refreshAccountQuotas, switchSessionAccount, sessionAccount } from "../lib/accounts";
import { getCachedQuota, rankAccountsByQuota } from "../lib/quota-cache";
import { cancelContinue, continueTime, scheduleContinue, scheduled, usageFor } from "../lib/limits";
import { nextClockTime, resetTime } from "../lib/limit-time";
import { canReloadAgent, handOffSession, isReloadingSession, reloadAgentSession } from "../lib/agent-actions";
import { isAgentKind, kindInfo, launchableAgents } from "../lib/agents";
import { openContextMenu, type MenuItem } from "./context-menu";
import { Icon } from "./icons";
import { t } from "../lib/i18n";
import type { SessionInfo } from "../lib/types";
import { shownName } from "../lib/identity-mask";
import "./limit-banner.css";

export default function LimitBanner(props: { s: SessionInfo }) {
  /** undefined: still asking; null: the meter does not say when the limit lifts. */
  const [reset, setReset] = createSignal<number | null | undefined>(undefined);
  const [clock, setClock] = createSignal("");
  const timer = () => scheduled[props.s.id];
  // The limit message named no time: the meter's fills it in, once. The daemon refuses it when the person cancelled a timer
  // for this stop, when this stop already has one, or when the setting is off, so a reopened window cannot undo a Cancel.
  let tried = false;
  createEffect(() => {
    const at = reset();
    if (!at || tried || timer() || !(store.state.settings.autoContinue ?? true)) return;
    tried = true;
    void scheduleContinue(props.s, at, "meter-auto");
  });

  const check = async (manual = false) => {
    setReset(undefined);
    setReset(await usageFor(props.s, manual).then((u) => resetTime(u, Date.now(), props.s.model), () => null));
  };
  onMount(() => {
    void check(true);
    if (isQuotaAccountAgent(props.s.kind)) {
      void refreshAccountQuotas(props.s.kind).then(() => {
        void autoSwitchLimitedSession(props.s);
      });
    }
    // The meter moves on: a limit reached later in the day gets its time when it is next asked.
    const every = window.setInterval(() => reset() == null && void check(true), 60_000);
    onCleanup(() => clearInterval(every));
  });

  const rankedAlternatives = createMemo(() => {
    const s = props.s;
    if (!isAccountAgent(s.kind)) return [];
    const current = sessionAccount(s)?.id ?? null;
    const candidates: { item: import("../lib/types").AgentAccount | null; cached: ReturnType<typeof getCachedQuota> }[] = [];
    if (current !== null) candidates.push({ item: null, cached: getCachedQuota(s.kind, null) });
    for (const a of accountsOf(s.kind)) {
      if (a.id !== current) candidates.push({ item: a, cached: getCachedQuota(s.kind, a.id) });
    }
    return rankAccountsByQuota(candidates);
  });

  const bestAlternative = () => rankedAlternatives().find((r) => !r.expired) ?? null;

  const switchMenu = (e: MouseEvent) => {
    const s = props.s;
    const items: MenuItem[] = rankedAlternatives().map((r) => {
      const label = r.item ? shownName(r.item.label) : t("Default");
      const suffix = r.expired
        ? ` · ${t("Sign-in expired")}`
        : r.remaining != null
          ? ` · ${t("{pct}% left", { pct: r.remaining })}`
          : "";
      return { label: label + suffix, disabled: !!r.expired, run: () => void switchSessionAccount(s, r.item, { continueAfter: true }) };
    });
    if (!items.length) items.push({ label: t("No other account: add one in Accounts"), run: () => store.setOverlay("accounts") });
    openContextMenu(e, items);
  };

  const handOffMenu = (e: MouseEvent) => {
    const s = props.s;
    const items: MenuItem[] = launchableAgents(store.state.settings.hiddenAgents)
      .filter((k) => k !== s.kind)
      .map((k) => ({ label: kindInfo(k).label, run: () => void handOffSession(s, k) }));
    openContextMenu(e, items);
  };

  const confirmed = () => {
    const [hh, mm] = clock().split(":").map(Number);
    if (!Number.isInteger(hh) || !Number.isInteger(mm)) return;
    void scheduleContinue(props.s, nextClockTime(hh, mm), "confirmed");
  };

  return (
    <div class="limit-banner" role="status" data-limit-banner={props.s.id}>
      <Icon name="alert" size={13} />
      <span class="limit-text">
        <Show when={timer()} fallback={t("{name} hit a usage or rate limit.", { name: sessionLabel(props.s) })}>
          {props.s.chat ? t("Will send “continue” at {time}.", { time: continueTime(timer()!) }) : t("Will type “continue” at {time}.", { time: continueTime(timer()!) })}
        </Show>
      </span>
      <span class="limit-actions">
        <Show
          when={timer()}
          fallback={
            <Show
              when={reset()}
              fallback={
                <Show when={reset() === null}>
                  <input class="text-input limit-time" type="time" value={clock()} title={t("The time the limit lifts (your local time)")} onInput={(e) => setClock(e.currentTarget.value)} />
                  <button class="btn mini" disabled={!clock()} onClick={confirmed}>{t("Continue at this time")}</button>
                </Show>
              }
            >
              {(at) => <button class="btn mini primary" data-continue-at-reset onClick={() => void scheduleContinue(props.s, at(), "meter")}>{t("Continue at reset ({time})", { time: continueTime(at()) })}</button>}
            </Show>
          }
        >
          <button class="btn mini" data-cancel-continue onClick={() => void cancelContinue(props.s)}>{t("Cancel")}</button>
        </Show>
        <Show when={isAccountAgent(props.s.kind) && !props.s.remote}>
          <Show when={bestAlternative()}>
            {(best) => {
              const name = () => (best().item ? shownName(best().item!.label) : t("Default"));
              const label = () =>
                best().remaining != null
                  ? t("Switch to {account} ({pct}% left)", { account: name(), pct: best().remaining! })
                  : t("Switch to {account}", { account: name() });
              return (
                <button class="btn mini primary" onClick={() => void switchSessionAccount(props.s, best().item, { continueAfter: true })}>
                  {label()}
                </button>
              );
            }}
          </Show>
          <Show when={rankedAlternatives().length !== 1}>
            <button class="btn mini" onClick={switchMenu}>{t("Switch account…")}</button>
          </Show>
        </Show>
        <Show when={canReloadAgent(props.s)}>
          <button
            class="btn mini"
            data-reload-cli
            disabled={isReloadingSession(props.s.id)}
            title={t("Restart the CLI process to pick up a fresh login while keeping this conversation")}
            onClick={() => void reloadAgentSession(props.s)}
          >
            <Icon name="restart" size={11} /> {t("Reload CLI")}
          </button>
        </Show>
        <Show when={props.s.project_id && isAgentKind(props.s.kind)}>
          <button class="btn mini" onClick={handOffMenu}>{t("Hand off to…")}</button>
        </Show>
      </span>
    </div>
  );
}
