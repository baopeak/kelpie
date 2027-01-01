// Status-bar meters: one quota chip per agent (its short and weekly windows with their even pace, or what Kelpie
// measured), a card with every window, the account and the data's source on hover or click, and Kelpie's memory use.
// The rules are in lib/quota.ts.
import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js";
import { store } from "../lib/store";
import { daemon, memoryStats, onEvent, usageFetch } from "../lib/ipc";
import { Icon, KindGlyph } from "./icons";
import { Toggle } from "./settings/setting-row";
import { openContextMenu, type MenuItem } from "./context-menu";
import {
  accountStatus,
  accountsOf,
  activeAccount,
  attachAccount,
  discoverOmpProfiles,
  isAccountAgent,
  isQuotaAccountAgent,
  isSwapAgent,
  pickBestAccount,
  quickAddAccount,
  quotaRefreshing,
  refreshAccountQuotas,
  refreshAllAccountQuotas,
  setActiveAccount,
  syncAccountToSystemDefault,
  type AccountAgent,
  type AccountStatus,
  type QuotaAccountAgent,
} from "../lib/accounts";
import { cachedRemaining, getCachedQuota, markQuotaExpired, QUOTA_CACHE_MAX_AGE, setCachedQuota, type CachedQuota } from "../lib/quota-cache";
import { agentPresets, kindInfo } from "../lib/agents";
import { setCovering } from "../lib/overlays";
import { USAGE_API, refreshUsage, usage, type AgentSpend } from "../lib/usage-ledger";
import { formatCost, formatTokens } from "../lib/usage-format";
import { aheadOfPace, chipRoom, chipRows, chipWindow, countdown, evenPace, fitChips, quotaLevel, runsOutEarly, shownAgents, worstLevel, type QuotaLevel } from "../lib/quota";
import type { MemoryStats, ProviderUsage, UsageReport, UsageWindow } from "../lib/types";
import { t, msg, formatDateTime, formatTimeLeft, formatRelative, formatTime } from "../lib/i18n";
import { shownEmail, shownName } from "../lib/identity-mask";

const USAGE_EVERY = 5 * 60_000;
/** Clicks refresh at most this often: the usage endpoints are strictly rate limited. */
const USAGE_MIN_GAP = 30_000;
const MEMORY_EVERY = 5_000;

/** Runs `fn` now and every `ms` while the window is visible. */
function poll(fn: () => void, ms: number) {
  let timer = 0;
  const tick = () => {
    if (!document.hidden) fn();
    timer = window.setTimeout(tick, ms);
  };
  onMount(tick);
  onCleanup(() => clearTimeout(timer));
}

/** Ticks once a minute so the countdowns stay current between usage refreshes. */
const [now, setNow] = createSignal(Date.now());

function resetText(at: number | null): string {
  if (!at) return "";
  return t("resets in {rel} ({when})", { rel: formatTimeLeft(at - now()), when: formatDateTime(at, { weekday: "short", hour: "2-digit", minute: "2-digit" }) });
}

/** Compact time left until a window resets, for a chip row: "45m", "2h10", "4d21h". */
const remainText = (at: number | null) => countdown(at, now(), { dh: t("{d}d{h}h"), hm: t("{h}h{m}"), m: t("{m}m") });

/** One toast per window and reset period when a limit is reached. */
const warned = new Set<string>();

/** Agents whose provider says their plan limits, and where Kelpie reads them (the card's source line). */
const PROVIDERS: Record<string, string> = {
  claude: msg("Claude Code's status line and OAuth usage endpoint, per account"),
  codex: msg("ChatGPT usage endpoint, with Codex's own sign-in"),
  gemini: msg("Google Code Assist quota, with Gemini CLI's own sign-in"),
  agy: msg("Antigravity Code Assist quota API and CLI, per account"),
  devin: msg("Devin's quota page, with the Devin CLI's own sign-in"),
  copilot: msg("GitHub Copilot quota, with the Copilot CLI's own sign-in"),
  cursor: msg("Cursor usage page, with the Cursor CLI's own sign-in"),
  kimi: msg("Kimi Code usage endpoint, with the Kimi CLI's own sign-in"),
};
const PROVIDER_KINDS = Object.keys(PROVIDERS);
/** Offered in the agent list even before they have data: the ones #176 always offered. The others are offered once
 *  installed or once they have limits. */
const ALWAYS_OFFERED = ["claude", "codex", "gemini"];
/** Numbers a source reported this long ago (Claude Code's status line) are shown dimmed: no session has run since. */
const REPORTED_OLD = 3600_000;

/** What a chip shows: the latest windows, or the last good ones when a refresh failed. */
type Shown = ProviderUsage & { stale?: string; at?: number };

/** Last successful windows per provider and account, kept across launches via `lib/quota-cache.ts`. */
const accountKey = (p: string) => (isAccountAgent(p) ? activeAccount(p)?.id ?? "default" : "default");

const notSignedIn = (e: string | null | undefined) => !!e && e.startsWith("not signed in");
/** Errors that mean "nothing to read here", not "reading failed": no chip, no "!". */
const quiet = (e: string | null | undefined) => notSignedIn(e) || (!!e && e.startsWith("no "));

