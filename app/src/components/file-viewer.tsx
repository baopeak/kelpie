import { For, Match, Show, Switch, createEffect, createSignal, on, onCleanup, onMount } from "solid-js";
import { EditorView } from "@codemirror/view";
import { Compartment, EditorSelection } from "@codemirror/state";
import { marked } from "marked";
import DOMPurify from "dompurify";
import { openUrl } from "@tauri-apps/plugin-opener";
import { store } from "../lib/store";
import { onEvent, readFile, writeFile } from "../lib/ipc";
import { asksFor, refreshAsk, refreshFiles, reread } from "../lib/file-refresh";
import { cksumOf } from "../lib/spec-index";
import { isRemote } from "../lib/remote";
import { isOutsideFile, outsideParts } from "../lib/outside-file";
import { liveOk, watchFile } from "../lib/remote-live";
import { Icon } from "./icons";
import { baseExtensions, languageFor } from "../lib/codemirror";
import { isMac } from "../lib/platform";
import { CsvView, MermaidView, NotebookView, PdfView, renderMermaidBlocks } from "./rich-viewers";
import { mediaKind } from "../lib/media-kind";
import { lazy } from "solid-js";
const MediaView = lazy(() => import("./media-view"));
const SubtitleView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.SubtitleView })));
const JsonTreeView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.JsonTreeView })));
const JsonlTableView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.JsonlTableView })));
const AnsiLogView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.AnsiLogView })));
const HtmlPreviewView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.HtmlPreviewView })));
const FontPreviewView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.FontPreviewView })));
const HexView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.HexView })));
const ArchiveView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.ArchiveView })));
const XlsxView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.XlsxView })));
const DocxView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.DocxView })));
const SqliteView = lazy(() => import("./universal-viewers").then((m) => ({ default: m.SqliteView })));
import type { FileContent, Project } from "../lib/types";
import { msg, t } from "../lib/i18n";
import { confirmDialog } from "../lib/confirm-dialog";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { openContextMenu } from "./context-menu";
import { LoadBar } from "./load-bar";
import { ZOOM_MAX, ZOOM_MIN, zoomByWheel, zoomStep } from "../lib/viewer-zoom";
import { selectionSource } from "../lib/composer-state";
import { lexMarkdownBlocks } from "../lib/checkpoints";
import { markdownSelectionLines } from "../lib/markdown-selection";
import { sendSelectionToAgent, stageQuoteForPrompt } from "../lib/send-to-agent";
import { openSideQuestion, sideQuestionTarget } from "../lib/side-questions";
import { canSaveAnnotation, encodeAnnotation, type AnnotationKind } from "../lib/review-annotations";
import { AnnotationKindPicker, ReviewNotesBar } from "./review-notes-bar";

const EDIT_LIMIT = 5 << 20; // larger files open read-only (first 5 MiB)
const RECHECK_MS = 5000;
/** Larger files are re-checked on a host only when asked (Reload, Refresh): a re-check reads the whole file. */
const RECHECK_MAX = 1 << 20;
const IMAGE_EXT: Record<string, string> = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp", svg: "image/svg+xml", ico: "image/x-icon", bmp: "image/bmp", avif: "image/avif" };

const ext = (path: string) => path.split(".").pop()?.toLowerCase() ?? "";

type Kind =
  | "image"
  | "pdf"
  | "markdown"
  | "csv"
  | "notebook"
  | "mermaid"
  | "media"
  | "subtitle"
  | "json"
  | "jsonl"
  | "log"
  | "html"
  | "font"
  | "archive"
  | "xlsx"
  | "docx"
  | "sqlite"
  | "text";

