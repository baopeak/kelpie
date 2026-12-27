// Comments on lines for the agent, and what is said when a file could not be had.
import { onMount, Show, type JSX } from "solid-js";
import { nameOf, type Note } from "./files";
import { insertIntoReply, notes, setNotes } from "./files-state";
import { whyText } from "./files-why";
import { t } from "./i18n";
import { sessions } from "./phone-state";
import { pathInText } from "./photo";

export function Trouble(props: { code: string; message?: string; retry?: () => void; children?: JSX.Element }) {
  return (
    <div class="files-trouble" role="status" data-files-error={props.code}>
      <p>{whyText(props.code, props.message)}</p>
      <Show when={props.retry && !["outside", "remote", "too_long"].includes(props.code)}><button class="btn" onClick={props.retry}>{t("Try again")}</button></Show>
      {props.children}
    </div>
  );
}

// ---- comments ----

export const notesOf = (id: string) => notes()[id] ?? [];
export const canReply = (id: string) => !!sessions().find((s) => s.id === id)?.alive;

/** A line picked for a comment, and the box for it. */
export function NoteBox(props: { id: string; at: Omit<Note, "text">; done: () => void }) {
  let box!: HTMLTextAreaElement;
  onMount(() => box.focus());
  const add = () => {
    const text = box.value.trim();
    if (text) setNotes((all) => ({ ...all, [props.id]: [...notesOf(props.id), { ...props.at, text }] }));
    props.done();
  };
  return (
    <div class="note-box" data-note-box>
      <div class="note-at">{`${nameOf(props.at.path)}:${props.at.line}`} <code>{props.at.code.trim()}</code></div>
      <textarea ref={box} class="field" rows="2" placeholder={t("What should the agent know about this line?")} />
      <div class="note-acts">
        <button class="btn" onClick={props.done}>{t("Cancel")}</button>
        <button class="btn" onClick={() => { const at = props.at; props.done(); insertIntoReply(props.id, `${pathInText(at.path)}:${at.line} `); }}>{t("Only the place")}</button>
        <button class="btn primary" data-note-add onClick={add}>{t("Add comment")}</button>
      </div>
    </div>
  );
}

/** What was commented so far, on its way to the message. */
export function NotesBar(props: { id: string }) {
  const n = () => notesOf(props.id).length;
  const clear = () => setNotes((all) => ({ ...all, [props.id]: undefined }));
  return (
    <Show when={n()}>
      <div class="notes-bar">
        <button class="btn" onClick={clear}>{t("Delete the comments")}</button>
        <button class="btn primary" data-notes-send onClick={() => { const mine = notesOf(props.id); clear(); insertIntoReply(props.id, "", mine); }}>{t("Put {n} comments in the message", { n: n() })}</button>
      </div>
    </Show>
  );
}
