import type { StoreCtx } from "./context";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { disposeView } from "../terminal-host";
import { loadAgentPresets } from "../agents";
import { shellAccountEnv } from "../accounts";
import { SessionKind } from "../types";

export function createFloating(ctx: StoreCtx) {
  const { state, sessions, setSessions } = ctx;
  /** A floating-terminal session in the home folder (`opts` for a one-off command, e.g. an
   *  agent's sign-in). */
  async function newFloating(kind: SessionKind = "shell", opts: { args?: string[]; env?: Record<string, string>; name?: string } = {}) {
    const home = (await ipc.platformInfo().catch(() => null))?.home ?? ".";
    const launch = ctx.deps.profileLaunch(kind);
    try {
      const shellEnv = kind === "shell" ? shellAccountEnv() : undefined;
      const env = opts.env || shellEnv ? { ...(launch.env ?? {}), ...(shellEnv ?? {}), ...(opts.env ?? {}) } : launch.env;
      const info = await ipc.createSession({ kind, cwd: home, name: opts.name, args: opts.args ?? (kind === "shell" ? state.settings.shellArgs : launch.args), env, cols: 120, rows: 24 });
      setSessions(info.id, info);
      ctx.deps.update((s) => {
        s.floating ??= { sessions: [], active: null, open: true };
        s.floating.sessions.push(info.id);
        s.floating.active = info.id;
        s.floating.open = true;
      });
      return info.id;
    } catch (e) {
      ctx.deps.notify(t("Could not start a terminal: {error}", { error: String(e) }));
      return null;
    }
  }

  function toggleFloating(open?: boolean) {
    const next = open ?? !state.floating?.open;
    ctx.deps.update((s) => {
      s.floating ??= { sessions: [], active: null, open: false };
      // Forget sessions closed elsewhere.
      s.floating.sessions = s.floating.sessions.filter((id) => sessions[id]);
      if (s.floating.active && !sessions[s.floating.active]) s.floating.active = s.floating.sessions[0] ?? null;
      s.floating.open = next;
    });
    if (next && !state.floating.sessions.length) void newFloating();
  }

  function selectFloating(id: string) {
    ctx.deps.update((s) => (s.floating.active = id));
  }

  async function closeFloating(id: string) {
    const s = sessions[id];
    disposeView(id);
    if (s) await ipc.daemon("session.close", { handle: s.handle }).catch(() => {});
    ctx.deps.update((st) => {
      st.floating.sessions = st.floating.sessions.filter((x) => x !== id);
      if (st.floating.active === id) st.floating.active = st.floating.sessions[st.floating.sessions.length - 1] ?? null;
      if (!st.floating.sessions.length) st.floating.open = false;
    });
  }

  /** Sets (chord) or clears ("") a shortcut override; `null` restores the default. */
  function setShortcut(commandId: string, chord: string | null) {
    ctx.deps.update((s) => {
      s.keymap ??= {};
      if (chord === null) delete s.keymap[commandId];
      else s.keymap[commandId] = chord;
    });
  }

  /** Per-connection setup: feature check, agent table, folder notes, keep-awake mode. */
  async function onConnected() {
    // Before any wait: a phone's start heard live meanwhile moves it on (`loadPhoneStarts`).
    const phoneStartsSeen = state.phoneStartsSeen;
    // Before resuming interrupted agents: a hand-over decision must see them start.
    await ctx.deps.checkDaemonApi();
    void loadAgentPresets();
    void ctx.deps.loadMeta();
    if (ctx.deps.useDaemonNotes()) void ctx.deps.loadNotes().then(ctx.deps.moveNotesToDaemon);
    void ipc.daemon("daemon.set_awake", { mode: state.settings.keepAwake ?? "off" }).catch(() => {});
    void ipc.daemon("daemon.set_priority", { enabled: state.settings.prioritizeVisible ?? true }).catch(() => {});
    void ipc.daemon("daemon.set_policy", { agents_control_others: state.settings.agentsScripting ?? true, auto_continue: state.settings.autoContinue ?? true }).catch(() => {});
    void ctx.deps.loadSubState();
    void ctx.deps.loadOwed();
    void ctx.deps.loadPriorityState();
    void ctx.deps.loadPhoneStarts(phoneStartsSeen);
    ctx.deps.resumeInterrupted();
  }

  return { newFloating, toggleFloating, selectFloating, closeFloating, setShortcut, onConnected };
}
