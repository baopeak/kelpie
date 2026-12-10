import type { StoreCtx, Toast } from "./context";
import { produce } from "solid-js/store";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { AppState } from "../types";

export function createPersistence(ctx: StoreCtx) {
  const { state, setState, setToast, setZoomed, loaded } = ctx;
  let saveTimer = 0;
  /** Saves run one at a time, in order: each is flushed to the disk, and on a slow disk an older one must not land after a newer one. */
  let saving: Promise<unknown> = Promise.resolve();
  const queueSave = (snapshot: unknown) => (saving = saving.catch(() => {}).then(() => ipc.saveState(snapshot)));
  const persist = () => {
    if (!loaded() || ctx.persistBlocked.current) return;
    clearTimeout(saveTimer);
    saveTimer = window.setTimeout(() => void queueSave(JSON.parse(JSON.stringify(state))).catch(() => {}), 400);
  };
  const update = (fn: (s: AppState) => void) => {
    setState(produce(fn));
    persist();
  };
  /** Saves now instead of after the debounce, and reports a failure (a settings import must know). */
  async function saveNow() {
    if (!loaded() || ctx.persistBlocked.current) throw new Error(t("App state cannot be saved in this session."));
    clearTimeout(saveTimer);
    await queueSave(JSON.parse(JSON.stringify(state)));
  }
  const canPersist = () => loaded() && !ctx.persistBlocked.current;

  function notify(text: string, action?: Toast["action"], ms = 3500) {
    const t: Toast = { text, action };
    setToast(t);
    setTimeout(() => setToast((cur) => (cur === t ? null : cur)), ms);
  }

  function toggleZoom(tabId: string, paneId: string) {
    setZoomed((z) => {
      const next = { ...z };
      if (next[tabId] === paneId) delete next[tabId];
      else next[tabId] = paneId;
      return next;
    });
  }

  return { queueSave, persist, update, saveNow, canPersist, notify, toggleZoom };
}
