// Transient state for Quick Peek: view any file in an ephemeral modal overlay and return focus
// straight back to the coding CLI terminal / chat composer on Esc.
import { createSignal } from "solid-js";
import { store } from "./store";
import { peekView } from "./terminal-host";
import type { Project } from "./types";

export interface QuickPeekTarget {
  /** Project owning the file (or a synthetic local root when peeking an outside absolute path). */
  project: Project;
  /** Project-relative path or absolute outside path (same format as `FileViewer`). */
  path: string;
  line?: number;
  /** Session to restore focus to when Quick Peek closes. */
  returnSessionId?: string | null;
}

const [peekTarget, setPeekTarget] = createSignal<QuickPeekTarget | null>(null);

export const quickPeekTarget = peekTarget;

export function openQuickPeek(project: Project, path: string, line?: number) {
  const returnSessionId = store.focusedSession();
  setPeekTarget({ project, path, line, returnSessionId });
}

export function closeQuickPeek() {
  const cur = peekTarget();
  setPeekTarget(null);
  if (cur?.returnSessionId) {
    const sid = cur.returnSessionId;
    requestAnimationFrame(() => {
      if (store.overlay() !== null) return;
      const s = store.sessions[sid];
      if (s?.chat) {
        store.focusSessionInput(sid);
      } else {
        peekView(sid)?.focus();
      }
    });
  }
}