function shown(fresh: ProviderUsage | null, cached: CachedQuota | null): Shown | null {
  // A reported source says when its numbers were current.
  // The account rows are read on their own: whichever reading is newer is the one both show.
  if (fresh?.windows.length && fresh.updated_at && cached?.windows.length && !cached.expired && cached.subscription === (fresh.subscription ?? undefined) && cached.at > fresh.updated_at) {
    return { ...fresh, windows: cached.windows, updated_at: cached.at, at: cached.at };
  }
  if (fresh?.windows.length) return fresh.updated_at ? { ...fresh, at: fresh.updated_at } : fresh;
  const usable = cached && Date.now() - cached.at < QUOTA_CACHE_MAX_AGE;
  if (usable && (!fresh || (fresh.error && !quiet(fresh.error)))) {
    return { windows: cached.windows, error: null, plan: cached.plan, stale: fresh?.error ?? "not refreshed yet", at: cached.at };
  }
  return fresh;
}

/** Right-click: which account new sessions of this agent use. */
function accountMenu(e: MouseEvent, agent: AccountAgent) {
  e.preventDefault();
  const current = activeAccount(agent)?.id ?? null;
  const items: MenuItem[] = [
    { label: `${current === null ? "● " : ""}${t("Default")}`, run: () => setActiveAccount(agent, null) },
    ...accountsOf(agent).map((a): MenuItem => ({ label: `${current === a.id ? "● " : ""}${shownName(a.label)}`, run: () => setActiveAccount(agent, a.id) })),
    null,
    { label: t("Add {agent} account", { agent: kindInfo(agent).label }), run: () => void quickAddAccount(agent, { activate: true }) },
    { label: t("Usage & cost…"), run: () => store.setOverlay("cost") },
    { label: t("Manage accounts…"), run: () => store.setOverlay("accounts") },
  ];
  openContextMenu(e, items);
}

/** "5h" / "week" / "2w" as the usage endpoints name their windows, in the interface language, short (the chip). */
function windowLabel(label: string) {
  if (label === "week") return t("week");
  if (label === "month") return t("month");
  const m = /^(\d+)([hdw])$/.exec(label);
  return m ? t(m[2] === "h" ? "{n}h" : m[2] === "d" ? "{n}d" : "{n}w", { n: m[1] }) : label;
}

/** A chip row's label: "5h", "W" for the week, "D" for a day, "M" for a month. */
function rowLabel(label: string) {
  if (label === "week") return t("W");
  if (label === "month") return t("M");
  if (label === "1d") return t("D");
  const m = /^(\d+)([dw])$/.exec(label);
  return m ? `${m[1]}${t(m[2] === "d" ? "D" : "W")}` : label;
}

/** The card's name for a window: "5-hour window", "Weekly", "Weekly · Opus". */
function windowName(w: UsageWindow) {
  const m = /^(\d+)([hdw])$/.exec(w.label);
  const base =
    w.label === "week" ? t("Weekly")
    : w.label === "month" ? t("Monthly")
    : w.label === "1d" ? t("Daily")
    : m ? t(m[2] === "h" ? "{n}-hour window" : m[2] === "d" ? "{n}-day window" : "{n}-week window", { n: m[1] })
    : w.label;
  return w.model ? `${base} · ${w.model}` : base;
}

/** What is left of a window now, as the account menus say it; all of it once the window has started again. */
const leftPercent = (w: UsageWindow) => (w.resets_at != null && w.resets_at <= now() ? 100 : Math.max(0, 100 - Math.round(w.used_percent)));

/** Everything the bar knows about one agent. */
interface Entry {
  kind: string;
  /** Provider windows (latest or cached); null when its provider says no limits or Kelpie cannot read them. */
  usage: Shown | null;
  measured: { today: AgentSpend; week: AgentSpend } | null;
  /** Limits were read for it on this computer before (the cache has them, however old). */
  hadWindows: boolean;
}

const hasWindows = (e: Entry) => !!e.usage?.windows.length;
const hasMeasured = (e: Entry) => !!e.measured && (e.measured.week.tokens > 0 || e.measured.today.tokens > 0);
/** An entry worth a chip without the person asking: limits, spending, or a failed refresh of an agent that had limits
 *  before (a Gemini sign-in that merely expired does not bring a "!" chip of its own). */
const hasData = (e: Entry) => hasWindows(e) || hasMeasured(e) || (!!e.usage?.error && !quiet(e.usage.error) && e.hadWindows);
/** Claude Code's reported numbers from long ago (no session since): the chip is dimmed and the card says when. */
const reportedOld = (e: Entry) => e.kind === "claude" && !!e.usage?.updated_at && !!e.usage.windows.length && Date.now() - e.usage.updated_at > REPORTED_OLD;
const levelOf = (e: Entry): QuotaLevel => {
  const w = chipWindow(e.usage?.windows ?? []);
  return w ? quotaLevel(w.used_percent) : "ok";
};
const spendText = (s: AgentSpend) => (s.usd > 0 ? formatCost(s.usd, false) : t("{n} tokens", { n: formatTokens(s.tokens) }));

/** A bar of what is left, as the number beside it says, with a mark where even spending would stand now; the mark turns
 *  amber when the window is spent faster than that. */
