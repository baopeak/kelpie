// The phone app's frame: header with the connection indicator, the banners that say what is wrong,
// and the inbox, the open session or Settings below.
import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show } from "solid-js";
import { watchKeyboardState } from "./screen-page-guard";
import { clock, describeConn, ago } from "./conn-text";
import { Inbox, STATE_WORDS } from "./inbox";
import { t } from "./i18n";
import { ask, canBoost, canSeeScreen, canStartSessions, canType, closeSession, toggleBoost, conn, connected, device, deviceNews, forgetDevice, link, lastLiveAt, livePathNow, lockShown, movedHost, notPairedMessage, now, openId, openScreenPicker, paintedFrom, paired, pairDevice, pairing, pairShown, plainHttpOrigin, projects, remoteScreen, remoteScreens, stateBannerShown, sessions, setPairing, setTrustOpen, takeover, takeovers, trustOpen, tasksOpen, setTasksOpen, closeMerge, mergeSheet, over, recheckAsked } from "./phone-state";
import { SessionSwitcher } from "./session-switcher";
import { NewSessionSheet } from "./new-session";
import { slideSheets } from "./sheet-slide";
import { TasksSheet } from "./tasks-view";
import { APP_VERSION, HOSTED, servedVersion, trustText, type ServedVersion } from "./hosted";
import { PaneTakeover } from "./pane-takeover";
import { ScreenView } from "./screen-view";
import { LockCover, LockScreen, RecheckSheet } from "./lock-screen";
import { MergeSheet } from "./merge-sheet";
import { FilesView } from "./files-view";
import { FileSheet } from "./file-sheets";
import { ManageSheet, sessionMenu } from "./manage-sheets";
import { localTapped } from "./local-page";
import { SharedSheet } from "./shared-sheet";
import { canManage } from "./manage-state";
import { canOpenFiles, filesOf, openFiles, pathTapped } from "./files-state";
import { InstallGuide, PairWays, ScanCode, screenNow } from "./install-guide";
import { groupOf, labelOf, needsCount, whereOf } from "./inbox-order";
import { Icon } from "./icons";
import mark from "../../src/assets/brand/kelpie-mark.svg";
import markDark from "../../src/assets/brand/kelpie-mark-dark.svg";
import { SessionView } from "./session-view";
import { SettingsView } from "./settings-view";

/** A newer version of this app is here and takes over when the page loads again. */
const [newVersion, setNewVersion] = createSignal(false);
export { setNewVersion };

function guessName(): string {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return "iPhone";
  if (/iPad/.test(ua)) return "iPad";
  if (/Android/.test(ua)) return t("Android phone");
  return t("Browser");
}

/** What a page that is not paired shows: installing first on a secure origin, then the code, then naming this device. Until a code is in hand, it
 *  also says which way this app connects and the other ways to pair this phone. */
function NotPaired() {
  const screen = () => screenNow(paired(), !!pairing());
  return (
    <>
      <BrandHero />
      <Show when={screen() !== "install"} fallback={<InstallGuide />}>
        <Show when={screen() !== "scan"} fallback={<ScanCode done={setPairing} message={notPairedMessage()} />}>
          <Pairing />
        </Show>
      </Show>
      <Show when={!pairing()}>
        <div class="card"><PairWays self /></div>
      </Show>
    </>
  );
}

/** Kelpie's mark, drawn for the theme in use (the app's own setting can differ from the system's). */
function Mark(props: { class: string }) {
  return (
    <>
      <img class={`${props.class} only-light`} src={mark} alt="" />
      <img class={`${props.class} only-dark`} src={markDark} alt="" />
    </>
  );
}

/** Kelpie's mark, large, where a person meets the app before it is paired (the header names it). */
function BrandHero() {
  return (
    <div class="hero">
      <Mark class="hero-mark" />
    </div>
  );
}

function Pairing() {
  let nameBox!: HTMLInputElement;
  const [status, setStatus] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const go = async () => {
    setBusy(true);
    setStatus(t("Connecting to your computer…"));
    const error = await pairDevice(pairing()!, nameBox.value);
    if (error) {
      setStatus(error);
      setBusy(false);
    }
  };
  return (
    <div class="card">
      <h2>{pairing() ? t("Pair this device") : t("Not paired")}</h2>
      <Show when={pairing()} fallback={<p class="muted">{notPairedMessage() ?? t("In Kelpie on your computer open Settings → Mobile → Pair a phone, and scan the QR code with this device.")}</p>}>
        <Show when={pairShown()} fallback={
          <>
            <p class="muted">{t("Name this device. Your computer then asks you to type a code this phone shows.")}</p>
            <input class="field" ref={nameBox} value={guessName()} maxlength="40" />
            <p />
            <button class="btn primary" disabled={busy()} onClick={go}>{t("Pair this device")}</button>
            <p class="muted" role="status">{status()}</p>
          </>
        }>
          <p>{t("Type this code into Kelpie on your computer:")}</p>
          <p class="pair-code" data-pair-code aria-label={pairShown()!.digits}><For each={[...pairShown()!.digits]}>{(d) => <span>{d}</span>}</For></p>
          <p class="muted">{t("This device's key, which your computer shows too:")} <span class="pair-key" data-pair-key>{pairShown()!.key}</span></p>
        </Show>
      </Show>
    </div>
  );
}

