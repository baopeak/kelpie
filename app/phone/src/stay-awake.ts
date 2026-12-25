// The phone's own display stays on while the computer's screen is shown: a phone that dims and locks by itself ends the screen, which the
// person watching an installer never asked for. The computer still ends it after ten minutes with nothing done.

interface Sentinel {
  release(): Promise<void>;
}
interface Env {
  nav: { wakeLock?: { request(type: "screen"): Promise<Sentinel> } };
  doc: Pick<Document, "visibilityState" | "addEventListener" | "removeEventListener">;
}

/** Keeps the display on until the returned function is called. The browser lets go of the lock whenever the page is hidden, so it is asked for
 *  again when the page is back; a browser without it, or one that refuses (low battery), changes nothing. */
export function stayAwake(env: Env = { nav: navigator as Env["nav"], doc: document }): () => void {
  let held: Sentinel | null = null;
  let over = false;
  const ask = async () => {
    if (over || env.doc.visibilityState !== "visible") return;
    try {
      const got = await env.nav.wakeLock?.request("screen");
      if (!got) return;
      // One at a time: the one before is dead once the page was hidden, and two answers may cross.
      const before = held;
      held = over ? null : got;
      if (over) await got.release();
      else await before?.release();
    } catch {
      /* refused: the phone dims as it always does */
    }
  };
  const back = () => void ask();
  env.doc.addEventListener("visibilitychange", back);
  void ask();
  return () => {
    over = true;
    env.doc.removeEventListener("visibilitychange", back);
    held?.release().catch(() => {});
    held = null;
  };
}