function PaceBar(props: { window: UsageWindow; class: string }) {
  const pace = () => evenPace(props.window, now());
  return (
    <span class={`${props.class}${aheadOfPace(props.window, now()) ? " ahead" : ""}`}>
      <span class="fill" style={{ width: `${leftPercent(props.window)}%` }} />
      <Show when={pace() != null}><span class="pace" style={{ left: `${100 - pace()!}%` }} /></Show>
    </span>
  );
}

/** "Faster than even pace: …" for a window spent faster than even, when it would run out before its reset. */
function aheadText(w: UsageWindow): string {
  if (!aheadOfPace(w, now())) return "";
  const early = runsOutEarly(w, now());
  return early ? t("Faster than even pace: at this rate it runs out about {time} before the reset.", { time: formatTimeLeft(early) }) : t("Faster than even pace.");
}

/** Warning: a triangle with "!"; critical: a filled octagon with "!". Shapes, so the level does not rest on colour alone. */
function LevelMark(props: { level: QuotaLevel }) {
  return (
    <Show when={props.level !== "ok"}>
      <svg class="quota-mark" width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
        <Show when={props.level === "critical"} fallback={<><path d="M5 1L9.3 8.6H.7z" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" /><path d="M5 4v2.1M5 7.4v.1" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" /></>}>
          <path d="M3.3.8h3.4l2.5 2.5v3.4L6.7 9.2H3.3L.8 6.7V3.3z" fill="currentColor" />
          <path d="M5 2.8v2.6M5 7v.1" stroke="var(--bg-elev)" stroke-width="1.3" stroke-linecap="round" />
        </Show>
      </svg>
    </Show>
  );
}

const LEVEL_WORD: Record<QuotaLevel, string> = { ok: "", warn: msg("nearly used up"), critical: msg("used up or almost") };

/** One row of a chip, for a screen reader: "5-hour window: 66% left, resets in 2 h 10 min". */
function rowSpoken(w: UsageWindow): string {
  const percent = `${leftPercent(w)}%`;
  const base = w.resets_at && w.resets_at > now()
    ? t("{window}: {percent} left, resets in {time}", { window: windowName(w), percent, time: formatTimeLeft(w.resets_at - now()) })
    : t("{window}: {percent} left", { window: windowName(w), percent });
  return aheadOfPace(w, now()) ? `${base} (${t("faster than even pace")})` : base;
}

/** One agent's chip: icon, then a row per window (the short one on top, the weekly one below), each with its bar, even
 *  pace mark, percent and time to reset. Kelpie's own measure (no limit) shows what was spent today instead. */
function Chip(props: { entry: Entry; onOpen: (kind: string, pin: boolean) => void; onLeave: () => void }) {
  const e = () => props.entry;
  const rows = () => chipRows(e().usage?.windows ?? [], e().kind);
  const level = () => levelOf(e());
  const label = () => {
    const name = kindInfo(e().kind).label;
    if (rows().length) return `${name}: ${rows().map(rowSpoken).join("; ")}${level() === "ok" ? "" : ` (${t(LEVEL_WORD[level()])})`}`;
    if (e().usage?.error) return t("{name}: usage not available", { name });
    return t("{name}: measured by Kelpie", { name });
  };
  let timer = 0;
  onCleanup(() => clearTimeout(timer));
  return (
    <button
      type="button"
      class={`quota-chip ${level()}${e().usage?.stale || reportedOld(e()) ? " stale" : ""}`}
      data-provider={e().kind}
      aria-label={label()}
      onMouseEnter={() => (timer = window.setTimeout(() => props.onOpen(e().kind, false), 350))}
      onMouseLeave={() => { clearTimeout(timer); props.onLeave(); }}
      onClick={(ev) => { ev.stopPropagation(); clearTimeout(timer); props.onOpen(e().kind, true); }}
      onContextMenu={(ev) => isAccountAgent(e().kind) && accountMenu(ev, e().kind as AccountAgent)}
    >
      <KindGlyph kind={e().kind} size={22} chip />
      <Show when={isAccountAgent(e().kind) && accountsOf(e().kind as AccountAgent).length > 0}>
        <span class="quota-pool-badge" title={t("{n} extra account(s) configured", { n: accountsOf(e().kind as AccountAgent).length })}>
          +{accountsOf(e().kind as AccountAgent).length}
        </span>
      </Show>
      <Show
        when={rows().length}
        fallback={
          <Show when={!e().usage?.error && hasMeasured(e())} fallback={<span class="quota-err">{e().usage?.error ? "!" : "–"}</span>}>
            <span class="quota-measured">{spendText(e().measured!.today)} <span class="quota-reset">{t("today")}</span></span>
          </Show>
        }
      >
        <span class="quota-rows">
          <For each={rows()}>
            {(w) => (
              <span class={`quota-line ${quotaLevel(w.used_percent)}`}>
                <span class="quota-line-label">{rowLabel(w.label)}</span>
                <PaceBar window={w} class="quota-mini" />
                <span class="quota-pct">{leftPercent(w)}%</span>
                <span class="quota-reset">{remainText(w.resets_at)}</span>
              </span>
            )}
          </For>
        </span>
        <LevelMark level={level()} />
      </Show>
    </button>
  );
}

