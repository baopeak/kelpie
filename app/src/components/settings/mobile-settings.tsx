// Settings → Mobile: the daemon's web app for phones (crates/kelpied/src/mobile.rs). Off by default. A phone pairs with a
// one-time QR code and end-to-end encryption (kelpie-link); the person approves it here by typing the six digits the phone
// shows, and the daemon then asks the OS to verify them (Windows Hello or the password). Raising what a phone may do, resetting
// phone access, keeping unused phones longer and approvals from Telegram ask for that verification too (`mobileSecure`); what the prompt says is the daemon's.
// The page: a summary, one `OptionRow` per option, and the address, certificate, the shared screen's stop hotkey and paired phones under Advanced.
// Revoke all stays outside Advanced: a lost phone is when it is needed, and it must not take a search to find.
// A new setup (the daemon's `new_store`) turns phone access on with the relay and the phone app it hosts, and this network's listeners off; an existing
// one keeps what it had. One Pair a phone button opens the choice of way (Tailscale, the relay's app, this network), each saying what it needs, allows and
// trusts. Then one two-step guide pairs a phone on the hosted app or over Tailscale (install from the page's address, then scan the code), and a browser
// on this network scans a code in the row. Records of one phone paired several ways are listed together (`phoneGroups`, kept by this app only).
import { For, Show, createEffect, createResource, createSignal, onCleanup, onMount } from "solid-js";
import { store } from "../../lib/store";
import { daemon, mobileSecure, onEvent, screenOpenPermission, screenPermissions } from "../../lib/ipc";
import { invoke } from "@tauri-apps/api/core";
import { HOSTED_API, LOCK_API, RELAY_API, SCREEN_API, SCREEN_REMOTE_API, TAILSCALE_API, TAKEOVER_API } from "../../lib/attention";
import { formatRelative, t, errorText } from "../../lib/i18n";
import { isMac } from "../../lib/platform";
import {
  connectionLine, deviceMethodLabel, groupDevices, hostedPairing, hostedReason, hostedTrust, mobileSummary, newSetup, offerNewRoom, optionState, pageKindLabel,
  macPermissionRows, pairMethods, permissionChoices, permissionLabel, screenDoubtedNote, screenMethodRows, screenRemoteShown, screenUsageLine, TURN_CAP_MAX, TURN_CAP_MIN, TURN_CAPS, turnUsageLine, telegramChoice, turnOnAccess, withConnection, withNewerConnections, type ConnectionNews, type MobileRoute, type OptionFacts, type OptionId,
  type PairMethodId, type PhoneGroup,
} from "../../lib/mobile-options";
import { pushChanged, pushRevision, telegramProblems, type PushState, type TelegramMode } from "../../lib/push-config";
import { catalogEntry, entryMatches } from "../../lib/settings-catalog";
import type { MobilePairStart } from "../../lib/types";
import { LoadBar } from "../load-bar";
import { Icon } from "../icons";
import { OptionRow } from "./option-row";
import { Modal } from "../modal";
import { createRelayForm, NewRoomOffer, RelayDetails } from "./mobile-relay-settings";
import { mobileStatus, type Guide, type MobileAudit, type MobileDevice, type MobilePermission, type MobileStatus, type TailscaleStatus } from "./mobile/types";
export type { MobileDevice, MobilePermission, MobileStatus } from "./mobile/types";
export { mobileStatus } from "./mobile/types";
export { MobileApprovals } from "./mobile/approvals";
import { SettingRow, settingsQuery, Toggle } from "./setting-row";
import { confirmDialog } from "../../lib/confirm-dialog";

/** The one thing to do about the state Tailscale is in. */
function tailscaleInstruction(s: TailscaleStatus): string {
  switch (s.state) {
    case "not_installed":
      return t("Tailscale is not installed on this computer. Install it from tailscale.com and sign in, on this computer and on your phone.");
    case "stopped":
      return t("Tailscale is not running on this computer. Start it, then check again.");
    case "needs_login":
      return t("Tailscale is not signed in on this computer. Sign in, then check again.");
    case "https_off":
      return t("Your tailnet does not have HTTPS certificates turned on. Turn on MagicDNS and HTTPS in the DNS page of the Tailscale admin console, then check again.");
    case "unreadable":
      return t("Kelpie could not understand what Tailscale says. Update Tailscale, then check again.");
    case "no_answer":
      return t("Tailscale did not answer in time, and this computer may be busy. Check again in a moment.");
    case "ready":
      switch (s.serve) {
        case "ours":
          return t("Phones with Tailscale on reach this computer at {origin}, from anywhere.", { origin: s.origin ?? "" });
        case "missing":
          return t("The entry in Tailscale Serve was removed, so phones cannot reach this computer through it. Restore it to go on.");
        case "left_behind":
          return t("An entry of Kelpie's is still in Tailscale Serve, leading nowhere, and Tailscale would not remove it. Press Check again to try once more. If it stays, it may be under a name this computer had before: remove it with Tailscale's own tools.");
        case "port_busy":
          return t("Another program took the local port Tailscale Serve forwards to, and Kelpie could not remove its entry, so a phone that opens this address may reach that program. Do not open Kelpie on your phones until this is gone: stop that program, or press Restore to use another port.");
        case "not_listening":
          return t("Phone access is not running, so phones get no answer through Tailscale. Fix what is shown above, then turn phone access off and on, and this on again.");
        case "renamed":
          return t("This computer's Tailscale name changed, and the entry in Tailscale Serve is under the old one, so phones get no answer. Restore it under the new name. Phones must then be paired again: a browser keeps its pairing per address.");
        case "taken":
          return t("Port 8443 of Tailscale Serve is used by something else. Kelpie will not change it: free that port, then check again.");
        case "unknown":
          return t("Kelpie could not read what Tailscale Serve is doing. Update Tailscale, then check again.");
        case "no_answer":
          return t("Tailscale did not answer in time, and this computer may be busy. Check again in a moment.");
        case "off":
          return t("Tailscale is ready. Turn this on to reach this computer from anywhere with Tailscale on.");
      }
  }
}

const DORMANT_DAYS = [30, 90, 180, 0];
const IDLE_SECONDS = [60, 300, 900, 1800, 3600];
/** The rows under Advanced. */
const ADVANCED = ["mobile-lan", "mobile-network", "mobile-tls", "mobile-screen", "mobile-screen-ways", "mobile-devices"];

/** Said by the choice and by the question before it: what approving from Telegram gives up. */
const telegramWarning = () =>
  t("Telegram can read these messages: a bot chat is not end-to-end encrypted. A tap in Telegram asks for no Face ID, and anyone who has this Telegram account can approve. Only requests Kelpie labels low risk get buttons, each for one time and five minutes.");

