import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { redact } from "../lib/ipc";
import { getView, openTerminalLink, parkView, sessionAppearance } from "../lib/terminal-host";
import { looksLikePathSelection, sanitizePathQuery, setQuickOpenPrefill } from "../lib/file-finder";
import { openChatFile, openStandaloneLocalFile } from "./chat-open-file";
import { Icon } from "./icons";
import { openContextMenu, type MenuItem } from "./context-menu";
import { fileRefMenuItems, linkMenuItems, sessionFiles, standaloneFileRefMenuItems } from "./path-menu";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { isMac } from "../lib/platform";
import { isAgentKind, kindInfo, launchableAgents } from "../lib/agents";
import { formatTime } from "../lib/i18n";
import { isComposerDocked, toggleDockedComposer } from "../lib/composer-state";
import { accountsOf, isAccountAgent, sessionAccount, switchSessionAccount } from "../lib/accounts";
import { getCachedQuota, rankAccountsByQuota } from "../lib/quota-cache";
import { shownName } from "../lib/identity-mask";
import { quickCommandsFor } from "../lib/quick-commands";
import { t } from "../lib/i18n";
import { commandHint as hint } from "../lib/commands";
import { canReloadAgent, handOffSession, reloadAgentSession, sessionTranscript } from "../lib/agent-actions";
import { hostOf } from "../lib/ssh-hosts";
import { paneTheme } from "../lib/terminal-appearance";
import { openPaneAppearance } from "./pane-appearance";
import { selectionSource } from "../lib/composer-state";
import { chooseAgentAndSend, sendSelectionToAgent, stageQuoteForPrompt } from "../lib/send-to-agent";
import { buildTerminalDiagnosticPrompt } from "../lib/terminal-diagnostics";
import { canAskSideQuestion, openSideQuestion } from "../lib/side-questions";

