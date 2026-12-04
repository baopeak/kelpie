// What stands in front of the app while it is locked, the cover that goes up when the page is hidden, and the sheet that asks for the passkey again over a dangerous approval.
import { Show } from "solid-js";
import { CommandBlock } from "./command-block";
import { t } from "./i18n";
import { Icon } from "./icons";
import { lockView, type LockAction } from "./lock-view";
import { ask, canAskComputer, ownFingerprint, connected, forgetDevice, justPaired, link, lockAskComputer, lockCancelAsk, lockGo, lockInfo, lockShown, now, recheckAsked } from "./phone-state";

function act(action: LockAction) {
  if (action === "go") return void lockGo();
  if (action === "ask") return void lockAskComputer();
  void lockCancelAsk();
}

/** The lock screen: the state in a short title and one sentence, the one thing to do, and the small ways out that are always there. */
export function LockScreen() {
  const s = () => lockShown();
  const v = () => lockView({
    face: s().face,
    asking: s().asking,
    connected: connected(),
    mayAsk: canAskComputer(),
    asked: s().askedUntil !== null && now() < s().askedUntil!,
    windowUntil: s().windowUntil,
    askedUntil: s().askedUntil,
    now: now(),
    justPaired: justPaired(),
    fingerprint: ownFingerprint(),
  });
  const repair = () => {
    if (ask(t("Forget this pairing on this phone? You then scan a new pairing code from Kelpie on the computer."))) forgetDevice();
  };
  return (
    <div class="lock-screen" data-lock-screen={s().face} data-lock-asked={v().main?.action === "cancel" || v().second?.action === "cancel" ? "" : undefined}>
      {/* Waiting on the computer: the load bar says it is running, not frozen (brand.md). */}
      <Show when={s().face === "unknown" || v().main?.action === "cancel"}><div class="load-bar" /></Show>
      <div class="lock-top">
        <span class="lock-icon"><Icon name="lock" size={36} /></span>
        <Show when={v().step}><p class="lock-step" data-lock-step>{v().step}</p></Show>
        <h2>{v().title}</h2>
        <p class="muted">{v().text}</p>
        <Show when={s().face === "enrol" && lockInfo().control_after}>
          <p class="muted" data-lock-control-after>{t("Once it is set up, this phone may also see and control your computer's screen.")}</p>
        </Show>
        <Show when={v().countdown}><p class="lock-countdown" role="timer" data-lock-countdown>{v().countdown}</p></Show>
        <Show when={v().key}>
          {(key) => (
            <div class="lock-key" data-lock-key>
              <p class="muted">{key().hint}</p>
              <p class="pair-key" data-lock-fingerprint>{key().fingerprint}</p>
            </div>
          )}
        </Show>
      </div>
      <Show when={v().main}>
        {(main) => (
          <button class={main().primary ? "btn primary lock-main" : "btn lock-main"} data-lock-go={main().action === "go" ? "" : undefined} data-lock-ask={main().action === "ask" ? "" : undefined} data-lock-cancel={main().action === "cancel" ? "" : undefined}
            disabled={s().asking || !connected()} onClick={() => act(main().action)}>
            {main().label}
          </button>
        )}
      </Show>
      <Show when={v().main && !connected()}><p class="muted" role="status">{t("Waiting for the connection to your computer.")}</p></Show>
      <Show when={s().error}><p class="muted err" role="status" data-lock-error>{s().error}</p></Show>
      <Show when={v().second}>
        {(second) => (
          <button class="btn link-btn lock-second" data-lock-ask={second().action === "ask" ? "" : undefined} data-lock-cancel={second().action === "cancel" ? "" : undefined} disabled={s().asking || !connected()} onClick={() => act(second().action)}>
            {second().label}
          </button>
        )}
      </Show>
      <Show when={v().manual}><p class="muted lock-help" data-lock-manual>{v().manual}</p></Show>
      <div class="lock-foot">
        <Show when={v().reconnect}><button class="btn small" data-lock-reconnect onClick={() => link.kick()}>{t("Reconnect")}</button></Show>
        <Show when={v().repair}><button class="btn small" data-lock-repair onClick={repair}>{t("Pair this phone again")}</button></Show>
      </div>
    </div>
  );
}

/** Opaque, and up the moment the page is hidden: what the app switcher takes a picture of. */
export function LockCover() {
  return <Show when={lockShown().covered}><div class="lock-cover" data-lock-cover /></Show>;
}

/** The computer wants the passkey for this approval. The button is a tap of the person's own, which a ceremony needs. */
export function RecheckSheet() {
  return (
    <Show when={recheckAsked()}>
      {(asked) => (
        <div class="sheet-back">
          <div class="sheet" role="dialog" aria-label={t("Confirm this approval")} data-recheck>
            <h2>{t("Confirm this approval")}</h2>
            <p class="muted">{t("You asked to verify again for dangerous commands. This is what you would approve:")}</p>
            <CommandBlock command={asked().command} risk={{ level: "dangerous", tags: [] }} />
            <Show when={asked().error}><p class="muted err" role="status">{asked().error}</p></Show>
            <div class="actions">
              <button class="btn primary" data-recheck-go onClick={() => asked().go()}>{t("Verify")}</button>
              <button class="btn" data-recheck-cancel onClick={() => asked().cancel()}>{t("Cancel")}</button>
            </div>
          </div>
        </div>
      )}
    </Show>
  );
}