/** The always-visible connection indicator: a dot and a short word, the whole thing a button. */
function ConnIndicator(props: { onClick: () => void; compact: boolean }) {
  const info = () => describeConn(conn(), livePathNow());
  return (
    <button class={`conn ${info().tone}${props.compact ? " compact" : ""}`} onClick={props.onClick} aria-label={props.compact ? `${t("Connection")}: ${info().label}` : t("Connection")} data-state={conn().kind}>
      <span class="dot" />
      <span class="conn-label">{info().label}</span>
    </button>
  );
}

/** Under the header whenever what is on screen is not the computer as it is now. */
function StateBanner() {
  const info = () => describeConn(conn(), livePathNow());
  const asOf = () => {
    const at = paintedFrom() ?? lastLiveAt();
    return at ? t("As of {time} ({ago})", { time: clock(at, true), ago: ago(at, now()) }) : "";
  };
  // A connection that still works, only slowly, is said by the indicator in the header, and in a session under its name: a banner that comes and
  // goes with the computer's load would push the list, or the text being read, up and down.
  return (
    <Show when={stateBannerShown() && paired() && !connected()}>
      <div class={`banner ${info().tone}`} role="status" data-banner={conn().kind} onClick={() => conn().kind === "replaced" && link.kick()}>
        <Icon name={info().tone === "bad" ? "offline" : info().tone === "warn" ? "alert" : "info"} size={20} />
        <div class="banner-body">
          <b>{info().label}</b> {info().detail}
          <Show when={!connected() && asOf()}><div class="asof">{asOf()}</div></Show>
          <Show when={conn().kind === "not_paired_here"}>
            <div class="actions"><button class="btn danger" data-forget onClick={() => { if (ask(t("Forget this pairing on this device?"))) forgetDevice(); }}>{t("Forget this device")}</button></div>
          </Show>
        </div>
      </div>
    </Show>
  );
}

/** Why this page may only read, and news about the computer's other devices. */
function SecurityBanner() {
  return (
    <>
      <Show when={plainHttpOrigin() || device()?.capped}>
        <Show when={location.protocol === "https:"} fallback={<div class="banner warn" role="status" data-banner="plain-http"><Icon name="alert" size={20} /><div class="banner-body">{t("Plain HTTP: someone on this network could swap this page, so it can only read here. To type, pair it again through Tailscale's HTTPS address.")}</div></div>}>
          <div class="banner warn" role="status" data-banner="no-passkey"><Icon name="alert" size={20} /><div class="banner-body">{t("This device has no passkey, so it can only read here. To type, pair it again through Tailscale or at an HTTPS name.")}</div></div>
        </Show>
      </Show>
      <Show when={movedHost()}>
        <div class="banner" role="status" data-banner="moved">
          <Icon name="info" size={20} />
          <div class="banner-body">
          {HOSTED
            ? t("Your computer now uses the relay at {host}. This app works only through the relay it came from, so this phone must be paired again there.", { host: movedHost()! })
            : t("This computer can be reached at {host}. A browser keeps its pairing per address, so this device must be paired again there.", { host: movedHost()! })}
          <div class="actions"><a class="btn" href={`https://${movedHost()}/`}>{t("Open it")}</a></div>
          </div>
        </div>
      </Show>
      <Show when={deviceNews() && lockShown().clear}><div class="banner" role="status" data-banner="device-news"><Icon name="info" size={20} /><div class="banner-body">{deviceNews()}</div></div></Show>
    </>
  );
}

