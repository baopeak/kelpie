// "Which session is this for?": what Android's Share sheet gave Kelpie, and the sessions it can go to (shared.ts).
import { For, onCleanup, Show } from "solid-js";
import { t } from "./i18n";
import { setInsertAsked } from "./files-state";
import { labelOf, whereOf } from "./inbox-order";
import { canSendPhotos, connected, openSession, over, projects, sessions } from "./phone-state";
import { dropShared, setShared, setSharedFor, shared, type Shared } from "./shared";

export function SharedSheet() {
  const Ask = (p: { of: Shared }) => {
    onCleanup(over.opened(() => void dropShared()));
    const able = () => sessions().filter((s) => s.alive && (canSendPhotos() || !p.of.files.length)).sort((a, b) => b.last_activity - a.last_activity);
    const give = (id: string) => {
      const { text, files } = p.of;
      setShared(null);
      // After this sheet's place in the history is given back.
      setTimeout(() => {
        openSession(id);
        if (files.length) setSharedFor({ id, files });
        else void dropShared();
        if (text) setInsertAsked({ id, text: `${text} ` });
      }, 50);
    };
    return (
      <div class="sheet-back">
        <div class="sheet manage" role="dialog" aria-label={t("Shared with Kelpie")} data-shared>
          <h2>{t("Shared with Kelpie")}</h2>
          <For each={p.of.files}>{(f) => <p class="muted wraps">{f.name}</p>}</For>
          <Show when={p.of.text}><p class="muted wraps">{p.of.text.slice(0, 300)}</p></Show>
          <p>{t("Which session is it for? It goes into the reply box; you send it.")}</p>
          <For each={able()} fallback={<p class="muted">{connected() ? t("No running session on this computer can take it.") : t("Waiting for the connection")}</p>}>
            {(s) => <button class="btn" data-shared-to={s.id} disabled={!connected()} onClick={() => give(s.id)}>{labelOf(s)} <span class="muted">{whereOf(s, projects())}</span></button>}
          </For>
          <button class="btn" data-shared-drop onClick={() => void dropShared()}>{t("Discard")}</button>
        </div>
      </div>
    );
  };
  return <Show when={shared()} keyed>{(s) => <Ask of={s} />}</Show>;
}
