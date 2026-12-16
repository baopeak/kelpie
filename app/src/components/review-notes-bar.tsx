// Shared Plannotator-style Review Annotations bar & kind selector: shown across diffs,
// Markdown plans/specs and source files so users can review, filter, jump to and send typed
// annotations (Comment, Suggest replacement, Cut / remove) to any agent without leaving the file.
import { For, Show, createMemo } from "solid-js";
import { store } from "../lib/store";
import { chooseAgentAndSend } from "../lib/send-to-agent";
import {
  formatReviewAnnotationsPrompt,
  parseAnnotation,
  type AnnotationKind,
} from "../lib/review-annotations";
import { Icon } from "./icons";
import { t } from "../lib/i18n";
import type { Project, ReviewNote } from "../lib/types";

export function AnnotationKindPicker(props: { kind: AnnotationKind; onChange: (k: AnnotationKind) => void }) {
  const options: { id: AnnotationKind; label: () => string; title: () => string }[] = [
    { id: "comment", label: () => t("Comment"), title: () => t("Standard review note or question") },
    { id: "replace", label: () => t("Suggest"), title: () => t("Propose a replacement or rewrite") },
    { id: "remove", label: () => t("Cut"), title: () => t("Mark section or lines to remove from scope") },
  ];
  return (
    <div class="ann-kind-pills" role="radiogroup" aria-label={t("Annotation type")}>
      <For each={options}>
        {(o) => (
          <button
            type="button"
            class={`ann-pill kind-${o.id}${props.kind === o.id ? " active" : ""}`}
            aria-checked={props.kind === o.id}
            role="radio"
            title={o.title()}
            onClick={() => props.onChange(o.id)}
          >
            {o.label()}
          </button>
        )}
      </For>
    </div>
  );
}

/** Compact notes bar + per-file typed annotation list, shared by DiffView and FileViewer. */
export function ReviewNotesBar(props: { project: Project; path: string; onChanged?: () => void }) {
  const allNotes = () => store.notesFor(props.project.id);
  const fileNotes = createMemo(() =>
    allNotes()
      .filter((n) => n.path === props.path)
      .slice()
      .sort((a, b) => a.line - b.line),
  );

  const remove = (id: string) => {
    store.removeNotes(props.project.id, [id]);
    props.onChanged?.();
  };

  const resolveAll = () => {
    store.removeNotes(
      props.project.id,
      allNotes().map((n) => n.id),
    );
    props.onChanged?.();
  };

  const kindTag = (n: ReviewNote) => {
    const parsed = parseAnnotation(n.note);
    return parsed;
  };

  return (
    <Show when={allNotes().length}>
      <div class="notes-bar">
        <Icon name="note" size={14} />
        <span>
          {allNotes().length > 1
            ? t("{n} review notes", { n: allNotes().length })
            : t("{n} review note", { n: allNotes().length })}
          {fileNotes().length !== allNotes().length
            ? ` (${t("{n} here", { n: fileNotes().length })})`
            : ""}
        </span>
        <span style={{ flex: 1 }} />
        <button
          class="btn primary"
          onClick={(e) => chooseAgentAndSend(e, props.project.id, formatReviewAnnotationsPrompt(allNotes()))}
        >
          {t("Send to agent")} ▾
        </button>
        <button class="btn" title={t("Remove every note (resolve all)")} onClick={resolveAll}>
          {t("Resolve all")}
        </button>
      </div>
      <Show when={fileNotes().length}>
        <div class="notes-list">
          <For each={fileNotes()}>
            {(n) => {
              const parsed = () => kindTag(n);
              return (
                <div class="note-item">
                  <span class="note-line">{n.side === "old" ? "−" : ""}{n.line}</span>
                  <Show when={parsed().kind !== "comment"}>
                    <span class={`ann-badge kind-${parsed().kind}`}>
                      {parsed().kind === "replace" ? t("Suggest") : t("Cut")}
                    </span>
                  </Show>
                  <span class="note-body">
                    {parsed().body || (parsed().kind === "remove" ? t("Remove this section") : "")}
                    <Show when={n.by}>
                      <span class="muted-inline" title={t("Written by an agent with kelpied review add")}> · {n.by}</span>
                    </Show>
                  </span>
                  <button class="icon-btn" title={t("Resolve (remove)")} onClick={() => remove(n.id)}>
                    <Icon name="check" size={13} />
                  </button>
                </div>
              );
            }}
          </For>
        </div>
      </Show>
    </Show>
  );
}
