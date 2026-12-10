import type { StoreCtx } from "./context";
import { reconcile } from "solid-js/store";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { uid } from "../platform";
import { Project, ReviewNote } from "../types";
import { NOTES_API, mergeNotes, migrateNotes, notesForKey, pendingNotes } from "../review-notes";

export function createReviewNotes(ctx: StoreCtx) {
  const { state, canonKey } = ctx;
  // The daemon keeps them from API 13 (shared with a reviewing agent's `kelpied review add`); an
  // older daemon's notes stay in the app's state, and so do the ones the daemon refused to take.
  const useDaemonNotes = () => ctx.deps.daemonApi() >= NOTES_API;

  const notesFor = (projectId: string): ReviewNote[] => {
    const local = state.reviewNotes?.[projectId] ?? [];
    const p = state.projects.find((x) => x.id === projectId);
    return p && useDaemonNotes() ? mergeNotes(notesForKey(ctx.deps.daemonNotes, ctx.deps.noteKeys[p.id] ?? canonKey(p)), local) : local;
  };

  /** Asks the daemon which key each project's notes are filed under (a project on a subfolder shares its worktree's). */
  async function resolveNoteKeys(projects: Project[]) {
    if (!useDaemonNotes() || !projects.length) return;
    const keys = await ipc.daemon<Record<string, string>>("note.keys", { paths: projects.map((p) => p.path) }).catch(() => null);
    if (!keys) return;
    for (const p of projects) if (typeof keys[p.path] === "string") ctx.deps.setNoteKeys(p.id, ctx.deps.metaKey(keys[p.path]));
  }

  function applyNotes(path: string, notes: ReviewNote[]) {
    ctx.deps.setDaemonNotes(ctx.deps.metaKey(path), notes.length ? reconcile(notes) : undefined!);
  }

  async function loadNotes() {
    await resolveNoteKeys(state.projects.filter((p) => !p.remote));
    const map = await ipc.daemon<Record<string, ReviewNote[]>>("note.list", {}).catch(() => null);
    if (!map) return;
    const next: Record<string, ReviewNote[]> = {};
    for (const [k, v] of Object.entries(map)) next[ctx.deps.metaKey(k)] = v;
    ctx.deps.setDaemonNotes(reconcile(next));
  }

  async function addNote(projectId: string, note: Omit<ReviewNote, "id" | "at">) {
    const p = state.projects.find((x) => x.id === projectId);
    if (p && useDaemonNotes()) {
      try {
        const r = await ipc.daemon<{ path: string; notes: ReviewNote[] }>("note.add", { path: p.path, file: note.path, line: note.line, side: note.side, text: note.text, note: note.note });
        applyNotes(r.path, r.notes);
      } catch (e) {
        ctx.deps.notify(String(e).replace(/^Error: /, ""));
      }
      return;
    }
    ctx.deps.update((s) => {
      s.reviewNotes ??= {};
      (s.reviewNotes[projectId] ??= []).push({ ...note, id: uid(), at: Date.now() });
    });
  }

  /** The key a project's notes are filed under (ask while its folder exists). */
  async function noteKeyFor(p: Project): Promise<string> {
    await resolveNoteKeys([p]);
    return ctx.deps.noteKeys[p.id] ?? canonKey(p);
  }

  /** Clears the notes filed under `key` (a worktree that is gone), and the project's own leftovers. */
  async function clearNotesAt(projectId: string, key: string) {
    if (state.reviewNotes?.[projectId]?.length) ctx.deps.update((s) => void delete s.reviewNotes[projectId]);
    if (!useDaemonNotes()) return;
    try {
      const r = await ipc.daemon<{ path: string; notes: ReviewNote[] }>("note.clear", { path: key, exact: true });
      applyNotes(r.path, r.notes);
    } catch (e) {
      ctx.deps.notify(String(e).replace(/^Error: /, ""));
    }
  }

  async function removeNotes(projectId: string, ids: string[] | "all") {
    if (state.reviewNotes?.[projectId]?.length) {
      ctx.deps.update((s) => {
        const list = s.reviewNotes[projectId];
        s.reviewNotes[projectId] = ids === "all" ? [] : list.filter((n) => !ids.includes(n.id));
      });
    }
    const p = state.projects.find((x) => x.id === projectId);
    if (!p || !useDaemonNotes()) return;
    try {
      const r = await ipc.daemon<{ path: string; notes: ReviewNote[] }>("note.clear", { path: p.path, ids: ids === "all" ? undefined : ids });
      applyNotes(r.path, r.notes);
    } catch (e) {
      ctx.deps.notify(String(e).replace(/^Error: /, ""));
    }
  }

  /** Once per run of the app: the notes an older daemon left in the app's state go to the daemon. */
  let notesMoved = false;
  async function moveNotesToDaemon() {
    if (notesMoved) return;
    notesMoved = true;
    const r = await migrateNotes(pendingNotes(state.reviewNotes, state.projects), {
      backup: () => ipc.stateBackup("notes").catch(() => null),
      add: async (path, n) => {
        await ipc.daemon("note.add", { path, file: n.path, line: n.line, side: n.side, text: n.text, note: n.note, id: n.id, at: n.at });
      },
      drop: (projectId) => ctx.deps.update((s) => void delete s.reviewNotes[projectId]),
    });
    if (r.noBackup) ctx.deps.notify(t("Review notes stay in the app for now: its state could not be backed up first."), undefined, 8000);
    else if (r.failed.length) ctx.deps.notify(t("Some review notes could not be moved to the session daemon; they stay in the app."), undefined, 8000);
    await loadNotes();
  }

  return { useDaemonNotes, notesFor, resolveNoteKeys, applyNotes, loadNotes, addNote, noteKeyFor, clearNotesAt, removeNotes, moveNotesToDaemon };
}
