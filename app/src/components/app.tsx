import { ErrorBoundary, Match, Show, Switch, createEffect, createMemo, lazy, on, onMount } from "solid-js";
import { errorText, t } from "../lib/i18n";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { store } from "../lib/store";
import { peekView } from "../lib/terminal-host";
import { daemon } from "../lib/ipc";
import { Sidebar } from "./sidebar";
import { WorkspaceView } from "./workspace-view";
import { RightPanel } from "./right-panel";
import { StatusBar } from "./status-bar";
import { OverlayFailed } from "./overlay-failed";
import { mainViewCovered } from "../lib/page-cover";
import { Tips } from "./tips";
import { HoverHints } from "./hover-hints";
import { setEditorTheme } from "../lib/codemirror";
import { WorktreeDialog } from "./worktree-dialog";
import { Welcome } from "./welcome";
import { ContextMenuHost } from "./context-menu";
import { ConflictDialog } from "./files/conflict-dialog";
import { ImageLightbox } from "./image-lightbox";
import { bookmarks } from "../lib/chat-bookmarks";
import { LayoutMenuHost } from "./layout-menu";
import { checkOutOfBandSignIns, resolveAccountForLaunch } from "../lib/accounts";
import { RootUserDialogHost } from "./root-user-dialog";
import { CloseDialogHost } from "./close-dialog";
import { ThemeEditorHost } from "./theme-editor";
import { PaneAppearanceHost } from "./pane-appearance";
import { HostsPage } from "./hosts-page";
import { initSshHosts, vault } from "../lib/ssh-hosts";
import { MobileApprovals } from "./settings/mobile-settings";
import { ChatWaitNotice } from "./chat-wait-notice";
import { SubRequestCards } from "./sub-request-card";
import { daemon as daemonCall, statLocal } from "../lib/ipc";
import { expandLocalPath, hasHomePrefix, isOutsideFile } from "../lib/outside-file";
import { isRemote, loadSshConfigPath, remoteConfigure } from "../lib/remote";
import { initRuns } from "../lib/runs";
import { initSessionUsage } from "../lib/session-usage";
import { initReviewWatch } from "../lib/review-queue";
import { initWorktreeSync } from "../lib/worktree-sync";
import { setCovering } from "../lib/overlays";
import { allViews, setFileLinkOpener, setFileLinkProber, setLinkOpener } from "../lib/terminal-host";
import { openChatFile, openStandaloneLocalFile } from "./chat-open-file";
import { quickPeekTarget } from "../lib/quick-peek-state";
import { stopAudioWithItsTab } from "../lib/audio-tab";
import { sessionFiles } from "./path-menu";
import { resolvePaths } from "../lib/path-resolve";
import { isLocalUrl, openBrowser } from "../lib/browser";
import "../lib/agent-web-pages";
import "../lib/resource-pressure";
import "../lib/usage-ledger";
import { openUrl } from "@tauri-apps/plugin-opener";
import { daemonPalette, findTerminalTheme, setCustomThemes } from "../lib/terminal-themes";
import { checkThemes } from "../lib/theme-io";
import { paneThemes, prunePaneThemes } from "../lib/terminal-appearance";
import { loadPlugins, syncPluginAgents } from "../lib/plugins";
import { initVoice } from "../lib/voice";
import { applyLocale } from "../lib/i18n";
import { VoicePill } from "./voice";
import { startUpdater } from "../lib/updater";
import { CHECKPOINT_API } from "../lib/checkpoint-api";
import { initNotifySync } from "../lib/notify-sync";
import { initLimits } from "../lib/limits";
import { initTakeover } from "../lib/takeover";
import { initPhoneAsk } from "../lib/phone-ask";
import { initAgentBrowser } from "../lib/agent-browser";
import { initScreen } from "../lib/screen";
import { agentPresets } from "../lib/agents";
import { NEW_SESSION_API } from "../lib/attention";
import { buildLaunchCatalogue } from "../lib/phone-launch";