function kindOf(path: string): Kind {
  const lower = path.toLowerCase();
  const e = ext(path);
  if (mediaKind(path)) return "media";
  if (IMAGE_EXT[e]) return "image";
  if (e === "pdf") return "pdf";
  if (e === "md" || e === "markdown") return "markdown";
  if (e === "csv" || e === "tsv") return "csv";
  if (e === "ipynb") return "notebook";
  if (e === "mmd" || e === "mermaid") return "mermaid";
  if (e === "srt" || e === "vtt" || e === "ass" || e === "ssa") return "subtitle";
  if (e === "json" || e === "jsonc") return "json";
  if (e === "jsonl" || e === "ndjson") return "jsonl";
  if (e === "log" || e === "out") return "log";
  if (e === "html" || e === "htm") return "html";
  if (e === "ttf" || e === "otf" || e === "woff" || e === "woff2") return "font";
  if (lower.endsWith(".tar.gz") || e === "zip" || e === "tar" || e === "tgz" || e === "jar" || e === "apk" || e === "epub") return "archive";
  if (e === "xlsx") return "xlsx";
  if (e === "docx") return "docx";
  if (e === "sqlite" || e === "sqlite3" || e === "db") return "sqlite";
  return "text";
}

/** Label of the rendered view for kinds that also have an editable source. */
const RENDERED: Partial<Record<Kind, string>> = {
  markdown: msg("Preview"),
  csv: msg("Table"),
  notebook: msg("Notebook"),
  mermaid: msg("Diagram"),
  subtitle: msg("Subtitles"),
  json: msg("Tree"),
  jsonl: msg("Table"),
  log: msg("Log"),
  html: msg("Preview"),
};

/** Binary/structured kinds that always render via a dedicated viewer (no plain text source). */
const ONLY_RENDERED = new Set<Kind>(["image", "pdf", "media", "font", "archive", "xlsx", "docx", "sqlite"]);

/** `path`: relative to the project, or the absolute path of a local file outside it, which is shown read-only and read as its name in
 *  its own folder. */
