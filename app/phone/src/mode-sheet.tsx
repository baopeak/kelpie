// How much the agent does without asking, in words: the mode it is in, what each one means, and the way to the next. An agent's modes come round
// one after the other with Shift+Tab, so the sheet stays open and says where each step leads.
import { For, onCleanup } from "solid-js";
import { Portal } from "solid-js/web";
import { msg, t } from "./i18n";
import { connected, over } from "./phone-state";
import type { AgentMode } from "./term-blocks";

const MODES: { id: AgentMode; name: string; words: string }[] = [
  { id: null, name: msg("Asks first"), words: msg("The agent asks before it changes a file or runs a command.") },
  { id: "edits", name: msg("Edits freely"), words: msg("The agent changes files without asking, and still asks before most commands.") },
  { id: "plan", name: msg("Plan only"), words: msg("The agent reads and proposes a plan. It changes nothing until you agree.") },
  { id: "auto", name: msg("Decides itself"), words: msg("The agent goes on by itself and stops only at what it judges risky.") },
  { id: "bypass", name: msg("Never asks"), words: msg("The agent does everything without asking, commands too.") },
];
export const modeName = (m: AgentMode) => t(MODES.find((x) => x.id === m)!.name);

export function ModeSheet(props: { now: AgentMode; next: () => void; onClose: () => void }) {
  onCleanup(over.opened(props.onClose));
  return (
    <Portal>
      <div class="sheet-back" onClick={props.onClose}>
        <div class="sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("How much the agent does by itself")} data-mode-sheet={props.now ?? "ask"}>
          <h2>{t("How much the agent does by itself")}</h2>
          <ul class="modes">
            <For each={MODES}>
              {(m) => <li classList={{ on: m.id === props.now }} aria-current={m.id === props.now ? "true" : undefined}><b>{t(m.name)}</b><span>{t(m.words)}</span></li>}
            </For>
          </ul>
          <p class="muted">{t("The modes come one after the other, and an agent may not have all of them. Each tap goes one on, as Shift+Tab does on the computer.")}</p>
          <div class="actions">
            <button type="button" class="btn primary" data-mode-next disabled={!connected()} onClick={props.next}>{t("Next mode")}</button>
            <button type="button" class="btn" onClick={props.onClose}>{t("Close")}</button>
          </div>
        </div>
      </div>
    </Portal>
  );
}