const Board = lazy(() => import("./board").then((m) => ({ default: m.Board })));
const Dashboard = lazy(() => import("./dashboard").then((m) => ({ default: m.Dashboard })));
const SettingsPage = lazy(() => import("./settings/settings-page").then((m) => ({ default: m.SettingsPage })));
const Palette = lazy(() => import("./palette").then((m) => ({ default: m.Palette })));
const NewSessionMenu = lazy(() => import("./new-session-menu").then((m) => ({ default: m.NewSessionMenu })));
const FloatingTerminal = lazy(() => import("./floating-terminal").then((m) => ({ default: m.FloatingTerminal })));
const RunsPage = lazy(() => import("./runs-page").then((m) => ({ default: m.RunsPage })));
const TasksPage = lazy(() => import("./tasks-page").then((m) => ({ default: m.TasksPage })));
const RemoteDialog = lazy(() => import("./remote-dialog").then((m) => ({ default: m.RemoteDialog })));
const AccountsModal = lazy(() => import("./accounts-modal").then((m) => ({ default: m.AccountsModal })));
const AccountSwitchModal = lazy(() => import("./accounts-modal").then((m) => ({ default: m.AccountSwitchModal })));
const PromptLibraryModal = lazy(() => import("./prompt-library-modal").then((m) => ({ default: m.PromptLibraryModal })));
const QuickPeekModal = lazy(() => import("./quick-peek").then((m) => ({ default: m.QuickPeekModal })));
const SavedReplyDialog = lazy(() => import("./bookmarks-panel").then((m) => ({ default: m.SavedReplyDialog })));
const FinishDialog = lazy(() => import("./finish-dialog"));
const ReviewWithDialog = lazy(() => import("./review-with-dialog"));
const TryDialog = lazy(() => import("./try-dialog"));
const UpdateDialog = lazy(() => import("./update-dialog"));
const QuickAnswer = lazy(() => import("./quick-answer"));
const SideQuestionDialog = lazy(() => import("./side-question-dialog"));
const BroadcastModal = lazy(() => import("./broadcast-modal").then((m) => ({ default: m.BroadcastModal })));
const CostPage = lazy(() => import("./cost-page"));
const PrioritiesPage = lazy(() => import("./priorities-page"));

/** Tells the daemon which palette to answer terminal colour queries with. */
function syncDaemonTheme() {
  if (!store.connected()) return;
  const custom = findTerminalTheme(store.state.settings.terminalTheme);
  const theme = custom ? (custom.dark ? "dark" : "light") : store.state.settings.theme ?? "dark";
  void daemon("daemon.set_theme", { theme, palette: custom ? daemonPalette(custom) : undefined }).catch(() => {});
}

