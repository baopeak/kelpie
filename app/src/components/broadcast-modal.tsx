// Multi-Agent Prompt Broadcast modal (inspired by muxel / Chloe / Orca): send a single prompt to
// multiple live terminal and chat sessions across this project, its worktrees, or all projects.
import { For, Show, createEffect, createMemo, createSignal, on, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import {
  broadcastSelectionStats,
  defaultBroadcastSelection,
  eligibleBroadcastSessions,
  executeBroadcast,
  type BroadcastFilter,
  type BroadcastOutcome,
  type BroadcastScope,
} from "../lib/broadcast";
import { broadcastInitialDraft, clearBroadcastDraft } from "../lib/broadcast-state";
import { estimatePromptTokens, formatTokenEstimate } from "../lib/terminal-diagnostics";
import { sendToSession } from "../lib/send-to-agent";
import { redact } from "../lib/ipc";
import { isMac } from "../lib/platform";
import { t } from "../lib/i18n";
import { Icon, KindGlyph } from "./icons";
import { KeyHints } from "./key-hints";
import { Modal } from "./modal";

export function BroadcastModal() {
  let promptEl!: HTMLTextAreaElement;
  const activeProject = () => store.activeProject();
  const [scope, setScope] = createSignal<BroadcastScope>(activeProject() ? "repo" : "all");
  const [filter, setFilter] = createSignal<BroadcastFilter>("agents");
  const [prompt, setPrompt] = createSignal(broadcastInitialDraft());
  const [submitShells, setSubmitShells] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  const [outcomes, setOutcomes] = createSignal<BroadcastOutcome[] | null>(null);

  const targets = createMemo(() =>
    eligibleBroadcastSessions(
      Object.values(store.sessions),
      store.state.projects,
      activeProject()?.id ?? null,
      scope(),
      filter(),
      sessionLabel,
    ),
  );

  const [selected, setSelected] = createSignal<Set<string>>(new Set(defaultBroadcastSelection(targets())));

  // Re-initialize safe defaults whenever the user changes scope or filter.
  createEffect(
    on(
      [scope, filter],
      () => {
        setSelected(new Set(defaultBroadcastSelection(targets())));
        setOutcomes(null);
      },
      { defer: true },
    ),
  );

  onMount(() => {
    clearBroadcastDraft();
    queueMicrotask(() => promptEl?.focus());
  });

  const stats = createMemo(() => broadcastSelectionStats(targets(), selected()));
  const tokens = createMemo(() => estimatePromptTokens(prompt()));

  const toggle = (id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectAll = () => setSelected(new Set(targets().map((x) => x.id)));
  const selectSafe = () => setSelected(new Set(defaultBroadcastSelection(targets())));
  const selectNone = () => setSelected(new Set<string>());

  const close = () => {
    if (!sending()) store.setOverlay(null);
  };

  const send = async () => {
    const text = prompt().trim();
    const chosen = stats().chosen;
    if (sending() || !text || !chosen.length) return;
    setSending(true);
    setOutcomes(null);
    try {
      const safeText = await redact(text);
      const results = await executeBroadcast(chosen, safeText, {
        submitShells: submitShells(),
        send: async (target, body, submit) => {
          // Do not hijack focus across projects/worktrees while broadcasting to multiple sessions.
          await sendToSession(target.session, body, submit, false);
        },
      });
      const pid = activeProject()?.id;
      if (pid) store.rememberPrompt(pid, text);
      const failed = results.filter((r) => !r.ok);
      if (!failed.length) {
        store.notify(
          results.length === 1
            ? t("Broadcast sent to 1 session.")
            : t("Broadcast sent to {n} sessions.", { n: results.length }),
        );
        store.setOverlay(null);
      } else {
        setOutcomes(results);
        // Keep only failed sessions checked so the user can retry them immediately.
        setSelected(new Set(failed.map((f) => f.id)));
      }
    } finally {
      setSending(false);
    }
  };

  return (
    <Modal class="broadcast-modal" onClose={close} canClose={() => !sending()}>
      <div class="modal-head">
        <div>
          <h3>{t("Broadcast Prompt")}</h3>
          <div class="muted-inline">
            {t("Send one prompt to multiple live agents or terminals at once")}
          </div>
        </div>
        <button class="icon-btn" onClick={close} title={t("Close")} disabled={sending()}>
          <Icon name="close" size={14} />
        </button>
      </div>

      <div class="broadcast-controls">
        <div class="broadcast-group" role="group" aria-label={t("Scope")}>
          <Show when={activeProject()}>
            <button class={`pill-btn${scope() === "project" ? " active" : ""}`} onClick={() => setScope("project")}>
              {t("This project")}
            </button>
            <button class={`pill-btn${scope() === "repo" ? " active" : ""}`} onClick={() => setScope("repo")}>
              {t("Repo & worktrees")}
            </button>
          </Show>
          <button class={`pill-btn${scope() === "all" ? " active" : ""}`} onClick={() => setScope("all")}>
            {t("All projects")}
          </button>
        </div>

        <div class="broadcast-group" role="group" aria-label={t("Filter")}>
          <button class={`pill-btn${filter() === "agents" ? " active" : ""}`} onClick={() => setFilter("agents")}>
            {t("Agents")}
          </button>
          <button class={`pill-btn${filter() === "all" ? " active" : ""}`} onClick={() => setFilter("all")}>
            {t("All")}
          </button>
          <button class={`pill-btn${filter() === "idle" ? " active" : ""}`} onClick={() => setFilter("idle")}>
            {t("Idle only")}
          </button>
          <button class={`pill-btn${filter() === "shells" ? " active" : ""}`} onClick={() => setFilter("shells")}>
            {t("Shells")}
          </button>
        </div>

        <span style={{ flex: 1 }} />
        <div class="broadcast-group">
          <button class="link-btn" onClick={selectSafe}>{t("Select ready")}</button>
          <button class="link-btn" onClick={selectAll}>{t("Select all")}</button>
          <button class="link-btn" onClick={selectNone}>{t("None")}</button>
        </div>
      </div>

      <div class="broadcast-targets">
        <Show
          when={targets().length}
          fallback={
            <div class="muted" style={{ padding: "18px 12px", "text-align": "center" }}>
              {t("No running sessions match this filter.")}
            </div>
          }
        >
          <For each={targets()}>
            {(item) => {
              const checked = () => selected().has(item.id);
              return (
                <label class={`broadcast-row${checked() ? " selected" : ""}${item.isWaiting ? " waiting" : ""}`}>
                  <input type="checkbox" checked={checked()} onChange={() => toggle(item.id)} />
                  <KindGlyph kind={item.session.kind} size={18} />
                  <span class="broadcast-name">{item.label}</span>
                  <Show when={item.projectName}>
                    <span class="broadcast-project">{item.projectName}</span>
                  </Show>
                  <Show when={item.isChat}>
                    <span class="broadcast-tag">{t("chat")}</span>
                  </Show>
                  <Show when={item.isWaiting}>
                    <span class="broadcast-tag warn">{t("needs you")}</span>
                  </Show>
                  <Show when={item.isWorking && !item.isWaiting}>
                    <span class="broadcast-tag busy">{t("working")}</span>
                  </Show>
                </label>
              );
            }}
          </For>
        </Show>
      </div>

      <Show when={stats().waitingCount > 0}>
        <div class="broadcast-warn">
          <Icon name="alert" size={14} />
          <span>
            {stats().waitingCount === 1
              ? t("1 selected session is waiting for your input or approval; broadcasting may submit into its prompt.")
              : t("{n} selected sessions are waiting for your input or approval; broadcasting may submit into their prompts.", { n: stats().waitingCount })}
          </span>
        </div>
      </Show>

      <div class="broadcast-editor">
        <textarea
          ref={promptEl}
          class="commit-box broadcast-textarea"
          rows={4}
          placeholder={t("Write a prompt to broadcast to every selected session…")}
          value={prompt()}
          onInput={(e) => setPrompt(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <div class="broadcast-meta">
          <Show when={stats().shellCount > 0}>
            <label class="broadcast-check">
              <input type="checkbox" checked={submitShells()} onChange={(e) => setSubmitShells(e.currentTarget.checked)} />
              <span>{t("Press Enter in shell sessions (unchecked leaves text at the prompt)")}</span>
            </label>
          </Show>
          <span style={{ flex: 1 }} />
          <Show when={tokens() > 0}>
            <span class={`token-chip${tokens() > 4000 ? " warn" : ""}`}>{formatTokenEstimate(tokens())}</span>
          </Show>
        </div>
      </div>

      <Show when={outcomes()}>
        {(list) => (
          <div class="broadcast-outcomes">
            <For each={list()}>
              {(r) => (
                <div class={`broadcast-outcome ${r.ok ? "ok" : "err"}`}>
                  <span>{r.label}</span>
                  <span>{r.ok ? t("Sent") : r.error}</span>
                </div>
              )}
            </For>
          </div>
        )}
      </Show>

      <div class="modal-foot">
        <KeyHints items={[[isMac ? "⌘↩" : "Ctrl+Enter", t("Broadcast")], ["Esc", t("Close")]]} />
        <span style={{ flex: 1 }} />
        <button class="btn" onClick={close} disabled={sending()}>{t("Cancel")}</button>
        <button
          class="btn primary"
          disabled={sending() || !prompt().trim() || stats().total === 0}
          onClick={() => void send()}
        >
          {sending()
            ? t("Broadcasting…")
            : stats().total === 1
              ? t("Broadcast to 1 session")
              : t("Broadcast to {n} sessions", { n: stats().total })}
        </button>
      </div>
    </Modal>
  );
}
