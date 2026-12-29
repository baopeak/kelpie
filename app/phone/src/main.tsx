import { render } from "solid-js/web";
import { createEffect } from "solid-js";
import { App, setNewVersion } from "./app";
import { locale } from "./i18n";
import { watchInstall } from "./install-guide";
import { needsCount } from "./inbox-order";
import { lockShown, paired, sessions, shellReload, startApp } from "./phone-state";
import { lookForNew, watchWorker } from "./shell-reload";
import { applyTheme } from "./theme";
import { applyDisplay } from "./prefs";
import "./phone.css";

applyTheme();
applyDisplay();
watchInstall();
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", applyTheme);

render(() => {
  // The language follows the setting; the page title and the app icon badge say how many sessions need you.
  createEffect(() => {
    document.documentElement.lang = locale();
  });
  createEffect(() => {
    // Nothing on a home screen or in a tab says how many need the person while it is locked.
    const n = !paired() || lockShown().clear ? needsCount(sessions()) : 0;
    document.title = n ? `(${n}) Kelpie` : "Kelpie";
    const nav = navigator as Navigator & { setAppBadge?: (n?: number) => Promise<void>; clearAppBadge?: () => Promise<void> };
    void (n ? nav.setAppBadge?.(n) : nav.clearAppBadge?.())?.catch(() => {});
  });
  return <App />;
}, document.getElementById("root")!);

startApp();

// The app shell is kept for offline starts, on secure origins only (HTTPS, Tailscale's HTTPS, localhost):
// browsers refuse a service worker on plain http, where the page simply loads from the computer each time.
// A new version's worker taking this page over reloads it at the next foreground.
if (window.isSecureContext && "serviceWorker" in navigator) {
  watchWorker(navigator.serviceWorker, shellReload, () => setNewVersion(true));
  void navigator.serviceWorker.register("/sw.js", { scope: "/" }).then((reg) => {
    const look = lookForNew(() => void reg.update().catch(() => {}));
    document.addEventListener("visibilitychange", () => !document.hidden && look());
  }, () => {});
}