/** What the hosted app trusts, its version, and the fingerprint the relay says it serves (asked of the network each time). */
function TrustSheet(props: { onClose: () => void }) {
  const [served, setServed] = createSignal<ServedVersion | null | undefined>(undefined);
  void servedVersion().then(setServed);
  const said = () => {
    const s = served();
    if (s === undefined) return t("Asking the relay which version it serves…");
    return s ? t("The relay says it serves {version}, with this fingerprint:", { version: s.version }) : t("The relay did not say which version it serves.");
  };
  return (
    <div class="sheet-back" onClick={props.onClose}>
      <div class="sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("What this app trusts")} data-trust>
        <h2>{t("What this app trusts")}</h2>
        <For each={trustText(t)}>{(p) => <p class="muted">{p}</p>}</For>
        <p class="muted" data-trust-version>{t("This app's version: {version}", { version: APP_VERSION })}</p>
        <p class="muted">{said()}</p>
        <Show when={served()}><p class="code command" data-trust-bundle>{served()!.bundle}</p></Show>
        <button class="btn" onClick={props.onClose}>{t("Close")}</button>
      </div>
    </div>
  );
}

/** The connection in a sentence, Reconnect, and the way to Settings (behind the lock, like everything else). Locked, the sheet still
 *  forgets the pairing: a phone whose computer is gone for good could not unpair otherwise, and forgetting harms only its owner. */
function Sheet(props: { onClose: () => void; onSettings: () => void }) {
  const info = () => describeConn(conn(), livePathNow());
  return (
    <div class="sheet-back" onClick={props.onClose}>
      <div class="sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("Connection")}>
        <h2>{info().label}</h2>
        <p class="muted">{info().detail}</p>
        <div class="actions">
          <button class="btn primary" onClick={() => { link.kick(); props.onClose(); }}>{t("Reconnect now")}</button>
          <Show when={lockShown().clear} fallback={
            <button class="btn danger" data-sheet-forget onClick={() => { if (ask(t("Forget this pairing on this device?"))) { forgetDevice(); props.onClose(); } }}>{t("Forget this device")}</button>
          }>
            <button class="btn" data-sheet-settings onClick={() => { props.onClose(); props.onSettings(); }}>{t("Settings")}</button>
          </Show>
        </div>
        <button class="btn" onClick={props.onClose}>{t("Close")}</button>
      </div>
    </div>
  );
}

