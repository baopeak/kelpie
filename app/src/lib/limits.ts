// A session stopped by the subscription's usage limit: when the limit lifts (the usage meter's
// reset time) and the daemon's "continue at reset" timer. The timer lives in the daemon, so it
// fires with the window closed; it types only into the same run of the same conversation, and
// only if nobody typed since (see crates/kelpied/src/scheduled_input.rs).
import { createEffect } from "solid-js";
import { reconcile } from "solid-js/store";
import { store, sessionLabel } from "./store";
import { daemon, usageFetch, usageFetchAccount } from "./ipc";
import * as accounts from "./accounts";
import { isQuotaAccountAgent, sessionAccount, sessionHome } from "./accounts";
import { resetTime } from "./limit-time";
import { NOTIFY_API, describeCancelled } from "./notify-events";
import { errorText, t } from "./i18n";
import type { ProviderUsage, SessionInfo } from "./types";
import { scheduled, setScheduled } from "./continue-timers";

export { scheduled, continueTime } from "./continue-timers";

/** A session the banner is for: an agent (terminal or chat) the daemon says the usage limit stopped. */
export const isLimited = (s: SessionInfo | undefined): s is SessionInfo => !!s && !!s.limited && s.alive;

/** The usage windows of the account this session runs on (`manual`: bypass auto-poll cache right after a limit stop). */
export async function usageFor(s: SessionInfo, manual = false): Promise<ProviderUsage | null> {
  if (!isQuotaAccountAgent(s.kind)) return null;
  if (s.kind === "agy" || s.kind === "devin") {
    const id = sessionAccount(s)?.id ?? null;
    return usageFetchAccount(s.kind, null, id, manual).catch(() => null);
  }
  const home = sessionHome(s);
  const report = await usageFetch(s.kind === "claude" ? home : undefined, s.kind === "codex" ? home : undefined, manual).catch(() => null);
  return report ? report[s.kind] : null;
}

/** `meter-auto`: the banner fills in the meter's time by itself; the daemon may refuse it (see limit-banner.tsx), quietly. */
export async function scheduleContinue(s: SessionInfo, at: number, source: "meter" | "confirmed" | "meter-auto") {
  try {
    await daemon("session.schedule_continue", { handle: s.handle, at, source });
  } catch (e) {
    if (source !== "meter-auto") store.notify(errorText(e));
  }
}

export async function cancelContinue(s: SessionInfo) {
  await daemon("session.cancel_scheduled", { handle: s.handle }).catch((e) => store.notify(errorText(e)));
}

/** The timers the daemon has now replace the list (a merge would keep ones it no longer has), and the
 *  ones a daemon that stopped left behind each get an inbox note, once. */
export async function loadScheduled() {
  const r = await daemon<{ timers: { session: string; fire_at: number }[]; lost: { session: string }[] }>("session.scheduled").catch(() => null);
  if (!r) return;
  setScheduled(reconcile(Object.fromEntries(r.timers.map((i) => [i.session, i.fire_at])) as Record<string, number>));
  for (const l of r.lost) noteCancelled(l.session, "daemon");
}

function noteCancelled(session: string, reason: string) {
  const s = store.sessions[session];
  const note = describeCancelled(reason, s ? sessionLabel(s) : t("A session"));
  if (note) store.addInbox({ kind: note.kind, title: note.title, body: note.body, sessionId: s?.id, projectId: s?.project_id ?? undefined });
}

interface ScheduledEvent {
  session: string;
  at: number | null;
  result?: "sent" | "cancelled";
  reason?: string;
}

function onScheduled(p: ScheduledEvent) {
  setScheduled(p.session, p.at ?? undefined!);
  if (p.result === "sent") {
    const s = store.sessions[p.session];
    const name = s ? sessionLabel(s) : "";
    store.notify(s?.chat ? t("Sent “continue” to {name}", { name }) : t("Typed “continue” in {name}", { name }));
  } else if (p.result === "cancelled") {
    noteCancelled(p.session, p.reason ?? "");
  }
}

const probedStops = new Map<string, number>();

/** Whether a limited session is looked at when no view shows it: it has no timer yet, or another account may take it before that. */
export const needsProbe = (s: SessionInfo) => isLimited(s) && (!scheduled[s.id] || !!store.state?.settings?.autoSwitchOnLimit);

/** Probes the usage meter and schedules `meter-auto` for a newly limited session even if its tab is in the background. */
export async function probeLimitedSession(s: SessionInfo) {
  if (!isLimited(s)) return;
  const autoOn = store.state?.settings?.autoContinue ?? true;
  if (autoOn && !scheduled[s.id]) {
    const u = await usageFor(s, true);
    const at = resetTime(u, Date.now(), s.model);
    const live = store.sessions[s.id] ?? s;
    if (at && isLimited(live) && !scheduled[s.id]) {
      await scheduleContinue(live, at, "meter-auto");
    }
  }
  if (isQuotaAccountAgent(s.kind)) {
    try {
      const refresh = accounts.refreshAccountQuotas;
      const autoSwitch = accounts.autoSwitchLimitedSession;
      await refresh(s.kind);
      const live = store.sessions[s.id] ?? s;
      if (isLimited(live)) await autoSwitch(live);
    } catch {
      // Optional in isolated tests without full account store wiring.
    }
  }
}

/** Keeps the timer list in step with the daemon and arms background limited sessions (call once, from a component). */
export function initLimits() {
  window.addEventListener("kelpie:scheduled", (e) => onScheduled((e as CustomEvent<ScheduledEvent>).detail));
  createEffect(() => {
    if (store.connected() && store.daemonApi() >= NOTIFY_API) void loadScheduled();
  });
  createEffect(() => {
    const all = Object.values(store.sessions);
    const activeIds = new Set<string>();
    for (const s of all) {
      if (!isLimited(s)) continue;
      activeIds.add(s.id);
      if (!needsProbe(s)) continue;
      const stopKey = s.last_activity || 1;
      if (probedStops.get(s.id) === stopKey) continue;
      probedStops.set(s.id, stopKey);
      void probeLimitedSession(s);
    }
    for (const id of probedStops.keys()) {
      if (!activeIds.has(id)) probedStops.delete(id);
    }
  });
}
