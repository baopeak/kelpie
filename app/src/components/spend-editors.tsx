// What a project may spend and who does its work (daemon API 54): its usage budget per day and per 5-hour window, and its
// lead/sidekick pair (a lead that plans and reviews, a cheaper sidekick that implements). Shown on the Priorities page next to
// a project's reservation, with what the project spent so far from the daemon's ledger.
import { For, Show, createSignal } from "solid-js";
import { t } from "../lib/i18n";
import { store } from "../lib/store";
import { kindInfo, launchableAgents } from "../lib/agents";
import { usd, type ProjectUsage } from "../lib/usage-ledger";
import type { Budget, Pair } from "../lib/priorities";

const num = (s: string) => {
  const n = Number(s.replace(",", "."));
  return Number.isFinite(n) && n > 0 ? n : undefined;
};

/** The budget typed in: dollars per day and per window; null when both are empty. */
function readBudget(day: string, window: string): Budget | null {
  const b: Budget = { day_usd: num(day), window_usd: num(window) };
  return b.day_usd || b.window_usd ? b : null;
}

/** The budget saved, with the dollar limits typed in and the token limits it had (set another way) kept. */
function mergeBudget(typed: Budget | null, had: Budget | null | undefined): Budget | null {
  const tokens: Budget = { day_tokens: had?.day_tokens, window_tokens: had?.window_tokens };
  const merged: Budget = { ...tokens, ...(typed ?? {}) };
  return merged.day_usd || merged.window_usd || merged.day_tokens || merged.window_tokens ? merged : null;
}

/** "Today $1.20 · window $0.40" from the ledger, with the budget's share when one is set. */
function spentText(u: ProjectUsage | undefined): string | null {
  if (!u || (!u.today.usd && !u.window.usd && !u.today.tokens)) return null;
  const parts = [t("today {usd}", { usd: usd(u.today.usd) })];
  if (u.window.start) parts.push(t("this window {usd}", { usd: usd(u.window.usd) }));
  return parts.join(" · ");
}

export function BudgetEditor(props: { value: Budget | null | undefined; used: ProjectUsage | undefined; onSave: (b: Budget | null) => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false);
  const [day, setDay] = createSignal("");
  const [win, setWin] = createSignal("");
  const start = () => {
    setDay(props.value?.day_usd ? String(props.value.day_usd) : "");
    setWin(props.value?.window_usd ? String(props.value.window_usd) : "");
    setOpen(true);
  };
  const label = () => {
    const b = props.value;
    if (!b) return t("Budget…");
    const parts = [b.day_usd ? t("{usd} a day", { usd: usd(b.day_usd) }) : null, b.window_usd ? t("{usd} a window", { usd: usd(b.window_usd) }) : null].filter(Boolean);
    return t("Budget {limits}", { limits: parts.join(", ") });
  };
  const level = () => props.used?.standing?.level;
  return (
    <Show when={open()} fallback={
      <span class="spend">
        <Show when={spentText(props.used)}>{(text) => <span class={`muted-inline spend-used${level() && level() !== "ok" ? ` level-${level()}` : ""}`}>{text()}</span>}</Show>
        <button class="link-btn" onClick={start} title={t("At 80 % Activity says so; once spent, the project's background work waits and it opens no sub-session. Estimated at API prices.")}>{label()}</button>
      </span>
    }>
      <span class="reserve-edit">
        <input type="number" min="0" step="0.5" style={{ width: "112px" }} placeholder={t("$ a day")} value={day()} onInput={(e) => setDay(e.currentTarget.value)} aria-label={t("Dollars a day")} />
        <input type="number" min="0" step="0.5" style={{ width: "148px" }} placeholder={t("$ a 5-hour window")} value={win()} onInput={(e) => setWin(e.currentTarget.value)} aria-label={t("Dollars a 5-hour window")} />
        <button class="btn small" onClick={() => void props.onSave(mergeBudget(readBudget(day(), win()), props.value)).then((ok) => ok && setOpen(false))}>{t("Save")}</button>
        <Show when={props.value}><button class="btn small" onClick={() => void props.onSave(null).then((ok) => ok && setOpen(false))}>{t("Remove")}</button></Show>
        <button class="btn small" onClick={() => setOpen(false)}>{t("Cancel")}</button>
      </span>
    </Show>
  );
}