export function App() {
  const [sheet, setSheet] = createSignal(false);
  const [settings, setSettings] = createSignal(false);
  const [starting, setStarting] = createSignal(false);
  const [switcher, setSwitcher] = createSignal(false);
  // On iOS Safari the layout viewport does not shrink when the soft keyboard opens; pinning `#root` to the visual viewport keeps the
  // header and the top of the session visible instead of panning them off-screen.
  onMount(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const root = document.documentElement;
    const clear = () => {
      root.classList.remove("kb-vv");
      root.style.removeProperty("--vv-top");
      root.style.removeProperty("--vv-height");
    };
    const stop = watchKeyboardState(vv, window, document, (st) => {
      if (remoteScreen() || !st.box) return clear();
      root.classList.add("kb-vv");
      root.style.setProperty("--vv-top", `${st.box.top}px`);
      root.style.setProperty("--vv-height", `${st.box.height}px`);
      // A sheet shrinks with it: the field being typed in stays in sight.
      const field = document.activeElement;
      if (field?.closest(".sheet")) requestAnimationFrame(() => field.scrollIntoView({ block: "nearest" }));
    });
    onCleanup(() => {
      stop();
      clear();
    });
  });
  createEffect(() => {
    if (remoteScreen()) {
      document.documentElement.classList.remove("kb-vv");
      document.documentElement.style.removeProperty("--vv-top");
      document.documentElement.style.removeProperty("--vv-height");
    }
  });
  // Settings has an entry of its own in the history, so the phone's own Back leaves it for where the person was.
  const onPop = () => setSettings(!!(history.state as { settings?: boolean } | null)?.settings);
  window.addEventListener("popstate", onPop);
  onCleanup(() => window.removeEventListener("popstate", onPop));
  /** Back closes `is` first while it is open. */
  const backCloses = (is: () => unknown, close: () => void) => {
    const open = createMemo(() => !!is());
    createEffect(() => {
      if (open()) onCleanup(over.opened(close));
    });
  };
  const openSettings = () => {
    // A screen or a pane under control ends (the gear is not shown over them; the sheet's Settings button can still lead here).
    remoteScreens.close();
    takeovers.close();
    if (!settings()) over.enter({ settings: true });
    setSettings(true);
  };
  const closeSettings = () => {
    if ((history.state as { settings?: boolean } | null)?.settings) history.back();
    setSettings(false);
  };
  // A pairing that ends (forgotten, or removed on the computer) leaves no Settings behind for the next one.
  createEffect(() => {
    if (!paired()) setSettings(false);
  });
  // Behind the lock nothing says what is there: not a session's name, not how many need the person.
  const open = () => !paired() || lockShown().clear;
  const inSettings = () => settings() && paired() && open();
  const title = () => {
    if (inSettings()) return t("Settings");
    if (takeover() && open()) return t("Browser pane");
    if (remoteScreen() && open()) return t("Computer screen");
    const id = openId();
    const s = id && open() ? sessions().find((x) => x.id === id) : undefined;
    return s ? labelOf(s) : "Kelpie";
  };
  backCloses(() => remoteScreen() && open(), () => remoteScreens.close());
  backCloses(() => takeover() && open(), () => takeovers.close());
  backCloses(() => switcher() && open(), () => setSwitcher(false));
  backCloses(sheet, () => setSheet(false));
  backCloses(() => starting() && open() && canStartSessions(), () => setStarting(false));
  backCloses(() => tasksOpen() && open(), () => setTasksOpen(false));
  backCloses(() => HOSTED && trustOpen(), () => setTrustOpen(false));
  backCloses(recheckAsked, () => recheckAsked()?.cancel());
  backCloses(mergeSheet, closeMerge);
  onMount(() => onCleanup(slideSheets(document)));
  const badge = () => (open() ? needsCount(sessions()) : 0);
  /** The open, live session the person may boost (a device that can type, a daemon that ranks work). */
  const boostable = () => {
    const id = openId();
    if (!id || !open() || inSettings() || takeover() || remoteScreen() || !canBoost()) return undefined;
    return sessions().find((x) => x.id === id && x.alive);
  };
  const back = () => (inSettings() ? closeSettings() : remoteScreen() ? remoteScreens.close() : takeover() ? takeovers.close() : history.state?.s ? history.back() : closeSession());
  const onInbox = () => paired() && open() && !inSettings() && !openId() && !takeover() && !remoteScreen();
  // One scroller holds every view: the list comes back where it was left, and any other view starts at its top.
  let view!: HTMLElement;
  let listTop = 0;
  createEffect(on(() => (onInbox() ? "" : inSettings() ? "settings" : openId() ?? "other"), (at) => {
    view.scrollTop = at === "" ? listTop : 0;
  }));
  /** The currently open session (for header actions, colored state dot and quick switching). */
  const openSessionRow = () => {
    const id = openId();
    return id && open() && !inSettings() && !takeover() && !remoteScreen() ? sessions().find((x) => x.id === id) : undefined;
  };
  /** Under an open session's name: its state in a word, its agent and where it runs. */
  const subtitle = () => {
    const s = openSessionRow();
    if (!s) return "";
    const slow = connected() && stateBannerShown() ? describeConn(conn(), livePathNow()).label : "";
    return [t(STATE_WORDS[groupOf(s)]), slow, slow ? "" : s.kind, whereOf(s, projects())].filter(Boolean).join(" · ");
  };
  /** Other sessions with news, while one is open. */
  const elsewhere = () => (openSessionRow() ? sessions().filter((s) => s.id !== openId() && ["needs", "done"].includes(groupOf(s))).length : 0);
  const canSwitchSession = () => !!openSessionRow() && sessions().length > 1;
  return (
    <>
      <header id="top">
        <Show when={(inSettings() || openId() || takeover() || remoteScreen()) && open()}>
          <button class="icon" data-back aria-label={t("Back")} onClick={back}><Icon name="back" size={26} /><Show when={elsewhere()}><span class="back-news" data-elsewhere={elsewhere()}>{elsewhere()}</span></Show></button>
        </Show>
        <div
          class="title-block"
          classList={{ tappable: canSwitchSession() }}
          role={canSwitchSession() ? "button" : undefined}
          tabIndex={canSwitchSession() ? 0 : undefined}
          aria-label={canSwitchSession() ? t("Switch session") : undefined}
          data-open-switcher={canSwitchSession() ? "1" : undefined}
          onClick={() => canSwitchSession() && setSwitcher(true)}
          onKeyDown={(e) => { if (canSwitchSession() && (e.key === "Enter" || e.key === " ")) { e.preventDefault(); setSwitcher(true); } }}
        >
          <Show when={paired() && (onInbox() || !open())}><Mark class="brand-mark" /></Show>
          <div class="title-text">
            <h1 class="title-line">
              <span class="title-name">{title()}</span>
              <Show when={canSwitchSession()}><Icon name="chevronDown" size={16} class="title-chev" /></Show>
            </h1>
            <Show when={subtitle()}>
              <span class="subtitle" data-subtitle>
                <Show when={openSessionRow()}>{(s) => <span class={`sub-dot st-${groupOf(s())}`} aria-hidden="true" />}</Show>
                <span>{subtitle()}</span>
              </span>
            </Show>
          </div>
          <Show when={onInbox() && badge() > 0}><span class="badge" aria-label={t("Sessions that need you")}>{badge()}</span></Show>
        </div>
        <Show when={openSessionRow() && canOpenFiles()}>
          <button class="icon" data-open-files aria-label={t("Project files")} title={t("Project files")} onClick={() => openFiles({ v: "tree", path: "" })}><Icon name="folder" size={21} /></button>
        </Show>
        {/* With a menu, the screen and the boost are in it: the header is for the session's name. */}
        <Show when={openSessionRow() && !canManage() && connected() && canSeeScreen()}>
          <button class="icon" data-see-screen aria-label={t("See the computer's screen")} title={t("See the computer's screen")} onClick={openScreenPicker}>
            <Icon name="monitor" size={21} />
          </button>
        </Show>
        <Show when={boostable()?.boosted || !canManage() ? boostable() : undefined}>
          {(s) => (
            <button class={`icon boost${s().boosted ? " on" : ""}`} data-boost aria-pressed={!!s().boosted} disabled={!connected()}
              aria-label={s().boosted ? t("End boost") : t("Boost for 1 hour")} title={s().boosted ? t("End boost") : t("Boost for 1 hour")} onClick={() => void toggleBoost(s().id)}>
              <Icon name="bolt" size={22} />
            </button>
          )}
        </Show>
        <Show when={canManage() ? openSessionRow() : undefined}>
          {(s) => <button class="icon" data-session-menu aria-label={t("Session menu")} title={t("Session menu")} disabled={!connected()} onClick={() => sessionMenu(s())}><Icon name="dots" size={21} /></button>}
        </Show>
        <Show when={paired() && lockShown().clear && !inSettings() && !openSessionRow() && !remoteScreen() && !takeover()}>
          <button class="gear" data-open-settings aria-label={t("Settings")} onClick={openSettings}><Icon name="gear" size={22} /></button>
        </Show>
        <Show when={paired()}><ConnIndicator compact={!onInbox() || (stateBannerShown() && !connected())} onClick={() => setSheet(true)} /></Show>
      </header>
      <StateBanner />
      <Show when={newVersion() && open()}>
        <div class="banner update" role="status" data-banner="new-version">
          <Icon name="refresh" size={20} />
          <div class="banner-body"><b>{t("A new version of Kelpie is ready.")}</b></div>
          <button type="button" class="btn small primary" data-use-new onClick={() => location.reload()}>{t("Use it now")}</button>
        </div>
      </Show>
      <SecurityBanner />
      <main id="view" ref={view} on:click={(e) => localTapped(e) || pathTapped(e)} onScroll={() => { if (onInbox()) listTop = view.scrollTop; }}>
        <Show when={paired()} fallback={<NotPaired />}>
          <Show when={lockShown().clear} fallback={<LockScreen />}>
            <Show when={!settings()} fallback={<SettingsView onClose={closeSettings} />}>
              <Show when={!remoteScreen()} fallback={<ScreenView />}>
                <Show when={!takeover()} fallback={<PaneTakeover />}>
                  <Show when={openId()} keyed fallback={<Inbox />}>{(id) => <SessionView id={id} />}</Show>
                </Show>
              </Show>
            </Show>
          </Show>
        </Show>
      </main>
      {/* Start a session: on the inbox, when this phone may type and the computer starts sessions for phones. In the thumb's reach. */}
      <Show when={onInbox() && lockShown().clear && canStartSessions()}>
        <button class="fab" data-open-new-session aria-label={t("Start a session")} disabled={!connected()} onClick={() => setStarting(true)}><Icon name="plus" size={22} /><span>{t("New session")}</span></button>
      </Show>
      <Show when={switcher() && open()}><SessionSwitcher onClose={() => setSwitcher(false)} /></Show>
      <Show when={sheet()}><Sheet onClose={() => setSheet(false)} onSettings={openSettings} /></Show>
      <Show when={starting() && open() && canStartSessions()}><NewSessionSheet onClose={() => setStarting(false)} /></Show>
      <Show when={tasksOpen() && open()}><TasksSheet onClose={() => setTasksOpen(false)} /></Show>
      <Show when={HOSTED && trustOpen()}><TrustSheet onClose={() => setTrustOpen(false)} /></Show>
      <RecheckSheet />
      <MergeSheet />
      <Show when={open() && canType()}><SharedSheet /></Show>
      <Show when={open()}><ManageSheet /><FilesView /><Show when={!filesOf()}><FileSheet /></Show></Show>
      <LockCover />
    </>
  );
}