/** The card of one agent: every window, the account, what Kelpie measured, where the numbers come from and how fresh. */
function AgentCard(props: { entry: Entry; fetchedAt: number | null; onClose: () => void }) {
  const e = () => props.entry;
  const kind = () => e().kind;
  const source = () => PROVIDERS[kind()];
  const freshAt = () => e().usage?.at ?? (e().usage?.windows.length || e().usage?.error ? props.fetchedAt : null);
  return (
    <section class="quota-card" data-quota-card={kind()}>
      <header class="quota-card-head">
        <KindGlyph kind={kind()} size={16} />
        <span class="quota-card-name">{kindInfo(kind()).label}</span>
        <Show when={e().usage?.plan}>{(p) => <span class="quota-plan">{p()}</span>}</Show>
        <span class="spacer" />
        <Show when={isAccountAgent(kind())}>
          <span class="quota-account" title={t("Manage accounts…")} onClick={() => { props.onClose(); store.setOverlay("accounts"); }}>
            {activeAccount(kind() as AccountAgent) ? shownName(activeAccount(kind() as AccountAgent)!.label) : t("Default")}
          </span>
        </Show>
      </header>
      <For each={e().usage?.windows ?? []}>
        {(w) => {
          const level = () => quotaLevel(w.used_percent);
          return (
            <div class={`quota-row ${level()}`}>
              <span class="quota-row-name">{windowName(w)}</span>
              <PaceBar window={w} class="quota-bar" />
              <span class="quota-row-pct"><LevelMark level={level()} />{t("{pct}% left", { pct: leftPercent(w) })}</span>
              <span class="quota-row-notes">
                <Show when={resetText(w.resets_at)}>{(r) => <span class="quota-row-reset">{r()}</span>}</Show>
                <Show when={evenPace(w, now()) != null}>
                  <span class="quota-row-pace">{t("Even pace now: {pace} left · you: {left} left", { pace: `${100 - Math.round(evenPace(w, now())!)}%`, left: `${leftPercent(w)}%` })}</span>
                </Show>
                <Show when={aheadText(w)}>{(a) => <span class="quota-row-ahead">{a()}</span>}</Show>
              </span>
            </div>
          );
        }}
      </For>
      <Show when={e().usage?.error}>
        {(err) => <div class="quota-error">{notSignedIn(err()) ? t("Not signed in: sign in once in the agent itself, and Kelpie reads its limits.") : t("Could not read the limits: {error}", { error: t(err()) })}</div>}
      </Show>
      <Show when={e().usage?.stale}>
        {(why) => <div class="quota-error">{t("Last refresh failed ({reason}); showing data from {time}.", { reason: t(why()), time: formatTime(e().usage!.at!) })}</div>}
      </Show>
      <Show when={!e().usage?.stale && reportedOld(e())}>
        <div class="quota-error">{t("No Claude Code session has run since {time}: these numbers are from then.", { time: formatDateTime(e().usage!.updated_at!, { weekday: "short", hour: "2-digit", minute: "2-digit" }) })}</div>
      </Show>
      <Show when={e().measured}>
        {(m) => (
          <div class="quota-measured-line">
            <span class="quota-row-name">{t("Measured by Kelpie")}</span>
            <span>{t("today {today} · last 7 days {week}", { today: spendText(m().today), week: spendText(m().week) })}</span>
          </div>
        )}
      </Show>
      <Show when={isAccountAgent(kind())}>
        <CardAccounts agent={kind() as AccountAgent} onClose={props.onClose} />
      </Show>
      <div class="quota-source">
        {source() ? t(source()!) : t("Kelpie's own count from the agent's transcripts: not a limit.")}
        <Show when={source() ? freshAt() : null}>{(at) => <> · {t("updated {when}", { when: formatRelative(at(), now()) })}</>}</Show>
      </div>
    </section>
  );
}

/** Inline account switcher inside a status-bar agent card: 1-click radio switch, masked email/plan,
 *  cached remaining quota, + Add account, and Manage… always visible even with only Default. */
