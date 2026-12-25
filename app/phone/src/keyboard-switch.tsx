// The choice between the two keyboards, beside the text field: write and send, or each key at once. In words: a pencil and a keyboard already
// mean other things on the screen's key bar.
import { For } from "solid-js";
import { KEYBOARDS, type Keyboard } from "./prefs";
import { msg, t } from "./i18n";

const WAYS: Record<Keyboard, { name: string; label: string }> = {
  compose: { name: msg("Write first"), label: msg("Write, then send") },
  live: { name: msg("Live keys"), label: msg("Live keys: each key goes at once") },
};

export function KeyboardSwitch(props: { value: Keyboard; onChange: (k: Keyboard) => void }) {
  return (
    <div class="kb-switch" role="group" aria-label={t("Keyboard type")} data-keyboard={props.value}>
      <For each={KEYBOARDS}>
        {(k) => (
          <button type="button" class="btn" classList={{ on: props.value === k }} aria-pressed={props.value === k} aria-label={t(WAYS[k].label)} title={t(WAYS[k].label)} data-keyboard-choice={k}
            onClick={() => props.value !== k && props.onChange(k)}>{t(WAYS[k].name)}</button>
        )}
      </For>
    </div>
  );
}
