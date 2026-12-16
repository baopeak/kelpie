// Cursor-style persistent per-project Scratchpad / Context Notepad in the Right Panel.
// Notes auto-save per project and can be injected into any agent prompt with `@notepad` in Composer.
import { Show, createMemo, createSignal } from "solid-js";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { NOTEPAD_STARTER, notepadStats, projectNotepadText, setProjectNotepadText } from "../lib/project-notes";
import { chooseAgentAndSend } from "../lib/send-to-agent";
import { store } from "../lib/store";
import { confirmDialog } from "../lib/confirm-dialog";
import { t } from "../lib/i18n";
import type { Project } from "../lib/types";
import { Icon } from "./icons";

export function NotesPanel(props: { project: Project }) {
  const [preview, setPreview] = createSignal(false);
  const text = createMemo(() => projectNotepadText(props.project.id));
  const stats = createMemo(() => notepadStats(text()));

  const update = (val: string) => setProjectNotepadText(props.project.id, val);

  const insertStarter = () => {
    const cur = text().trim();
    update(cur ? `${cur}\n\n${NOTEPAD_STARTER}` : NOTEPAD_STARTER);
  };

  const copyAll = async () => {
    if (!text().trim()) return;
    await writeText(text()).catch(() => {});
    store.notify(t("Copied scratchpad to clipboard."));
  };

  const clearAll = async () => {
    if (!text().trim()) return;
    if (!(await confirmDialog(t("Clear this project's scratchpad notes?")))) return;
    update("");
  };

  return (
    <div class="notes-panel" data-notes-panel={props.project.id}>
      <div class="notes-panel-head">
        <div class="toggles">
          <button class={`toggle${!preview() ? " on" : ""}`} onClick={() => setPreview(false)}>{t("Write")}</button>
          <button class={`toggle${preview() ? " on" : ""}`} onClick={() => setPreview(true)}>{t("Preview")}</button>
        </div>
        <span style={{ flex: 1 }} />
        <button
          class="btn mini primary"
          disabled={!text().trim()}
          onClick={(e) => chooseAgentAndSend(e, props.project.id, text())}
        >
          {t("Send to agent")} ▾
        </button>
        <button class="icon-btn mini" disabled={!text().trim()} title={t("Copy")} onClick={() => void copyAll()}>
          <Icon name="copy" size={12} />
        </button>
        <button class="icon-btn mini" disabled={!text().trim()} title={t("Clear")} onClick={() => void clearAll()}>
          <Icon name="close" size={12} />
        </button>
      </div>

      <div class="notes-panel-hint">
        <span>{t("Reference in Composer with {mention}", { mention: "@notepad" })}</span>
        <Show when={!text().trim()}>
          <button class="btn mini" onClick={insertStarter}>{t("Insert template")}</button>
        </Show>
      </div>

      <Show
        when={!preview()}
        fallback={
          <div class="notes-panel-preview">
            <Show when={text().trim()} fallback={<div class="muted">{t("No notes yet.")}</div>}>
              <pre class="notes-preview-pre">{text()}</pre>
            </Show>
          </div>
        }
      >
        <textarea
          class="notes-panel-editor"
          placeholder={t("Jot down architecture decisions, repro steps, endpoints, or checklists for this project…\n\nTip: type @notepad in Compose Prompt to send these notes to any agent.")}
          value={text()}
          onInput={(e) => update(e.currentTarget.value)}
        />
      </Show>

      <div class="notes-panel-foot">
        <span class="muted-inline">
          {t("{lines} lines · {chars} chars", { lines: stats().lines, chars: stats().chars })}
        </span>
        <span class="muted-inline">{t("Auto-saved")}</span>
      </div>
    </div>
  );
}