function CardAccounts(props: { agent: AccountAgent; onClose: () => void }) {
  const [statuses, setStatuses] = createSignal<Record<string, AccountStatus>>({});
  const [ompFound, setOmpFound] = createSignal<string[]>([]);
  const swap = () => isSwapAgent(props.agent);
  const currentId = () => activeAccount(props.agent)?.id ?? null;
  const rows = createMemo(() => [
    { id: null as string | null, dir: null as string | null, acct: null as import("../lib/types").AgentAccount | null, label: t("Default") },
    ...accountsOf(props.agent).map((a) => ({ id: a.id, dir: a.dir, acct: a, label: shownName(a.label) })),
  ]);

  onMount(() => {
    for (const r of rows()) {
      void accountStatus(props.agent, r.dir)
        .then((st) => setStatuses((prev) => ({ ...prev, [r.id ?? "default"]: st })))
        .catch(() => {});
    }
    if (isQuotaAccountAgent(props.agent)) {
      void refreshAccountQuotas(props.agent);
    }
    if (props.agent === "omp") {
      void discoverOmpProfiles().then(setOmpFound);
    }
  });

  return (
    <div class="quota-accounts" data-quota-accounts={props.agent}>
      <div class="quota-accounts-list" role="radiogroup" aria-label={t("Account")}>
        <For each={rows()}>
          {(r) => {
            const active = () => currentId() === r.id;
            const st = () => statuses()[r.id ?? "default"];
            const email = () => (st()?.email ? shownEmail(st()!.email!) : "");
            const cached = createMemo(() => getCachedQuota(props.agent, r.id));
            const quota = createMemo(() => cachedRemaining(cached()));
            const winRows = createMemo(() => {
              const c = cached();
              return c && !c.expired && c.windows?.length ? chipRows(c.windows, props.agent) : [];
            });
            return (
              <div class={`quota-account-row${active() ? " active" : ""}`}>
                <button
                  type="button"
                  role="radio"
                  aria-checked={active()}
                  class="quota-account-select"
                  onClick={() => void setActiveAccount(props.agent, r.id)}
                >
                  <span class="quota-radio-dot" aria-hidden="true" />
                  <span class="quota-account-info">
                    <span class="quota-account-label">
                      <span class="quota-account-name">{r.label}</span>
                      <Show when={swap() && st()?.live}><span class="badge account-active">{t("Signed in now")}</span></Show>
                    </span>
                    <Show when={email() || st()?.plan}>
                      <span class="quota-account-meta">
                        {email()}
                        {email() && st()?.plan ? " · " : ""}
                        {st()?.plan ?? ""}
                      </span>
                    </Show>
                  </span>
                  <Show
                    when={!cached()?.expired}
                    fallback={<span class="quota-account-pct critical">{t("Sign-in expired")}</span>}
                  >
                    <Show
                      when={winRows().length > 0}
                      fallback={
                        <Show when={quota()}>
                          {(q) => (
                            <span class={`quota-account-pct${q().remaining <= 5 ? " critical" : q().remaining <= 20 ? " warn" : ""}`}>
                              {q().resetsAt ? `${q().remaining}% · ${remainText(q().resetsAt) || formatTime(q().resetsAt!)}` : `${q().remaining}%`}
                            </span>
                          )}
                        </Show>
                      }
                    >
                      <span class="quota-account-windows">
                        <For each={winRows()}>
                          {(w) => {
                            const left = () => t("{pct}% left", { pct: leftPercent(w) });
                            return (
                              <span class={`quota-line ${quotaLevel(w.used_percent)}`} title={`${windowName(w)}: ${left()}`}>
                                <span class="quota-line-label">{rowLabel(w.label)}</span>
                                <PaceBar window={w} class="quota-mini" />
                                <span class="quota-pct">{left()}</span>
                                <span class="quota-reset">{remainText(w.resets_at)}</span>
                              </span>
                            );
                          }}
                        </For>
                      </span>
                    </Show>
                  </Show>
                </button>
                <Show when={(props.agent === "claude" || props.agent === "codex") && r.acct && st()?.signed_in}>
                  <button
                    type="button"
                    class="icon-btn mini"
                    title={t("Sync this account to ~/.{agent} for external terminals and IDEs", { agent: props.agent })}
                    onClick={() => void syncAccountToSystemDefault(props.agent as "claude" | "codex", r.acct)}
                  >
                    <Icon name="terminal" size={11} />
                  </button>
                </Show>
              </div>
            );
          }}
        </For>
      </div>
      <Show when={props.agent === "omp" && ompFound().length > 0}>
        <div class="quota-account-actions">
          <For each={ompFound().slice(0, 3)}>
            {(name) => (
              <button
                type="button"
                class="btn mini"
                onClick={() => void attachAccount("omp", name, name).then(() => discoverOmpProfiles().then(setOmpFound))}
              >
                <Icon name="plus" size={11} /> {t("Attach “{name}”", { name: shownName(name) })}
              </button>
            )}
          </For>
        </div>
      </Show>
      <div class="quota-account-actions">
        <button
          type="button"
          class="btn mini"
          onClick={() => {
            props.onClose();
            void quickAddAccount(props.agent, { activate: true });
          }}
        >
          <Icon name="plus" size={11} /> {t("Add account")}
        </button>
        <Show when={isQuotaAccountAgent(props.agent) && accountsOf(props.agent).length > 0}>
          <button
            type="button"
            class="btn mini"
            title={t("Switch to the account with the highest remaining quota")}
            onClick={() => void pickBestAccount(props.agent as QuotaAccountAgent)}
          >
            {t("Best quota")}
          </button>
          <button
            type="button"
            class="icon-btn mini"
            disabled={!!quotaRefreshing()[props.agent as QuotaAccountAgent]}
            title={t("Refresh all account quotas")}
            onClick={() => void refreshAccountQuotas(props.agent as QuotaAccountAgent, true)}
          >
            <Icon name="refresh" size={11} />
          </button>
        </Show>
        <button
          type="button"
          class="btn mini"
          onClick={() => {
            props.onClose();
            store.setOverlay("accounts");
          }}
        >
          {t("Manage…")}
        </button>
      </div>
    </div>
  );
}

/** Chip widths for the overflow estimate (px at the default scale, gap included): a chip with window rows, one with what
 *  Kelpie measured, one with only "!" or "–". */