export function App() {
  createEffect(syncDaemonTheme);
  stopAudioWithItsTab(() => store.state, () => !!quickPeekTarget());
  startUpdater();
  initNotifySync();
  initLimits();
  createEffect(() => applyLocale(store.state.settings.language));
  // Plugin agents go to the daemon on every connection (it may have restarted without them).
  createEffect(() => store.connected() && void syncPluginAgents(true));
  // Phones show project names (the daemon only knows ids).
  createEffect(() => {
    const names = Object.fromEntries(store.state.projects.map((p) => [p.id, p.name]));
    if (store.connected()) void daemonCall("mobile.set_projects", { projects: names }).catch(() => {});
  });
  // Phones start sessions as this computer's launchers would (phone-launch.ts). The daemon keeps that in memory only, so it goes on every
  // connection and after any change to the projects, profiles, permission mode, accounts, hidden agents or presets, a moment later.
  // A catalogue the daemon refuses leaves phones with none (it never keeps the one before, which may hold settings since changed): said
  // once for each reason, until one is accepted.
  let launchTimer: ReturnType<typeof setTimeout> | undefined;
  let launchRefused: string | null = null;
  createEffect(() => {
    // A push still pending when the connection drops is dropped with it: sent on a closed connection it would fail, and be told as a refusal.
    clearTimeout(launchTimer);
    if (!store.connected() || store.daemonApi() < NEW_SESSION_API) return;
    const catalogue = buildLaunchCatalogue(store.state, agentPresets(), (kind) =>
      store.profileLaunch(kind, { account: resolveAccountForLaunch(kind) }),
    );
    launchTimer = setTimeout(
      () =>
        void daemonCall("mobile.set_launch", catalogue).then(
          () => (launchRefused = null),
          (e) => {
            const why = errorText(e);
            console.warn("phones cannot start sessions: the launch catalogue was refused:", why);
            if (why !== launchRefused) store.notify(t("Phones cannot start sessions until this is fixed: {error}", { error: why }), undefined, 10000);
            launchRefused = why;
          },
        ),
      400,
    );
  });
  // Remote projects' ssh calls use the configured SSH config file.
  createEffect(() => void remoteConfigure(store.state.settings.sshConfig?.trim() || null).catch(() => {}));
  createEffect(() => setCovering("floating-terminal", !!(store.state.settings.floatingTerminal && store.state.floating?.open)));
  createEffect(() => {
    const mode = store.state.settings.keepAwake ?? "off";
    if (store.connected()) void daemon("daemon.set_awake", { mode }).catch(() => {});
  });
  createEffect(() => {
    const enabled = store.state.settings.prioritizeVisible ?? true;
    if (store.connected()) void daemon("daemon.set_priority", { enabled }).catch(() => {});
  });
  createEffect(() => {
    const on = store.state.settings.checkpoints ?? false;
    if (store.connected() && store.daemonApi() >= CHECKPOINT_API) void daemon("checkpoint.set_enabled", { enabled: on }).catch(() => {});
  });
  createEffect(() => {
    const on = store.state.settings.agentsScripting ?? true;
    if (store.connected()) void daemon("daemon.set_policy", { agents_control_others: on }).catch(() => {});
  });
  createEffect(() => {
    const on = store.state.settings.autoContinue ?? true;
    if (store.connected()) void daemon("daemon.set_policy", { auto_continue: on }).catch(() => {});
  });
  // The person's own themes join every theme list (a damaged entry in the state file is left out).
  createEffect(() => setCustomThemes(checkThemes(store.state.settings.customThemes)));
  // A host's appearance, a pane's own theme or one of the person's themes changed: repaint the terminals
  // (each picks up what applies to it), without reconnecting.
  const looks = createMemo(() =>
    JSON.stringify([
      vault().hosts.map((h) => [h.alias, h.terminalTheme, h.fontFamily, h.fontSize, h.lineHeight, h.cursorStyle, h.cursorBlink]),
      paneThemes(),
      store.state.settings.customThemes,
    ]),
  );
  createEffect(on(looks, () => { for (const v of allViews()) v.applySettings(store.state.settings); }, { defer: true }));
  // A pane's own theme lasts until its session closes.
  createEffect(() => prunePaneThemes((id) => !!store.sessions[id]));
  // Hibernated agents resume as soon as their pane is on screen.
  createEffect(() => store.wakeVisible());
  // Theme, density and interface scale are plain CSS switches on the root element.
  createEffect(() => {
    const s = store.state.settings;
    const root = document.documentElement;
    root.dataset.theme = s.theme ?? "dark";
    setEditorTheme(s.theme !== "light");
    // Remembered outside the state file so the next launch paints the right theme at once.
    try {
      localStorage.setItem("kelpie-theme", s.theme ?? "dark");
    } catch {
      /* storage unavailable: the theme still applies once the state is loaded */
    }
    root.dataset.density = s.density ?? "comfortable";
    root.dataset.hideIdentity = s.hideIdentity ? "1" : "";
    root.style.setProperty("--ui-scale", String(s.uiScale ?? 1));
    // The terminal area takes the terminal colour theme's background.
    const custom = findTerminalTheme(s.terminalTheme);
    if (custom) root.style.setProperty("--terminal-bg", custom.colors[0]);
    else root.style.removeProperty("--terminal-bg");
  });
  onMount(() => {
    initRuns();
    initTakeover();
    initPhoneAsk();
    initAgentBrowser();
    initScreen();
    initSessionUsage();
    initReviewWatch();
    initWorktreeSync();
    void loadSshConfigPath().catch(() => {});
    void initSshHosts();
    void loadPlugins();
    initVoice();
    // Detect out-of-band CLI sign-ins (e.g. agy / devin) on startup and whenever the window regains focus.
    const cliTimer = window.setTimeout(() => void checkOutOfBandSignIns(), 2500);
    const onFocus = () => void checkOutOfBandSignIns();
    window.addEventListener("focus", onFocus);
    // Clean up listener on unmount if ever remounted.
    void cliTimer;
    // Dev-server links from terminals open next to the terminal.
    setLinkOpener((uri) => (store.state.settings.localhostInBrowser !== false && isLocalUrl(uri) && store.activeProject() ? openBrowser(uri, "right") : void openUrl(uri)));
    // A file path Ctrl/Cmd-clicked in a terminal: found from the session's folder, opened in its project's viewer,
    // or in Quick Peek / active project when clicked from a floating terminal without a project.
    setFileLinkOpener((sessionId, ref, e) => {
      const files = sessionFiles(sessionId);
      const s = store.sessions[sessionId];
      if (files) void openChatFile(files.project, ref, undefined, files.cwd, e);
      else if (!s?.remote) void openStandaloneLocalFile(ref, e, { cwd: s?.cwd });
    });
    // Folder candidates in terminal text become links only when they exist in the project (or on this computer for `~/…` / absolute paths).
    setFileLinkProber(async (sessionId, candidates) => {
      const files = sessionFiles(sessionId);
      const s = store.sessions[sessionId];
      const base = files ? await resolvePaths(files.project.path, files.cwd, candidates) : candidates.map(() => null);
      if (files ? isRemote(files.project) : s?.remote) return base;
      return Promise.all(
        candidates.map(async (c, i) => {
          if (base[i]) return base[i];
          if (hasHomePrefix(c) || isOutsideFile(expandLocalPath(c))) {
            const hit = await statLocal(c).catch(() => null);
            if (hit) return { rel: hit.abs, is_dir: hit.is_dir };
          }
          return null;
        }),
      );
    });
    // Files dropped from Explorer/Finder onto a terminal paste their (quoted) paths.
    void getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type !== "drop") return;
      const { x, y } = event.payload.position;
      const ratio = window.devicePixelRatio || 1;
      const el = document.elementFromPoint(x / ratio, y / ratio)?.closest<HTMLElement>("[data-session]");
      const view = el && peekView(el.dataset.session!);
      if (!view) return;
      const quote = (p: string) => (/[\s'"&()]/.test(p) ? `"${p}"` : p);
      view.paste(event.payload.paths.map(quote).join(" ") + " ");
      view.focus();
    });
  });

  // The main view stays mounted under a full-window page; `inert` takes it out of the accessibility tree and the tab order.
  const covered = () => mainViewCovered(store.overlay());

  return (
    <div class="app" style={{ "--sidebar-w": `${store.state.settings.sidebarWidth}px`, "--right-w": `${store.state.settings.rightPanelWidth}px` }}>
      <Sidebar inert={covered() || undefined} />
      <div class="main" inert={covered() || undefined}>
        <div class="workarea">
          <div class="center">
            <Show when={store.activeProject()} fallback={<Welcome />} keyed>
              {(project) => <WorkspaceView project={project} />}
            </Show>
          </div>
          <Show when={store.activeProject() && store.workspace(store.activeProject()!.id).rightPanel ? store.activeProject() : null} keyed>
            {(project) => <RightPanel project={project} />}
          </Show>
        </div>
        <VoicePill />
        <StatusBar />
      </div>
      <ChatWaitNotice />
      {/* A page that fails while drawn must not leave its overlay set with nothing to close it (see OverlayFailed). */}
      <ErrorBoundary fallback={(error, reset) => <OverlayFailed error={error} close={() => { store.setOverlay(null); reset(); }} />}>
      <Switch>
        <Match when={store.overlay() === "dashboard"}><Dashboard /></Match>
        <Match when={store.overlay() === "settings"}><SettingsPage /></Match>
        <Match when={store.overlay() === "accounts"}><AccountsModal /></Match>
        <Match when={store.overlay() === "account-switch"}><AccountSwitchModal /></Match>
        <Match when={store.overlay() === "prompt-library"}><PromptLibraryModal /></Match>
        <Match when={store.overlay() === "broadcast"}><BroadcastModal /></Match>
        <Match when={store.overlay() === "newsession"}><NewSessionMenu /></Match>
        <Match when={store.overlay() === "board"}><Board /></Match>
        <Match when={store.overlay() === "runs"}><RunsPage /></Match>
        <Match when={store.overlay() === "tasks"}><TasksPage /></Match>
        <Match when={store.overlay() === "remote"}><RemoteDialog /></Match>
        <Match when={store.overlay() === "hosts"}><HostsPage /></Match>
        <Match when={store.overlay() === "worktree"}><WorktreeDialog /></Match>
        <Match when={store.overlay() === "update"}><UpdateDialog /></Match>
        <Match when={store.overlay() === "finish"}><FinishDialog /></Match>
        <Match when={store.overlay() === "review"}><ReviewWithDialog /></Match>
        <Match when={store.overlay() === "try"}><TryDialog /></Match>
        <Match when={store.overlay() === "answer"}><QuickAnswer /></Match>
        <Match when={store.overlay() === "sidequestion"}><SideQuestionDialog /></Match>
        <Match when={store.overlay() === "cost"}><CostPage /></Match>
        <Match when={store.overlay() === "priorities"}><PrioritiesPage /></Match>
        <Match when={["palette", "quickopen", "jump"].includes(store.overlay() ?? "") && store.overlay()} keyed>
          {(o) => <Palette scope={o === "quickopen" ? "files" : o === "jump" ? "sessions" : "all"} />}
        </Match>
      </Switch>
      </ErrorBoundary>
      <Show when={store.state.settings.floatingTerminal && store.state.floating?.open}>
        <FloatingTerminal />
      </Show>
      <RootUserDialogHost />
      <CloseDialogHost />
      <ContextMenuHost />
      <PaneAppearanceHost />
      <ThemeEditorHost />
      <ConflictDialog />
      <Show when={bookmarks.shown()}><SavedReplyDialog /></Show>
      <Show when={quickPeekTarget()}><QuickPeekModal /></Show>
      <ImageLightbox />
      <LayoutMenuHost />
      <MobileApprovals />
      <SubRequestCards />
      <Tips />
      <HoverHints />
      <Show when={store.toast()}>
        {(t) => (
          <div class="toast">
            <span>{errorText(t().text)}</span>
            <Show when={t().action}>
              {(a) => <button class="btn" style={{ height: "24px", "margin-left": "10px" }} onClick={(e) => a().run(e)}>{a().label}</button>}
            </Show>
          </div>
        )}
      </Show>
    </div>
  );
}
