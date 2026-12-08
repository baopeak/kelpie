// Quick chips over a text box: the person's own short texts (compose.ts keeps them), in one row that scrolls sideways. A tap puts one in the
// box at the caret; holding one sends it at once, alone, where the box offers that. The pencil edits the list, one chip a line. A press never
// takes the focus from the box, so the phone's keyboard stays up.
import { createSignal, For, onCleanup, Show } from "solid-js";
import { chips, DEFAULT_CHIPS, parseChips } from "./compose";
import { Icon } from "./icons";
import { t } from "./i18n";

/** How long a finger stays on a chip for it to be sent instead of put in the box. */
const HOLD_MS = 500;
/** A finger that moves farther than this scrolls the row: neither a tap nor a hold. */
const SLOP_PX = 10;

export function QuickChips(props: { onInsert: (chip: string) => void; onSend?: (chip: string) => void; disabled?: boolean; sendDisabled?: boolean }) {
  const [editing, setEditing] = createSignal<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let start: { x: number; y: number } | null = null;
  let held = false;
  onCleanup(() => clearTimeout(timer));

  const down = (e: PointerEvent, chip: string) => {
    // The box keeps the focus.
    e.preventDefault();
    start = { x: e.clientX, y: e.clientY };
    held = false;
    clearTimeout(timer);
    if (props.onSend && !props.sendDisabled) {
      timer = setTimeout(() => {
        held = true;
        props.onSend?.(chip);
      }, HOLD_MS);
    }
  };
  const move = (e: PointerEvent) => {
    if (start && Math.hypot(e.clientX - start.x, e.clientY - start.y) > SLOP_PX) {
      clearTimeout(timer);
      start = null;
    }
  };
  const up = (chip: string) => {
    clearTimeout(timer);
    if (start && !held) props.onInsert(chip);
    start = null;
  };
  const cancel = () => {
    clearTimeout(timer);
    start = null;
  };

  const save = () => {
    const text = editing();
    if (text !== null) chips.set(parseChips(text));
    setEditing(null);
  };

  return (
    <Show when={editing() === null} fallback={
      <div class="chips-edit" data-chips-edit>
        <label class="muted" for="chips-editor">{t("Quick texts, one a line. Tap one to put it in the box; hold it to send it.")}</label>
        <textarea id="chips-editor" class="field" rows="6" value={editing() ?? ""} onInput={(e) => setEditing(e.currentTarget.value)} autocapitalize="off" spellcheck={false} />
        <div class="actions">
          <button type="button" class="btn" onClick={() => setEditing(DEFAULT_CHIPS.join("\n"))}>{t("Defaults")}</button>
          <button type="button" class="btn" onClick={() => setEditing(null)}>{t("Cancel")}</button>
          <button type="button" class="btn primary" onClick={save} data-chips-save>{t("Save")}</button>
        </div>
      </div>
    }>
      <div class="quick-chips" role="toolbar" aria-label={t("Quick texts")} data-quick-chips>
        <For each={chips.get()}>
          {(chip) => (
            <button type="button" class="quick-chip" classList={{ slash: chip.startsWith("/") }} disabled={props.disabled} title={props.onSend ? t("Tap to put it in the box, hold to send it") : undefined}
              onPointerDown={(e) => down(e, chip)} onPointerMove={move} onPointerUp={() => up(chip)} onPointerCancel={cancel} onPointerLeave={cancel}
              onContextMenu={(e) => e.preventDefault()}
              onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); props.onInsert(chip); } }} data-chip={chip}>
              {chip}
            </button>
          )}
        </For>
        <button type="button" class="quick-chip edit" aria-label={t("Edit quick texts")} onPointerDown={(e) => e.preventDefault()} onClick={() => setEditing(chips.get().join("\n"))} data-chips-edit-open>
          <Icon name="edit" size={16} />
        </button>
      </div>
    </Show>
  );
}