export function FileViewer(props: { project: Project; path: string; line?: number; focused: boolean }) {
  const outside = () => isOutsideFile(props.path) && !isRemote(props.project);
  const at = () => {
    if (!outside()) return { project: props.project, path: props.path };
    const { root, name } = outsideParts(props.path);
    return { project: { ...props.project, path: root, remote: undefined }, path: name };
  };
  const kind = () => kindOf(props.path);
  // Opening at a line (search hit, go to file) means the source. For JSON/HTML/Log, default to Source
  // unless user clicks the Tree/Preview/Log toggle, except for Markdown/CSV/Notebook/Mermaid/Subtitle
  // where rendered view is the primary reading mode.
  const defaultRendered = (k: Kind) =>
    (k === "markdown" || k === "csv" || k === "notebook" || k === "mermaid" || k === "subtitle" || k === "jsonl") && !props.line;
  const [mode, setMode] = createSignal<"rendered" | "source">(defaultRendered(kindOf(props.path)) ? "rendered" : "source");
  const rendered = () => ONLY_RENDERED.has(kind()) || (!!RENDERED[kind()] && mode() === "rendered");
  const [version, setVersion] = createSignal(0);
  // Zoom of what the viewer shows (1 = as it fits): buttons, and Ctrl (⌘ on a Mac) + wheel or a trackpad pinch over the content.
  // A PDF has its own viewer, with its own zoom.
  const [zoom, setZoom] = createSignal(1);
  const zoomable = () => kind() !== "pdf";
  const onWheel = (e: WheelEvent) => {
    if (!zoomable() || !(e.ctrlKey || (isMac && e.metaKey))) return;
    e.preventDefault();
    setZoom((z) => zoomByWheel(z, e.deltaY, e.deltaMode));
  };
  let body!: HTMLDivElement;
  onMount(() => {
    // Not passive: the page itself must not zoom.
    body.addEventListener("wheel", onWheel, { passive: false });
    onCleanup(() => body.removeEventListener("wheel", onWheel));
  });
  // On a host with live updates, a change there re-reads this file (through file-refresh).
  createEffect(() => onCleanup(watchFile(at().project, at().path)));
  createEffect(on(refreshAsk, (a) => asksFor(a, at().project.path, at().path) && rendered() && setVersion((v) => v + 1), { defer: true }));
  return (
    <div class="viewer">
      <div class="viewer-bar">
        <span class="path" title={props.path}>&lrm;{props.path}</span>
        <Show when={RENDERED[kind()]}>
          <div class="toggles">
            <button class={`toggle${mode() === "rendered" ? " on" : ""}`} onClick={() => setMode("rendered")}>{t(RENDERED[kind()]!)}</button>
            <button class={`toggle${mode() === "source" ? " on" : ""}`} onClick={() => setMode("source")}>{kind() === "markdown" && !outside() ? t("Edit") : t("Source")}</button>
          </div>
        </Show>
        <Show when={kind() === "text" || mode() === "source"}>
          <button class={`toggle${store.state.settings.wordWrap ? " on" : ""}`} title={t("Word wrap (Alt+Z)")} onClick={() => store.setSettings({ wordWrap: !store.state.settings.wordWrap })}>{t("Wrap")}</button>
        </Show>
        <Show when={zoomable()}>
          <div class="viewer-zoom" role="group" aria-label={t("Zoom")}>
            <button class="icon-btn" data-action="zoom-out" title={isMac ? t("Zoom out (⌘+wheel)") : t("Zoom out (Ctrl+wheel)")} disabled={zoom() <= ZOOM_MIN} onClick={() => setZoom((z) => zoomStep(z, -1))}>−</button>
            <button class="zoom-level" data-action="zoom-reset" title={t("Back to 100%")} onClick={() => setZoom(1)}>{Math.round(zoom() * 100)}%</button>
            <button class="icon-btn" data-action="zoom-in" title={isMac ? t("Zoom in (⌘+wheel)") : t("Zoom in (Ctrl+wheel)")} disabled={zoom() >= ZOOM_MAX} onClick={() => setZoom((z) => zoomStep(z, 1))}>+</button>
          </div>
        </Show>
        <button class="icon-btn" data-action="reload-file" title={isRemote(props.project) ? t("Reload from the host") : t("Reload from disk")} onClick={() => refreshFiles(at().project.path, at().path)}>
          <Icon name="refresh" size={13} />
        </button>
      </div>
      <Show when={!outside()}>
        <ReviewNotesBar project={at().project} path={at().path} />
      </Show>
      <div class="viewer-body" ref={body}>
        <Show when={rendered()} fallback={<TextEditor project={at().project} path={at().path} line={props.line} focused={props.focused} locked={outside()} named={outside() ? props.path : undefined} zoom={zoom()} />}>
          {/* A rendered view reads its file once: a reload makes it again. */}
          <For each={[version()]}>
            {() => (
              <Switch>
                <Match when={kind() === "image"}><ImageView project={at().project} path={at().path} zoom={zoom()} /></Match>
                <Match when={kind() === "pdf"}><PdfView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "media"}><MediaView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "subtitle"}><SubtitleView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "json"}><JsonTreeView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "jsonl"}><JsonlTableView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "log"}><AnsiLogView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "html"}><HtmlPreviewView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "font"}><FontPreviewView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "archive"}><ArchiveView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "xlsx"}><XlsxView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "docx"}><DocxView project={at().project} path={at().path} /></Match>
                <Match when={kind() === "sqlite"}><SqliteView project={at().project} path={at().path} /></Match>
                {/* Laid out again at the zoom, as a browser's own zoom does: lines wrap to the width, and the view scrolls. */}
                <Match when={true}>
                  <div class="viewer-zoomed" style={{ zoom: zoom() }}>
                    <Switch>
                      <Match when={kind() === "markdown"}><MarkdownView project={at().project} path={at().path} canComment={!outside()} /></Match>
                      <Match when={kind() === "csv"}><CsvView project={at().project} path={at().path} /></Match>
                      <Match when={kind() === "notebook"}><NotebookView project={at().project} path={at().path} /></Match>
                      <Match when={kind() === "mermaid"}><MermaidView project={at().project} path={at().path} /></Match>
                    </Switch>
                  </div>
                </Match>
              </Switch>
            )}
          </For>
        </Show>
      </div>
    </div>
  );
}