const ROWS_W = 172;
/** The warning or critical mark after the rows. */
const MARK_W = 16;
const MEASURED_W = 118;
const BARE_W = 52;
const MORE_W = 44;
const chipWidth = (e: Entry) => (chipRows(e.usage?.windows ?? [], e.kind).length ? ROWS_W + (levelOf(e) === "ok" ? 0 : MARK_W) : !e.usage?.error && hasMeasured(e) ? MEASURED_W : BARE_W);

/** The last answer of `usage_fetch` and when it came, shared by the chips and the settings page. */
const [report, setReport] = createSignal<UsageReport | null>(null);
const [fetchedAt, setFetchedAt] = createSignal<number | null>(null);

function entry(kind: string): Entry {
  const cached = getCachedQuota(kind, accountKey(kind));
  return {
    kind,
    usage: PROVIDERS[kind] ? shown(report()?.[kind] ?? null, cached) : null,
    measured: usage()?.agents?.[kind] ?? null,
    hadWindows: !!cached,
  };
}

/** Every agent the person can choose: the ones with a provider, the ones Kelpie measured, the installed ones. */
function quotaCandidates(): Entry[] {
  const installed = new Set(agentPresets().filter((p) => p.installed).map((p) => p.id));
  const kinds = PROVIDER_KINDS.filter((k) => ALWAYS_OFFERED.includes(k) || installed.has(k) || !!report()?.[k]?.windows.length || !!getCachedQuota(k, accountKey(k)));
  for (const k of Object.keys(usage()?.agents ?? {})) if (!kinds.includes(k)) kinds.push(k);
  for (const p of agentPresets()) if (p.installed && !kinds.includes(p.id)) kinds.push(p.id);
  return kinds.map(entry);
}

/** The agents with a chip, in order. */
function quotaChips(all: Entry[]): Entry[] {
  const kinds = shownAgents(all.map((e) => ({ kind: e.kind, hasData: hasData(e) })), store.state.settings.quotaAgents);
  return all.filter((e) => kinds.includes(e.kind));
}

const setShown = (kind: string, on: boolean) => store.setSettings({ quotaAgents: { ...(store.state.settings.quotaAgents ?? {}), [kind]: on } });

/** "Show in status bar" per agent (the popover and Settings → Usage). */
export function QuotaAgentToggles() {
  const all = createMemo(quotaCandidates);
  const chips = createMemo(() => quotaChips(all()));
  return (
    <div class="quota-choose-list">
      <For each={all()}>
        {(e) => {
          const on = () => chips().some((c) => c.kind === e.kind);
          const note = () => {
            if (hasWindows(e)) return "";
            if (notSignedIn(e.usage?.error)) return t("not signed in");
            if (e.kind === "claude" && e.usage?.error?.startsWith("no limits reported")) return t("after the next Claude Code session");
            if (quiet(e.usage?.error)) return t("no quota for this account");
            if (hasMeasured(e)) return t("measured by Kelpie");
            return PROVIDERS[e.kind] ? t("no data yet") : t("no usage source");
          };
          return (
            <label class="quota-choose-row" data-quota-toggle={e.kind}>
              <KindGlyph kind={e.kind} size={13} />
              <span class="quota-choose-name">{kindInfo(e.kind).label}</span>
              <span class="quota-choose-note">{note()}</span>
              <Toggle on={on()} label={t("Show {name} in the status bar", { name: kindInfo(e.kind).label })} onChange={(v) => setShown(e.kind, v)} />
            </label>
          );
        }}
      </For>
    </div>
  );
}