export function MobileSettings() {
  // The last `mobile.connection` per device, numbered as heard. A full read that started before one of them answers with the daemon's
  // older view, so those that came after its start are laid over the reply.
  let connectionSeq = 0;
  const connectionNews = new Map<string, ConnectionNews>();
  const [status, { refetch, mutate }] = createResource(
    () => store.connected(),
    async () => {
      const started = connectionSeq;
      const s = await mobileStatus().catch(() => null);
      return s && { ...s, devices: withNewerConnections(s.devices, connectionNews, started) };
    },
  );
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [hotkeyError, setHotkeyError] = createSignal<string | null>(null);
  // On a Mac, whether Kelpie may record the screen and control the computer; looked at again when the window comes back from System Settings.
  const [macPermissions, { refetch: checkMacPermissions }] = createResource(() => (isMac ? screenPermissions().catch(() => null) : Promise.resolve(null)));
  const [permissionError, setPermissionError] = createSignal<string | null>(null);
  if (isMac) {
    const onWindowFocus = () => void checkMacPermissions();
    window.addEventListener("focus", onWindowFocus);
    onCleanup(() => window.removeEventListener("focus", onWindowFocus));
  }
  const [qr, setQr] = createSignal<{ url: string; qr: string; until: number; tls: boolean; tailscale?: boolean; hosted?: boolean; passkey?: boolean } | null>(null);
  const [now, setNow] = createSignal(Date.now());
  // The two steps of pairing on the hosted app or over Tailscale: 1 shows the page's address to install from, 2 the code to pair with.
  const [guide, setGuide] = createSignal<Guide | null>(null);
  const guideStep = () => guide()?.step ?? null;
  // The choice of way, open; `preselected` is the one shown first (a new setup's relay), else the recommended one.
  const [chooser, setChooser] = createSignal<{ preselected: PairMethodId | null } | null>(null);
  // A new setup whose relay would not make a room: Tailscale is offered instead.
  const [hostedRefused, setHostedRefused] = createSignal(false);
  // Only while phone access is on and this page is open; looked at again when what the daemon holds changes, or when asked.
  const tailscaleKey = () => (store.connected() && store.daemonApi() >= TAILSCALE_API && (status()?.enabled || status()?.tailscale?.to_remove) ? `${status()!.tailscale?.on}|${status()!.tailscale?.origin}|${status()!.tailscale?.to_remove}` : null);
  const [tailscale, { refetch: checkTailscale }] = createResource(tailscaleKey, () => daemon<TailscaleStatus>("mobile.tailscale_status").catch(() => null));
  // The guide's page and its install QR code (no secret in either): the hosted app while the relay is on, else this computer's Tailscale origin.
  const hostedPage = () => {
    const r = status()?.relay;
    return r?.on && r.hosted?.origin && r.hosted.install_qr ? { origin: r.hosted.origin, qr: r.hosted.install_qr } : null;
  };
  const guidePage = () => {
    if (guide()?.via === "hosted") return hostedPage();
    const ts = tailscale();
    return ts?.origin ? { origin: `https://${ts.origin}`, qr: ts.install_qr ?? "" } : null;
  };
  // What the channels are set to, the same settings as Settings → Notifications. Undefined: not asked yet; null: the daemon could not say.
  const [push, setPush] = createSignal<PushState | null | undefined>(undefined);
  const loadPush = () => daemon<PushState>("notify.get").then((p) => setPush(p), () => setPush(null));
  createEffect(() => {
    pushRevision();
    if (store.connected()) void loadPush();
  });
  // The two steps are about the origin: with it gone they end, and do not come back unasked when it returns.
  createEffect(() => {
    const g = guide();
    if (g && !(g.via === "hosted" ? status.loading : tailscale.loading) && !guidePage()) {
      setGuide(null);
      setQr(null);
    }
  });
  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    const un = onEvent<{ event: string; params?: { change?: string; id?: string; route?: MobileRoute | null } }>("daemon-event", (m) => {
      if (m.event === "mobile.updated" || m.event === "mobile.pair_request" || m.event === "mobile.device_changed") void refetch();
      // A phone connected, went, or changed its way: its row alone changes, with nothing asked of the daemon.
      const id = m.params?.id;
      if (m.event === "mobile.connection" && id) {
        const news = { route: m.params?.route ?? null, since: Date.now(), seq: ++connectionSeq };
        connectionNews.set(id, news);
        mutate((cur) => (cur ? { ...cur, devices: withConnection(cur.devices, id, news.route, news.since) } : cur));
      }
      // A phone turned its alerts on or off, or was removed.
      if (m.event === "mobile.updated") void loadPush();
      // Approvals from Telegram changed on their own: an account was bound, the code ran out, or they stopped.
      if (m.event === "notify.telegram") {
        const change = m.params?.change;
        const shown = bindingOpen();
        // An error (another poller, say) leaves a code be only while the daemon still has it waiting.
        if (change === "error") void daemon<PushState>("notify.get").then(
            (p) => {
              if (!p.telegram?.binding_expires_in) setBinding(null);
            },
            () => {},
          );
        else setBinding(null);
        // Every page that shows these settings reads them again: one sending what it read before would undo the change.
        pushChanged();
        if (change === "bound") store.notify(t("Telegram account bound: it can approve low-risk requests from its chat."), undefined, 8000);
        else if (change === "bind_expired") store.notify(t("The Telegram code was not used in time, so nothing was bound. Choose approvals again for a new code."), undefined, 8000);
        else if (change === "bind_failed") store.notify(t("Nothing was bound with the Telegram code: too many wrong codes, or the settings changed meanwhile. Choose approvals again for a new code."), undefined, 8000);
        // This page dropped its own code when the person chose otherwise here: only a code still shown is news.
        else if (change === "bind_cancelled" && shown) store.notify(t("The Telegram code was cancelled because Telegram's settings changed, so nothing was bound. Choose approvals again for a new code."), undefined, 8000);
      }
      if (m.event === "mobile.device_changed") {
        setQr(null);
        setGuide(null);
      }
    });
    onCleanup(() => {
      clearInterval(timer);
      void un.then((f) => f());
    });
  });
  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      await refetch();
    }
  };
  const enable = (patch: Record<string, unknown> = {}) => run(() => daemon("mobile.enable", patch));
  const facts = (): OptionFacts => ({ api: store.daemonApi(), status: s() ?? null, push: push() ?? null });
  // The switch. A new setup gets the relay with it and the choice of way opens with the relay first once it is on; if the relay would not make a room,
  // it says why and Tailscale is offered.
  const turnOn = async () => {
    const f = facts();
    const fresh = newSetup(f);
    let hosted = false;
    setHostedRefused(false);
    await run(async () => {
      try {
        hosted = (await turnOnAccess(f, { daemon: (m, p) => daemon(m, p), secure: (m, p) => mobileSecure(m, p), status: () => mobileStatus() })) === "hosted";
      } catch (e) {
        if (fresh) setHostedRefused(true);
        throw e;
      }
    });
    // After `run` has read the status again, which has the relay's page now.
    if (hosted) openChooser("relay");
  };
  // Instead of the relay: this network's listeners back on, which Tailscale mode needs running, then Tailscale mode (the person verifies).
  const useTailscaleInstead = () =>
    run(async () => {
      await daemon("mobile.enable", { lan: true });
      setHostedRefused(false);
      await mobileSecure("mobile.set_tailscale", { on: true });
      await checkTailscale();
    });
  const pairBrowser = async () => {
    const ok = await confirmDialog(
      t("Pair a browser on this network? Anyone who can see the code on your screen in the next 2 minutes can try to use it, and you still approve each phone here. Over plain HTTP the page itself could be swapped by someone on this network, so a browser connected that way can only read; it can type over HTTPS or Tailscale."),
    );
    if (!ok) return;
    await run(async () => {
      // The plain pairing, whatever Tailscale is doing: its own address, and its own pairing.
      const r = await daemon<MobilePairStart>("mobile.pair_start", { plain: true });
      setGuide(null);
      setQr({ ...r, until: Date.now() + r.expires_in * 1000 });
    });
  };
  // Step 2 of the guide: a code for the page the guide is about.
  const pairInGuide = () =>
    run(async () => {
      const via = guide()?.via ?? "tailscale";
      // `{}` pairs at the Tailscale origin only while there is one; without it the daemon would pick another page by itself.
      if (via === "tailscale" && !s()?.tailscale?.origin) {
        setQr(null);
        setGuide(null);
        throw new Error(t("Tailscale is not publishing this computer right now, so no code was shown. See what Settings says, then try again."));
      }
      const r = await daemon<MobilePairStart>("mobile.pair_start", via === "hosted" ? { hosted: true } : {});
      // The origin went while this was asked for: a code for another page is one the installed app refuses.
      if (via === "tailscale" && !r.tailscale) {
        setQr(null);
        setGuide(null);
        await checkTailscale();
        throw new Error(t("Tailscale is not publishing this computer right now, so no code was shown. See what Settings says, then try again."));
      }
      if (via === "hosted" && !r.hosted) {
        setQr(null);
        setGuide(null);
        throw new Error(t("The relay's phone app cannot be used right now, so no code was shown. See what Settings says, then try again."));
      }
      setQr({ ...r, until: Date.now() + r.expires_in * 1000 });
      setGuide({ via, step: 2 });
    });
  const openGuide = (via: Guide["via"]) => {
    setError(null);
    setGuide({ via, step: 1 });
  };
  const closeGuide = () => {
    setGuide(null);
    setQr(null);
  };
  const openChooser = (preselected: PairMethodId | null) => {
    setError(null);
    setChooser({ preselected });
  };
  // The way chosen: its own flow, as it always was.
  const choose = (id: PairMethodId) => {
    setChooser(null);
    if (id === "network") void pairBrowser();
    else openGuide(id === "relay" ? "hosted" : "tailscale");
  };
  // A way that cannot be used now: to the row that turns on what it needs.
  const goFix = (row: OptionId) => {
    setChooser(null);
    store.openSettings("mobile", row);
  };
  const setTailscaleMode = (on: boolean) =>
    run(async () => {
      await mobileSecure("mobile.set_tailscale", { on });
      await checkTailscale();
    });
  // What takes protection away asks the person, and is back to what holds now if they did not verify: the status did not change, so nothing else redraws it.
  const setLock = (patch: Partial<NonNullable<MobileStatus["lock"]>>) => run(() => mobileSecure("mobile.set_lock", patch));
  // The same for the screen without Tailscale: the daemon asks the person when it is turned on or a way is added, and nothing when it is turned off.
  const setScreen = (patch: { remote?: boolean; methods?: Partial<NonNullable<MobileStatus["screen"]>["methods"]>; turn_session_mb?: number; turn_day_mb?: number; turn_month_mb?: number }) => run(() => mobileSecure("mobile.set_screen", patch));
  const relay = createRelayForm(run);
  // The phone just removed while the relay was on: a new room is offered, and nothing happens unless the person makes it.
  const [roomOffer, setRoomOffer] = createSignal<string | null>(null);
  // A line of a phone paired several ways names its way too: those lines usually share the phone's name.
  const unpair = async (d: MobileDevice, grouped: boolean) => {
    const question = grouped
      ? t("Unpair “{name}” ({way})? That way is disconnected at once; the phone's other ways stay paired.", { name: d.name, way: deviceMethodLabel(d, s()?.relay) })
      : t("Unpair “{name}”? It is disconnected at once.", { name: d.name });
    if (!(await confirmDialog(question))) return;
    const offer = offerNewRoom(s(), store.daemonApi());
    await run(() => daemon("mobile.revoke", { id: d.id }));
    if (offer && !s()?.devices.some((x) => x.id === d.id)) setRoomOffer(d.name);
  };
  const makeRoom = async () => {
    setRoomOffer(null);
    await relay.recreate();
  };
  const resetLock = (d: MobileDevice) => run(() => mobileSecure("mobile.reset_lock", { id: d.id }));
  const setPermission = (d: MobileDevice, permission: MobilePermission) =>
    run(() => mobileSecure("mobile.set_permission", { id: d.id, permission }));
  // One write after another, each from what the daemon holds then: two quick switches must not undo each other, and everything else in these settings goes back as it was.
  let channelWrites: Promise<unknown> = Promise.resolve();
  const setChannel = (name: "ntfy" | "telegram", on: boolean) => {
    channelWrites = channelWrites.then(() =>
      run(async () => {
        const now = await daemon<PushState>("notify.get");
        now.config[name].enabled = on;
        await daemon("notify.set", { config: now.config });
        pushChanged();
      }),
    );
    return channelWrites;
  };
  // What Telegram carries. Approvals are turned on by binding an account (the verified app, then the person); the code waits here until it is used.
  const [binding, setBinding] = createSignal<{ command: string; until: number } | null>(null);
  const bindingOpen = () => !!binding() && binding()!.until > now();
  const telegram = () => telegramChoice({ api: store.daemonApi(), status: s() ?? null, push: push() ?? null });
  const telegramMode = (): TelegramMode => (bindingOpen() ? "approve_low" : telegram()?.mode ?? "alert");
  // The bound account as Telegram names it, next to its id: a bare number is hard to tell from someone else's.
  const boundAccount = () => {
    const tg = push()?.config.telegram;
    const id = tg?.user_id ?? "";
    return tg?.user_name ? `${tg.user_name} (${id})` : id;
  };
  const setTelegramMode = async (mode: TelegramMode) => {
    if (mode === "approve_low") {
      if (!(await confirmDialog(`${telegramWarning()} ${t("Turn on approvals from Telegram? Kelpie asks you to verify first, then shows a code to send to your bot.")}`))) return;
      await run(async () => {
        const r = await mobileSecure<{ command: string; expires_in: number }>("notify.telegram_bind", {});
        setBinding({ command: r.command, until: Date.now() + r.expires_in * 1000 });
      });
      return;
    }
    setBinding(null);
    channelWrites = channelWrites.then(() =>
      run(async () => {
        const now = await daemon<PushState>("notify.get");
        now.config.telegram.mode = mode;
        // The person chose otherwise: a code shown for approvals binds nothing now. Any other save leaves it be.
        await daemon("notify.set", { config: now.config, end_binding: true });
        pushChanged();
      }),
    );
    await channelWrites;
  };
  const reset = async () => {
    if (!(await confirmDialog(t("Reset phone access? Every paired phone is removed and disconnected, the pairing keys are replaced and phone access turns off."))))
      return;
    await run(() => mobileSecure("mobile.reset", {}));
  };
  const revokeAll = async () => {
    if (!(await confirmDialog(t("Turn off phone access and remove every paired phone? They are disconnected at once and must be paired again."))))
      return;
    await run(() => daemon("mobile.revoke_all"));
  };
  const [audit, setAudit] = createSignal<MobileAudit | null>(null);
  const loadAudit = () => daemon<MobileAudit>("mobile.audit", { limit: 100 }).then(setAudit).catch((e) => setError(errorText(e)));
  const s = () => status();
  // "Could not be saved" holds only until it could be: that is the daemon's to say, and it says so in its status.
  const shownError = () => (error()?.includes("could not be saved") ? s()?.error : error() ?? s()?.error);
  const deviceName = (id: string) => s()?.devices.find((d) => d.id === id)?.name ?? id;
  const hasAccess = () => !!s() && (s()!.enabled || s()!.devices.length > 0 || (s()!.legacy ?? []).length > 0);
  const option = (id: OptionId) => optionState(id, facts());
  // The screen without Tailscale is on: a phone on the hosted app may then be given control, and it means the screen only.
  const screenRemoteOn = () => store.daemonApi() >= SCREEN_REMOTE_API && !!s()?.screen?.remote;
  const trust = () => (store.daemonApi() >= HOSTED_API && s()?.relay ? hostedTrust(s()!.relay!) : null);
  const summary = () => mobileSummary(s()!, push() ?? null);
  const alertsOn = () => {
    const n = push()?.webpush?.devices ?? 0;
    return n === 0 ? t("Off") : n === 1 ? t("On for 1 phone") : t("On for {n} phones", { n });
  };
  // A paired device's parts, the same for a phone of its own and for each way of a phone paired several ways.
  const stateLine = (d: MobileDevice) =>
    d.state === "unverified"
      ? t("Its record was changed outside Kelpie: pair it again.")
      : d.state === "unchecked"
        ? t("Kelpie cannot read the key that checks this record right now. It will check again; the phone stays paired.")
        : null;
  const deviceNotes = (d: MobileDevice) => (
    <>
      <Show when={d.push}> · {t("alerts on")}</Show>
      <Show when={d.passkey}> · {t("app lock set up")}</Show>
      <Show when={d.lock_reset}> · {t("may set up a passkey")}</Show>
      <Show when={d.kind === "pwa" && d.secure_origin && !d.may_control && d.page_kind !== "hosted" && store.daemonApi() >= TAKEOVER_API}> · {t("may take control once its app lock is set up and on")}</Show>
    </>
  );
  const deviceControls = (d: MobileDevice, grouped: boolean) => (
    <>
      <Show when={d.state === "ok"}>
        <select class="text-input" data-permission value={d.permission} disabled={busy()} onChange={(e) => void setPermission(d, e.currentTarget.value as MobilePermission)}>
          <For each={permissionChoices(d, store.daemonApi(), screenRemoteOn())}>{(p) => <option value={p}>{permissionLabel(p, d, screenRemoteOn())}</option>}</For>
        </select>
      </Show>
      <Show when={d.state === "ok" && d.secure_origin && store.daemonApi() >= LOCK_API}>
        <button class="btn" data-reset-lock disabled={busy()} onClick={() => void resetLock(d)}>{t("Reset this phone's lock")}</button>
      </Show>
      <button class="btn" onClick={() => void unpair(d, grouped)}>{t("Unpair")}</button>
    </>
  );
  /** A phone paired several ways, by the names its records have (usually one). */
  const phoneName = (g: PhoneGroup) => [...new Set(g.devices.map((d) => d.name))].join(" / ");
  const query = () => settingsQuery().trim();
  const advancedMatches = () => ADVANCED.some((id) => entryMatches(catalogEntry(id)!, query()));
  // Advanced opens by itself for what would otherwise be out of sight: a search or a link that leads into it, or a phone that must be paired again.
  const advancedForced = () => (!!query() && advancedMatches()) || ADVANCED.includes(store.settingsItem() ?? "") || !!s()?.legacy?.length || !!s()?.devices.some((d) => d.state !== "ok");
  const [advancedWanted, setAdvancedWanted] = createSignal(false);
  const advancedOpen = () => advancedWanted() || advancedForced();
  let advanced: HTMLDetailsElement | undefined;
  const showPhones = () => {
    setAdvancedWanted(true);
    queueMicrotask(() => advanced?.scrollIntoView({ block: "start" }));
  };
  return (
    <>
      <LoadBar when={busy()} />
      <Show when={s() && !query()}>
        <div class="mobile-summary" data-mobile-summary>
          <div data-summary-reach>{summary().reach}</div>
          <div data-summary-lock>{summary().lock}</div>
          <Show when={summary().alerts}><div data-summary-alerts>{summary().alerts}</div></Show>
          <div data-summary-phones>
            {summary().phones}
            {" "}
            <Show when={s()!.devices.length || s()!.legacy?.length}><button class="link-btn" data-summary-show-phones onClick={showPhones}>{t("Show them")}</button></Show>
          </div>
        </div>
      </Show>
      <OptionRow id="mobile-access" state={option("mobile-access")} onChange={(on) => void (on ? turnOn() : run(() => daemon("mobile.disable")))} />
      <Show when={shownError()}><div class="form-note error">{errorText(shownError())}</div></Show>
      <Show when={hostedRefused() && s()?.enabled && !s()!.relay?.on}>
        <div class="form-note warn-note" data-hosted-refused>
          {t("The relay did not make this computer's room, so phones cannot reach it yet. Try the relay's switch again later, or use Tailscale: it needs Tailscale on this computer and on the phone, and turns this network's listeners back on.")}
          {" "}
          <button class="btn" data-use-tailscale disabled={busy()} onClick={() => void useTailscaleInstead()}>{t("Use Tailscale instead")}</button>
        </div>
      </Show>
      <Show when={s()?.store_error}>
        <div class="form-note error" data-store-error>
          {t("The phone access settings could not be read ({error}). A copy was kept next to them; phone access stays off until you reset it.", { error: s()!.store_error! })}
          {" "}
          <button class="btn danger" disabled={busy()} onClick={() => void reset()}>{t("Reset phone access")}</button>
        </div>
      </Show>
      <Show when={hasAccess() && !s()!.store_error && (!query() || advancedMatches())}>
        <div class="inline-fields" style={{ "margin-top": "8px" }}>
          <button class="btn danger" data-revoke-all onClick={() => void revokeAll()}>{t("Turn off phone access and revoke all")}</button>
        </div>
      </Show>
      <Show when={s()}>
        <OptionRow id="mobile-hosted" state={option("mobile-hosted")} control={
          <span class="muted-inline" data-hosted-ready>{hostedPairing(facts()) ? t("Ready: choose it in Pair a phone") : ""}</span>
        }>
          <Show when={store.daemonApi() >= HOSTED_API && s()!.relay?.on && hostedReason(s()!.relay!)}>
            <div class="muted-inline" data-hosted-reason>{errorText(hostedReason(s()!.relay!))}</div>
          </Show>
          <Show when={hostedPairing(facts()) && !s()!.app}>
            <div class="form-note warn-note">{t("This window is not the installed Kelpie app, so it cannot approve phones or raise what they may do.")}</div>
          </Show>
          <Show when={trust()}>
            <details class="relay-sees" data-hosted-trust>
              <summary>{t("What this trusts")}</summary>
              <div class="form-note">{trust()}</div>
            </details>
          </Show>
        </OptionRow>
        <OptionRow id="mobile-tailscale" state={option("mobile-tailscale")} onChange={(on) => void setTailscaleMode(on)}>
          <Show when={store.daemonApi() >= TAILSCALE_API}>
            <Show when={s()!.enabled} fallback={
              <Show when={s()!.tailscale?.to_remove}>
                <Show when={tailscale()} fallback={<div class="form-note warn-note" data-tailscale-to-remove>{t("An entry of Kelpie's is still in Tailscale Serve, leading nowhere. Kelpie removes it once Tailscale answers: start Tailscale, then check again.")}</div>}>
                  <div class="form-note warn-note" data-tailscale-to-remove data-tailscale-serve={tailscale()!.serve}>{tailscale()!.state === "ready" ? tailscaleInstruction(tailscale()!) : t("An entry of Kelpie's is still in Tailscale Serve, leading nowhere. Kelpie removes it once Tailscale answers: start Tailscale, then check again.")}</div>
                </Show>
                <button class="btn" data-tailscale-check disabled={tailscale.loading} onClick={() => void checkTailscale()}>{t("Check again")}</button>
              </Show>
            }>
              <div class="inline-fields" style={{ "align-items": "center" }}>
                <button class="btn" data-tailscale-check disabled={tailscale.loading} onClick={() => void checkTailscale()}>{t("Check again")}</button>
                <Show when={s()!.running && (tailscale()?.serve === "missing" || tailscale()?.serve === "port_busy" || tailscale()?.serve === "renamed")}>
                  <button class="btn primary" data-tailscale-restore disabled={busy()} onClick={() => void setTailscaleMode(true)}>{t("Restore")}</button>
                </Show>
                <Show when={tailscale()?.serve === "left_behind"}>
                  <button class="btn primary" data-tailscale-remove disabled={busy()} onClick={() => void setTailscaleMode(false)}>{t("Remove")}</button>
                </Show>
              </div>
              <Show when={tailscale()}>
                <div class="muted-inline" data-tailscale-state={tailscale()!.state} data-tailscale-serve={tailscale()!.serve}>{tailscaleInstruction(tailscale()!)}</div>
              </Show>
              <Show when={s()!.tailscale?.to_remove && !["left_behind", "port_busy"].includes(tailscale()?.serve ?? "")}>
                <div class="form-note warn-note" data-tailscale-to-remove>{t("An entry of Kelpie's is still in Tailscale Serve, leading nowhere. Kelpie removes it once Tailscale answers: start Tailscale, then check again.")}</div>
              </Show>
            </Show>
          </Show>
        </OptionRow>
        <OptionRow id="mobile-relay" state={option("mobile-relay")} onChange={(on) => void relay.turn(on, s()!.relay)}>
          <Show when={store.daemonApi() >= RELAY_API && s()!.relay}>
            <RelayDetails status={s()!.relay!} form={relay} busy={busy()} api={store.daemonApi()} />
          </Show>
        </OptionRow>
      </Show>
      <Show when={s()?.enabled}>
        <Show when={guideStep() && guidePage()}>
          <Modal onClose={closeGuide} backdropCloses={false} escapeCloses={false}
            overlay={{ "data-pair-guide": guideStep(), "data-guide-via": guide()!.via, "data-tailscale-guide": guide()!.via === "tailscale" ? guideStep() : undefined, "data-hosted-guide": guide()!.via === "hosted" ? guideStep() : undefined }}
            box={{ style: { width: "560px" } }}>
              <Show when={guideStep() === 1} fallback={
                <>
                  <h2>{t("Step 2: Pair")}</h2>
                  <Show when={qr() && qr()!.until > now()} fallback={
                    <>
                      <div style={{ color: "var(--text-dim)" }}>{t("The code expired. Show a new one.")}</div>
                      <button class="btn primary" disabled={busy()} onClick={() => void pairInGuide()}>{t("Show a new code")}</button>
                    </>
                  }>
                    <div class="mobile-qr">
                      <div class="mobile-qr-code" innerHTML={qr()!.qr} data-link={qr()!.url} />
                      <div>
                        <div>{t("In the installed Kelpie app press Scan the code, and point it at this. The app then shows six digits: type them here when Kelpie asks.")}</div>
                        <div class="muted-inline">{t("The code works once and expires in {n} s.", { n: Math.max(0, Math.round((qr()!.until - now()) / 1000)) })}</div>
                        <button class="btn" data-copy-pair-link onClick={() => void navigator.clipboard?.writeText(qr()!.url)}>{t("Copy the link, to paste it on the phone")}</button>
                      </div>
                    </div>
                  </Show>
                </>
              }>
                <h2>{t("Step 1: Install")}</h2>
                <div class="mobile-qr">
                  <div class="mobile-qr-code" innerHTML={guidePage()!.qr} data-install-link={`${guidePage()!.origin}/`} />
                  <div>
                    <Show when={guide()!.via === "hosted"} fallback={
                      <>
                        <div>{t("Turn on Tailscale on your phone and scan this with its camera. The page shows how to install Kelpie on the phone; then open it from the Home Screen.")}</div>
                        <div class="muted-inline">{t("This code holds no secret. The very first visit can take up to a minute while Tailscale gets its certificate.")}</div>
                      </>
                    }>
                      <div>{t("Scan this with the phone's camera. The page shows how to install Kelpie on the phone; then open it from the Home Screen.")}</div>
                      <div class="muted-inline">{t("This code holds no secret. The app comes from the relay: see What this trusts, under Hosted phone app.")}</div>
                    </Show>
                    <div class="mono mobile-qr-url">{`${guidePage()!.origin}/`}</div>
                    <button class="btn primary" data-guide-next disabled={busy()} onClick={() => void pairInGuide()}>{guide()!.via === "hosted" ? t("Already installed: Step 2") : t("Installed: Step 2")}</button>
                  </div>
                </div>
              </Show>
              <Show when={error()}><div class="form-note error" data-guide-error>{errorText(error())}</div></Show>
              <div class="footer"><span style={{ flex: 1 }} /><button class="btn" data-guide-close onClick={closeGuide}>{t("Close")}</button></div>
          </Modal>
        </Show>
        <Show when={chooser()}>
          <Modal onClose={() => setChooser(null)} backdropCloses={false} escapeCloses={false} overlay={{ "data-pair-chooser": true }} box={{ style: { width: "640px" } }}>
              <h2>{t("Pair a phone")}</h2>
              <div style={{ color: "var(--text-dim)" }}>{t("Choose how the phone connects. Each way is a pairing of its own: you can add another way later, and remove one without the others.")}</div>
              <div class="pair-methods">
                <For each={pairMethods(facts())}>
                  {(m) => {
                    const first = () => (chooser()?.preselected ?? null) === m.id || (!chooser()?.preselected && m.recommended);
                    return (
                      <div class="pair-method" classList={{ first: first() }} data-pair-method={m.id} data-available={String(m.available)} data-recommended={m.recommended ? "" : undefined} data-preselected={chooser()?.preselected === m.id ? "" : undefined}>
                        <div class="pair-method-head">
                          <b>{m.label}</b>
                          <Show when={m.recommended}><span class="chip" data-pair-recommended>{t("Recommended")}</span></Show>
                        </div>
                        <dl class="option-lines">
                          <div data-pair-needs><dt>{t("Needs")}</dt><dd>{m.needs}</dd></div>
                          <div data-pair-allows><dt>{t("Allows")}</dt><dd>{m.allows}</dd></div>
                          <div data-pair-trusts><dt>{t("Trusts")}</dt><dd>{m.trusts}</dd></div>
                        </dl>
                        <Show when={m.available} fallback={
                          <div class="inline-fields" style={{ "align-items": "center" }}>
                            <span class="muted-inline" data-pair-why>{m.why}</span>
                            <Show when={m.fix}><button class="btn" data-pair-fix={m.id} onClick={() => goFix(m.fix!.row)}>{m.fix!.label}</button></Show>
                          </div>
                        }>
                          <div class="inline-fields" style={{ "align-items": "center" }}>
                            <span class="muted-inline" data-pair-ready>{t("Available now.")}</span>
                            <button class={first() ? "btn primary" : "btn"} disabled={busy()} onClick={() => choose(m.id)}
                              data-tailscale-pair={m.id === "tailscale" ? "" : undefined} data-hosted-pair={m.id === "relay" ? "" : undefined} data-plain-pair={m.id === "network" ? "" : undefined}>
                              {t("Pair this way")}
                            </button>
                          </div>
                        </Show>
                      </div>
                    );
                  }}
                </For>
              </div>
              <div class="footer"><span style={{ flex: 1 }} /><button class="btn" data-pair-close onClick={() => setChooser(null)}>{t("Close")}</button></div>
          </Modal>
        </Show>
        <SettingRow id="mobile-pair" wide>
          <Show when={!s()!.app}>
            <div class="form-note warn-note">{t("This window is not the installed Kelpie app, so it cannot approve phones or raise what they may do.")}</div>
          </Show>
          <Show when={qr() && !guideStep() && qr()!.until > now()} fallback={
            <button class="btn primary" data-pair-open disabled={busy()} onClick={() => openChooser(null)}><Icon name="plus" size={13} /> {t("Pair a phone")}</button>
          }>
            <div class="mobile-qr">
              <div class="mobile-qr-code" innerHTML={qr()!.qr} data-link={qr()!.url} />
              <div>
                <div>{t("Scan with the phone's camera. The phone then shows six digits: type them here when Kelpie asks.")}</div>
                <div class="muted-inline">{t("The code works once and expires in {n} s.", { n: Math.max(0, Math.round((qr()!.until - now()) / 1000)) })}</div>
                <Show when={!qr()!.tls}><div class="form-note warn-note">{t("Plain HTTP: a browser paired this way can only read. With the app lock off, it can type over a Tailscale address.")}</div></Show>
                <Show when={qr()!.tls && qr()!.passkey === false}><div class="form-note warn-note" data-pair-no-passkey>{t("This address is a number, and a passkey needs a name, so a phone paired here can only read while the app lock is on.")}</div></Show>
                <div class="mono mobile-qr-url">{qr()!.url.split("#")[0]}</div>
                <button class="btn" onClick={() => setQr(null)}>{t("Cancel")}</button>
              </div>
            </div>
          </Show>
        </SettingRow>
      </Show>
      <Show when={s()}>
        <Show when={push() !== undefined}>
          <OptionRow id="mobile-webpush" state={option("mobile-webpush")} control={<span class="muted-inline" data-webpush-state>{alertsOn()}</span>}>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-webpush")}>{t("Send a test alert: Settings → Notifications")}</button>
          </OptionRow>
        </Show>
        <OptionRow id="mobile-lock" state={option("mobile-lock")} onChange={(on) => void setLock({ on })}>
          <Show when={store.daemonApi() >= HOSTED_API}><div class="muted-inline" data-lock-hosted>{t("Phones paired on the hosted app always use the lock, even with this off.")}</div></Show>
        </OptionRow>
        <OptionRow id="mobile-lock-idle" state={option("mobile-lock-idle")} control={
          <select class="text-input" data-lock-idle value={s()!.lock?.idle_s} disabled={busy() || !!option("mobile-lock-idle").disabled} onChange={(e) => {
            const select = e.currentTarget;
            void setLock({ idle_s: +select.value }).then(() => { select.value = String(s()?.lock?.idle_s ?? select.value); });
          }}>
            <For each={IDLE_SECONDS}>{(n) => <option value={n}>{t("{n} min idle", { n: n / 60 })}</option>}</For>
          </select>
        } />
        <OptionRow id="mobile-lock-recheck" state={option("mobile-lock-recheck")} onChange={(recheck) => void setLock({ recheck })} />
        <OptionRow id="mobile-lock-plain" state={option("mobile-lock-plain")} onChange={(plain_read) => void setLock({ plain_read })} />
        <Show when={screenRemoteShown(store.daemonApi())}>
          <OptionRow id="mobile-screen-remote" state={option("mobile-screen-remote")} onChange={(remote) => void setScreen({ remote })}>
            <Show when={screenDoubtedNote(facts())}>{(note) => <div class="form-note warn-note" data-screen-doubted>{note()}</div>}</Show>
          </OptionRow>
        </Show>
        <Show when={push() !== undefined}>
          <OptionRow id="mobile-ntfy" state={option("mobile-ntfy")} onChange={(on) => void setChannel("ntfy", on)}>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-ntfy")}>{t("Server, topic and token: Settings → Notifications")}</button>
          </OptionRow>
          <OptionRow id="mobile-telegram" state={option("mobile-telegram")} onChange={(on) => void setChannel("telegram", on)}>
            <For each={push() ? telegramProblems(push()!.config, push()!.secrets) : []}>{(p) => <div class="form-note warn-note" data-telegram-problem>{p}</div>}</For>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-telegram")}>{t("Bot token and chat id: Settings → Notifications")}</button>
            <Show when={telegram()}>
              <div class="inline-fields" style={{ "align-items": "center" }}>
                <span>{t("Telegram gets")}</span>
                <select class="text-input" data-telegram-mode value={telegramMode()} disabled={busy()} onChange={(e) => {
                  const select = e.currentTarget;
                  // Back to what holds now when the person did not go on (nothing else redraws it then).
                  void setTelegramMode(select.value as TelegramMode).then(() => { select.value = telegramMode(); });
                }}>
                  <option value="alert">{t("Alerts only")}</option>
                  <option value="alert_link">{t("Alerts with a link")}</option>
                  <option value="approve_low" disabled={!!telegram()!.approveBlocked && telegramMode() !== "approve_low"}>{t("Alerts with a link, and approvals of low-risk requests")}</option>
                </select>
              </div>
              <Show when={telegram()!.approveBlocked && telegramMode() !== "approve_low"}><div class="muted-inline" data-telegram-approve-blocked>{telegram()!.approveBlocked}</div></Show>
              <Show when={telegramMode() !== "alert"}>
                <div class="form-note" data-telegram-link-note>{t("The link holds this computer's name or address on your network, which Telegram sees. Telegram does not open it, and it holds no code or token.")}</div>
              </Show>
              <Show when={telegramMode() === "approve_low"}><div class="form-note warn-note" data-telegram-warning>{telegramWarning()}</div></Show>
              <Show when={bindingOpen()}>
                <div class="form-note" data-telegram-bind>
                  {t("From the Telegram account that will approve, send this within {n} s in the chat set in Settings → Notifications (your chat with the bot, or the group):", { n: Math.max(0, Math.round((binding()!.until - now()) / 1000)) })}
                  {" "}
                  <span class="mono" data-telegram-bind-command>{binding()!.command}</span>
                  {" "}
                  <button class="btn mini" data-telegram-bind-copy onClick={() => void navigator.clipboard?.writeText(binding()!.command)}>{t("Copy")}</button>
                </div>
              </Show>
              <Show when={push()?.telegram?.approving && !bindingOpen()}>
                <div class="muted-inline" data-telegram-bound>{t("Approvals are on for Telegram account {user} in chat {chat}. Presses from anyone else do nothing.", { user: boundAccount(), chat: push()!.config.telegram.chat_id })}</div>
              </Show>
              <Show when={push()?.telegram?.error}><div class="form-note error" data-telegram-error>{errorText(push()!.telegram!.error)}</div></Show>
            </Show>
          </OptionRow>
        </Show>
      </Show>
      <Show when={s() && (!query() || advancedMatches())}>
        <details class="option-advanced" ref={advanced} data-mobile-advanced open={advancedOpen()} onToggle={(e) => {
          // Held open while something under it must be seen: the page's state and the element stay the same.
          if (advancedForced()) e.currentTarget.open = true;
          else setAdvancedWanted(e.currentTarget.open);
        }}>
          <summary>{t("Advanced: address, certificate, screen and paired phones")}</summary>
          <OptionRow id="mobile-lan" state={option("mobile-lan")} onChange={(lan) => void enable({ lan })} />
          <Show when={s()!.enabled}>
            <SettingRow id="mobile-network" wide>
              <div class="inline-fields">
                <select class="text-input" value={s()!.ip ?? ""} disabled={busy()} onChange={(e) => void enable({ ip: e.currentTarget.value })}>
                  <option value="">{t("Every private and Tailscale address")}</option>
                  <For each={s()!.ips}>{(a) => <option value={a.ip}>{a.ip} ({a.name})</option>}</For>
                  <Show when={s()!.ip && !s()!.ips.some((a) => a.ip === s()!.ip)}><option value={s()!.ip!}>{s()!.ip}</option></Show>
                </select>
                <input class="text-input" type="number" min="1024" max="65535" style={{ width: "100px" }} value={s()!.port} disabled={busy()}
                  onChange={(e) => void enable({ port: +e.currentTarget.value })} />
              </div>
              <For each={s()!.urls ?? []}>{(u) => <div class="mono mobile-url">{u}</div>}</For>
              <Show when={!s()!.tls}>
                <div class="form-note warn-note">{t("Plain HTTP: what phones see and send is still end-to-end encrypted, but a browser page served this way could be swapped by someone on the network, so browsers connected over plain HTTP can only read. With the app lock off, one on a Tailscale address can type.")}</div>
              </Show>
            </SettingRow>
            <SettingRow id="mobile-tls" wide>
              <div class="inline-fields">
                <input class="text-input mono" placeholder={t("certificate (.crt / .pem)")} value={s()!.cert ?? ""} onChange={(e) => void enable({ cert: e.currentTarget.value })} />
                <input class="text-input mono" placeholder={t("private key (.key / .pem)")} value={s()!.key ?? ""} onChange={(e) => void enable({ key: e.currentTarget.value })} />
              </div>
            </SettingRow>
          </Show>
          <Show when={store.daemonApi() >= SCREEN_API}>
            <SettingRow id="mobile-screen" wide>
              <div class="inline-fields" style={{ "align-items": "center" }}>
                <span>{t("Stop hotkey")}</span>
                <input class="text-input mono" data-screen-hotkey style={{ width: "180px" }} value={store.state.settings.screenStopHotkey} onChange={(e) => {
                  const input = e.currentTarget;
                  const hotkey = input.value.trim();
                  // The app checks it as the helper will: two modifiers, one of them Ctrl or Alt.
                  void invoke("screen_prefs", { hotkey, tiles: store.state.settings.screenCrispText })
                    .then(() => store.setSettings({ screenStopHotkey: hotkey }))
                    .catch((err) => { setHotkeyError(errorText(err)); input.value = store.state.settings.screenStopHotkey; });
                }} onInput={() => setHotkeyError(null)} />
                <Toggle on={store.state.settings.screenCrispText} label={t("Crisp text")} onChange={(on) => store.setSettings({ screenCrispText: on })} />
              </div>
              <Show when={hotkeyError()}><div class="form-note error">{hotkeyError()}</div></Show>
              <Show when={macPermissions()}>
                {(p) => (
                  <div data-mac-permissions>
                    <For each={macPermissionRows(p())}>
                      {(row) => (
                        <div class="inline-fields" style={{ "align-items": "center" }} data-mac-permission={row.id} data-allowed={row.allowed ? "yes" : "no"}>
                          <span><strong>{row.label}</strong>: {row.allowed ? t("Allowed") : t("Not allowed")}</span>
                          <Show when={!row.allowed}>
                            <button class="btn" onClick={() => { setPermissionError(null); void screenOpenPermission(row.id).catch((err) => setPermissionError(errorText(err))); }}>{t("Open System Settings")}</button>
                          </Show>
                          <span class="muted-inline">{row.what}</span>
                        </div>
                      )}
                    </For>
                    <Show when={!p().screen}><div class="form-note">{t("After allowing Screen Recording, quit Kelpie and open it again: macOS applies it from the next start.")}</div></Show>
                    <Show when={permissionError()}><div class="form-note error">{permissionError()}</div></Show>
                  </div>
                )}
              </Show>
            </SettingRow>
          </Show>
          <Show when={screenRemoteShown(store.daemonApi()) && s()!.screen}>
            <SettingRow id="mobile-screen-ways" wide>
              <For each={screenMethodRows(facts())}>
                {(m) => (
                  <div data-screen-method={m.id}>
                    <label class="inline-fields" style={{ "align-items": "center" }}>
                      <input type="checkbox" checked={m.on} disabled={busy() || !!m.disabled} onChange={(e) => {
                        const box = e.currentTarget;
                        // Back to what holds now when the person did not verify (the status did not change, so nothing else redraws it).
                        void setScreen({ methods: { [m.id]: box.checked } }).then(() => { box.checked = s()?.screen?.methods[m.id] !== false; });
                      }} />
                      <span>{m.label}</span>
                    </label>
                    <Show when={m.note}><div class="muted-inline" data-screen-method-note>{m.note}</div></Show>
                  </div>
                )}
              </For>
              <Show when={option("mobile-screen-remote").disabled}><div class="form-note warn-note" data-screen-ways-disabled>{option("mobile-screen-remote").disabled}</div></Show>
              <div class="muted-inline" data-screen-usage>{screenUsageLine(s()!.screen)}</div>
              <Show when={turnUsageLine(s()!.screen)}>
                <div class="muted-inline" data-turn-usage>{turnUsageLine(s()!.screen)}</div>
                <div class="inline-fields" data-turn-caps>
                  <For each={TURN_CAPS}>
                    {(cap) => (
                      <label class="inline-fields" style={{ "align-items": "center" }}>
                        <span>{cap.label()}</span>
                        <input class="field" type="number" min={TURN_CAP_MIN} max={TURN_CAP_MAX} style={{ width: "7em" }} value={s()?.screen?.[cap.key] ?? ""} disabled={busy()} onChange={(e) => {
                          const box = e.currentTarget;
                          const mb = Math.round(Number(box.value));
                          // Back to what holds now when the number is out of bounds or the person did not verify a higher cap.
                          if (!Number.isFinite(mb) || mb < TURN_CAP_MIN || mb > TURN_CAP_MAX) box.value = String(s()?.screen?.[cap.key] ?? "");
                          else void setScreen({ [cap.key]: mb }).then(() => { box.value = String(s()?.screen?.[cap.key] ?? ""); });
                        }} />
                      </label>
                    )}
                  </For>
                </div>
              </Show>
              <div class="muted-inline">{t("Turning a way on asks you to verify first.")}</div>
            </SettingRow>
          </Show>
          <SettingRow id="mobile-devices" wide>
            <Show when={roomOffer()}>
              <NewRoomOffer name={roomOffer()!} busy={busy()} onMake={() => void makeRoom()} onSkip={() => setRoomOffer(null)} />
            </Show>
            <div class="saved-layouts">
              <For each={groupDevices(s()!.devices, store.state.settings.phoneGroups ?? {})} fallback={<div class="muted-inline">{t("No paired devices.")}</div>}>
                {(g) => (
                  <Show when={g.group} fallback={
                    <div class="saved-layout" data-device={g.devices[0].id} data-state={g.devices[0].state} data-connection={g.devices[0].connection?.route ?? "none"}>
                      <Icon name="server" size={16} />
                      <div class="saved-layout-main">
                        <div>{g.devices[0].name} <Show when={pageKindLabel(g.devices[0].page_kind)}><span class="chip" data-page-kind={g.devices[0].page_kind}>{pageKindLabel(g.devices[0].page_kind)}</span> </Show><span class="muted-inline">· {g.devices[0].kind === "app" ? t("Kelpie app") : t("Browser")}{deviceNotes(g.devices[0])}</span></div>
                        <div class="muted-inline" style={{ "font-size": "11.5px" }} data-device-line>
                          {stateLine(g.devices[0]) ?? (g.devices[0].connection
                            ? t("paired {when} · {connection}", { when: formatRelative(g.devices[0].created_at), connection: connectionLine(g.devices[0].connection) })
                            : t("paired {when} · last seen {seen}", { when: formatRelative(g.devices[0].created_at), seen: formatRelative(g.devices[0].last_seen) }))}
                        </div>
                      </div>
                      {deviceControls(g.devices[0], false)}
                    </div>
                  }>
                    <div class="phone-group" data-phone-group={g.group!}>
                      <div class="phone-group-head"><Icon name="server" size={16} /> {phoneName(g)} <span class="muted-inline">· {t("one phone, paired {n} ways", { n: g.devices.length })}</span></div>
                      <For each={g.devices}>
                        {(d) => (
                          <div class="saved-layout" data-device={d.id} data-state={d.state} data-connection={d.connection?.route ?? "none"}>
                            <div class="saved-layout-main">
                              <div data-device-way>{deviceMethodLabel(d, s()!.relay)} <span class="muted-inline">· {stateLine(d) ?? (d.connection ? connectionLine(d.connection) : t("last seen {seen}", { seen: formatRelative(d.last_seen) }))}{deviceNotes(d)}</span></div>
                            </div>
                            {deviceControls(d, true)}
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>
                )}
              </For>
              <For each={s()!.legacy ?? []}>
                {(d) => (
                  <div class="saved-layout" data-legacy={d.id}>
                    <Icon name="server" size={16} />
                    <div class="saved-layout-main">
                      <div>{d.name}</div>
                      <div class="muted-inline" style={{ "font-size": "11.5px" }}>{t("Paired before end-to-end encryption: pair it again.")}</div>
                    </div>
                    <button class="btn" onClick={() => void run(() => daemon("mobile.revoke", { id: d.id }))}>{t("Remove")}</button>
                  </div>
                )}
              </For>
            </div>
            <Show when={hasAccess() && !s()!.store_error}>
              <div class="inline-fields" style={{ "margin-top": "8px" }}>
                <button class="btn danger" disabled={busy()} onClick={() => void reset()}>{t("Reset phone access")}</button>
              </div>
            </Show>
            <div class="inline-fields" style={{ "margin-top": "8px", "align-items": "center" }}>
              <span>{t("Remove phones not seen for")}</span>
              <select class="text-input" data-dormant value={s()!.dormant_days} disabled={busy()} onChange={(e) => {
                const select = e.currentTarget;
                const dormant_days = +select.value;
                // Back to what holds now when the person did not verify (the status did not change, so nothing else redraws it).
                void run(() => mobileSecure("mobile.set_options", { dormant_days })).then(() => { select.value = String(s()?.dormant_days ?? dormant_days); });
              }}>
                <For each={DORMANT_DAYS}>{(n) => <option value={n}>{n === 0 ? t("Never remove") : t("{n} days", { n })}</option>}</For>
                <Show when={!DORMANT_DAYS.includes(s()!.dormant_days)}><option value={s()!.dormant_days}>{t("{n} days", { n: s()!.dormant_days })}</option></Show>
              </select>
            </div>
            <details style={{ "margin-top": "8px" }} data-audit onToggle={(e) => e.currentTarget.open && void loadAudit()}>
              <summary>{t("What phones did")}</summary>
              <Show when={audit() && !audit()!.intact}>
                <div class="form-note error" data-audit-broken>{t("This log was edited or damaged, so it cannot be fully trusted.")}</div>
              </Show>
              <For each={audit()?.entries ?? []} fallback={<div class="muted-inline">{t("Nothing yet.")}</div>}>
                {(a) => (
                  <div class="muted-inline" style={{ "font-size": "11.5px" }} data-audit-entry>
                    {formatRelative(a.at)} · {a.device === "-" ? "Kelpie" : deviceName(a.device)} · <span class="mono">{a.action}</span>{a.summary ? ` · ${a.summary}` : ""}
                  </div>
                )}
              </For>
            </details>
          </SettingRow>
        </details>
      </Show>
    </>
  );
}
