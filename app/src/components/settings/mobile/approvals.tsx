import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { store } from "../../../lib/store";
import { daemon, mobileSecure, onEvent } from "../../../lib/ipc";
import { approvalChoices, approveWithReplace, deviceMethodLabel, lockAskShown, joinGroup, pageKindLabel, prunePhoneGroups, samePhoneSuggestion } from "../../../lib/mobile-options";
import type { MobileLockAsk, MobilePairRequest } from "../../../lib/types";
import { Modal } from "../../modal";
import { t, errorText, formatRelative } from "../../../lib/i18n";
import { confirmDialog } from "../../../lib/confirm-dialog";
import { mobileStatus, type MobileDevice, type MobilePermission, type MobileStatus } from "./types";

/** Asks whether a phone that scanned the pairing code may connect (shown over everything): the person types the six digits
 *  the phone shows. Also says when a phone was added, changed or removed. A phone on the hosted app is offered reading first, and hears what typing
 *  from it means; control is never offered at approval. */
export function MobileApprovals() {
  const [requests, setRequests] = createSignal<MobilePairRequest[]>([]);
  const [codes, setCodes] = createSignal<Record<string, string>>({});
  const [errors, setErrors] = createSignal<Record<string, string>>({});
  /** The request being allowed: a second click would burn another of its three tries and raise a second prompt. */
  const [allowing, setAllowing] = createSignal<string | null>(null);
  const add = (p: MobilePairRequest) => setRequests((r) => (r.some((x) => x.id === p.id) ? r : [...r, p]));
  // The paired records, for "Same phone as": a request may be a phone already paired another way. Per request: the record chosen ("" a new device;
  // absent, the suggestion) and whether that record is removed once this one is approved.
  const [paired, setPaired] = createSignal<MobileStatus | null>(null);
  const [same, setSame] = createSignal<Record<string, string>>({});
  const [replace, setReplace] = createSignal<Record<string, boolean>>({});
  const okDevices = () => (paired()?.devices ?? []).filter((d) => d.state === "ok");
  const sameOf = (r: MobilePairRequest) => same()[r.id] ?? samePhoneSuggestion(r, okDevices()) ?? "";
  /** When `paired` was read: a phone's request waits for so many seconds from then. */
  const [readAt, setReadAt] = createSignal(0);
  const known = (s: MobileStatus) => {
    // A store that could not be read lists no device, which says nothing about the ones grouped here.
    if (!s.store_error) {
      setPaired(s);
      setReadAt(Date.now());
    }
  };
  const groups = () => store.state.settings.phoneGroups ?? {};
  const keepOnly = (paired: string[]) => {
    const kept = prunePhoneGroups(groups(), paired);
    if (kept) store.setSettings({ phoneGroups: kept });
  };
  const forget = (ids: string[]) => keepOnly(Object.keys(groups()).filter((id) => !ids.includes(id)));
  // The paired records, and the requests waiting already (this window was reloaded, or came up after the phone scanned), each time the daemon connects.
  // The grouping is not pruned from this list: a development app pointed at another daemon shares these settings and would drop this daemon's groups.
  // It is pruned on the removals this app hears and after an approval it makes; an id left by a record removed while the app was closed lists nothing.
  createEffect(() => {
    if (!store.connected()) return;
    void mobileStatus().then((s) => {
      known(s);
      s.pending.forEach(add);
    }).catch(() => {});
  });
  onMount(() => {
    const un = onEvent<{ event: string; params: any }>("daemon-event", (m) => {
      if (m.event === "mobile.pair_request") add({ id: m.params.id, name: m.params.name, kind: m.params.kind ?? "pwa", fingerprint: m.params.fingerprint ?? "", want: m.params.want ?? "read", address: m.params.address ?? "", origin_kind: m.params.origin_kind ?? undefined });
      if (m.event === "mobile.lockout") {
        store.notify(m.params.reason === "sas" ? t("A pairing request was declined after three wrong codes.") : t("Too many failed phone connections from {address}: that address is blocked for a while.", { address: m.params.address ?? "" }), undefined, 10000);
      }
      if (m.event === "mobile.updated") {
        void mobileStatus().then((s) => {
          known(s);
          setRequests((r) => r.filter((x) => s.pending.some((p) => p.id === x.id)));
        }).catch(() => {});
      }
      if (m.event === "mobile.device_changed") {
        const p = m.params as { id?: string; name: string; change: string; permission: MobilePermission | null };
        // A revoke is announced as `removed`. A record the daemon replaces itself (the same key paired again) is told only to phones, never here:
        // the approval that caused it prunes the grouping from the list it reads afterwards.
        if (p.id && p.change === "removed") forget([p.id]);
        const what = p.permission === "control" ? t("may take control") : p.permission === "write" ? t("may type") : t("may read");
        if (p.change === "lock_enrolled") return store.notify(t("Phone “{name}” set up its app lock. If that was not you, unpair it.", { name: p.name }), undefined, 10000);
        store.notify(p.change === "added" ? t("Phone “{name}” was paired ({what}).", { name: p.name, what }) : p.change === "removed" ? t("Phone “{name}” was removed.", { name: p.name }) : t("Phone “{name}” now {what}.", { name: p.name, what }), undefined, 6000);
      }
    });
    onCleanup(() => void un.then((f) => f()));
  });
  const close = (id: string) => setRequests((r) => r.filter((x) => x.id !== id));
  const deny = (id: string) => {
    close(id);
    void mobileSecure("mobile.approve", { id, allow: false }).catch((e) => store.notify(errorText(e)));
  };
  const wayOf = (d: MobileDevice) => deviceMethodLabel(d, paired()?.relay);
  // After the approval: the new record joins the phone chosen, then that phone's old record goes if asked (`approveWithReplace`). The old one is removed
  // only once the new one is paired; if that is refused, both stay, and the person hears so.
  const allow = async (r: MobilePairRequest, permission: MobilePermission) => {
    const code = (codes()[r.id] ?? "").replace(/\D/g, "");
    if (code.length !== 6) return setErrors((e) => ({ ...e, [r.id]: t("Type the six digits the phone shows.") }));
    if (allowing()) return;
    const sameId = sameOf(r);
    const old = sameId && replace()[r.id] ? okDevices().find((d) => d.id === sameId) : undefined;
    if (old && !(await confirmDialog(t("Remove “{name}” ({way}) once this phone is paired? That pairing is disconnected at once.", { name: old.name, way: wayOf(old) })))) return;
    setAllowing(r.id);
    try {
      const { kept } = await approveWithReplace({ same: sameId || null, replace: old?.id ?? null }, {
        approve: () => mobileSecure<{ id?: string } | null>("mobile.approve", { id: r.id, allow: true, code, permission }),
        join: (id, same) => store.setSettings({ phoneGroups: joinGroup(groups(), id, same) }),
        revoke: (id) => daemon("mobile.revoke", { id }),
        status: () => mobileStatus(),
        keepOnly,
      });
      close(r.id);
      if (old && kept) {
        store.notify(t("“{name}” is paired, but “{old}” ({way}) could not be removed, so both stay ({error}). Remove it under Settings → Mobile → Paired devices.", { name: r.name, old: old.name, way: wayOf(old), error: errorText(kept.error) }), undefined, 12000);
      }
    } catch (e) {
      setErrors((x) => ({ ...x, [r.id]: errorText(e) }));
      // A request declined after three wrong codes is gone.
      void mobileStatus().then((s) => !s.pending.some((p) => p.id === r.id) && close(r.id)).catch(() => {});
    } finally {
      setAllowing(null);
    }
  };
  // A phone held at its app lock asks to set up its passkey (`lock_asks`): one at a time, until it is answered, taken back or ends. Allow is the verified
  // reset, so nothing opens without the person verifying here; Not now asks nobody.
  const [askBusy, setAskBusy] = createSignal(false);
  const [askError, setAskError] = createSignal<string | null>(null);
  const lockAsk = () => lockAskShown(paired(), store.daemonApi(), readAt(), Date.now());
  const answerAsk = async (a: MobileLockAsk, allow: boolean) => {
    if (askBusy()) return;
    setAskBusy(true);
    setAskError(null);
    try {
      if (allow) await mobileSecure("mobile.reset_lock", { id: a.id });
      else await daemon("mobile.lock_ask_dismiss", { id: a.id });
      setPaired((p) => p && { ...p, lock_asks: (p.lock_asks ?? []).filter((x) => x.id !== a.id) });
    } catch (e) {
      setAskError(errorText(e));
    } finally {
      setAskBusy(false);
    }
  };
  return (
    <>
    <Show when={lockAsk()} keyed>
      {(a) => (
        <Modal overlayClass="mobile-lock-ask" onClose={() => {}} backdropCloses={false} escapeCloses={false}
          overlay={{ "data-lock-ask": a.id }} box={{ style: { width: "min(440px, 94vw)" }, role: "alertdialog", "aria-label": t("“{name}” asks to set up its app lock", { name: a.name }) }}>
            <h2>{t("“{name}” asks to set up its app lock", { name: a.name })}</h2>
            <div style={{ color: "var(--text-dim)" }}>{t("Allow only if you are holding this phone now. You verify on this computer first, then the phone has five minutes to set up Face ID or its passkey.")}</div>
            <div class="muted-inline" style={{ margin: "8px 0 0" }} data-lock-ask-details>
              <div data-lock-ask-fingerprint>{t("Device key (the phone shows the same): {fingerprint}", { fingerprint: a.fingerprint })}</div>
              <div>{t("Allow only if the phone shows this same key.")}</div>
              <div>{t("Asked {when}.", { when: formatRelative(a.at) })}</div>
            </div>
            <Show when={askError()}><div class="form-note error">{askError()}</div></Show>
            <div class="footer">
              <button class="btn" data-lock-ask-dismiss disabled={askBusy()} onClick={() => void answerAsk(a, false)}>{t("Not now")}</button>
              <span style={{ flex: 1 }} />
              <button class="btn primary" data-lock-ask-allow disabled={askBusy()} onClick={() => void answerAsk(a, true)}>{t("Allow")}</button>
            </div>
        </Modal>
      )}
    </Show>
    <For each={requests()}>
      {(r) => {
        const choice = approvalChoices(r);
        return (
          <Modal overlayClass="mobile-approve" onClose={() => deny(r.id)} backdropCloses={false} escapeCloses={false}
            overlay={{ "data-request": r.id, "data-origin-kind": r.origin_kind }} box={{ style: { width: "min(460px, 94vw)" } }}>
              <h2>{t("Pair “{name}”?", { name: r.name })}</h2>
              <div style={{ "font-weight": 600, margin: "4px 0" }}>{t("Did you just scan a QR code on your phone?")}</div>
              <div style={{ color: "var(--text-dim)" }}>{t("A device that scanned your pairing code wants to see your sessions. Only approve a device you are holding: type the six digits it shows.")}</div>
              <div class="muted-inline" style={{ margin: "8px 0 0" }} data-request-details>
                <div>{t("Device key (the phone shows the same): {fingerprint}", { fingerprint: r.fingerprint })}</div>
                <div>{t("It asks to: {what}", { what: choice.asks === "read" ? t("read") : choice.asks === "control" ? t("read, type and take control") : t("read and type") })}</div>
                <Show when={pageKindLabel(r.origin_kind)}><div data-request-page>{t("It pairs on: {page}", { page: pageKindLabel(r.origin_kind)! })}</div></Show>
                <Show when={r.address}><div>{t("From address: {address}", { address: r.address })}</div></Show>
              </div>
              <Show when={choice.typing}><div class="form-note warn-note" data-request-typing>{choice.typing}</div></Show>
              <Show when={okDevices().length}>
                <div class="inline-fields" style={{ "align-items": "center", margin: "8px 0 0" }} data-same-phone>
                  <span>{t("Same phone as")}</span>
                  {/* Each option says whether it is the one applied: the list is drawn again whenever the paired records are read again, and a select
                      whose options are new would otherwise show its first one while another is applied. Another choice drops the Replace tick. */}
                  <select class="text-input" style={{ width: "auto", flex: "1 1 200px", "max-width": "100%" }} data-same-phone-select value={sameOf(r)} disabled={allowing() === r.id} onChange={(e) => {
                    const id = e.currentTarget.value;
                    setSame((x) => ({ ...x, [r.id]: id }));
                    setReplace((x) => ({ ...x, [r.id]: false }));
                  }}>
                    <option value="" selected={sameOf(r) === ""}>{t("A new device")}</option>
                    <For each={okDevices()}>{(d) => <option value={d.id} selected={d.id === sameOf(r)}>{`${d.name} (${wayOf(d)})`}</option>}</For>
                  </select>
                </div>
                <Show when={okDevices().find((d) => d.id === sameOf(r))}>
                  {(old) => (
                    <>
                      <div class="muted-inline" data-same-phone-note>{t("Settings lists the two as one phone, each way with its own permission and its own Unpair.")}</div>
                      <label class="inline-fields" style={{ "align-items": "center", margin: "6px 0 0" }} data-replace-pairing>
                        <input type="checkbox" checked={!!replace()[r.id]} disabled={allowing() === r.id} onChange={(e) => setReplace((x) => ({ ...x, [r.id]: e.currentTarget.checked }))} />
                        <span>{t("Replace that pairing: remove “{name}” ({way}) once this one is approved", { name: old().name, way: wayOf(old()) })}</span>
                      </label>
                    </>
                  )}
                </Show>
              </Show>
              <input class="text-input mono mobile-approve-code" inputmode="numeric" maxlength="7" autocomplete="off" placeholder="000000" style={{ "font-size": "20px", "letter-spacing": "4px", width: "160px", margin: "12px 0" }}
                value={codes()[r.id] ?? ""} onInput={(e) => setCodes((c) => ({ ...c, [r.id]: e.currentTarget.value }))} />
              <Show when={errors()[r.id]}><div class="form-note error">{errors()[r.id]}</div></Show>
              <div class="footer">
                <button class="btn" onClick={() => deny(r.id)}>{t("Deny")}</button>
                <span style={{ flex: 1 }} />
                <For each={choice.choices}>
                  {(p) => <button class={choice.primary === p ? "btn primary" : "btn"} data-allow={p} disabled={allowing() === r.id} onClick={() => void allow(r, p)}>{p === "read" ? t("Allow reading") : t("Allow reading and typing")}</button>}
                </For>
              </div>
          </Modal>
        );
      }}
    </For>
    </>
  );
}
