// What a message box gains from the project's files: names offered while `@…` is typed, a text sent over from the files (files-state.ts), and
// a selected piece of the conversation as a quotation.
import { createEffect, createSignal, For, on, onCleanup, Show } from "solid-js";
import type { ChatCommand } from "../../src/chat/chat-model";
import { atWord, nameOf, notesText, quoted } from "./files";
import { askFiles, canOpenFiles, insertAsked, setInsertAsked } from "./files-state";
import { t } from "./i18n";
import { commandHits, slashWord } from "./manage";
import { pathInText } from "./photo";

/** Texts asked for this session's box go to `put`; `oneLine` where the box types straight into the terminal. */
export function takeInserts(id: () => string, put: (text: string) => void, oneLine: () => boolean = () => false) {
  createEffect(on(insertAsked, (it) => {
    if (!it || it.id !== id()) return;
    setInsertAsked(null);
    put(it.notes ? notesText(it.notes, oneLine()) : oneLine() ? it.text.replace(/\s*\n\s*/g, " ") : it.text);
  }));
}

const ASK_AFTER_MS = 180;

/** Files whose name goes with the `@…` before the caret of `box`; a tap completes it. */
export function AtHits(props: { id: string; box: () => HTMLTextAreaElement; changed: () => void }) {
  const [hits, setHits] = createSignal<string[]>([]);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let turn = 0;
  const look = () => {
    clearTimeout(timer);
    const mine = ++turn;
    const box = props.box();
    const word = canOpenFiles() && document.activeElement === box && box.selectionStart === box.selectionEnd ? atWord(box.value, box.selectionStart) : null;
    if (!word) return void setHits([]);
    timer = setTimeout(async () => {
      const r = await askFiles(props.id)<{ hits: string[] }>({ op: "find", q: word.q });
      if (mine === turn) setHits(r.ok ? r.value.hits.slice(0, 8) : []);
    }, ASK_AFTER_MS);
  };
  // The caret moves without the text changing, and the text changes without an event of the box's own (a chip).
  document.addEventListener("selectionchange", look);
  onCleanup(() => {
    document.removeEventListener("selectionchange", look);
    clearTimeout(timer);
    turn++;
  });
  const pick = (path: string) => {
    const box = props.box();
    const word = atWord(box.value, box.selectionStart);
    if (!word) return void setHits([]);
    box.setRangeText(`${pathInText(path)} `, word.from, box.selectionStart, "end");
    setHits([]);
    props.changed();
  };
  return (
    <Show when={hits().length}>
      <div class="at-hits" data-at-hits>
        <For each={hits()}>
          {(p) => (
            <button type="button" class="at-hit" onPointerDown={(e) => e.preventDefault()} onClick={() => pick(p)}>
              <b>{nameOf(p)}</b><span>{p}</span>
            </button>
          )}
        </For>
      </div>
    </Show>
  );
}

/** Over the box while a piece of the conversation is selected: puts it in the message as a quotation. */
export function QuotePill(props: { onQuote: (text: string) => void }) {
  const [text, setText] = createSignal("");
  const look = () => {
    const s = getSelection();
    const at = s?.anchorNode?.parentElement;
    setText(s && !s.isCollapsed && at?.closest(".chat-log, .terminal-wrap, .screen") ? s.toString() : "");
  };
  document.addEventListener("selectionchange", look);
  onCleanup(() => document.removeEventListener("selectionchange", look));
  return (
    <Show when={text().trim()}>
      <button type="button" class="quote-pill" data-quote onPointerDown={(e) => e.preventDefault()} onClick={() => { props.onQuote(quoted(text())); getSelection()?.removeAllRanges(); }}>{t("Quote in the message")}</button>
    </Show>
  );
}

/** The agent's commands while the box holds only `/…`; a tap completes one, and it is sent as any message is. */
export function SlashHits(props: { commands: () => ChatCommand[]; box: () => HTMLTextAreaElement; changed: () => void }) {
  const [hits, setHits] = createSignal<ChatCommand[]>([]);
  const look = () => {
    const box = props.box();
    const word = document.activeElement === box && box.selectionStart === box.selectionEnd ? slashWord(box.value, box.selectionStart) : null;
    setHits(word === null ? [] : commandHits(props.commands(), word));
  };
  document.addEventListener("selectionchange", look);
  onCleanup(() => document.removeEventListener("selectionchange", look));
  const pick = (name: string) => {
    const box = props.box();
    box.setRangeText(`/${name} `, 0, box.selectionStart, "end");
    setHits([]);
    props.changed();
  };
  return (
    <Show when={hits().length}>
      <div class="at-hits" data-slash-hits>
        <For each={hits()}>
          {(c) => (
            <button type="button" class="at-hit" data-slash={c.name} onPointerDown={(e) => e.preventDefault()} onClick={() => pick(c.name)}>
              <b>/{c.name}</b><Show when={c.description || c.hint}><span>{[c.hint, c.description].filter(Boolean).join(" · ")}</span></Show>
            </button>
          )}
        </For>
      </div>
    </Show>
  );
}