/** An image at `zoom` of the size it fits the view at (1: fitted), with checkerboard toggle and resolution/size badge. */
function ImageView(props: { project: Project; path: string; zoom: number }) {
  const [src, setSrc] = createSignal<string | null>(null);
  const [fit, setFit] = createSignal<{ w: number; h: number } | null>(null);
  const [natural, setNatural] = createSignal("");
  const [info, setInfo] = createSignal("");
  const [checker, setChecker] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  let wrapEl!: HTMLDivElement;
  let dragging = false;
  let dragStart = { x: 0, y: 0, sx: 0, sy: 0 };

  onMount(async () => {
    try {
      const f = await readFile(props.project.path, props.path, 40 << 20, true);
      setSrc(`data:${IMAGE_EXT[ext(props.path)]};base64,${f.base64}`);
      setInfo(`${(f.size / 1024).toFixed(1)} KB`);
    } catch (e) {
      store.notify(String(e));
    } finally {
      setLoading(false);
    }
  });
  return (
    <div
      ref={wrapEl}
      class={`image-view${props.zoom !== 1 && fit() ? " zoomed" : ""}${checker() ? " checkerboard" : ""}`}
      title={info()}
      onPointerDown={(e) => {
        if (props.zoom <= 1 || e.button !== 0) return;
        dragging = true;
        dragStart = { x: e.clientX, y: e.clientY, sx: wrapEl.scrollLeft, sy: wrapEl.scrollTop };
        e.currentTarget.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => {
        if (!dragging) return;
        wrapEl.scrollLeft = dragStart.sx - (e.clientX - dragStart.x);
        wrapEl.scrollTop = dragStart.sy - (e.clientY - dragStart.y);
      }}
      onPointerUp={() => (dragging = false)}
    >
      <LoadBar when={loading()} />
      <Show when={src()}>
        <img
          src={src()!}
          alt={props.path}
          draggable={false}
          onLoad={(e) => {
            const img = e.currentTarget;
            const r = img.getBoundingClientRect();
            setFit({ w: r.width, h: r.height });
            if (img.naturalWidth) setNatural(`${img.naturalWidth}×${img.naturalHeight}`);
          }}
          style={props.zoom !== 1 && fit() ? { width: `${fit()!.w * props.zoom}px`, height: `${fit()!.h * props.zoom}px` } : {}}
        />
        <div class="image-meta-bar">
          <span>{[natural(), info()].filter(Boolean).join(" · ")}</span>
          <button type="button" class={`btn-subtle${checker() ? " on" : ""}`} onClick={() => setChecker(!checker())}>
            {t("Grid")}
          </button>
        </div>
      </Show>
    </div>
  );
}

function MarkdownView(props: { project: Project; path: string; canComment: boolean }) {
  const [blocks, setBlocks] = createSignal<{ line: number; endLine: number; html: string }[]>([]);
  const [loading, setLoading] = createSignal(true);
  const [drafting, setDrafting] = createSignal<number | null>(null);
  const [draftText, setDraftText] = createSignal("");
  const [draftKind, setDraftKind] = createSignal<AnnotationKind>("comment");
  const [draftQuote, setDraftQuote] = createSignal("");
  let el!: HTMLDivElement;

  const load = async () => {
    const f = await readFile(props.project.path, props.path, 4 << 20).catch(() => null);
    const lexed = lexMarkdownBlocks(f?.text ?? "");
    setBlocks(
      lexed.blocks.map((b) => {
        const one = [b.token] as typeof b.token[] & { links?: unknown };
        one.links = lexed.links;
        return { line: b.line, endLine: b.endLine, html: DOMPurify.sanitize(marked.parser(one, { gfm: true }) as string) };
      }),
    );
    setLoading(false);
    if (el.querySelector("code.language-mermaid")) void renderMermaidBlocks(el);
  };
  onMount(() => {
    void load();
    const un = onEvent<{ root: string; dirs: string[] }>("fs-changed", (e) => {
      const dir = props.path.includes("/") ? props.path.slice(0, props.path.lastIndexOf("/")) : "";
      if (e.root === props.project.path && e.dirs.includes(dir)) void load();
    });
    onCleanup(() => void un.then((f) => f()));
  });
  // Links never navigate the app window; Ctrl/Cmd+click opens the system browser.
  const onClick = (e: MouseEvent) => {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    const href = a.getAttribute("href") ?? "";
    if (/^https?:/i.test(href) && (isMac ? e.metaKey : e.ctrlKey)) void openUrl(href);
  };

  /** Selected rendered text maps back through the block wrappers to markdown source lines. */
  const menu = (e: MouseEvent) => {
    const sel = window.getSelection();
    const range = markdownSelectionLines(el, sel);
    const text = sel?.toString() ?? "";
    if (!range || !text.trim()) return;
    const at = new MouseEvent("contextmenu", { clientX: e.clientX, clientY: e.clientY });
    const selection = { text, path: props.path, startLine: range.startLine, endLine: range.endLine };
    openContextMenu(e, [
      { label: t("Send to agent…"), run: () => sendSelectionToAgent(at, props.project.id, selection) },
      { label: t("Stage Quote for Prompt"), run: () => stageQuoteForPrompt(props.project.id, { source: "markdown", text, path: props.path, startLine: range.startLine, endLine: range.endLine }) },
      ...(props.canComment
        ? [{
            label: t("Annotate (Comment / Suggest / Cut)…"),
            run: () => {
              setDraftQuote(text);
              setDraftText("");
              setDraftKind("comment");
              setDrafting(range.startLine);
            },
          }]
        : []),
      null,
      { label: t("Copy"), run: () => void writeText(text) },
    ]);
  };

  const saveNote = () => {
    const line = drafting();
    const kind = draftKind();
    if (line && canSaveAnnotation(kind, draftText())) {
      const first = (draftQuote().split("\n").find((l) => l.trim()) ?? "").trim().slice(0, 200);
      store.addNote(props.project.id, { path: props.path, line, side: "new", text: first, note: encodeAnnotation(kind, draftText()) });
    }
    setDrafting(null);
    setDraftText("");
    setDraftQuote("");
  };

  return (
    <>
      <LoadBar when={loading()} />
      <div class="markdown" ref={el} onClick={onClick} onContextMenu={menu}>
        <For each={blocks()}>
          {(b) => (
            <>
              <div data-line={b.line} data-end-line={b.endLine} innerHTML={b.html} />
              <Show when={drafting() === b.line}>
                <div class="md-note-input">
                  <div class="md-note-col">
                    <AnnotationKindPicker kind={draftKind()} onChange={setDraftKind} />
                    <textarea
                      class="commit-box"
                      placeholder={
                        draftKind() === "replace"
                          ? t("Write the suggested replacement…")
                          : draftKind() === "remove"
                            ? t("Why cut or remove this? (optional)")
                            : t("What should change here?")
                      }
                      value={draftText()}
                      ref={(ta) => queueMicrotask(() => ta.focus())}
                      onInput={(ev) => setDraftText(ev.currentTarget.value)}
                      onKeyDown={(ev) => {
                        if (ev.key === "Escape") setDrafting(null);
                        if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) saveNote();
                      }}
                    />
                  </div>
                  <div class="md-note-actions">
                    <button class="btn primary" disabled={!canSaveAnnotation(draftKind(), draftText())} onClick={saveNote}>{t("Add note")}</button>
                    <button class="btn" onClick={() => setDrafting(null)}>{t("Cancel")}</button>
                  </div>
                </div>
              </Show>
            </>
          )}
        </For>
      </div>
    </>
  );
}

