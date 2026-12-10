import { Show, type Accessor, type Resource } from "solid-js";
import { store } from "../../../lib/store";
import { daemon } from "../../../lib/ipc";
import { HOSTED_API, RELAY_API, TAILSCALE_API } from "../../../lib/attention";
import { hostedPairing, hostedReason, mobileSummary, optionState, controlQuestion, type OptionFacts, type OptionId } from "../../../lib/mobile-options";
import { t, errorText } from "../../../lib/i18n";
import { OptionRow } from "../option-row";
import { createRelayForm, RelayDetails } from "../mobile-relay-settings";
import type { MobileStatus, TailscaleStatus } from "./types";

export interface MobileAccessCtx {
  s: () => MobileStatus | null | undefined;
  query: () => string;
  summary: () => ReturnType<typeof mobileSummary>;
  showPhones: () => void;
  option: (id: OptionId) => ReturnType<typeof optionState>;
  turnOn: () => Promise<void>;
  run: (fn: () => Promise<unknown>) => Promise<void>;
  shownError: () => string | null | undefined;
  hostedRefused: Accessor<boolean>;
  busy: Accessor<boolean>;
  useTailscaleInstead: () => Promise<void>;
  reset: () => Promise<void>;
  hasAccess: () => boolean;
  advancedMatches: () => boolean;
  revokeAll: () => Promise<void>;
  facts: () => OptionFacts;
  answerControl: (yes: boolean) => Promise<void>;
  trust: () => string | null;
  setTailscaleMode: (on: boolean) => Promise<void>;
  tailscale: Resource<TailscaleStatus | null>;
  checkTailscale: () => unknown;
  relay: ReturnType<typeof createRelayForm>;
}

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

export function MobileAccess(props: { ctx: MobileAccessCtx }) {
  const { s, query, summary, showPhones, option, turnOn, run, shownError, hostedRefused, busy, useTailscaleInstead, reset, hasAccess, advancedMatches, revokeAll, facts, answerControl, trust, setTailscaleMode, tailscale, checkTailscale, relay } = props.ctx;
  return (
    <>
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
      <Show when={controlQuestion(facts())}>
        <div class="form-note" data-control-question>
          <div><b>{t("May phones see and control this computer's screen?")}</b></div>
          <div>{t("Yes: each phone you pair is given control once its app lock is set up on it, and the app lock and seeing the screen without Tailscale are turned on. Your computer asks you to verify first. No: phones read and type, and you can give one control later under Paired devices. You can change this answer in Settings → Mobile.")}</div>
          <div class="inline-fields" style={{ "margin-top": "8px" }}>
            <button class="btn primary" data-control-yes disabled={busy()} onClick={() => void answerControl(true)}>{t("Yes, allow")}</button>
            <button class="btn" data-control-no disabled={busy()} onClick={() => void answerControl(false)}>{t("No")}</button>
          </div>
        </div>
      </Show>
      <Show when={hostedRefused() && s()?.enabled && !s()!.relay?.on}>
        <div class="form-note warn-note" data-hosted-refused>
          <div>{t("The relay did not make this computer's room, so phones cannot reach it yet. Try the relay's switch again later, or use Tailscale: it needs Tailscale on this computer and on the phone, and turns this network's listeners back on.")}</div>
          <div class="inline-fields" style={{ "margin-top": "6px" }}>
            <button class="btn" data-use-tailscale disabled={busy()} onClick={() => void useTailscaleInstead()}>{t("Use Tailscale instead")}</button>
          </div>
        </div>
      </Show>
      <Show when={s()?.store_error}>
        <div class="form-note error" data-store-error>
          <div>{t("The phone access settings could not be read ({error}). A copy was kept next to them; phone access stays off until you reset it.", { error: s()!.store_error! })}</div>
          <div class="inline-fields" style={{ "margin-top": "6px" }}>
            <button class="btn danger" disabled={busy()} onClick={() => void reset()}>{t("Reset phone access")}</button>
          </div>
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
    </>
  );
}
