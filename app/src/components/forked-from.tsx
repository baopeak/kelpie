// The "Forked from" line above a fork's pane: where the conversation was copied from, and a
// Compare button that puts the two side by side — or, for a fork in its own worktree, opens
// the worktree's diff (what the fork changed there).
import { Show } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { forkOrigin } from "../lib/fork";
import { openReview } from "./review-card";
import { uid } from "../lib/platform";
import { t } from "../lib/i18n";
import type { Project, SessionInfo } from "../lib/types";

export function ForkedFromLine(props: { session: SessionInfo; project: Project }) {
  const ff = () => props.session.forked_from!;
  const orig = () => forkOrigin(props.session);
  const label = () => {
    const o = orig();
    return o ? sessionLabel(o) : ff().name ?? t("the original");
  };

  const compare = () => {
    const o = orig();
    if (!o) return;
    const forkProject = store.state.projects.find((p) => p.id === props.session.project_id);
    const sameProject = o.project_id === props.session.project_id;
    // A fork in its own worktree: the interesting difference is what it changed there.
    if (!sameProject && forkProject?.parentId) {
      openReview(forkProject);
      return;
    }
    if (!sameProject) {
      store.revealSession(o.id);
      return;
    }
    const forkLoc = store.paneLocation(props.session.id);
    if (!forkLoc) return store.revealSession(o.id);
    const origLoc = store.paneLocation(o.id);
    if (origLoc && origLoc.projectId !== forkLoc.projectId) {
      // In another project: the same-project arrangement does not apply.
      store.revealSession(o.id);
      return;
    }
    if (origLoc && origLoc.tabId === forkLoc.tabId) {
      store.focusPane(forkLoc.projectId, forkLoc.tabId, origLoc.paneId);
      return;
    }
    if (origLoc) {
      store.movePaneToTab(forkLoc.projectId, origLoc.tabId, origLoc.paneId, forkLoc.tabId);
      store.dropPane(forkLoc.projectId, forkLoc.tabId, origLoc.paneId, forkLoc.paneId, "right");
      return;
    }
    // No pane anywhere: the original opens to the fork's right.
    store.focusPane(forkLoc.projectId, forkLoc.tabId, forkLoc.paneId);
    store.placePane(forkLoc.projectId, { id: uid(), kind: o.chat ? "chat" : "terminal", sessionId: o.id }, "right");
  };

  const compareTitle = () => {
    const forkProject = store.state.projects.find((p) => p.id === props.session.project_id);
    const sameProject = orig()?.project_id === props.session.project_id;
    return !sameProject && forkProject?.parentId ? t("What the fork changed in its worktree") : t("Show the fork and the original side by side");
  };

  return (
    <div class="forked-from">
      <Show
        when={orig()}
        fallback={
          <span class="muted" title={t("The original session was closed")}>
            {t("Forked from {name}", { name: label() })}
          </span>
        }
      >
        {(o) => (
          <>
            <button class="link-btn" title={t("Show the original session")} onClick={() => store.revealSession(o().id)}>
              {t("Forked from {name}", { name: label() })}
            </button>
            <button class="btn mini" title={compareTitle()} onClick={compare}>
              {t("Compare")}
            </button>
          </>
        )}
      </Show>
    </div>
  );
}
