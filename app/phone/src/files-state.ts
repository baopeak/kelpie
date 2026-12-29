// The project's files as they are open over a session: a pile of places (the tree, a file, a difference), of which Back takes the top one.
import { createEffect, createRoot, createSignal } from "solid-js";
import { FILES_API } from "../../src/lib/attention";
import { filesAnswer, type AskFiles, type Entry, type Note } from "./files";
import { canType, daemonApi, link, openId, openSession, over, sessions } from "./phone-state";

export type Place =
  | { v: "tree"; /** Shown open down to here. */ path: string }
  | { v: "changes" }
  | { v: "diff"; path: string; state: string; staged: boolean }
  | { v: "file"; path: string; line?: number; /** Opened to write in: it was just made. */ edit?: boolean }
  /** A path as it was printed, being looked for; `hits` once there are several it may be. */
  | { v: "find"; path: string; line?: number };

/** This phone may open and change the files of the open session's project: it may type, which could do all of it anyway. */
export const canOpenFiles = () => canType() && daemonApi() >= FILES_API;

const [filesOf, setFilesOf] = createSignal<string | null>(null);
/** The session that was open under the files (null: the inbox). */
let under: string | null = null;
const [pile, setPile] = createSignal<Place[]>([]);
export { filesOf };
export const place = () => pile()[pile().length - 1] as Place | undefined;
export const depth = () => pile().length;

/** The tree of each session as it was left: what was read, and which folders are open. */
export interface Tree { read: Record<string, { entries: Entry[]; more: boolean; up?: string | null } | undefined>; open: Record<string, boolean | undefined> }
export const [trees, setTrees] = createSignal<Record<string, Tree | undefined>>({});
/** Comments on lines, kept until they are put in the message. */
export const [notes, setNotes] = createSignal<Record<string, Note[] | undefined>>({});
/** A file being edited, kept while the person looks elsewhere: what it was (`bytes`, `mtime`), and the text as it stands. By session and path. */
export interface Draft { bytes: Uint8Array<ArrayBuffer>; mtime: number; text: string }
export const [edits, setEdits] = createSignal<Record<string, Draft | undefined>>({});
export const editKey = (id: string, path: string) => `${id}\n${path}`;

/** A text for the box of session `id`; whoever shows that box takes it (`takeInsert`). */
export const [insertAsked, setInsertAsked] = createSignal<{ id: string; text: string; notes?: Note[] } | null>(null);

export const askFiles = (id: string): AskFiles => async (body) => filesAnswer(await link.files(id, body));

export function openFiles(at: Place, id = openId()) {
  if (!id || !canOpenFiles()) return;
  if (filesOf() !== id) setPile([]);
  if (!filesOf()) under = openId();
  setFilesOf(id);
  setPile((p) => [...p, at]);
}
export const goTo = (at: Place) => setPile((p) => [...p, at]);
/** The place on top becomes another: a path that was found, the other tab. */
export const turnInto = (at: Place) => setPile((p) => [...p.slice(0, -1), at]);
export function filesBack() {
  setPile((p) => p.slice(0, -1));
  if (!pile().length) setFilesOf(null);
}
export function closeFiles() {
  setPile([]);
  setFilesOf(null);
}

/** A tap on a path anywhere in a session's text (`data-path`, linked.tsx and terminal-text.tsx). */
export function pathTapped(e: MouseEvent) {
  const el = (e.target as Element | null)?.closest?.<HTMLElement>("[data-path]");
  if (!el || !getSelection()?.isCollapsed) return;
  // In a summary: the path opens, the row does not.
  e.preventDefault();
  e.stopPropagation();
  openFiles({ v: "find", path: el.dataset.path!, line: Number(el.dataset.line) || undefined });
}

/** Puts `text` in the open session's box and shows the session. */
export function insertIntoReply(id: string, text: string, withNotes?: Note[]) {
  setInsertAsked({ id, text, notes: withNotes });
  closeFiles();
  // From the inbox: the box it goes to is that session's.
  if (openId() !== id) openSession(id);
}

createRoot(() => {
  // Another session, or none: its files go with it.
  createEffect(() => {
    if (filesOf() && (openId() !== under || !sessions().some((s) => s.id === filesOf()))) closeFiles();
  });
  // Back takes one place at a time: each has its turn in the history (back-stack.ts).
  let held: (() => void)[] = [];
  createEffect(() => {
    const n = depth();
    while (held.length > n) held.pop()!();
    while (held.length < n) held.push(over.opened(filesBack));
  });
});