export function TerminalPane(props: { sessionId: string; focused: boolean }) {
  let host!: HTMLDivElement;
  let findInput!: HTMLInputElement;
  const session = () => store.sessions[props.sessionId];
  const view = getView(props.sessionId, store.state.settings);
  const [finding, setFinding] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [historyOpen, setHistoryOpen] = createSignal(false);
  let lastPhonePromptTs = 0;

  // Record prompts submitted from a paired phone so Desktop's Pinned Prompt Strip and Gutter Rail stay in sync.
  createEffect(() => {
    const lp = session()?.last_prompt;
    if (!lp || !lp.text || lp.ts === lastPhonePromptTs) return;
    lastPhonePromptTs = lp.ts;
    view.recordPrompt(lp.text, lp.source === "phone" ? "phone" : "composer", lp.ts);
  });

  const latestPrompt = () => {
    const list = view.prompts();
    return list.length ? list[list.length - 1] : null;
  };
  const showPinnedPrompt = () =>
    store.state.settings.pinnedTerminalPrompt !== false && isAgentKind(session()?.kind ?? "") && !!latestPrompt();
  /** Background of the pane's own theme (its pick or its host's) around the terminal; the app's theme is the page's own. */
  const hostBg = () => {
    if (!paneTheme(props.sessionId) && !hostOf(session()?.remote)?.terminalTheme) return undefined;
    return sessionAppearance(props.sessionId, store.state.settings).theme.background;
  };

  onMount(() => {
    view.mount(host);
    // (Re)attach whenever the daemon (re)connects or the session's handle changes.
    createEffect(() => {
      const s = session();
      if (s && store.connected() && (!view.attached || view.handle !== s.handle)) void view.attach(s.handle);
    });
    createEffect(() => {
      if (props.focused && store.overlay() === null) queueMicrotask(() => view.focus());
    });
    const onFind = () => {
      if (!props.focused) return;
      setFinding(true);
      findInput?.focus();
      findInput?.select();
    };
    window.addEventListener("kelpie:find", onFind);
    // What is selected here is what `@selection` in a composer stands for.
    const selection = selectionSource(() => (view.term.hasSelection() ? { text: view.term.getSelection(), source: "terminal" as const } : null));
    const selecting = view.term.onSelectionChange(selection.changed);
    onCleanup(() => {
      selecting.dispose();
      selection.dispose();
      window.removeEventListener("kelpie:find", onFind);
      parkView(props.sessionId);
    });
  });

  const find = (forward: boolean) => {
    const q = query();
    if (!q) return;
    // Match highlights must read on both terminal backgrounds.
    const light = store.state.settings.theme === "light";
    const opts = {
      decorations: light
        ? { matchOverviewRuler: "#b7791f", activeMatchColorOverviewRuler: "#b4501f", matchBackground: "#fbe7a6", activeMatchBackground: "#b9d2fb" }
        : { matchOverviewRuler: "#f2c96d", activeMatchColorOverviewRuler: "#e8743b", matchBackground: "#5a4a1a", activeMatchBackground: "#1f4b7a" },
    };
    if (forward) view.search.findNext(q, opts);
    else view.search.findPrevious(q, opts);
  };

  const closeFind = () => {
    setFinding(false);
    view.search.clearDecorations();
    view.focus();
  };

  const restart = () => {
    const s = session();
    if (s) void store.resumeSession(s.id);
  };

  const transcript = async () => {
    const s = session();
    return s ? sessionTranscript(s) : "";
  };

  const menu = (e: MouseEvent) => {
    const s = session();
    const picked = view.term.hasSelection() ? view.term.getSelection() : "";
    const at = () => new MouseEvent("contextmenu", { clientX: e.clientX, clientY: e.clientY });
    const askDiagnostic = (mode: "fix" | "explain") => {
      if (!s?.project_id) return;
      const projectId = s.project_id;
      const name = sessionLabel(s);
      const clickAt = at();
      const source = picked ? Promise.resolve(picked) : sessionTranscript(s, 100);
      void source
        .then((raw) => {
          const prompt = buildTerminalDiagnosticPrompt(raw, mode, name);
          if (!prompt) return store.notify(t("Terminal output is empty."));
          chooseAgentAndSend(clickAt, projectId, prompt);
        })
        .catch((err) => store.notify(String(err)));
    };
    const items: MenuItem[] = [
      { label: t("Copy"), hint: isMac ? "⌘C" : "Ctrl+C", run: () => view.term.hasSelection() && void writeText(view.term.getSelection()) },
      { label: t("Paste"), hint: isMac ? "⌘V" : "Ctrl+V", run: () => void view.pasteFromClipboard() },
      { label: t("Select All"), run: () => view.term.selectAll() },
      ...(picked && looksLikePathSelection(picked)
        ? [
            {
              label: t("Quick Peek File…"),
              run: () => {
                const { query, line } = sanitizePathQuery(picked);
                if (!query) return;
                const files = sessionFiles(props.sessionId);
                if (files) void openChatFile(files.project, { path: query, line }, undefined, files.cwd, undefined, { peek: true });
                else if (!s?.remote) void openStandaloneLocalFile({ path: query, line }, undefined, { cwd: s?.cwd, peek: true });
              },
            },
            {
              label: t("Find & Open File…"),
              run: () => {
                const { query } = sanitizePathQuery(picked);
                setQuickOpenPrefill({ query, scope: "project", includeIgnored: true });
                store.setOverlay("quickopen");
              },
            },
          ]
        : []),
      ...(picked && s?.project_id
        ? [
            { label: t("Send Selection to Agent…"), run: () => sendSelectionToAgent(at(), s.project_id!, { text: picked, source: "terminal" }) },
            { label: t("Stage Quote for Prompt"), run: () => stageQuoteForPrompt(s.project_id!, { source: "terminal", text: picked, sessionLabel: sessionLabel(s) }) },
            ...(canAskSideQuestion(s) ? [{ label: t("Ask a side question…"), run: () => openSideQuestion(s.id, { text: picked, source: "terminal" }) }] : []),
          ]
        : []),
      ...(s?.project_id
        ? [
            { label: picked ? t("Fix Selection with Agent…") : t("Fix Output with Agent…"), run: () => askDiagnostic("fix") },
            { label: picked ? t("Explain Selection with Agent…") : t("Explain Output with Agent…"), run: () => askDiagnostic("explain") },
          ]
        : []),
      { label: t("Copy Context"), run: () => void transcript().then(redact).then((text) => writeText(text)).then(() => store.notify(t("Copied the last 400 lines"))) },
      { label: t("Find…"), run: () => { setFinding(true); queueMicrotask(() => findInput?.focus()); } },
      { label: t("Clear"), run: () => view.term.clear() },
      { label: t("Appearance…"), run: () => openPaneAppearance(props.sessionId, e.clientX, e.clientY) },
      null,
      { label: t("Split Right…"), run: () => s?.project_id && store.splitPicker(s.project_id, "right") },
      { label: t("Split Down…"), run: () => s?.project_id && store.splitPicker(s.project_id, "down") },
    ];
    const quick = quickCommandsFor(s?.project_id ?? null);
    if (quick.length) {
      items.push(null);
      for (const c of quick.slice(0, 8)) items.push({ label: t("Insert: {label}", { label: c.label }), run: () => { view.paste(c.text); view.focus(); } });
    }
    if (s && canReloadAgent(s)) {
      items.push(null, { label: t("Reload CLI (Refresh Auth)"), run: () => void reloadAgentSession(s) });
    }
    if (s && isAccountAgent(s.kind) && !s.remote) {
      const current = sessionAccount(s)?.id ?? null;
      const candidates: { item: import("../lib/types").AgentAccount | null; cached: ReturnType<typeof getCachedQuota> }[] = [];
      if (current !== null) candidates.push({ item: null, cached: getCachedQuota(s.kind, null) });
      for (const a of accountsOf(s.kind)) {
        if (a.id !== current) candidates.push({ item: a, cached: getCachedQuota(s.kind, a.id) });
      }
      const ranked = rankAccountsByQuota(candidates);
      if (ranked.length) {
        items.push(null);
        for (const r of ranked) {
          const who = r.item ? shownName(r.item.label) : t("Default");
          const suffix = r.expired
            ? ` (${t("Sign-in expired")})`
            : r.remaining != null
              ? ` (${t("{pct}% left", { pct: r.remaining })})`
              : "";
          items.push({ label: t("Switch account → {account}", { account: who + suffix }), run: () => void switchSessionAccount(s, r.item) });
        }
      }
    }
    if (s && isAgentKind(s.kind) && s.project_id) {
      items.push(null);
      for (const kind of launchableAgents(store.state.settings.hiddenAgents).filter((k) => k !== s.kind).slice(0, 6)) {
        items.push({ label: t("Hand Off to {agent}", { agent: kindInfo(kind).label }), run: () => void handOffSession(s, kind) });
      }
    }
    // Over a link: what to do with it first, then the terminal's own items.
    const url = view.hoveredUrl;
    const file = view.hoveredFile;
    const files = file ? sessionFiles(props.sessionId) : null;
    if (file && files) {
      return openContextMenu(e, [
        { label: t("Quick Peek"), run: () => void openChatFile(files.project, file, undefined, files.cwd, e, { peek: true }) },
        ...fileRefMenuItems(files.project, file, undefined, files.cwd, e),
        null,
        ...items,
      ]);
    }
    if (file && s && !s.remote) {
      return openContextMenu(e, [
        { label: t("Quick Peek"), run: () => void openStandaloneLocalFile(file, e, { cwd: s.cwd, peek: true }) },
        ...standaloneFileRefMenuItems(file, s.cwd, e),
        null,
        ...items,
      ]);
    }
    openContextMenu(e, url ? [...linkMenuItems(url, () => openTerminalLink(url)), null, ...items] : items);
  };

  return (
    <div class="term-wrap" data-session={props.sessionId} onContextMenu={menu} style={hostBg() ? { background: hostBg() } : undefined}>
      <Show when={showPinnedPrompt() && latestPrompt()}>
        {(lp) => (
          <div class="term-pinned-prompt" data-term-pinned>
            <button type="button" class="term-pinned-main" title={lp().text} onClick={() => setHistoryOpen(!historyOpen())}>
              <span class="term-pinned-glyph" aria-hidden="true">›</span>
              <Show when={lp().source === "phone"}><span class="term-pinned-src" title={t("Sent from phone")}>📱</span></Show>
              <span class="term-pinned-text">{lp().text}</span>
              <span class="term-pinned-count">{view.prompts().length}</span>
            </button>
            <div class="term-pinned-tools">
              <button type="button" class="icon-btn" title={t("Previous prompt") + hint("terminal.prevPrompt")} onClick={() => view.jumpPrompt(-1)}><Icon name="up" size={13} /></button>
              <button type="button" class="icon-btn" title={t("Next prompt") + hint("terminal.nextPrompt")} onClick={() => view.jumpPrompt(1)}><Icon name="down" size={13} /></button>
              <button type="button" class={`icon-btn${isComposerDocked(props.sessionId) ? " active" : ""}`} title={t("Dock input bar")} onClick={() => toggleDockedComposer(props.sessionId)}><Icon name="compose" size={13} /></button>
            </div>
            <Show when={historyOpen()}>
              <div class="term-prompt-pop" role="dialog" aria-label={t("Session prompts")} onPointerDown={(e) => e.stopPropagation()}>
                <For each={[...view.prompts()].reverse().slice(0, 12)}>
                  {(p) => (
                    <div class="term-prompt-row">
                      <button
                        type="button"
                        class="term-prompt-jump"
                        onClick={() => {
                          view.scrollToPrompt(p.id);
                          setHistoryOpen(false);
                          view.focus();
                        }}
                      >
                        <span class="term-prompt-time">{formatTime(p.ts)}</span>
                        <Show when={p.source === "phone"}><span class="term-pinned-src">📱</span></Show>
                        <span class="term-prompt-body">{p.text}</span>
                      </button>
                      <button type="button" class="icon-btn" title={t("Copy")} onClick={() => void writeText(p.text)}><Icon name="copy" size={12} /></button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        )}
      </Show>
      <div class="term-stage">
        <div ref={host} style={{ width: "100%", height: "100%" }} />
        <Show when={view.promptTicks().length > 0}>
          <div class="term-prompt-rail" aria-hidden="true" data-term-prompt-rail>
            <For each={view.promptTicks()}>
              {(tick) => (
                <button
                  type="button"
                  class="term-rail-tick"
                  style={{ top: `${Math.round(tick.ratio * 96 + 2)}%` }}
                  title={`${formatTime(tick.ts)} · ${tick.text}`}
                  onClick={() => {
                    view.scrollToPrompt(tick.id);
                    view.focus();
                  }}
                />
              )}
            </For>
          </div>
        </Show>
      </div>
      <Show when={view.scrolledAway().away}>
        <div class="scroll-pill" data-scroll-pill>
          <button class="icon-btn" title={t("Previous prompt") + hint("terminal.prevPrompt")} onClick={() => view.jumpPrompt(-1)}><Icon name="up" size={13} /></button>
          <button class="icon-btn" title={t("Next prompt") + hint("terminal.nextPrompt")} onClick={() => view.jumpPrompt(1)}><Icon name="down" size={13} /></button>
          <button class="scroll-pill-bottom" data-jump-bottom title={t("Scroll to bottom") + hint("terminal.bottom")} onClick={() => { view.scrollToBottom(); view.focus(); }}>
            {view.scrolledAway().newLines ? t("{n} new lines", { n: view.scrolledAway().newLines }) : t("Back to bottom")} <Icon name="down" size={12} />
          </button>
        </div>
      </Show>
      <Show when={finding()}>
        <div class="findbar">
          <input
            ref={findInput}
            placeholder={t("Find in terminal")}
            value={query()}
            onInput={(e) => { setQuery(e.currentTarget.value); find(true); }}
            onKeyDown={(e) => {
              if (e.key === "Enter") find(!e.shiftKey);
              if (e.key === "Escape") closeFind();
            }}
          />
          <button class="icon-btn" onClick={() => find(false)} title={t("Previous (Shift+Enter)")}><Icon name="up" size={14} /></button>
          <button class="icon-btn" onClick={() => find(true)} title={t("Next (Enter)")}><Icon name="down" size={14} /></button>
          <button class="icon-btn" onClick={closeFind} title={t("Close (Esc)")}><Icon name="close" size={12} /></button>
        </div>
      </Show>
      <Show when={!session()}>
        <div class="pane-overlay"><div class="exit-card"><span class="msg">{store.connected() ? t("Session not available (daemon has no such session)") : t("Session not available (daemon disconnected)")}</span></div></div>
      </Show>
      <Show when={session() && !session()!.alive}>
        <div style={{ position: "absolute", left: "12px", right: "12px", bottom: "10px", "z-index": 6, display: "flex", "justify-content": "center" }}>
          <div class="exit-card" style={{ "flex-direction": "row", padding: "8px 12px" }}>
            <span class="msg">
              {session()!.interrupted
                ? t("Stopped when the session daemon stopped (restart, update or crash)")
                : session()!.exit_code != null
                  ? t("Process exited (code {code})", { code: session()!.exit_code! })
                  : t("Process exited")}
            </span>
            <button class="btn primary" onClick={restart}><Icon name="restart" size={14} /> {store.resumable(session()!) ? t("Resume") : t("Restart")}</button>
          </div>
        </div>
      </Show>
    </div>
  );
}
