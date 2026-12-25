// The live keyboard's field: it brings the phone's own keyboard up and shows what was typed last. Its real text (padding and the last words,
// live-keys.ts) is never shown: it is only there for the phone's keyboard to edit.
import { createSignal, onCleanup, onMount, Show } from "solid-js";
import { echoOf, keyPressed, LiveField as Field, PAD, type LiveOp } from "./live-keys";
import { modLabel, type HostOs, type Mod } from "./screen";
import { t } from "./i18n";

export interface LiveHandle {
  focus(): void;
  blur(): void;
  /** Keys pressed on the bar beside it: shown with what is typed, and the field starts again (the computer's caret may be elsewhere). */
  pressed(ops: LiveOp[]): void;
}

export function LiveKeyboard(props: {
  send: (ops: LiveOp[]) => void;
  /** The modifiers held on the key bar, and what to do once a key took them. */
  mods: () => Mod[];
  modsUsed: () => void;
  os: HostOs;
  /** Nothing typed is shown (a password). */
  hidden?: boolean;
  disabled?: boolean;
  handle: (h: LiveHandle) => void;
}) {
  let box!: HTMLTextAreaElement;
  const field = new Field();
  const [echo, setEcho] = createSignal<string[]>([]);
  const [focused, setFocused] = createSignal(false);
  let composing = false;
  let stale = false;

  const restart = () => {
    stale = false;
    field.restart();
    box.value = PAD;
    box.setSelectionRange(PAD.length, PAD.length);
  };
  const show = (ops: LiveOp[]) => setEcho((was) => (props.hidden ? [] : echoOf(was, ops, (m) => modLabel(m, props.os))));
  const send = (ops: LiveOp[]) => {
    if (!ops.length) return;
    props.send(ops);
    show(ops);
    if (props.mods().length) props.modsUsed();
  };
  const onInput = () => {
    const { ops, restart: again } = field.edit(box.value, props.mods());
    send(ops);
    stale ||= again;
    // A shortcut's letter never stays, whatever the phone is composing; anything else waits for the end of the word.
    if (stale && (!composing || ops.some((op) => op.t === "key" && op.mods.length))) restart();
  };
  const onKeyDown = (e: KeyboardEvent) => {
    const op = keyPressed(e, props.mods());
    if (!op) return;
    e.preventDefault();
    send([op]);
    restart();
  };
  // The caret stays at the end: an edit in the middle would be typed at the computer's own caret.
  const onSelect = () => {
    if (document.activeElement === box && !composing && box.selectionStart === box.selectionEnd && box.selectionEnd !== box.value.length) box.setSelectionRange(box.value.length, box.value.length);
  };
  onMount(() => {
    restart();
    document.addEventListener("selectionchange", onSelect);
    onCleanup(() => document.removeEventListener("selectionchange", onSelect));
    props.handle({
      focus: () => box.focus({ preventScroll: true }),
      blur: () => box.blur(),
      pressed: (ops) => {
        show(ops);
        if (!composing) restart();
        else stale = true;
      },
    });
  });

  return (
    <div class="live-field" classList={{ on: focused(), off: props.disabled }} data-live-field>
      <div class="live-echo" aria-hidden="true" data-live-echo>
        <Show when={!props.hidden && echo().length} fallback={<span class="live-hint">{props.hidden && focused() ? t("Typing is not shown") : focused() ? t("Each key goes to the computer") : t("Tap to type live")}</span>}>
          <bdi>{echo().join("").replace(/ /g, "\u00a0")}</bdi>
        </Show>
        <Show when={focused()}><i class="live-caret" /></Show>
      </div>
      <textarea ref={box} rows="1" disabled={props.disabled} aria-label={t("Live keyboard: each key goes to the computer as you type it")} inputmode="text" enterkeyhint="enter"
        autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck={false} data-live-input
        onInput={onInput} onKeyDown={onKeyDown} onClick={onSelect}
        onCompositionStart={() => { composing = true; }} onCompositionEnd={() => { composing = false; onInput(); if (stale) restart(); }}
        onFocus={() => { setFocused(true); restart(); }} onBlur={() => { setFocused(false); composing = false; restart(); }} />
    </div>
  );
}