export function UsageMeters(props: { compact?: boolean } = {}) {
  const [busy, setBusy] = createSignal(false);
  const [open, setOpen] = createSignal<{ kinds: string[]; pinned: boolean } | null>(null);
  const [choosing, setChoosing] = createSignal(false);
  /** What the status bar leaves free (below zero when it is too full) and what the chips take now, in the bar's own pixels; null until measured. */
  const [space, setSpace] = createSignal<{ free: number; chips: number; widths: Record<string, number>; more: number | null } | null>(null);
  let last = 0;
  const [tooSoon, setTooSoon] = createSignal(false);
  /** `manual`: the person clicked Refresh (Antigravity's CLI then runs before its 15 minutes are up). */
  const refresh = (manual = false) => {
    if (Date.now() - last < USAGE_MIN_GAP) return;
    last = Date.now();
    setTooSoon(true);
    setTimeout(() => setTooSoon(false), USAGE_MIN_GAP);
    fetchUsage(manual);
  };
  const fetchUsage = (manual = false) => {
    setBusy(true);
    if (store.daemonApi() >= USAGE_API) void refreshUsage();
    if ((store.state.settings.accounts ?? []).length > 0) {
      void refreshAllAccountQuotas(manual);
    }
    void usageFetch(activeAccount("claude")?.dir, activeAccount("codex")?.dir, manual, activeAccount("agy")?.id ?? null, activeAccount("devin")?.id ?? null)
      .then((r) => {
        for (const [p, u] of Object.entries(r)) {
          if (u?.windows.length) {
            setCachedQuota(p, accountKey(p), { windows: u.windows, at: u.updated_at ?? Date.now(), plan: u.plan, subscription: u.subscription ?? undefined });
          } else if (u?.error && (u.error.startsWith("not signed in") || u.error.startsWith("sign-in expired"))) {
            markQuotaExpired(p, accountKey(p), u.error);
          }
        }
        setReport(r);
        setFetchedAt(Date.now());
        for (const [p, u] of Object.entries(r)) {
          const name = kindInfo(p).label;
          const acct = accountKey(p);
          for (const w of u?.windows ?? []) {
            const key = `${p}:${acct}:${w.label}:${w.model ?? ""}:${w.resets_at ?? ""}`;
            if (w.used_percent >= 100 && !warned.has(key)) {
              warned.add(key);
              store.notify(t("{name} {window} limit reached — {reset}", { name, window: w.model ? `${windowLabel(w.label)} · ${w.model}` : windowLabel(w.label), reset: resetText(w.resets_at) }), undefined, 8000);
            }
          }
        }
      })
      .catch(() => {})
      .finally(() => setBusy(false));
  };
  poll(() => refresh(), USAGE_EVERY);
  poll(() => setNow(Date.now()), 60_000);
  // Another active account (including swap agents): fetch its own numbers at once.
  createEffect(on(() => `${accountKey("claude")}|${accountKey("codex")}|${accountKey("agy")}|${accountKey("devin")}`, () => {
    setReport(null);
    last = Date.now();
    fetchUsage();
  }, { defer: true }));

  const candidates = createMemo(quotaCandidates);
  const chips = createMemo(() => quotaChips(candidates()));
  // A chip shown before is counted at the width it took (gap included), one never shown at the estimate.
  const fit = () => {
    const sp = space();
    return fitChips(chips().map((e) => sp?.widths[e.kind] ?? chipWidth(e)), chipRoom(sp?.free ?? null, sp?.chips ?? 0), sp?.more ?? MORE_W);
  };
  const visible = () => chips().slice(0, fit());
  const hidden = () => chips().slice(fit());

  let leaveTimer = 0;
  const openFor = (kinds: string[], pin: boolean) => {
    clearTimeout(leaveTimer);
    const cur = open();
    if (pin && cur?.pinned && cur.kinds.join() === kinds.join()) return setOpen(null);
    if (!pin && cur?.pinned) return;
    setOpen({ kinds, pinned: pin });
  };
  const leave = () => {
    clearTimeout(leaveTimer);
    if (open() && !open()!.pinned) leaveTimer = window.setTimeout(() => setOpen(null), 250);
  };
  let root: HTMLSpanElement | undefined;
  let chipsBox: HTMLSpanElement | undefined;
  onMount(() => {
    const bar = root?.closest(".statusbar") as HTMLElement | null;
    const spacer = bar?.querySelector<HTMLElement>(":scope > .spacer");
    if (bar && spacer && chipsBox) {
      const box = chipsBox;
      // Measured a frame later: the chips change with the answer, and changing them inside the observer's callback would loop.
      let frame = 0;
      const measure = () => {
        cancelAnimationFrame(frame);
        frame = requestAnimationFrame(() => {
          // Free = the bar's width less every other item and the gaps, not the spacer's width: with the bar too full the spacer is
          // only 0, while this goes below it and hides chips.
          const style = getComputedStyle(bar);
          // Items hidden by the bar's container queries take neither room nor a gap.
          const items = ([...bar.children] as HTMLElement[]).filter((el) => el.getClientRects().length > 0);
          const taken = items.reduce((sum, el) => (el === spacer ? sum : sum + el.offsetWidth), 0);
          const gaps = (parseFloat(style.columnGap) || 0) * Math.max(0, items.length - 1);
          const inner = bar.clientWidth - (parseFloat(style.paddingLeft) || 0) - (parseFloat(style.paddingRight) || 0);
          const gap = parseFloat(getComputedStyle(box).columnGap) || 0;
          const widths = { ...space()?.widths };
          for (const el of box.querySelectorAll<HTMLElement>(":scope > [data-provider]")) widths[el.dataset.provider!] = el.offsetWidth + gap;
          const moreEl = box.querySelector<HTMLElement>(":scope > .quota-more");
          const next = { free: Math.floor(inner - taken - gaps), chips: box.offsetWidth, widths, more: moreEl ? moreEl.offsetWidth + gap : (space()?.more ?? null) };
          if (JSON.stringify(next) !== JSON.stringify(space())) setSpace(next);
        });
      };
      const ro = new ResizeObserver(measure);
      ro.observe(bar);
      ro.observe(spacer);
      ro.observe(box);
      onCleanup(() => { ro.disconnect(); cancelAnimationFrame(frame); });
    }
    const close = (ev: PointerEvent) => { if (!root?.contains(ev.target as Node)) setOpen(null); };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || !open()) return;
      ev.preventDefault();
      ev.stopPropagation();
      setOpen(null);
    };
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", onKey, true);
      clearTimeout(leaveTimer);
    });
  });
  createEffect(() => setCovering("quota", !!open()));
  createEffect(() => !open() && setChoosing(false));
  onCleanup(() => setCovering("quota", false));
  const cardEntries = () => (open()?.kinds ?? []).map((k) => candidates().find((e) => e.kind === k) ?? entry(k));

  const compactSummary = createMemo(() => {
    const list = chips();
    let least: number | null = null;
    for (const e of list) {
      for (const w of e.usage?.windows ?? []) least = Math.min(least ?? 100, leftPercent(w));
    }
    const lvl = worstLevel(list.map(levelOf));
    return { count: list.length, least, level: lvl };
  });

  return (
    <span ref={root} class="meters quota" data-quota data-quota-compact={props.compact ? "1" : undefined}>
      <Show
        when={!props.compact || !chips().length}
        fallback={
          <button
            type="button"
            class={`quota-chip quota-compact ${compactSummary().level}`}
            title={t("Agent usage (collapsed while CLI status line is visible; click for details)")}
            onClick={(ev) => { ev.stopPropagation(); openFor(chips().map((e) => e.kind), true); }}
          >
            <Icon name="clock" size={13} />
            <span>{compactSummary().least != null ? t("Quota: {pct}% left", { pct: compactSummary().least! }) : t("Quota")}</span>
            <LevelMark level={compactSummary().level} />
          </button>
        }
      >
      <span ref={chipsBox} class="quota-chips">
      <For each={visible()}>{(e) => <Chip entry={e} onOpen={(k, pin) => openFor([k], pin)} onLeave={leave} />}</For>
      <Show when={hidden().length}>
        <button type="button" class={`quota-chip quota-more ${worstLevel(hidden().map(levelOf))}`} aria-label={t("{n} more agents", { n: hidden().length })}
          onMouseEnter={() => openFor(hidden().map((e) => e.kind), false)} onMouseLeave={leave}
          onClick={(ev) => { ev.stopPropagation(); openFor(hidden().map((e) => e.kind), true); }}>
          +{hidden().length}<LevelMark level={worstLevel(hidden().map(levelOf))} />
        </button>
      </Show>
      <Show when={!chips().length}>
        <button type="button" class="quota-chip quota-empty" aria-label={t("Agent usage")} onClick={(ev) => { ev.stopPropagation(); setChoosing(true); openFor([], true); }}>
          <Icon name="clock" size={13} />
        </button>
      </Show>
      </span>
      </Show>
      <span class="item clickable" title={t("Usage & cost")} onClick={(ev) => { ev.stopPropagation(); store.setOverlay("cost"); }}>{t("Cost")}</span>
      <Show when={open()}>
        <div class="quota-pop" role="dialog" aria-label={t("Agent usage")} onPointerDown={(ev) => ev.stopPropagation()} onClick={(ev) => ev.stopPropagation()}
          onMouseEnter={() => clearTimeout(leaveTimer)} onMouseLeave={leave}>
          <For each={cardEntries()}>{(e) => <AgentCard entry={e} fetchedAt={fetchedAt()} onClose={() => setOpen(null)} />}</For>
          <Show when={choosing() || !cardEntries().length}>
            <div class="quota-choose">
              <div class="quota-choose-head">{t("Show in status bar")}</div>
              <QuotaAgentToggles />
            </div>
          </Show>
          <footer class="quota-foot">
            <button type="button" class="btn mini" disabled={busy() || tooSoon()} title={tooSoon() && !busy() ? t("The usage endpoints are rate limited: refresh again in a moment.") : undefined} onClick={() => refresh(true)}>
              <Icon name="refresh" size={12} /> {busy() ? t("Refreshing…") : t("Refresh")}
            </button>
            <button type="button" class="btn mini" onClick={() => { setOpen(null); store.setOverlay("cost"); }}>{t("Usage & cost…")}</button>
            <span class="spacer" />
            <button type="button" class={`btn mini${choosing() ? " on" : ""}`} aria-expanded={choosing()} onClick={() => { setChoosing(!choosing()); setOpen({ kinds: open()!.kinds, pinned: true }); }}>{t("Choose agents…")}</button>
          </footer>
        </div>
      </Show>
    </span>
  );
}

