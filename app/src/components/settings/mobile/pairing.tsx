import { For, Show, type Accessor, type Setter } from "solid-js";
import { pairMethods, type OptionFacts, type OptionId, type PairMethodId } from "../../../lib/mobile-options";
import { t, errorText } from "../../../lib/i18n";
import { Icon } from "../../icons";
import { Modal } from "../../modal";
import { SettingRow } from "../setting-row";
import type { Guide, MobileStatus, PairingQr } from "./types";

export interface MobilePairingCtx {
  s: () => MobileStatus | null | undefined;
  guideStep: () => 1 | 2 | null;
  guidePage: () => { origin: string; qr: string } | null;
  closeGuide: () => void;
  qr: Accessor<PairingQr | null>;
  now: Accessor<number>;
  busy: Accessor<boolean>;
  pairInGuide: () => Promise<void>;
  error: Accessor<string | null>;
  guide: Accessor<Guide | null>;
  chooser: Accessor<{ preselected: PairMethodId | null } | null>;
  setChooser: Setter<{ preselected: PairMethodId | null } | null>;
  facts: () => OptionFacts;
  goFix: (row: OptionId) => void;
  choose: (id: PairMethodId) => void;
  openChooser: (preselected: PairMethodId | null) => void;
  setQr: Setter<PairingQr | null>;
}

export function MobilePairing(props: { ctx: MobilePairingCtx }) {
  const { s, guideStep, guidePage, closeGuide, qr, now, busy, pairInGuide, error, guide, chooser, setChooser, facts, goFix, choose, openChooser, setQr } = props.ctx;
  return (
    <>
      <Show when={s()?.enabled}>
        <Show when={guideStep() && guidePage()}>
          <Modal onClose={closeGuide} backdropCloses={false} escapeCloses={false}
            overlay={{ "data-pair-guide": guideStep(), "data-guide-via": guide()!.via, "data-tailscale-guide": guide()!.via === "tailscale" ? guideStep() : undefined, "data-hosted-guide": guide()!.via === "hosted" ? guideStep() : undefined }}
            box={{ style: { width: "min(560px, 94vw)" } }}>
              <Show when={guideStep() === 1} fallback={
                <>
                  <h2>{t("Step 2: Pair")}</h2>
                  <Show when={qr() && qr()!.until > now()} fallback={
                    <>
                      <div style={{ color: "var(--text-dim)" }}>{t("The code expired. Show a new one.")}</div>
                      <button class="btn primary" style={{ "align-self": "flex-start" }} disabled={busy()} onClick={() => void pairInGuide()}>{t("Show a new code")}</button>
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
          <Modal onClose={() => setChooser(null)} backdropCloses={false} escapeCloses={false} overlay={{ "data-pair-chooser": true }} box={{ style: { width: "min(640px, 94vw)" } }}>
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
    </>
  );
}
