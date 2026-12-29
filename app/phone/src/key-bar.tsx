// The keys a phone keyboard lacks. Ctrl is sticky for one key: arm it, then tap one of the quick Ctrl
// chord pills (no soft keyboard needed) or type a letter in the reply box to send Ctrl+that letter.
// Contextual pills advertised by the running agent TUI (Esc×2 interrupt, Ctrl+O details, the mode it is in)
// surface automatically at the start of the row for 1-tap control.
import { createSignal, For, onCleanup, Show } from "solid-js";
import { keyResultText } from "./notice";
import { holdToRepeat } from "./press-repeat";
import { connected, daemonApi, sendKey } from "./phone-state";
import { ModeSheet, modeName } from "./mode-sheet";
import { LAST_MESSAGE_API } from "../../src/lib/attention";
import { confirmCtrlC, keyBar, shownKeys, type KeyId } from "./prefs";
import type { AgentMode, TuiHint } from "./term-blocks";
import { msg, t } from "./i18n";

const [ctrlArmed, setCtrlArmed] = createSignal(false);
export { ctrlArmed, setCtrlArmed };

/** The key name the daemon takes for `letter` typed while Ctrl is armed; null if it is not a letter. */
export function ctrlKey(letter: string): string | null {
  return /^[a-z]$/i.test(letter) ? `ctrl-${letter.toLowerCase()}` : null;
}

export const KEYS: Record<KeyId, { label: string; title?: string }> = {
  esc: { label: "Esc" },
  tab: { label: "Tab" },
  "shift-tab": { label: "⇧Tab", title: "Shift+Tab" },
  left: { label: "←" },
  up: { label: "↑" },
  down: { label: "↓" },
  right: { label: "→" },
  pgup: { label: "PgUp" },
  pgdn: { label: "PgDn" },
  "ctrl-c": { label: "Ctrl+C" },
  backspace: { label: "⌫", title: "Backspace" },
  enter: { label: "Enter" },
};

/** The keys that go on while they are held. */
const REPEATS: ReadonlySet<KeyId> = new Set<KeyId>(["left", "up", "down", "right", "pgup", "pgdn", "backspace"]);

/** Most-used Ctrl chords surfaced directly in the bar when Ctrl is armed (2 taps, zero soft-keyboard popup). */
export const CTRL_CHORDS: readonly { letter: string; label: string; hint: string }[] = [
  { letter: "c", label: "⌃C", hint: msg("Stop") },
  { letter: "o", label: "⌃O", hint: msg("Expand") },
  { letter: "u", label: "⌃U", hint: msg("Clear line") },
  { letter: "l", label: "⌃L", hint: msg("Clear") },
  { letter: "d", label: "⌃D", hint: msg("EOF") },
  { letter: "z", label: "⌃Z", hint: msg("Suspend") },
  { letter: "r", label: "⌃R", hint: msg("Search") },
];

/** A Ctrl+C waiting for the person to say Send: what sends it. */
const [askingCtrlC, setAskingCtrlC] = createSignal<(() => void) | null>(null);

/** What a key waits for before it goes: the live keyboard's letters still on their way (composer.tsx). */
let before: (() => Promise<void>) | null = null;
export const setKeysAfter = (f: (() => Promise<void>) | null) => void (before = f);

/** Sends `key` to session `id` and says how it went. Ctrl+C stops what the agent is doing, so it asks first when the person wants that:
 *  the key bar's key and Ctrl with "c" in the reply box both come through here. */
export function pressKey(id: string, key: string, onResult: (message: string | null) => void) {
  const go = () => void (before?.() ?? Promise.resolve()).then(() => sendKey(id, key)).then((r) => onResult(keyResultText(r)));
  if (key === "ctrl-c" && confirmCtrlC.get()) setAskingCtrlC(() => go);
  else go();
}

