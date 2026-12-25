// Quick chips over a text box: the person's own short texts (compose.ts keeps them), in one row that scrolls sideways.
// Standalone commands (`yes`, `no`, `continue`, `/compact`) send on a single tap when `tapSends` is enabled and the box
// is empty (avoiding an unnecessary keyboard popup + drop bounce), while holding inserts to edit. Prefix chips (`@` or
// trailing space) always insert into the box. A press never takes focus from an already-focused box.
import { createSignal, For, onCleanup, Show } from "solid-js";
import { chips, DEFAULT_CHIPS, parseChips, shouldTapSend } from "./compose";
import { Icon } from "./icons";
import { t } from "./i18n";

/** How long a finger stays on a chip for the secondary action (send or insert). */
const HOLD_MS = 500;
/** A finger that moves farther than this scrolls the row: neither a tap nor a hold. */
const SLOP_PX = 10;

export function QuickChips(props: {
  onInsert: (chip: string) => void;
  onSend?: (chip: string) => void;
  /** When true, tapping a standalone chip sends immediately and holding inserts it into the box. */
  tapSends?: boolean;
  disabled?: boolean;
  sendDisabled?: boolean;
  /** Optional leading switcher button when hosted inside the compact 1-row action deck. */
  switchLabel?: string;
  onSwitch?: () => void;
}) {
  const [editing, setEditing] = createSignal<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let start: { x: number; y: number } | null = null;
  let held = false;
  onCleanup(() => clearTimeout(timer));

  const instant = (chip: string) => shouldTapSend(chip, { tapSends: props.tapSends, hasOnSend: !!props.onSend, sendDisabled: props.sendDisabled });

  /** A chip a tap sends, while the last one is still on its way: a second tap does nothing (it would put a copy in the box). */
  const busy = (chip: string) => !!props.sendDisabled && !instant(chip) && shouldTapSend(chip, { tapSends: props.tapSends, hasOnSend: !!props.onSend });

  const down = (e: PointerEvent, chip: string) => {
    // The box keeps the focus.
    e.preventDefault();
    if (busy(chip)) return;
    start = { x: e.clientX, y: e.clientY };
    held = false;
    clearTimeout(timer);
    if (instant(chip)) {
      // Secondary hold action: insert into the box to edit before sending.
      timer = setTimeout(() => {
        held = true;
        props.onInsert(chip);
      }, HOLD_MS);
    } else if (props.onSend && !props.sendDisabled) {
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
    if (start && !held) {
      if (instant(chip)) props.onSend?.(chip);
      else props.onInsert(chip);
    }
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
        <Show when={props.onSwitch && props.switchLabel}>
          <button type="button" class="quick-chip deck-switch" data-deck-switch onPointerDown={(e) => e.preventDefault()} onClick={props.onSwitch}>
            {props.switchLabel}
          </button>
        </Show>
        <For each={chips.get()}>
          {(chip) => {
            const tapSend = () => instant(chip);
            return (
              <button
                type="button"
                class="quick-chip"
                classList={{ slash: chip.startsWith("/"), instant: tapSend() }}
                disabled={props.disabled}
                title={tapSend() ? t("Tap to send, hold to insert into the box") : props.onSend ? t("Tap to put it in the box, hold to send it") : undefined}
                onPointerDown={(e) => down(e, chip)} onPointerMove={move} onPointerUp={() => up(chip)} onPointerCancel={cancel} onPointerLeave={cancel}
                onContextMenu={(e) => e.preventDefault()}
                onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); if (tapSend()) props.onSend?.(chip); else if (!busy(chip)) props.onInsert(chip); } }}
                data-chip={chip}
              >
                {chip}
              </button>
            );
          }}
        </For>
        <button type="button" class="quick-chip edit" aria-label={t("Edit quick texts")} onPointerDown={(e) => e.preventDefault()} onClick={() => setEditing(chips.get().join("\n"))} data-chips-edit-open>
          <Icon name="edit" size={16} />
        </button>
      </div>
    </Show>
  );
}
