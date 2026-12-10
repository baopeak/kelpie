// In-app updates: checks GitHub Releases through the Rust core (`updater.rs`), offers the
// newer release in the status bar, and installs it now or once no agent is working. Sessions
// keep running through an install: the daemon runs from its own copy and the restarted app
// reconnects to it.
import { createEffect, createSignal, onCleanup } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { t } from "./i18n";
import { store } from "./store";
import type { SessionInfo } from "./types";

export interface UpdateInfo {
  version: string;
  current_version: string;
  notes?: string | null;
  date?: string | null;
}

/** First check after start (the app settles first), then every hour: an offer found earlier goes
 *  stale when a newer release comes out meanwhile. */
export const CHECK_DELAY_MS = 30_000;
export const CHECK_EVERY_MS = 60 * 60 * 1000;
/** How long the notice of a new release stays up; the status bar keeps offering it afterwards. */
const ANNOUNCE_MS = 20_000;

/** The release to offer: a newer one the user did not choose to skip. */
export function offered(info: UpdateInfo | null, skipped?: string): UpdateInfo | null {
  return info && info.version !== skipped ? info : null;
}

/** Whether the connected daemon keeps running through an install: on macOS and Linux (a running
 *  program's file can be replaced: the bundle, AppImage or package is swapped while it runs) unless
 *  it runs from inside an AppImage's mount (its copy could not be made), which ends with the app; on
 *  Windows when it runs from its copy (`…/daemon/<build>/`). */
export function daemonSurvivesUpdate(exe: string | undefined, unix: boolean): boolean {
  if (unix) return !exe || !/\/\.mount_[^/]*\//.test(exe);
  return !!exe && /[\\/]daemon[\\/][^\\/]+[\\/][^\\/]+$/.test(exe);
}

/** No session is working: the moment "install when idle" waits for. */
export function idle(sessions: SessionInfo[]): boolean {
  return !sessions.some((s) => s.alive && s.status === "working");
}

export { olderVersion } from "./version";
import { activeCount, updateMayInstall } from "./transfers";

const [available, setAvailable] = createSignal<UpdateInfo | null>(null);
const [progress, setProgress] = createSignal<{ downloaded?: number; total?: number | null } | null>(null);
const [whenIdle, setWhenIdle] = createSignal(false);
/** This update has to stop the session daemon (it runs from the install folder): it waits for file transfers. */
const [stopsDaemon, setStopsDaemon] = createSignal(false);
export { available, progress, whenIdle, stopsDaemon, setStopsDaemon };

/** Says once per release that it is out: the status bar's offer is easy to miss. A manual check opens the dialog itself, so it
 *  only counts as said. */
function announce(offer: UpdateInfo | null, manual: boolean) {
  if (!offer || offer.version === store.state.settings.announcedUpdate) return;
  store.setSettings({ announcedUpdate: offer.version });
  if (manual) return;
  store.notify(
    t("Kelpie {version} is available", { version: offer.version }),
    { label: t("Update {version}", { version: offer.version }), run: () => store.setOverlay("update") },
    ANNOUNCE_MS,
  );
}

/** Asks for a newer release. A manual check also offers a skipped version and reports errors.
 *  `quiet`: the update dialog is open and shows the result itself, so no notice. */
export async function checkForUpdate(manual = false, quiet = manual): Promise<UpdateInfo | null> {
  try {
    const info = await invoke<UpdateInfo | null>("update_check");
    const offer = offered(info, manual ? undefined : store.state.settings.skippedUpdate);
    setAvailable(offer);
    announce(offer, quiet);
    return info;
  } catch (e) {
    if (manual) throw e;
    return null;
  }
}

/** The update dialog opened: the offer may be from a check hours ago, before a newer release. */
export const refreshOffer = () => checkForUpdate(false, true);

export async function installUpdate() {
  setWhenIdle(false);
  const stop = await listen<{ downloaded?: number; total?: number | null }>("update-progress", (e) => setProgress(e.payload));
  try {
    // Install the newest release, not the one an earlier check found: a release that came out
    // since then would otherwise be one more update away. Offline, the earlier find installs.
    await invoke<UpdateInfo | null>("update_check").then((info) => info && setAvailable(info)).catch(() => {});
    await invoke("update_install");
  } finally {
    stop();
    setProgress(null);
  }
}

export function installWhenIdle() {
  setWhenIdle(true);
}

export function skipUpdate() {
  const version = available()?.version;
  if (version) store.setSettings({ skippedUpdate: version });
  setAvailable(null);
}

/** Call once from inside the app's root: schedules checks while they are enabled and installs a
 *  postponed update as soon as nothing is working. */
export function startUpdater() {
  createEffect(() => {
    if (store.state.settings.updateChecks === false) return;
    const first = setTimeout(() => void checkForUpdate(), CHECK_DELAY_MS);
    const every = setInterval(() => void checkForUpdate(), CHECK_EVERY_MS);
    onCleanup(() => {
      clearTimeout(first);
      clearInterval(every);
    });
  });
  createEffect(() => {
    if (whenIdle() && available() && idle(Object.values(store.sessions)) && updateMayInstall({ daemonStops: stopsDaemon(), transfers: activeCount() })) void installUpdate().catch((e) => store.notify(String(e)));
  });
}