export function KeyBar(props: {
  id: string;
  onResult: (message: string | null) => void;
  hints?: TuiHint[];
  /** The agent has modes (how much it does without asking): the one it is in. */
  mode?: { now: AgentMode };
  onInterrupt?: (hint: "esc2" | "esc") => void;
  /** Optional switcher button placed at the start of the row when compact 1-row deck is active. */
  switchLabel?: string;
  onSwitch?: () => void;
}) {
  // A question about another session, or one left when this bar goes, is not asked any more.
  // Nor is Ctrl held for a letter typed elsewhere, with nothing on screen saying so.
  onCleanup(() => {
    setAskingCtrlC(null);
    setCtrlArmed(false);
  });
  const [choosing, setChoosing] = createSignal(false);
  const press = (key: string) => {
    setCtrlArmed(false);
    pressKey(props.id, key, props.onResult);
  };
  const send = () => {
    const go = askingCtrlC();
    setAskingCtrlC(null);
    go?.();
  };
  const hints = () => props.hints ?? [];
  return (
    <>
      <Show when={askingCtrlC()}>
        <div class="confirm" role="alert" data-ctrl-c-confirm>
          <span>{t("Send Ctrl+C? It stops what the agent is doing.")}</span>
          <button type="button" class="btn" data-ctrl-c-cancel onClick={() => setAskingCtrlC(null)}>{t("Cancel")}</button>
          <button type="button" class="btn primary" data-ctrl-c-send disabled={!connected()} onClick={send}>{t("Send")}</button>
        </div>
      </Show>
      <Show when={choosing() && props.mode}>
        <ModeSheet now={props.mode!.now} next={() => press("shift-tab")} onClose={() => setChoosing(false)} />
      </Show>
      <div class="keys" role="toolbar" aria-label={t("Keys")}>
        <Show when={props.onSwitch && props.switchLabel}>
          <button type="button" class="key deck-switch" data-deck-switch onPointerDown={(e) => e.preventDefault()} onClick={props.onSwitch}>
            {props.switchLabel}
          </button>
        </Show>
        <button
          type="button"
          class="key" classList={{ armed: ctrlArmed() }} aria-pressed={ctrlArmed()} disabled={!connected()}
          onPointerDown={(e) => e.preventDefault()} onClick={() => setCtrlArmed(!ctrlArmed())}
        >
          Ctrl
        </button>
        <Show
          when={!ctrlArmed()}
          fallback={
            <For each={CTRL_CHORDS}>
              {(c) => (
                <button
                  type="button"
                  class="key chord"
                  data-ctrl-chord={c.letter}
                  disabled={!connected()}
                  onPointerDown={(e) => e.preventDefault()}
                  onClick={() => press(`ctrl-${c.letter}`)}
                >
                  <span>{c.label}</span>
                  <span class="chord-hint">{t(c.hint)}</span>
                </button>
              )}
            </For>
          }
        >
          <Show when={hints().includes("ctrl-end") && daemonApi() >= LAST_MESSAGE_API}>
            <button type="button" class="key ctx" data-hint-key="ctrl-end" disabled={!connected()} onPointerDown={(e) => e.preventDefault()} onClick={() => press("ctrl-end")}>
              {t("To the newest message")}
            </button>
          </Show>
          <Show when={hints().includes("esc2")}>
            <button type="button" class="key ctx danger" data-hint-key="esc2" disabled={!connected()} onPointerDown={(e) => e.preventDefault()} onClick={() => props.onInterrupt ? props.onInterrupt("esc2") : press("esc")}>
              {t("Esc×2")}
            </button>
          </Show>
          <Show when={hints().includes("ctrl-o")}>
            <button type="button" class="key ctx" data-hint-key="ctrl-o" title={t("Shows or folds what the agent's tools said (Ctrl+O)")} disabled={!connected()} onPointerDown={(e) => e.preventDefault()} onClick={() => press("ctrl-o")}>
              {t("Details")}
            </button>
          </Show>
          <Show when={props.mode}>
            {(m) => (
              <button type="button" class="key ctx" classList={{ caution: m().now === "bypass" }} data-hint-key="shift-tab" disabled={!connected()} onPointerDown={(e) => e.preventDefault()} onClick={() => setChoosing(true)}>
                {t("Mode: {mode}", { mode: modeName(m().now) })}
              </button>
            )}
          </Show>
          <For each={shownKeys(keyBar.get())}>
            {(k) => (
              <button type="button" class="key" data-key={k} title={KEYS[k].title} disabled={!connected()} {...(REPEATS.has(k) ? holdToRepeat(() => press(k), connected) : { onPointerDown: (e: Event) => e.preventDefault(), onClick: () => press(k) })}>
                {KEYS[k].label}
              </button>
            )}
          </For>
        </Show>
      </div>
    </>
  );
}
