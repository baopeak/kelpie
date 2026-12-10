// The right panel's Side question tab: the temporary read-only agent's terminal, with actions to
// copy a selected part of its answer into the main session's composer, or close it.
import { Show, createEffect, createSignal, onCleanup } from "solid-js";
import { store } from "../lib/store";
import { daemon } from "../lib/ipc";
import { errorText, t } from "../lib/i18n";
import { sideSessionOf } from "../lib/side-questions";
import { openComposer } from "../lib/composer-state";
import { peekView } from "../lib/terminal-host";
import { TerminalPane } from "./terminal-pane";
import { Icon } from "./icons";

export function SidePanel() {
  const focused = () => store.focusedSession();
  const parent = () => {
    const id = focused();
    return id ? store.sessions[id] : undefined;
  };
  const side = () => sideSessionOf(parent()?.id);
  const [hasSelection, setHasSelection] = createSignal(false);
  createEffect(() => {
    const id = side()?.id;
    const view = id ? peekView(id) : undefined;
    if (!view) {
      setHasSelection(false);
      return;
    }
    const update = () => setHasSelection(view.term.hasSelection());
    update();
    const listening = view.term.onSelectionChange(update);
    onCleanup(() => listening.dispose());
  });

  const insert = () => {
    const s = side();
    const p = parent();
    if (!s || !p) return;
    const text = peekView(s.id)?.term.getSelection() ?? "";
    if (!text.trim()) return store.notify(t("Select the part of the answer to insert first."));
    openComposer(p.id, { draft: text.trimEnd() });
  };
  const close = () => {
    const s = side();
    if (s) void daemon("session.close", { handle: s.handle }).catch((e) => store.notify(t("Could not close the side question: {error}", { error: errorText(e) })));
  };

  return (
    <div class="side-panel">
      <div class="side-panel-toolbar">
        <button class="btn" disabled={!hasSelection()} title={hasSelection() ? t("Insert the selected answer into the main composer") : t("Select the part of the answer to insert first.")} onClick={insert}><Icon name="compose" size={13} /> {t("Insert into main conversation")}</button>
        <span class="side-panel-spacer" />
        <button class="btn danger" onClick={close}><Icon name="close" size={12} /> {t("Close side question")}</button>
      </div>
      <div class="side-panel-terminal">
        <Show when={side()} fallback={<div class="empty">{t("No side question is open for the focused session.")}</div>}>
          {(s) => <TerminalPane sessionId={s().id} focused={false} />}
        </Show>
      </div>
    </div>
  );
}