const gb = (b: number) => (b >= 1 << 30 ? `${(b / (1 << 30)).toFixed(1)} GB` : `${Math.round(b / (1 << 20))} MB`);

export function MemoryMeter() {
  const [stats, setStats] = createSignal<MemoryStats | null>(null);
  let daemonPid: number | null = null;
  // Any (re)connection may be to a different daemon process.
  const unlisten = onEvent("daemon-status", () => (daemonPid = null));
  onCleanup(() => void unlisten.then((f) => f()));
  const refresh = async () => {
    if (daemonPid === null && store.connected()) daemonPid = (await daemon<{ pid: number }>("daemon.info").catch(() => null))?.pid ?? null;
    setStats(await memoryStats(daemonPid).catch(() => null));
  };
  poll(() => void refresh(), MEMORY_EVERY);
  const total = () => (stats() ? stats()!.app + stats()!.daemon + stats()!.sessions : 0);
  return (
    <Show when={stats()}>
      <span
        class="item"
        data-meter="memory"
        title={[
          t("Memory"),
          t("Kelpie app + WebView: {size}", { size: gb(stats()!.app) }),
          t("Session daemon: {size}", { size: gb(stats()!.daemon) }),
          t("Sessions ({n} processes): {size}", { n: stats()!.session_processes, size: gb(stats()!.sessions) }),
        ].join("\n")}
      >
        {t("RAM {size}", { size: gb(total()) })}
      </span>
    </Show>
  );
}
