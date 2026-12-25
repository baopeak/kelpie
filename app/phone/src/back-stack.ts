// The phone's own Back (Android's button and edge swipe, the iPhone's swipe from the left) for what lies over a view and has no address:
// sheets, the computer's screen, a browser pane. While any is open the history holds one entry of its own above the view's, the same state
// with `over` in it: Back pops that entry, and closes what is on top instead of the view behind it. Closed by a button, the entry goes too.
// Plain logic, its history and its timer passed in, so that it is tested without a browser.

export interface HistoryPort {
  state(): Record<string, unknown> | null;
  push(state: Record<string, unknown>): void;
  replace(state: Record<string, unknown> | null): void;
  back(): void;
  /** Runs `fn` once what goes on now is over (a sheet that closes and opens a session does both in one go). */
  later(fn: () => void): void;
}

export class BackStack {
  private open: { close(): void }[] = [];
  private due = false;
  /** Our own `back()` is on its way. */
  private leaving = false;

  private port: HistoryPort;
  constructor(port: HistoryPort) {
    this.port = port;
  }

  /** Something opened over the view; Back calls `close`. Returns what to call once it is gone, however it went. */
  opened(close: () => void): () => void {
    const it = { close };
    this.open.push(it);
    this.settle();
    return () => {
      const at = this.open.indexOf(it);
      if (at < 0) return;
      this.open.splice(at, 1);
      this.settle();
    };
  }

  /** The app goes to a view of its own (a session, Settings): its entry takes the place of the one for what lay over the last view. */
  enter(state: Record<string, unknown>) {
    if (this.port.state()?.over) this.port.replace(state);
    else this.port.push(state);
    if (this.open.length) this.settle();
  }

  /** The page loaded: nothing lies over anything yet. */
  loaded() {
    const { over, ...rest } = this.port.state() ?? {};
    if (over) this.port.replace(Object.keys(rest).length ? rest : null);
  }

  /** The history moved (`popstate`). */
  popped() {
    if (this.leaving) this.leaving = false;
    else if (!this.port.state()?.over) this.open.pop()?.close();
    this.settle();
  }

  private settle() {
    if (this.due) return;
    this.due = true;
    this.port.later(() => {
      this.due = false;
      if (this.leaving) return;
      const over = !!this.port.state()?.over;
      if (this.open.length && !over) this.port.push({ ...this.port.state(), over: true });
      else if (!this.open.length && over) {
        this.leaving = true;
        this.port.back();
      }
    });
  }
}