/** `locked`: never written (a file outside the project). `named`: how a selection names the file when not by `path` (an outside
 *  file's absolute path, where `path` is only its name in its folder). */
function TextEditor(props: { project: Project; path: string; line?: number; focused: boolean; locked?: boolean; named?: string; zoom: number }) {
  let host!: HTMLDivElement;
  let view: EditorView | undefined;
  const language = new Compartment();
  const wrap = new Compartment();
  // The text's size at the viewer's zoom: the editor measures in it, so the cursor and selections stay where they are drawn.
  const size = new Compartment();
  const sizeExt = () => EditorView.theme({ "&": { fontSize: `${(13 * props.zoom).toFixed(2)}px` } });
  createEffect(on(() => props.zoom, () => view?.dispatch({ effects: size.reconfigure(sizeExt()) }), { defer: true }));
  const wrapExt = () => (store.state.settings.wordWrap ? EditorView.lineWrapping : []);
  const [file, setFile] = createSignal<FileContent | null>(null);
  const [dirty, setDirty] = createSignal(false);
  const [external, setExternal] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [editorNote, setEditorNote] = createSignal<{ line: number; endLine: number; text: string } | null>(null);
  const [editorNoteKind, setEditorNoteKind] = createSignal<AnnotationKind>("comment");
  const [editorNoteBody, setEditorNoteBody] = createSignal("");
  let mtime = 0;
  let loadedText = "";
  /** On a host, the `cksum` of the file's bytes as last read or written (what a save must still find there). */
  let loadedSum: string | undefined;
  /** Bumped by every read and around every save: a read overtaken by another read or a save is dropped. */
  let seq = 0;
  const remote = () => isRemote(props.project);

  const readOnly = () => !!props.locked || (!!file() && (file()!.truncated || file()!.binary));

  /** The selected text with the lines it covers: `@selection` in a composer, Send selection. */
  const picked = () => {
    if (!view || view.state.selection.main.empty) return null;
    const { from, to } = view.state.selection.main;
    const doc = view.state.doc;
    // A selection that ends with a line break does not cover the next line.
    const last = to > from && doc.lineAt(to).from === to ? to - 1 : to;
    return { text: doc.sliceString(from, to), path: props.named ?? props.path, startLine: doc.lineAt(from).number, endLine: doc.lineAt(last).number };
  };
  const selection = selectionSource(picked);

  async function save(force = false) {
    if (!view || readOnly()) return;
    const text = view.state.doc.toString();
    seq++;
    try {
      // On a host times are whole seconds: the checksum of what was read tells two writes in one second apart.
      const sum = remote() ? (loadedSum ?? cksumOf(new TextEncoder().encode(loadedText))) : undefined;
      const r = await writeFile(props.project.path, props.path, text, mtime, force, sum);
      if (r.conflict) {
        if (await confirmDialog(t("{path} changed on disk since it was opened. Overwrite it?", { path: props.path }))) return save(true);
        return;
      }
      mtime = r.mtime;
      loadedText = text;
      loadedSum = remote() ? cksumOf(new TextEncoder().encode(text)) : undefined;
      // Typed while the write ran: still unsaved.
      setDirty(view.state.doc.toString() !== text);
      setExternal(false);
    } catch (e) {
      store.notify(t("Save failed: {error}", { error: String(e) }));
    } finally {
      seq++;
    }
  }

  async function load(initial: boolean) {
    try {
      const mine = ++seq;
      const f = await readFile(props.project.path, props.path, EDIT_LIMIT);
      if (mine !== seq) return; // another read or a save came after this one
      setError(null); // a re-check that failed earlier (the host was unreachable) is over
      if (!initial && view) {
        const what = reread(f, { text: loadedText, truncated: !!file()?.truncated }, dirty());
        if (what === "same") {
          mtime = f.mtime;
          loadedSum = f.cksum ?? loadedSum;
          return void setExternal(false);
        }
        if (what === "changed") return void setExternal(true);
      }
      setFile(f);
      mtime = f.mtime;
      loadedSum = f.cksum ?? undefined;
      if (f.binary) {
        if (remote()) return setError(t("Binary file ({size} KB) — not shown.", { size: (f.size / 1024).toFixed(1) }));
        return;
      }
      const text = f.text ?? "";
      loadedText = text;
      if (!view) {
        view = new EditorView({
          parent: host,
          doc: text,
          extensions: [
            baseExtensions({ readOnly: f.truncated || !!props.locked, onSave: () => void save() }),
            language.of([]),
            wrap.of(wrapExt()), size.of(sizeExt()),
            EditorView.updateListener.of((u) => {
              if (u.docChanged) {
                const isDirty = u.state.doc.toString() !== loadedText;
                setDirty(isDirty);
                if (isDirty) {
                  const previewTab = store.workspace(props.project.id).tabs.find((t) => t.preview && t.root.type === "leaf" && t.root.pane.path === props.path);
                  if (previewTab) store.pinTab(props.project.id, previewTab.id);
                }
              }
              if (u.selectionSet && !u.state.selection.main.empty) selection.changed();
            }),
          ],
        });
        void languageFor(props.path).then((lang) => lang && view?.dispatch({ effects: language.reconfigure(lang) }));
        if (props.line) goToLine(props.line);
      } else {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text } });
        setDirty(false);
      }
    } catch (e) {
      setError(String(e));
    }
  }

  function goToLine(line: number) {
    if (!view) return;
    const l = view.state.doc.line(Math.min(Math.max(1, line), view.state.doc.lines));
    view.dispatch({ selection: EditorSelection.cursor(l.from), effects: EditorView.scrollIntoView(l.from, { y: "center" }) });
    view.focus();
  }

  onMount(() => {
    void load(true);
    const un = onEvent<{ root: string; dirs: string[] }>("fs-changed", (e) => {
      const dir = props.path.includes("/") ? props.path.slice(0, props.path.lastIndexOf("/")) : "";
      if (e.root !== props.project.path || !e.dirs.includes(dir)) return;
      if (dirty()) setExternal(true);
      else void load(false);
    });
    window.addEventListener("focus", recheck);
    onCleanup(() => {
      void un.then((f) => f());
      window.removeEventListener("focus", recheck);
      selection.dispose();
      view?.destroy();
    });
  });
  // A host has no watcher: showing this file again, or coming back to the window, re-checks it (at most every few seconds).
  let checked = Date.now();
  const recheck = () => {
    if (!remote() || liveOk(props.project) || !props.focused || Date.now() - checked < RECHECK_MS || (file()?.size ?? 0) > RECHECK_MAX) return;
    checked = Date.now();
    void load(false);
  };
  createEffect(on(() => props.focused, recheck, { defer: true }));
  // Reload, or the Explorer's Refresh.
  createEffect(on(refreshAsk, (a) => asksFor(a, props.project.path, props.path) && void load(false), { defer: true }));

  const saveEditorNote = () => {
    const target = editorNote();
    const kind = editorNoteKind();
    if (!target || !canSaveAnnotation(kind, editorNoteBody())) return setEditorNote(null);
    const first = (target.text.split("\n").find((l) => l.trim()) ?? "").trim().slice(0, 200);
    store.addNote(props.project.id, { path: props.path, line: target.line, side: "new", text: first, note: encodeAnnotation(kind, editorNoteBody()) });
    setEditorNote(null);
    setEditorNoteBody("");
  };

  /** With a selection the menu offers it to an agent; without one the native menu stays. */
  const menu = (e: MouseEvent) => {
    const sel = picked();
    if (!sel || !view) return;
    const at = () => new MouseEvent("contextmenu", { clientX: e.clientX, clientY: e.clientY });
    const editor = view;
    openContextMenu(e, [
      { label: t("Copy"), hint: isMac ? "⌘C" : "Ctrl+C", run: () => void writeText(sel.text) },
      ...(readOnly() ? [] : [
        { label: t("Cut"), hint: isMac ? "⌘X" : "Ctrl+X", run: () => { void writeText(sel.text); editor.dispatch(editor.state.replaceSelection("")); } },
        { label: t("Paste"), hint: isMac ? "⌘V" : "Ctrl+V", run: () => void readText().then((text) => text && editor.dispatch(editor.state.replaceSelection(text))) },
      ]),
      null,
      { label: t("Send Selection to Agent…"), run: () => sendSelectionToAgent(at(), props.project.id, sel) },
      { label: t("Stage Quote for Prompt"), run: () => stageQuoteForPrompt(props.project.id, { source: "file", text: sel.text, path: sel.path, startLine: sel.startLine, endLine: sel.endLine }) },
      ...(!props.locked
        ? [{
            label: t("Annotate (Comment / Suggest / Cut)…"),
            run: () => {
              setEditorNote({ line: sel.startLine ?? 1, endLine: sel.endLine ?? sel.startLine ?? 1, text: sel.text });
              setEditorNoteKind("comment");
              setEditorNoteBody("");
            },
          }]
        : []),
      ...(sideQuestionTarget(props.project.id) ? [{ label: t("Ask a side question…"), run: () => openSideQuestion(sideQuestionTarget(props.project.id)!.id, sel) }] : []),
    ]);
  };

  createEffect(on(() => props.line, (line) => line && goToLine(line), { defer: true }));
  createEffect(on(() => store.state.settings.wordWrap, () => view?.dispatch({ effects: wrap.reconfigure(wrapExt()) }), { defer: true }));
  createEffect(() => props.focused && queueMicrotask(() => view?.focus()));

  return (
    <>
      <LoadBar when={!file() && !error()} />
      <Show when={dirty() || readOnly() || external()}>
        <div class="viewer-bar" style={{ "border-top": "0" }}>
          <Show when={dirty()}><span class="dirty">● {t("Unsaved — {key}+S to save", { key: isMac ? "⌘" : "Ctrl" })}</span></Show>
          <Show when={props.locked}><span>{t("Read-only: this file is outside the project")}</span></Show>
          <Show when={readOnly() && file()?.truncated}><span>{t("Read-only: showing the first 5 MiB of {size} MiB", { size: (file()!.size / 1048576).toFixed(1) })}</span></Show>
          <Show when={external()}>
            <span style={{ color: "var(--waiting)" }}>{t("Changed on disk.")}</span>
            <button class="btn" style={{ height: "22px" }} onClick={() => { setDirty(false); setExternal(false); void load(true); }}>{t("Reload")}</button>
          </Show>
        </div>
      </Show>
      <Show when={editorNote()}>
        {(n) => (
          <div class="editor-note-bar">
            <div class="note-draft-head">
              <span class="muted">
                {n().endLine > n().line
                  ? t("Annotate lines {start}–{end}", { start: n().line, end: n().endLine })
                  : t("Note on line {line}", { line: n().line })}
              </span>
              <AnnotationKindPicker kind={editorNoteKind()} onChange={setEditorNoteKind} />
            </div>
            <div class="md-note-input" style={{ margin: 0 }}>
              <textarea
                class="commit-box"
                rows={2}
                value={editorNoteBody()}
                placeholder={
                  editorNoteKind() === "replace"
                    ? t("Write the suggested replacement…")
                    : editorNoteKind() === "remove"
                      ? t("Why cut or remove this? (optional)")
                      : t("What should change here?")
                }
                ref={(ta) => queueMicrotask(() => ta.focus())}
                onInput={(ev) => setEditorNoteBody(ev.currentTarget.value)}
                onKeyDown={(ev) => {
                  if (ev.key === "Escape") setEditorNote(null);
                  if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) saveEditorNote();
                }}
              />
              <div class="md-note-actions">
                <button class="btn primary" disabled={!canSaveAnnotation(editorNoteKind(), editorNoteBody())} onClick={saveEditorNote}>{t("Add note")}</button>
                <button class="btn" onClick={() => setEditorNote(null)}>{t("Cancel")}</button>
              </div>
            </div>
          </div>
        )}
      </Show>
      <Show when={error()}><div class="muted">{error()}</div></Show>
      <Show when={file()?.binary && !remote()} fallback={<div class="cm-host" ref={host} onContextMenu={menu} />}>
        <HexView project={props.project} path={props.path} />
      </Show>
    </>
  );
}
