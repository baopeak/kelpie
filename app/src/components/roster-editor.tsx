// The roster editor: per role an ordered list of seats (agent, model, effort where the agent has one, strong),
// add/remove/move, the "only these agents" toggle, and what each role would pick now with why seats were skipped.
// One component edits a project's roster (Priorities page) and the machine-wide default (Settings → Agents).
import { For, Show, createSignal } from "solid-js";
import { t } from "../lib/i18n";
import { store } from "../lib/store";
import { kindInfo, launchableAgents } from "../lib/agents";
import { ROSTER_ROLES, type Roster, type RosterInfo, type Seat } from "../lib/priorities";
import { costText, EFFORTS, moveSeat, normalizeRoster, rosterError } from "../lib/roster";

function seatText(seat: Seat): string {
  const parts = [seat.model, seat.effort, seat.strong ? t("strong") : null].filter(Boolean);
  return `${kindInfo(seat.agent).label}${parts.length ? ` (${parts.join(", ")})` : ""}`;
}

function SeatRow(props: {
  seat: Seat;
  first: boolean;
  last: boolean;
  onChange: (s: Seat) => void;
  onMove: (up: number) => void;
  onRemove: () => void;
}) {
  const seat = () => props.seat;
  const efforts = () => EFFORTS[seat().agent];
  return (
    <span class="roster-seat">
      <select value={seat().agent} aria-label={t("Agent")} onChange={(e) => props.onChange({ ...seat(), agent: e.currentTarget.value, effort: undefined })}>
        <For each={launchableAgents(store.state.settings.hiddenAgents)}>{(k) => <option value={k}>{kindInfo(k).label}</option>}</For>
      </select>
      <input class="roster-model" placeholder={t("model")} value={seat().model ?? ""} aria-label={t("Model")} onInput={(e) => props.onChange({ ...seat(), model: e.currentTarget.value })} />
      <Show when={efforts()}>
        <select value={seat().effort ?? ""} aria-label={t("Effort")} onChange={(e) => props.onChange({ ...seat(), effort: e.currentTarget.value || undefined })}>
          <option value="">{t("effort")}</option>
          <For each={efforts()}>{(v) => <option value={v}>{v}</option>}</For>
        </select>
      </Show>
      <label class="roster-strong" title={t("A strong seat can be trusted with exploration and pushback; a weak one gets a detailed, self-contained brief.")}>
        <input type="checkbox" checked={seat().strong ?? false} onChange={(e) => props.onChange({ ...seat(), strong: e.currentTarget.checked || undefined })} />
        {t("strong")}
      </label>
      <button class="link-btn" disabled={props.first} title={t("Up")} onClick={() => props.onMove(-1)}>↑</button>
      <button class="link-btn" disabled={props.last} title={t("Down")} onClick={() => props.onMove(1)}>↓</button>
      <button class="link-btn" title={t("Remove")} onClick={props.onRemove}>×</button>
    </span>
  );
}

export function RosterEditor(props: {
  value: Roster | null | undefined;
  rosterOnly?: boolean;
  /** The effective roster with picks, when the daemon is new enough (daemon API 56). */
  info?: RosterInfo | null;
  onSave: (r: Roster | null, rosterOnly: boolean) => Promise<boolean>;
}) {
  const [open, setOpen] = createSignal(false);
  const [draft, setDraft] = createSignal<Roster>({});
  const [only, setOnly] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const first = () => launchableAgents(store.state.settings.hiddenAgents)[0] ?? "claude";
  const start = () => {
    const v = props.value;
    setDraft(v ? JSON.parse(JSON.stringify(v)) : { implement: [{ agent: first() }] });
    setOnly(props.rosterOnly ?? false);
    setError(null);
    setOpen(true);
  };
  const summary = () => {
    if (!props.value) return t("Roster…");
    const impl = props.info?.picks?.implement?.seat;
    return impl ? t("Roster: {seat} implements", { seat: seatText(impl) }) : t("Roster set");
  };
  const setRole = (role: (typeof ROSTER_ROLES)[number], seats: Seat[]) => setDraft({ ...draft(), [role]: seats });
  const save = () => {
    const normalized = normalizeRoster(draft());
    const err = rosterError(normalized ?? {});
    if (err) {
      setError(err);
      return;
    }
    void props.onSave(normalized, only()).then((ok) => ok && setOpen(false));
  };
  return (
    <Show when={open()} fallback={
      <button class="link-btn" onClick={start} title={t("Which agents do this work, in the order they are tried: a sub-session opened for a role takes the first seat that is installed, not usage-limited and healthy.")}>
        {summary()}
      </button>
    }>
      <div class="roster-edit">
        <For each={ROSTER_ROLES}>{(role) => {
          const seats = () => draft()[role] ?? [];
          const pick = () => props.info?.picks?.[role];
          return (
            <div class="roster-role">
              <span class="muted-inline roster-role-name">{t(role)}</span>
              <For each={seats()}>{(seat, i) => (
                <SeatRow
                  seat={seat}
                  first={i() === 0}
                  last={i() === seats().length - 1}
                  onChange={(s) => setRole(role, seats().map((x, j) => (j === i() ? s : x)))}
                  onMove={(up) => setRole(role, moveSeat(seats(), i(), up))}
                  onRemove={() => setRole(role, seats().filter((_, j) => j !== i()))}
                />
              )}</For>
              <button class="link-btn" onClick={() => setRole(role, [...seats(), { agent: first() }])}>{t("+ seat")}</button>
              <Show when={pick()?.seat}>
                <span class="muted-inline">{t("pick: {seat}", { seat: seatText(pick()!.seat!) })}</span>
              </Show>
              <For each={pick()?.skipped ?? []}>{(sk) => <span class="muted-inline roster-skip">{sk.reason}</span>}</For>
              <For each={props.info?.costs?.[role] ?? []}>{(c) => <span class="muted-inline roster-skip">{costText(c)}</span>}</For>
              <For each={props.info?.hints?.[role] ?? []}>{(h) => <span class="muted-inline roster-skip">{h}</span>}</For>
            </div>
          );
        }}</For>
        <label class="roster-only" title={t("Refuse agents that are not on the roster when a role is named.")}>
          <input type="checkbox" checked={only()} onChange={(e) => setOnly(e.currentTarget.checked)} />
          {t("Only these agents")}
        </label>
        <Show when={error()}>{(e) => <span class="roster-error">{e()}</span>}</Show>
        <span class="reserve-edit">
          <button class="btn small" onClick={save}>{t("Save")}</button>
          <Show when={props.value}><button class="btn small" onClick={() => void props.onSave(null, only()).then((ok) => ok && setOpen(false))}>{t("Remove")}</button></Show>
          <button class="btn small" onClick={() => setOpen(false)}>{t("Cancel")}</button>
        </span>
      </div>
    </Show>
  );
}
