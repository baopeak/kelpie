// Warp-style Parameterized Prompt & Workflow Library modal: search & filter built-in, personal,
// and repo-local (`.kelpie/prompts/*.md`) templates, fill `{{variables}}` with live preview, edit
// custom templates, and dispatch directly to the focused session, Composer, or a new agent session.
import { For, Show, createEffect, createMemo, createSignal, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import {
  BUILTIN_PROMPTS,
  deleteUserPromptTemplate,
  extractPromptVariables,
  loadProjectPromptTemplates,
  renderPromptTemplate,
  saveUserPromptTemplate,
  userPromptTemplates,
  type WorkspaceContext,
} from "../lib/prompt-library";
import { focusedSession } from "../lib/quick-commands";
import { openComposer } from "../lib/composer-state";
import { sendToSession } from "../lib/send-to-agent";
import { findPane } from "../lib/layout";
import { gitState } from "../lib/git-state";
import { kindInfo, launchableAgents } from "../lib/agents";
import { confirmDialog } from "../lib/confirm-dialog";
import { t } from "../lib/i18n";
import type { PromptTemplate, SessionKind } from "../lib/types";
import { Icon } from "./icons";
import { KeyHints } from "./key-hints";
import { Modal } from "./modal";

export function PromptLibraryModal() {
  let searchEl!: HTMLInputElement;
  const [query, setQuery] = createSignal("");
  const [tag, setTag] = createSignal<string | null>(null);
  const [projectTemplates, setProjectTemplates] = createSignal<PromptTemplate[]>([]);
  const [selectedId, setSelectedId] = createSignal<string>(BUILTIN_PROMPTS[0].id);
  const [varValues, setVarValues] = createSignal<Record<string, string>>({});
  const [editing, setEditing] = createSignal(false);
  const [editId, setEditId] = createSignal<string | undefined>(undefined);
  const [editTitle, setEditTitle] = createSignal("");
  const [editDesc, setEditDesc] = createSignal("");
  const [editTags, setEditTags] = createSignal("");
  const [editAgent, setEditAgent] = createSignal("");
  const [editBody, setEditBody] = createSignal("");

  const activeProject = () => store.activeProject();
  const focused = () => focusedSession();

  onMount(() => {
    searchEl.focus();
    const p = activeProject();
    if (p && !p.remote) {
      void loadProjectPromptTemplates(p.path).then(setProjectTemplates);
    }
  });

  const allTemplates = createMemo<PromptTemplate[]>(() => [
    ...projectTemplates(),
    ...userPromptTemplates(),
    ...BUILTIN_PROMPTS,
  ]);

  const allTags = createMemo<string[]>(() => {
    const set = new Set<string>();
    for (const tpl of allTemplates()) {
      for (const tg of tpl.tags ?? []) set.add(tg);
    }
    return [...set].sort();
  });

  const filtered = createMemo<PromptTemplate[]>(() => {
    const q = query().trim().toLowerCase();
    const tg = tag();
    return allTemplates().filter((tpl) => {
      if (tg && !(tpl.tags ?? []).includes(tg)) return false;
      if (!q) return true;
      const hay = `${tpl.title} ${tpl.description ?? ""} ${(tpl.tags ?? []).join(" ")} ${tpl.body}`.toLowerCase();
      return hay.includes(q);
    });
  });

  const selected = createMemo<PromptTemplate | null>(() => {
    const list = filtered();
    return list.find((x) => x.id === selectedId()) ?? list[0] ?? null;
  });

  createEffect(() => {
    const cur = selected();
    if (cur && cur.id !== selectedId()) setSelectedId(cur.id);
  });

  const workspaceCtx = createMemo<WorkspaceContext>(() => {
    const p = activeProject();
    let file = "";
    if (p) {
      const tab = store.activeTab(p.id);
      const pane = tab ? findPane(tab.root, tab.focus) : null;
      if (pane && (pane.kind === "file" || pane.kind === "diff") && pane.path) file = pane.path;
    }
    const branch = gitState.status()?.branch ?? (p ? store.projectInfo[p.id]?.branch : undefined) ?? "";
    return {
      project: p?.name ?? "",
      branch: branch || "",
      cwd: p?.path ?? "",
      file,
    };
  });

  const variables = createMemo(() => (selected() ? extractPromptVariables(selected()!.body) : []));
  const customVars = createMemo(() => variables().filter((v) => !v.builtin));

  const rendered = createMemo(() => {
    const tpl = selected();
    if (!tpl) return "";
    return renderPromptTemplate(tpl.body, varValues(), workspaceCtx());
  });

  const startNew = () => {
    setEditId(undefined);
    setEditTitle("");
    setEditDesc("");
    setEditTags("");
    setEditAgent("");
    setEditBody("");
    setEditing(true);
  };

  const startEdit = (tpl: PromptTemplate, duplicate = false) => {
    setEditId(duplicate ? undefined : tpl.id);
    setEditTitle(duplicate ? `${tpl.title} (copy)` : tpl.title);
    setEditDesc(tpl.description ?? "");
    setEditTags((tpl.tags ?? []).join(", "));
    setEditAgent(tpl.agent ?? "");
    setEditBody(tpl.body);
    setEditing(true);
  };

  const saveEdit = () => {
    if (!editTitle().trim() || !editBody().trim()) return;
    const saved = saveUserPromptTemplate({
      id: editId(),
      title: editTitle(),
      description: editDesc(),
      tags: editTags().split(",").map((s) => s.trim()).filter(Boolean),
      agent: editAgent() || undefined,
      body: editBody(),
    });
    setEditing(false);
    setSelectedId(saved.id);
    store.notify(t("Saved prompt template “{title}”.", { title: saved.title }));
  };

  const removeSelected = async () => {
    const tpl = selected();
    if (!tpl || tpl.source !== "user") return;
    if (!(await confirmDialog(t("Delete prompt template “{title}”?", { title: tpl.title })))) return;
    deleteUserPromptTemplate(tpl.id);
    setSelectedId(BUILTIN_PROMPTS[0].id);
  };

  const sendFocused = async () => {
    const s = focused();
    const text = rendered().trim();
    if (!s || !s.alive || !text) return;
    store.setOverlay(null);
    await sendToSession(s, text);
  };

  const sendToComposer = () => {
    const s = focused();
    const text = rendered().trim();
    if (!s || !s.alive || !text) return;
    store.setOverlay(null);
    openComposer(s.id, { draft: text });
  };

  const launchNew = async () => {
    const p = activeProject();
    const text = rendered().trim();
    if (!p || !text) return;
    const tpl = selected();
    const available = launchableAgents(store.state.settings.hiddenAgents);
    const kind = (tpl?.agent && available.includes(tpl.agent) ? tpl.agent : available[0] ?? "claude") as SessionKind;
    store.setOverlay(null);
    await store.newSession(p.id, kind, { prompt: text, name: tpl?.title });
  };

  const sourceLabel = (s: PromptTemplate["source"]) =>
    s === "project" ? t("Project") : s === "user" ? t("Personal") : t("Built-in");

  return (
    <Modal onClose={() => store.setOverlay(null)} boxClass="prompt-library-modal">
      <div class="accounts-modal-head">
        <div class="accounts-modal-title">
          <Icon name="compose" size={17} />
          <div>
            <h2>{t("Prompt Library")}</h2>
            <div class="dim">{t("Reusable workflows with {{variables}} · also loads .kelpie/prompts/*.md")}</div>
          </div>
        </div>
        <div class="accounts-modal-actions">
          <button class="btn mini primary" onClick={startNew}>
            <Icon name="plus" size={12} /> {t("New template")}
          </button>
          <button class="icon-btn" title={t("Close")} onClick={() => store.setOverlay(null)}>
            <Icon name="close" size={15} />
          </button>
        </div>
      </div>

      <div class="prompt-library-body">
        <div class="prompt-library-list">
          <div class="accounts-filter">
            <Icon name="search" size={14} />
            <input
              ref={searchEl}
              class="text-input"
              placeholder={t("Search templates by name, tag, or text…")}
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
            />
            <Show when={query()}>
              <button class="icon-btn mini" title={t("Clear")} onClick={() => setQuery("")}>
                <Icon name="close" size={12} />
              </button>
            </Show>
          </div>
          <div class="prompt-library-tags">
            <button class={`toggle${tag() === null ? " on" : ""}`} onClick={() => setTag(null)}>{t("All")}</button>
            <For each={allTags()}>
              {(tg) => (
                <button class={`toggle${tag() === tg ? " on" : ""}`} onClick={() => setTag(tag() === tg ? null : tg)}>
                  {tg}
                </button>
              )}
            </For>
          </div>
          <div class="prompt-library-items">
            <For each={filtered()} fallback={<div class="muted">{t("No matching templates")}</div>}>
              {(tpl) => (
                <button
                  type="button"
                  class={`prompt-library-item${!editing() && selected()?.id === tpl.id ? " active" : ""}`}
                  onClick={() => {
                    setEditing(false);
                    setSelectedId(tpl.id);
                    setVarValues({});
                  }}
                >
                  <div class="prompt-item-head">
                    <span class="prompt-item-title">{tpl.title}</span>
                    <span class={`badge prompt-src-${tpl.source ?? "builtin"}`}>{sourceLabel(tpl.source)}</span>
                  </div>
                  <Show when={tpl.description}>
                    <div class="prompt-item-desc">{tpl.description}</div>
                  </Show>
                </button>
              )}
            </For>
          </div>
        </div>

        <div class="prompt-library-detail">
          <Show
            when={!editing()}
            fallback={
              <div class="prompt-editor">
                <h3>{editId() ? t("Edit template") : t("New prompt template")}</h3>
                <input
                  class="text-input"
                  placeholder={t("Template title, e.g. API Endpoint Audit")}
                  value={editTitle()}
                  onInput={(e) => setEditTitle(e.currentTarget.value)}
                />
                <input
                  class="text-input"
                  placeholder={t("Short description (optional)")}
                  value={editDesc()}
                  onInput={(e) => setEditDesc(e.currentTarget.value)}
                />
                <div class="inline-fields">
                  <input
                    class="text-input"
                    placeholder={t("Tags (comma separated, e.g. review, security)")}
                    value={editTags()}
                    onInput={(e) => setEditTags(e.currentTarget.value)}
                  />
                  <select class="text-input" value={editAgent()} onChange={(e) => setEditAgent(e.currentTarget.value)}>
                    <option value="">{t("Any agent")}</option>
                    <For each={launchableAgents(store.state.settings.hiddenAgents)}>
                      {(k) => <option value={k}>{kindInfo(k).label}</option>}
                    </For>
                  </select>
                </div>
                <textarea
                  class="text-input prompt-body-input"
                  rows={10}
                  placeholder={t("Prompt text… Use {{var}} or {{var:default}}, plus {{project}}, {{branch}}, {{file}}, @diff, @notepad")}
                  value={editBody()}
                  onInput={(e) => setEditBody(e.currentTarget.value)}
                />
                <div class="prompt-detail-actions">
                  <button class="btn primary" disabled={!editTitle().trim() || !editBody().trim()} onClick={saveEdit}>
                    {t("Save template")}
                  </button>
                  <button class="btn" onClick={() => setEditing(false)}>{t("Cancel")}</button>
                </div>
              </div>
            }
          >
            <Show when={selected()} fallback={<div class="muted">{t("Select a template to preview and run.")}</div>}>
              {(tpl) => (
                <>
                  <div class="prompt-detail-head">
                    <div>
                      <h3>{tpl().title}</h3>
                      <Show when={tpl().description}><div class="dim">{tpl().description}</div></Show>
                      <Show when={tpl().path}><div class="muted-inline mono">{tpl().path}</div></Show>
                    </div>
                    <div class="prompt-detail-tools">
                      <Show when={tpl().source === "user"}>
                        <button class="btn mini" onClick={() => startEdit(tpl(), false)}>{t("Edit")}</button>
                        <button class="btn mini" onClick={() => void removeSelected()}>{t("Delete")}</button>
                      </Show>
                      <Show when={tpl().source !== "user"}>
                        <button class="btn mini" onClick={() => startEdit(tpl(), true)}>{t("Duplicate")}</button>
                      </Show>
                    </div>
                  </div>

                  <Show when={customVars().length > 0}>
                    <div class="prompt-vars">
                      <div class="prompt-section-label">{t("Variables")}</div>
                      <For each={customVars()}>
                        {(v) => (
                          <label class="prompt-var-row">
                            <span class="mono">{v.name}</span>
                            <input
                              class="text-input"
                              placeholder={v.defaultValue || t("Enter {name}…", { name: v.name })}
                              value={varValues()[v.name] ?? ""}
                              onInput={(e) => setVarValues((prev) => ({ ...prev, [v.name]: e.currentTarget.value }))}
                            />
                          </label>
                        )}
                      </For>
                    </div>
                  </Show>

                  <div class="prompt-preview-wrap">
                    <div class="prompt-section-label">{t("Preview")}</div>
                    <pre class="prompt-preview">{rendered()}</pre>
                  </div>

                  <div class="prompt-detail-actions">
                    <button
                      class="btn primary"
                      disabled={!focused()?.alive}
                      title={focused()?.alive ? t("Send directly to {name}", { name: sessionLabel(focused()!) }) : t("Focus a running session to send directly")}
                      onClick={() => void sendFocused()}
                    >
                      {focused()?.alive ? t("Send to {name}", { name: sessionLabel(focused()!) }) : t("Send to session")}
                    </button>
                    <button
                      class="btn"
                      disabled={!focused()?.alive}
                      title={t("Open in Compose Prompt to add @diff, @file, @notepad or images")}
                      onClick={sendToComposer}
                    >
                      {t("Open in Composer")}
                    </button>
                    <button
                      class="btn"
                      disabled={!activeProject()}
                      onClick={() => void launchNew()}
                    >
                      {t("New session")}
                    </button>
                  </div>
                </>
              )}
            </Show>
          </Show>
        </div>
      </div>

      <div class="footer">
        <KeyHints items={[["Esc", t("Close")]]} />
      </div>
    </Modal>
  );
}
