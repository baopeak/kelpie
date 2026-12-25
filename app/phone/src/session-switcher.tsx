// Thumb-zone bottom sheet for 1-tap switching between live sessions without reaching the top-left Back button.
import { createMemo, For, Show } from "solid-js";
import { Icon } from "./icons";
import { t } from "./i18n";
import { STATE_WORDS } from "./inbox";
import { groupOf, labelOf, whereOf, type GroupKey } from "./inbox-order";
import { canTakeOver, connected, openId, openSession, openTakeoverPicker, projects, sessions } from "./phone-state";
import type { SessionRow } from "./link";

const PRIORITY: Record<GroupKey, number> = { needs: 0, working: 1, done: 2, idle: 3, stopped: 4 };
const DOT_CLASS: Record<GroupKey, string> = { needs: "waiting", working: "working", done: "done", idle: "idle", stopped: "exited" };

export function SessionSwitcher(props: { onClose: () => void }) {
  const sorted = () =>
    [...sessions()].sort((a, b) => {
      const pa = PRIORITY[groupOf(a)];
      const pb = PRIORITY[groupOf(b)];
      if (pa !== pb) return pa - pb;
      return (b.last_activity ?? 0) - (a.last_activity ?? 0);
    });
  // In the order they had when this opened, new ones last: rows that swap places while agents work would be tapped by mistake.
  const ids = createMemo<string[]>((was) => {
    const now = sorted().map((s) => s.id);
    return [...was.filter((id) => now.includes(id)), ...now.filter((id) => !was.includes(id))];
  }, []);
  const rows = createMemo(() => new Map(sessions().map((s) => [s.id, s])));

  const pick = (id: string) => {
    props.onClose();
    if (id !== openId()) openSession(id);
  };

  const activeProject = () => sessions().find((x) => x.id === openId())?.project_id ?? null;
  const openBrowser = () => {
    props.onClose();
    openTakeoverPicker(activeProject());
  };

  return (
    <div class="sheet-back" onClick={props.onClose} data-session-switcher>
      <div class="sheet switcher-sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={t("Switch session")}>
        <h2>{t("Switch session")}</h2>
        <div class="rows switcher-rows">
          <For each={ids()}>
            {(id) => {
              const s = createMemo<SessionRow>((was) => rows().get(id) ?? was!);
              const g = () => groupOf(s());
              const active = () => id === openId();
              return (
                <button type="button" class="row switcher-row" classList={{ current: active() }} data-switch-session={id} onClick={() => pick(id)}>
                  <span class={`dot ${DOT_CLASS[g()]}`}><Icon name={g()} size={18} /></span>
                  <span class="main">
                    <span class="name">{labelOf(s())}</span>
                    <span class="sub">{[t(STATE_WORDS[g()]), s().kind, whereOf(s(), projects())].filter(Boolean).join(" · ")}</span>
                  </span>
                  <Show when={active()}><span class="switcher-cur">{t("Open")}</span></Show>
                </button>
              );
            }}
          </For>
        </div>
        <Show when={connected() && canTakeOver()}>
          <button type="button" class="btn" data-take-over onClick={openBrowser}>
            <Icon name="globe" size={18} /> {t("Take over a browser pane")}
          </button>
        </Show>
        <button type="button" class="btn" onClick={props.onClose}>{t("Close")}</button>
      </div>
    </div>
  );
}