function AgentSelect(props: { value: string; onChange: (v: string) => void; label: string }) {
  return (
    <select value={props.value} aria-label={props.label} onChange={(e) => props.onChange(e.currentTarget.value)}>
      <For each={launchableAgents(store.state.settings.hiddenAgents)}>{(k) => <option value={k}>{kindInfo(k).label}</option>}</For>
    </select>
  );
}

export function PairEditor(props: { value: Pair | null | undefined; onSave: (p: Pair | null) => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false);
  const first = () => launchableAgents(store.state.settings.hiddenAgents)[0] ?? "claude";
  const [lead, setLead] = createSignal("claude");
  const [leadModel, setLeadModel] = createSignal("");
  const [side, setSide] = createSignal("claude");
  const [sideModel, setSideModel] = createSignal("");
  const start = () => {
    setLead(props.value?.lead.agent ?? first());
    setLeadModel(props.value?.lead.model ?? "");
    setSide(props.value?.sidekick.agent ?? first());
    setSideModel(props.value?.sidekick.model ?? "");
    setOpen(true);
  };
  const seat = (agent: string, model: string) => ({ agent, model: model.trim() || undefined });
  const seatText = (s: Pair["lead"]) => (s.model ? `${kindInfo(s.agent).label} (${s.model})` : kindInfo(s.agent).label);
  return (
    <Show when={open()} fallback={
      <button class="link-btn" onClick={start} title={t("A lead plans and reviews; a cheaper sidekick implements. Sub-sessions opened for a role get the seat's agent and model.")}>
        {props.value ? t("Pair: {lead} leads, {side} implements", { lead: seatText(props.value.lead), side: seatText(props.value.sidekick) }) : t("Pair…")}
      </button>
    }>
      <span class="reserve-edit pair-edit">
        <span class="muted-inline">{t("Lead")}</span>
        <AgentSelect value={lead()} onChange={setLead} label={t("Lead agent")} />
        <input placeholder={t("model")} value={leadModel()} onInput={(e) => setLeadModel(e.currentTarget.value)} aria-label={t("Lead model")} />
        <span class="muted-inline">{t("Sidekick")}</span>
        <AgentSelect value={side()} onChange={setSide} label={t("Sidekick agent")} />
        <input placeholder={t("model")} value={sideModel()} onInput={(e) => setSideModel(e.currentTarget.value)} aria-label={t("Sidekick model")} />
        <button class="btn small" onClick={() => void props.onSave({ lead: seat(lead(), leadModel()), sidekick: seat(side(), sideModel()) }).then((ok) => ok && setOpen(false))}>{t("Save")}</button>
        <Show when={props.value}><button class="btn small" onClick={() => void props.onSave(null).then((ok) => ok && setOpen(false))}>{t("Remove")}</button></Show>
        <button class="btn small" onClick={() => setOpen(false)}>{t("Cancel")}</button>
      </span>
    </Show>
  );
}

/** The model new sub-sessions and run tasks of a tier start with, per agent (applied only at their start). */
export function TierModels(props: { models: Record<string, string> | undefined; onSave: (agent: string, model: string | null) => Promise<boolean> }) {
  const [open, setOpen] = createSignal(false);
  const [agent, setAgent] = createSignal(launchableAgents(store.state.settings.hiddenAgents)[0] ?? "claude");
  const [model, setModel] = createSignal("");
  const entries = () => Object.entries(props.models ?? {});
  return (
    <span class="tier-models">
      <For each={entries()}>{([a, m]) => (
        <span class="muted-inline">{t("{agent}: {model}", { agent: kindInfo(a).label, model: m })}
          <button class="link-btn" title={t("Remove")} onClick={() => void props.onSave(a, null)}>×</button>
        </span>
      )}</For>
      <Show when={open()} fallback={<button class="link-btn" onClick={() => setOpen(true)} title={t("The model a sub-session or run task of this tier starts with when it names none. A running conversation keeps its model.")}>{t("Model for new sub-sessions…")}</button>}>
        <span class="reserve-edit">
          <AgentSelect value={agent()} onChange={setAgent} label={t("Agent")} />
          <input placeholder={t("model")} value={model()} onInput={(e) => setModel(e.currentTarget.value)} aria-label={t("Model")} />
          <button class="btn small" onClick={() => model().trim() && void props.onSave(agent(), model().trim()).then((ok) => ok && (setOpen(false), setModel("")))}>{t("Save")}</button>
          <button class="btn small" onClick={() => setOpen(false)}>{t("Cancel")}</button>
        </span>
      </Show>
    </span>
  );
}
