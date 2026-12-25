// "This session needs you", over whatever else is on screen (the computer's picture, a browser pane): a tap opens it, and it can be put away until
// something else needs the person. An iPhone's page cannot buzz, so this is what says it while the app is open.
import { createMemo, createSignal, Show } from "solid-js";
import { Icon } from "./icons";
import { labelOf } from "./inbox-order";
import type { SessionRow } from "./link";
import { t } from "./i18n";

export function NeedsYou(props: { rows: SessionRow[]; onOpen: (id: string) => void }) {
  // Put away: each wait by its session and start, so the same session asking again is said again.
  const [away, setAway] = createSignal<ReadonlySet<string>>(new Set<string>());
  const waitOf = (s: SessionRow) => `${s.id}:${s.waiting_since ?? ""}`;
  const shown = createMemo(() => props.rows.filter((s) => !away().has(waitOf(s))));
  return (
    <Show when={shown()[0]}>
      {(s) => (
        <div class="needs-you" role="status" data-needs-you={s().id}>
          <button type="button" class="needs-you-open" onClick={() => props.onOpen(s().id)}>
            <Icon name="needs" size={18} />
            <span class="needs-you-text">{shown().length > 1 ? t("{name} and {n} more need you", { name: labelOf(s()), n: shown().length - 1 }) : t("{name} needs you", { name: labelOf(s()) })}</span>
          </button>
          <button type="button" class="needs-you-close" aria-label={t("Dismiss")} data-needs-you-close onClick={() => setAway(new Set(props.rows.map(waitOf)))}><Icon name="close" size={18} /></button>
        </div>
      )}
    </Show>
  );
}
