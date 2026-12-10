// Session Daemon and About sections.
import { Show, Suspense, createResource, createSignal, lazy, onMount } from "solid-js";
import { getVersion } from "@tauri-apps/api/app";
import { store } from "../../lib/store";
import { errorText, t } from "../../lib/i18n";
import { autostartGet, autostartSet, daemon, platformInfo, revealEntry } from "../../lib/ipc";
import { Choice, SettingRow, Toggle } from "./setting-row";
import { BrandMark, BrandWordmark, Kip } from "../brand";
import { confirmDialog } from "../../lib/confirm-dialog";
import { checkForUpdate } from "../../lib/updater";

interface DaemonInfo {
  version: string;
  protocol: number;
  api?: number;
  pid: number;
  data_dir: string;
  endpoint: string;
  sessions: number;
}

const [platform] = createResource(() => platformInfo().catch(() => null));

// Export / import loads when its row is shown, not with the app.
const ConfigTransfer = lazy(() => import("./config-transfer"));

export function DaemonSettings() {
  const [info, { refetch }] = createResource(() => store.connected(), () => daemon<DaemonInfo>("daemon.info").catch(() => null));
  const onClose = () => store.state.settings.daemonOnClose ?? "stop";
  const [autostartEnabled, setAutostartEnabled] = createSignal<boolean | null>(null);
  const [autostartProblem, setAutostartProblem] = createSignal("");
  const startMinimized = () => store.state.settings.startMinimized ?? false;
  onMount(() => {
    void autostartGet().then(
      (enabled) => setAutostartEnabled(enabled),
      (e) => setAutostartProblem(t("Could not read automatic startup: {error}", { error: errorText(e) })),
    );
  });
  const writeAutostart = async (enabled: boolean, minimized: boolean) => {
    setAutostartProblem("");
    try {
      await autostartSet(enabled, minimized);
      setAutostartEnabled(enabled);
      if (enabled) store.setSettings({ startMinimized: minimized });
    } catch (e) {
      setAutostartProblem(t("Could not change automatic startup: {error}", { error: errorText(e) }));
    }
  };
  const stopAll = async () => {
    if (!(await confirmDialog(t("Stop the session daemon and every running session?")))) return;
    await daemon("daemon.shutdown", { kill_sessions: true }).catch(() => {});
    setTimeout(() => void refetch(), 1500);
  };
  return (
    <>
      <SettingRow id="daemon-info" wide>
        <Show when={info()} fallback={<span class="muted-inline">{t("Not connected")}</span>}>
          {(d) => (
            <div class="kv">
              <span>{t("Version")}</span><span>{d().version}</span>
              <span>{t("Process")}</span><span>{d().sessions === 1 ? t("pid {pid} · {n} session", { pid: d().pid, n: d().sessions }) : t("pid {pid} · {n} sessions", { pid: d().pid, n: d().sessions })}</span>
              <span>{t("Endpoint")}</span><span class="mono">{d().endpoint}</span>
            </div>
          )}
        </Show>
      </SettingRow>
      <SettingRow id="daemon-on-close" wide>
        <div class="inline-fields" style={{ "flex-wrap": "wrap" }}>
          <Choice value={onClose()} options={[["stop", t("Stop the session daemon and its sessions")], ["keep", t("Keep it running in the background")]]} onChange={(v) => store.setSettings({ daemonOnClose: v })} />
          <Show when={onClose() === "stop"}>
            <label class="check-label">
              <input type="checkbox" data-field="ask-before-stop" checked={store.state.settings.askBeforeStop ?? true} onChange={(e) => store.setSettings({ askBeforeStop: e.currentTarget.checked })} />
              {t("Ask first when something still runs")}
            </label>
          </Show>
        </div>
      </SettingRow>
      <SettingRow id="start-at-login" wide aside={
        <Toggle on={autostartEnabled() ?? false} disabled={autostartEnabled() === null} label={t("Start Kelpie when you sign in")} onChange={(on) => void writeAutostart(on, startMinimized())} />
      }>
        <Show when={autostartProblem()}><div class="form-note error">{autostartProblem()}</div></Show>
      </SettingRow>
      <SettingRow id="start-minimized">
        <Toggle on={startMinimized()} disabled={!autostartEnabled()} label={t("Start minimized")} onChange={(on) => void writeAutostart(true, on)} />
      </SettingRow>
      <SettingRow id="daemon-data" wide>
        <div class="kv">
          <span>{t("Folder")}</span><span class="mono">{info()?.data_dir ?? platform()?.data_dir ?? ""}</span>
        </div>
        <div class="inline-fields">
          <button class="btn" onClick={() => void revealEntry(info()?.data_dir ?? platform()!.data_dir, "").catch((e) => store.notify(String(e)))}>{t("Open folder")}</button>
          <button class="btn" onClick={() => void revealEntry(info()?.data_dir ?? platform()!.data_dir, "logs/kelpied.log").catch((e) => store.notify(String(e)))}>{t("Show log file")}</button>
        </div>
      </SettingRow>
      <SettingRow id="config-transfer" wide>
        <Suspense fallback={<div class="muted-inline">{t("Loading…")}</div>}>
          <ConfigTransfer />
        </Suspense>
      </SettingRow>
      <SettingRow id="daemon-stop">
        <button class="btn danger" onClick={() => void stopAll()}>{t("Stop daemon & all sessions")}</button>
      </SettingRow>
    </>
  );
}

export function AboutSettings() {
  const [version] = createResource(() => getVersion().catch(() => "?"));
  const checkNow = async () => {
    try {
      const found = await checkForUpdate(true);
      if (found) store.setOverlay("update");
      else store.notify(t("Kelpie is up to date"));
    } catch (e) {
      store.notify(t("Could not check for updates: {error}", { error: String(e) }));
    }
  };
  return (
    <>
    <SettingRow id="update-checks">
      <div style={{ display: "flex", "align-items": "center", gap: "10px" }}>
        <Toggle on={store.state.settings.updateChecks ?? true} onChange={(on) => store.setSettings({ updateChecks: on })} />
        <button class="btn" onClick={() => void checkNow()}>{t("Check now")}</button>
      </div>
    </SettingRow>
    <SettingRow id="version" wide>
      <div class="about-hero">
        <Kip mood="peek" size={72} />
        <div class="about-brand">
          <BrandMark />
          <BrandWordmark height={18} />
        </div>
      </div>
      <div class="kv">
        <span>Kelpie</span><span>{version()}</span>
        <span>{t("Platform")}</span><span>{({ windows: "Windows", macos: "macOS", linux: "Linux" } as Record<string, string>)[platform()?.os ?? ""] ?? platform()?.os ?? ""}</span>
        <span>{t("Stack")}</span><span>Tauri 2 · SolidJS · xterm.js · Rust session daemon</span> {/* i18n-ignore: product names */}
      </div>
      <div class="about-note">
        {t("Agent names and logos are trademarks of their owners, shown only to identify the tools Kelpie launches. Kelpie is not affiliated with or endorsed by them.")}
      </div>
    </SettingRow>
    </>
  );
}
