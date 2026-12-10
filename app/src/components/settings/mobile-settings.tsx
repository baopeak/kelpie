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
import { createEffect, createResource, createSignal, onCleanup, onMount } from "solid-js";
import { store } from "../../lib/store";
import { daemon, mobileSecure, onEvent, screenPermissions } from "../../lib/ipc";
import { HOSTED_API, SCREEN_REMOTE_API, TAILSCALE_API } from "../../lib/attention";
import { t, errorText } from "../../lib/i18n";
import { isMac } from "../../lib/platform";
import {
  controlCalls, controlQuestion, deviceMethodLabel, hostedTrust, mobileSummary, newSetup, offerNewRoom, optionState, telegramChoice, turnOnAccess, withConnection, withNewerConnections, type ConnectionNews, type MobileRoute, type OptionFacts, type OptionId,
  type PairMethodId,
} from "../../lib/mobile-options";
import { pushChanged, pushRevision, type PushState, type TelegramMode } from "../../lib/push-config";
import { catalogEntry, entryMatches } from "../../lib/settings-catalog";
import type { MobilePairStart } from "../../lib/types";
import { LoadBar } from "../load-bar";
import { createRelayForm } from "./mobile-relay-settings";
import { mobileStatus, type Guide, type MobileAudit, type MobileDevice, type MobilePermission, type MobileStatus, type PairingQr, type TailscaleStatus } from "./mobile/types";
export type { MobileDevice, MobilePermission, MobileStatus } from "./mobile/types";
export { MobileApprovals } from "./mobile/approvals";
import { MobileAccess } from "./mobile/access";
import { MobilePairing } from "./mobile/pairing";
import { MobileNotifications } from "./mobile/notifications";
import { MobileAdvanced } from "./mobile/advanced";
import { settingsQuery } from "./setting-row";
import { confirmDialog } from "../../lib/confirm-dialog";
import { shownName } from "../../lib/identity-mask";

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
  const [qr, setQr] = createSignal<PairingQr | null>(null);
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
    // After `run` has read the status again, which has the relay's page now. The question about the screen comes first: the chooser would cover it.
    if (hosted && controlQuestion(facts())) setChooserAfterAnswer(true);
    else if (hosted) openChooser("relay");
  };
  // A new setup's choice of way, held until the question about the screen is answered.
  const [chooserAfterAnswer, setChooserAfterAnswer] = createSignal(false);
  // The answer to "May phones see and control this computer's screen?", from the question or its switch. Yes is verified by the daemon (`mobileSecure`).
  const answerControl = async (yes: boolean) => {
    const now = s();
    if (!now) return;
    await run(async () => {
      for (const call of controlCalls(yes, now)) await mobileSecure(call.method, call.params);
    });
    if (chooserAfterAnswer() && !controlQuestion(facts())) {
      setChooserAfterAnswer(false);
      openChooser("relay");
    }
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
    return shownName(tg?.user_name ? `${tg.user_name} (${id})` : id);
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
      <MobileAccess ctx={{ s, query, summary, showPhones, option, turnOn, run, shownError, hostedRefused, busy, useTailscaleInstead, reset, hasAccess, advancedMatches, revokeAll, facts, answerControl, trust, setTailscaleMode, tailscale, checkTailscale, relay }} />
      <MobilePairing ctx={{ s, guideStep, guidePage, closeGuide, qr, now, busy, pairInGuide, error, guide, chooser, setChooser, facts, goFix, choose, openChooser, setQr }} />
      <MobileNotifications ctx={{ s, push, option, alertsOn, setLock, busy, facts, setChannel, setScreen, answerControl, telegramWarning, telegram, telegramMode, setTelegramMode, bindingOpen, binding, now, boundAccount }} />
      <MobileAdvanced ctx={{ s, query, advancedMatches, advanced: (el) => { advanced = el; }, advancedOpen, advancedForced, setAdvancedWanted, option, enable, busy, hotkeyError, setHotkeyError, macPermissions, permissionError, setPermissionError, facts, setScreen, roomOffer, makeRoom, setRoomOffer, setPermission, screenRemoteOn, resetLock, unpair, hasAccess, reset, run, audit, loadAudit, deviceName }} />
    </>
  );
}
