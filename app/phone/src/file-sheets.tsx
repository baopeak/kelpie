// The sheets over the project's files: what can be done with a file or a folder, a name to type, a change to confirm.
import { createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { fromHere, isWhole, nameOf, within, type FilesAnswer } from "./files";
import { askFiles, insertIntoReply, openFiles } from "./files-state";
import { whyText } from "./files-why";
import { t } from "./i18n";
import { hostOf, over, photoPort } from "./phone-state";
import { MAX_FILE, pathInText, sendPhoto } from "./photo";

export interface Act { label: string; id: string; danger?: boolean; run: () => void }
export type SheetState =
  | { v: "menu"; title: string; acts: Act[] }
  /** A link the person taps themselves: a browser opens no window by itself after waiting for the computer. */
  | { v: "link"; title: string; words?: string; href: string; go: string; other?: Act }
  /** `value`: a text is asked for, starting as this. `run` gives what went wrong, or null. */
  | { v: "ask"; title: string; words?: string; value?: string; go: string; danger?: boolean; run: (text: string) => Promise<string | null> };

const [sheet, setSheet] = createSignal<SheetState | null>(null);
export { setSheet };
export const closeSheet = () => setSheet(null);

function LinkSheet(props: { it: Extract<SheetState, { v: "link" }> }) {
  return (
    <>
      <h2 class="wraps">{props.it.title}</h2>
      <Show when={props.it.words}><p class="muted">{props.it.words}</p></Show>
      <div class="actions">
        <a class="btn primary" data-open-link href={props.it.href} target="_blank" rel="noopener noreferrer" onClick={() => setTimeout(closeSheet, 0)}>{props.it.go}</a>
        <Show when={props.it.other}>{(a) => <button class="btn" data-act={a().id} onClick={() => { const act = a(); closeSheet(); act.run(); }}>{a().label}</button>}</Show>
        <button class="btn" onClick={closeSheet}>{t("Close")}</button>
      </div>
    </>
  );
}

function AskSheet(props: { it: Extract<SheetState, { v: "ask" }> }) {
  const [busy, setBusy] = createSignal(false);
  const [wrong, setWrong] = createSignal("");
  let box: HTMLInputElement | undefined;
  onMount(() => {
    box?.focus();
    // The name without its ending, which is what mostly changes.
    const from = (box?.value.lastIndexOf("/") ?? -1) + 1;
    const dot = box?.value.lastIndexOf(".") ?? -1;
    box?.setSelectionRange(from, dot > from ? dot : box.value.length);
  });
  const go = async () => {
    const text = box?.value.trim() ?? "";
    if (busy() || (box && !text)) return;
    setBusy(true);
    setWrong("");
    const why = await props.it.run(text);
    setBusy(false);
    if (why === null) {
      if (sheet() === props.it) closeSheet();
    } else setWrong(why);
  };
  return (
    <>
      <h2>{props.it.title}</h2>
      <Show when={props.it.words}><p class="muted wraps">{props.it.words}</p></Show>
      <Show when={props.it.value !== undefined}>
        <input ref={box} class="field" data-sheet-name value={props.it.value} autocapitalize="off" autocomplete="off" autocorrect="off" spellcheck={false} enterkeyhint="done" onKeyDown={(e) => { if (e.key === "Enter" && !e.isComposing) void go(); }} />
      </Show>
      <Show when={wrong()}><p class="err wraps" role="alert" data-sheet-wrong>{wrong()}</p></Show>
      <div class="actions">
        <button class="btn" classList={{ primary: !props.it.danger, danger: props.it.danger }} data-sheet-go disabled={busy()} onClick={() => void go()}>{busy() ? t("Working…") : props.it.go}</button>
        <button class="btn" onClick={closeSheet}>{t("Cancel")}</button>
      </div>
    </>
  );
}

function Shown(props: { it: SheetState }) {
  // The phone's own Back closes the sheet first.
  onCleanup(over.opened(closeSheet));
  return (
    <div class="sheet-back" onClick={closeSheet}>
      <div class="sheet" onClick={(e) => e.stopPropagation()} role="dialog" aria-label={props.it.title} data-file-sheet={props.it.v}>
        <Show when={props.it.v === "menu" && props.it} fallback={props.it.v === "link" ? <LinkSheet it={props.it} /> : <AskSheet it={props.it as Extract<SheetState, { v: "ask" }>} />}>
          {(m) => (
            <>
              <h2 class="wraps">{m().title}</h2>
              <div class="actions">
                <For each={(m() as Extract<SheetState, { v: "menu" }>).acts}>{(a) => <button class="btn" classList={{ danger: a.danger }} data-act={a.id} onClick={() => { closeSheet(); a.run(); }}>{a.label}</button>}</For>
                <button class="btn" onClick={closeSheet}>{t("Close")}</button>
              </div>
            </>
          )}
        </Show>
      </div>
    </div>
  );
}

export function FileSheet() {
  onCleanup(closeSheet);
  return <Show when={sheet()} keyed>{(it) => <Shown it={it} />}</Show>;
}

const said = (r: FilesAnswer<unknown>) => (r.ok ? null : whyText(r.code, r.message));

/** What the tree's menu does. `changed(folder)`: what is in that folder is another now. `note`: a line above the tree. */
export interface TreePort { id: string; changed: (folder: string) => void; note: (text: string | null) => void; canReply: boolean }

function pickFiles(port: TreePort, folder: string) {
  const pick = document.createElement("input");
  pick.type = "file";
  pick.multiple = true;
  pick.dataset.upload = "";
  pick.hidden = true;
  // In the page while it is open: Safari forgets one that is not.
  document.body.append(pick);
  pick.addEventListener("cancel", () => pick.remove());
  pick.addEventListener("change", async () => {
    const files = [...(pick.files ?? [])];
    pick.remove();
    for (const [i, file] of files.entries()) {
      port.note(t("Sending {name} ({n} of {all})…", { name: file.name, n: i + 1, all: files.length }));
      if (file.size > MAX_FILE) return port.note(t("That file is too large to send (25 MB at most)."));
      const bytes = new Uint8Array(await file.arrayBuffer());
      const ask = askFiles(port.id);
      let r: FilesAnswer<unknown>;
      if (!bytes.length) r = await ask({ op: "create", path: within(folder, file.name) });
      else {
        const sent = await sendPhoto(photoPort(port.id), crypto.randomUUID(), bytes, undefined, file.name);
        r = sent.ok ? await ask({ op: "import", from: sent.path, path: folder, name: file.name }) : sent;
      }
      if (!r.ok) return port.note(`${file.name}: ${said(r)}`);
    }
    port.note(null);
    port.changed(folder);
  });
  pick.click();
}

const up = (path: string) => (path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "");

/** The menu of a folder or a file; of the folder the tree begins at (`top`) only what goes into it. */
export function pathMenu(port: TreePort, path: string, dir: boolean, top = false) {
  const ask = askFiles(port.id);
  const make = (folder: boolean) => setSheet({
    v: "ask", title: folder ? t("New folder") : t("New file"), words: path || undefined, value: "", go: t("Create"),
    run: async (name) => {
      const at = within(path, name);
      const r = await ask({ op: "create", path: at, dir: folder });
      if (r.ok) {
        port.changed(path);
        if (!folder) openFiles({ v: "file", path: at, edit: true }, port.id);
      }
      return said(r);
    },
  });
  const acts: Act[] = [];
  if (dir) {
    acts.push({ id: "new-file", label: t("New file"), run: () => make(false) }, { id: "new-folder", label: t("New folder"), run: () => make(true) }, { id: "upload", label: t("Upload files here"), run: () => pickFiles(port, path) });
  }
  if (port.canReply && path) acts.push({ id: "insert", label: t("Put in the message"), run: () => insertIntoReply(port.id, `${pathInText(path)} `) });
  if (path) acts.push({ id: "copy", label: t("Copy path"), run: () => void navigator.clipboard?.writeText(path).then(() => port.note(t("Copied")), () => port.note(t("Could not copy: select the text and copy it."))) });
  if (!top) {
    acts.push(
      {
        id: "rename", label: t("Rename or move"),
        run: () => setSheet({
          v: "ask", title: t("Rename or move"), value: path, go: t("Rename"),
          run: async (to) => {
            const r = await ask({ op: "rename", path, to });
            if (r.ok) {
              port.changed(up(path));
              if (!isWhole(to)) port.changed(up(fromHere(to)));
            }
            return said(r);
          },
        }),
      },
      {
        id: "delete", label: t("Delete"), danger: true,
        run: () => setSheet({
          v: "ask", title: t("Delete {name}?", { name: nameOf(path) }), words: hostOf(port.id) ? t("It is deleted for good: {host} has no trash.", { host: hostOf(port.id)! }) : t("It goes to the computer's trash, where you can get it back."), go: t("Delete"), danger: true,
          run: async () => {
            const r = await ask({ op: "delete", path, forever: true });
            if (r.ok) port.changed(up(path));
            return said(r);
          },
        }),
      },
    );
  }
  setSheet({ v: "menu", title: path || t("Project"), acts });
}
