import { For, Show, type Accessor, type Resource } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { store } from "../../../lib/store";
import { daemon, mobileSecure, screenOpenPermission } from "../../../lib/ipc";
import { LOCK_API, SCREEN_API, TAKEOVER_API } from "../../../lib/attention";
import { connectionLine, deviceMethodLabel, lockSetupHint, groupDevices, macPermissionRows, optionState, pageKindLabel, permissionChoices, permissionLabel, screenMethodRows, screenRemoteShown, screenUsageLine, TURN_CAP_MAX, TURN_CAP_MIN, TURN_CAPS, turnUsageLine, type OptionFacts, type OptionId, type PhoneGroup } from "../../../lib/mobile-options";
import { formatRelative, t, errorText } from "../../../lib/i18n";
import type { MacPermissions } from "../../../lib/types";
import { Icon } from "../../icons";
import { OptionRow } from "../option-row";
import { NewRoomOffer } from "../mobile-relay-settings";
import { SettingRow, Toggle } from "../setting-row";
import type { MobileAudit, MobileDevice, MobilePermission, MobileStatus } from "./types";

export interface MobileAdvancedCtx {
  s: () => MobileStatus | null | undefined;
  query: () => string;
  advancedMatches: () => boolean;
  advanced: (el: HTMLDetailsElement) => void;
  advancedOpen: () => boolean;
  advancedForced: () => boolean;
  setAdvancedWanted: (open: boolean) => void;
  option: (id: OptionId) => ReturnType<typeof optionState>;
  enable: (patch?: Record<string, unknown>) => Promise<void>;
  busy: Accessor<boolean>;
  hotkeyError: Accessor<string | null>;
  setHotkeyError: (error: string | null) => void;
  macPermissions: Resource<MacPermissions | null>;
  permissionError: Accessor<string | null>;
  setPermissionError: (error: string | null) => void;
  facts: () => OptionFacts;
  setScreen: (patch: { remote?: boolean; methods?: Partial<NonNullable<MobileStatus["screen"]>["methods"]>; turn_session_mb?: number; turn_day_mb?: number; turn_month_mb?: number }) => Promise<void>;
  roomOffer: Accessor<string | null>;
  makeRoom: () => Promise<void>;
  setRoomOffer: (name: string | null) => void;
  setPermission: (d: MobileDevice, permission: MobilePermission) => Promise<void>;
  screenRemoteOn: () => boolean;
  resetLock: (d: MobileDevice) => Promise<void>;
  unpair: (d: MobileDevice, grouped: boolean) => Promise<void>;
  hasAccess: () => boolean;
  reset: () => Promise<void>;
  run: (fn: () => Promise<unknown>) => Promise<void>;
  audit: Accessor<MobileAudit | null>;
  loadAudit: () => unknown;
  deviceName: (id: string) => string;
}

const DORMANT_DAYS = [30, 90, 180, 0];

export function MobileAdvanced(props: { ctx: MobileAdvancedCtx }) {
  const { s, query, advancedMatches, advanced, advancedOpen, advancedForced, setAdvancedWanted, option, enable, busy, hotkeyError, setHotkeyError, macPermissions, permissionError, setPermissionError, facts, setScreen, roomOffer, makeRoom, setRoomOffer, setPermission, screenRemoteOn, resetLock, unpair, hasAccess, reset, run, audit, loadAudit, deviceName } = props.ctx;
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
      {/* The hosted app may control the screen only with a passkey of its own: without this line a second phone just lacks the choice. Past its set-up window the hint below says what to do instead. */}
      <Show when={d.page_kind === "hosted" && screenRemoteOn() && !d.passkey && !d.may_control && !lockSetupHint(d, store.daemonApi(), !!s()?.lock?.on)}> · {t("may control the screen once its app lock is set up on the phone")}</Show>
      {/* Held at its lock with no passkey and no time left to set one up: without this line the phone is a dead end the row does not explain. */}
      <Show when={lockSetupHint(d, store.daemonApi(), !!s()?.lock?.on)}>{(hint) => <span data-lock-setup-hint> · {hint()}</span>}</Show>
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
  return (
    <>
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
                <select class="text-input" style={{ flex: "1 1 220px", width: "auto" }} value={s()!.ip ?? ""} disabled={busy()} onChange={(e) => void enable({ ip: e.currentTarget.value })}>
                  <option value="">{t("Every private and Tailscale address")}</option>
                  <For each={s()!.ips}>{(a) => <option value={a.ip}>{a.ip} ({a.name})</option>}</For>
                  <Show when={s()!.ip && !s()!.ips.some((a) => a.ip === s()!.ip)}><option value={s()!.ip!}>{s()!.ip}</option></Show>
                </select>
                <input class="text-input num" type="number" min="1024" max="65535" style={{ width: "100px" }} value={s()!.port} disabled={busy()}
                  onChange={(e) => void enable({ port: +e.currentTarget.value })} />
              </div>
              <For each={s()!.urls ?? []}>{(u) => <div class="mono mobile-url">{u}</div>}</For>
              <Show when={!s()!.tls}>
                <div class="form-note warn-note">{t("Plain HTTP: what phones see and send is still end-to-end encrypted, but a browser page served this way could be swapped by someone on the network, so browsers connected over plain HTTP can only read. With the app lock off, one on a Tailscale address can type.")}</div>
              </Show>
            </SettingRow>
            <SettingRow id="mobile-tls" wide>
              <div class="inline-fields">
                <input class="text-input mono" style={{ flex: "1 1 200px", width: "auto" }} placeholder={t("certificate (.crt / .pem)")} value={s()!.cert ?? ""} onChange={(e) => void enable({ cert: e.currentTarget.value })} />
                <input class="text-input mono" style={{ flex: "1 1 200px", width: "auto" }} placeholder={t("private key (.key / .pem)")} value={s()!.key ?? ""} onChange={(e) => void enable({ key: e.currentTarget.value })} />
              </div>
            </SettingRow>
          </Show>
          <Show when={store.daemonApi() >= SCREEN_API}>
            <SettingRow id="mobile-screen" wide>
              <div class="inline-fields" style={{ "align-items": "center" }}>
                <span>{t("Stop hotkey")}</span>
                <input class="text-input mono" data-screen-hotkey style={{ width: "180px", flex: "none" }} value={store.state.settings.screenStopHotkey} onChange={(e) => {
                  const input = e.currentTarget;
                  const hotkey = input.value.trim();
                  // The app checks it as the helper will: two modifiers, one of them Ctrl or Alt.
                  void invoke("screen_prefs", { hotkey, tiles: store.state.settings.screenCrispText })
                    .then(() => store.setSettings({ screenStopHotkey: hotkey }))
                    .catch((err) => { setHotkeyError(errorText(err)); input.value = store.state.settings.screenStopHotkey; });
                }} onInput={() => setHotkeyError(null)} />
                <span class="inline-fields">
                  <Toggle on={store.state.settings.screenCrispText} label={t("Crisp text")} onChange={(on) => store.setSettings({ screenCrispText: on })} />
                  <span>{t("Crisp text")}</span>
                </span>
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
                        <input class="text-input num" type="number" min={TURN_CAP_MIN} max={TURN_CAP_MAX} style={{ width: "7em" }} value={s()?.screen?.[cap.key] ?? ""} disabled={busy()} onChange={(e) => {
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
              <select class="text-input" style={{ width: "auto", flex: "0 1 180px" }} data-dormant value={s()!.dormant_days} disabled={busy()} onChange={(e) => {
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
