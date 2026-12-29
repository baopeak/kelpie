// The project's files over a session: the tree, search, a file as what it is, what changed, and comments on lines for the agent.
import { createEffect, createMemo, createResource, createSignal, For, Index, lazy, Match, on, onCleanup, onMount, Show, Suspense, Switch } from "solid-js";
import { askDiscard, ChangesView } from "./changes-view";
import { FileSheet, pathMenu, type TreePort } from "./file-sheets";
import { canReply, NoteBox, NotesBar, Trouble } from "./file-notes";
import { crumbs, decodeText, namedFiles, editable, fetchFile, extOf, fromHere, isWhole, kindOf, MAX_EDIT, mimeOf, nameOf, parseDiff, saveFile, sizeText, withEndings, within, type Entry, type Fetched, type Note } from "./files";
import { askFiles, closeFiles, depth, editKey, edits, filesBack, filesOf, goTo, insertIntoReply, pathTapped, place, setEdits, setTrees, trees, turnInto, type Draft, type Place, type Tree } from "./files-state";
import { whyText } from "./files-why";
import { highlight, type Tok } from "./highlight";
import { Icon } from "./icons";
import { t } from "./i18n";
import { chat, connected, openId, screen } from "./phone-state";
import { pathInText } from "./photo";
import { Rich } from "./rich";
import { store } from "./storage";
import { base64 } from "./voice";
import { Zoomable } from "./zoomable";

const PdfView = lazy(() => import("./pdf-view"));

/** Text shown at once; the rest of a longer file stays on the computer. */
const MAX_TEXT = 2 * 1024 * 1024;
const BLOCK = 100;
const LINE_PX = 20;

// ---- code ----

function Toks(props: { line: Tok[] }) {
  return <For each={props.line}>{([text, k]) => (k ? <span class={`hl-${k}`}>{text}</span> : <>{text}</>)}</For>;
}

const [wrap, setWrap] = createSignal(store.get("kelpie-code-wrap") !== "off");
const toggleWrap = () => {
  setWrap(!wrap());
  store.set("kelpie-code-wrap", wrap() ? "on" : "off");
};

/** Numbered lines, drawn a block at a time as they come into sight: a file of many thousands opens at once. */
function CodeLines(props: { path: string; text: string; line?: number; onPick?: (line: number, code: string) => void; picked?: number }) {
  const lines = createMemo(() => highlight(props.text, extOf(props.path) || nameOf(props.path).toLowerCase()));
  const raw = createMemo(() => props.text.split("\n"));
  const blocks = createMemo(() => Array.from({ length: Math.ceil(lines().length / BLOCK) }, (_, i) => i));
  const [near, setNear] = createSignal<ReadonlySet<number>>(new Set([0]));
  let host!: HTMLDivElement;
  const see = new IntersectionObserver((all) => {
    const now = new Set(near());
    for (const e of all) if (e.isIntersecting) now.add(Number((e.target as HTMLElement).dataset.block));
    if (now.size !== near().size) setNear(now);
  }, { rootMargin: "1200px 0px" });
  onCleanup(() => see.disconnect());
  onMount(() => {
    const line = props.line && Math.min(props.line, lines().length);
    if (!line) return;
    const b = Math.floor((line - 1) / BLOCK);
    setNear(new Set([0, b - 1, b, b + 1]));
    requestAnimationFrame(() => host.querySelector(`[data-n="${line}"]`)?.scrollIntoView({ block: "center" }));
  });
  const pick = (e: MouseEvent) => {
    const row = (e.target as Element).closest<HTMLElement>("[data-n]");
    if (!row || !props.onPick || !getSelection()?.isCollapsed) return;
    const n = Number(row.dataset.n);
    props.onPick(n, raw()[n - 1]);
  };
  return (
    <div class="code-lines" classList={{ wrap: wrap() }} ref={host} on:click={pick} style={{ "--digits": `${String(lines().length).length}ch` }} data-code-lines={lines().length}>
      <For each={blocks()}>
        {(b) => {
          const count = Math.min(BLOCK, lines().length - b * BLOCK);
          return (
            <div data-block={b} ref={(el) => see.observe(el)} style={near().has(b) ? undefined : { height: `${count * LINE_PX}px` }}>
              <Show when={near().has(b)}>
                <For each={lines().slice(b * BLOCK, b * BLOCK + count)}>
                  {(l, i) => {
                    const n = b * BLOCK + i() + 1;
                    return <div class="cl" classList={{ at: n === props.line, picked: n === props.picked }} data-n={n}><i>{n}</i><span><Toks line={l} /></span></div>;
                  }}
                </For>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}

/** Markdown with its headings; paragraphs, lists and code as in a message. */
function Markdown(props: { text: string }) {
  const parts = () => {
    const out: { level: number; text: string }[] = [];
    let code = false;
    let buf: string[] = [];
    const flush = () => {
      if (buf.some((l) => l.trim())) out.push({ level: 0, text: buf.join("\n") });
      buf = [];
    };
    for (const l of props.text.split("\n")) {
      if (/^\s*```/.test(l)) code = !code;
      const h = code ? null : /^(#{1,6})\s+(.*?)\s*#*$/.exec(l);
      if (h) {
        flush();
        out.push({ level: h[1].length, text: h[2] });
      } else buf.push(l);
    }
    flush();
    return out;
  };
  return <div class="md-file" data-md><For each={parts()}>{(p) => (p.level ? <div class={`md-h md-h${Math.min(p.level, 3)}`} role="heading" aria-level={p.level}>{p.text}</div> : <Rich text={p.text} />)}</For></div>;
}

// ---- a file ----

function Media(props: { path: string; bytes: Uint8Array<ArrayBuffer>; kind: "image" | "video" | "audio" }) {
  const url = URL.createObjectURL(new Blob([props.bytes], { type: mimeOf(props.path) }));
  onCleanup(() => URL.revokeObjectURL(url));
  const [failed, setFailed] = createSignal(false);
  const bad = () => setFailed(true);
  return (
    <Show when={!failed()} fallback={<div class="files-trouble"><p>{t("This phone cannot show this kind of file. Share it to open it in another app.")}</p></div>}>
      <Switch>
        <Match when={props.kind === "image"}><Zoomable><img class="file-img" src={url} alt={nameOf(props.path)} onError={bad} data-file-image /></Zoomable></Match>
        <Match when={props.kind === "video"}><video class="file-video" src={url} controls playsinline onError={bad} data-file-video /></Match>
        <Match when={props.kind === "audio"}><audio class="file-audio" src={url} controls onError={bad} data-file-audio /></Match>
      </Switch>
    </Show>
  );
}

function FileView(props: { id: string; at: Extract<Place, { v: "file" }> }) {
  const kind = kindOf(props.at.path);
  const [done, setDone] = createSignal<[number, number] | null>(null);
  const [source, setSource] = createSignal(kind !== "markdown" || !!props.at.line);
  const [picked, setPicked] = createSignal<Omit<Note, "text"> | null>(null);
  const [note, setNote] = createSignal("");
  let gone = false;
  onCleanup(() => { gone = true; });
  const [got, { refetch, mutate }] = createResource(() => fetchFile(askFiles(props.id), props.at.path, {
    max: kind === "code" || kind === "markdown" ? MAX_TEXT : undefined,
    stopped: () => gone,
    progress: (n, of) => setDone([n, of]),
  }));
  const file = (): Fetched | null => { const g = got(); return g?.ok ? g.value : null; };
  const text = createMemo(() => { const f = file(); return f && (kind === "code" || kind === "markdown") ? decodeText(f.bytes) : null; });
  const key = editKey(props.id, props.at.path);
  const draft = () => edits()[key];
  const setDraft = (d: Draft | undefined) => setEdits((all) => ({ ...all, [key]: d }));
  /** The text to edit, for a file that can be saved back as it was apart from what is changed. */
  const canEdit = createMemo(() => { const f = file(); return f && !f.cut && f.size <= MAX_EDIT && text() !== null ? editable(f.bytes) : null; });
  const dirty = () => { const d = draft(); return !!d && withEndings(editable(d.bytes) ?? "", d.text) !== editable(d.bytes); };
  const [saving, setSaving] = createSignal(false);
  const [conflict, setConflict] = createSignal(false);
  const edit = () => { const f = file()!; setDraft({ bytes: f.bytes, mtime: f.mtime, text: canEdit()!.replace(/\r\n?/g, "\n") }); };
  // A file that was just made opens to be written in: once, not again after it is saved.
  let begin = !!props.at.edit;
  createEffect(on(canEdit, (it) => {
    if (it === null || !begin) return;
    begin = false;
    if (!draft()) edit();
  }));
  const stop = () => { setDraft(undefined); setConflict(false); setNote(""); };
  const save = async (force = false) => {
    const d = draft();
    if (!d || saving()) return;
    const bytes = new TextEncoder().encode(withEndings(editable(d.bytes) ?? "", d.text));
    if (bytes.length > MAX_EDIT) return void setNote(t("This text is too long to save from a phone."));
    setSaving(true);
    setNote("");
    const r = await saveFile(askFiles(props.id), props.at.path, bytes, d.mtime, force, base64);
    setSaving(false);
    setConflict(!r.ok && r.code === "changed");
    if (!r.ok) return void setNote(r.code === "changed" ? "" : whyText(r.code, r.message));
    const now = { bytes, size: bytes.length, cut: false, mtime: r.value.mtime };
    // What was typed while it was being saved is still to be saved.
    if (draft() && draft()!.text !== d.text) setDraft({ ...now, text: draft()!.text });
    else setDraft(undefined);
    if (gone) return;
    mutate({ ok: true, value: now });
    setNote(t("Saved"));
  };
  const share = async () => {
    const f = file();
    if (!f) return;
    const it = new File([f.bytes], nameOf(props.at.path), { type: kind === "code" || kind === "markdown" ? "text/plain" : mimeOf(props.at.path) });
    if (navigator.canShare?.({ files: [it] })) {
      // Closed without choosing an app: nothing to say.
      await navigator.share({ files: [it] }).catch(() => {});
      return;
    }
    const a = document.createElement("a");
    a.href = URL.createObjectURL(it);
    a.download = it.name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
  };
  const copy = () => void navigator.clipboard?.writeText(props.at.path).then(() => setNote(t("Copied")), () => setNote(t("Could not copy: select the text and copy it.")));
  return (
    <>
      <Crumbs path={props.at.path} />
      <Show when={draft()}>
        {(d) => (
          <>
            <div class="file-acts">
              <button class="btn small primary" data-file-save disabled={saving() || !dirty() || !connected()} onClick={() => void save()}>{saving() ? t("Saving…") : t("Save")}</button>
              <button class="btn small" data-file-stop disabled={saving()} onClick={stop}>{dirty() ? t("Discard my edits") : t("Stop editing")}</button>
              <Show when={note()}><span class="muted" role="status">{note()}</span></Show>
            </div>
            <Show when={conflict()}>
              <div class="files-note conflict" role="alert" data-file-conflict>
                <span>{t("The file changed on the computer since you opened it.")}</span>
                <button class="btn small danger" data-overwrite onClick={() => void save(true)}>{t("Save mine over it")}</button>
                <button class="btn small" onClick={() => { stop(); void refetch(); }}>{t("Drop mine, show the new one")}</button>
              </div>
            </Show>
            <textarea class="code-edit" data-file-edit={props.at.path} aria-label={nameOf(props.at.path)} value={d().text} autocapitalize="off" autocomplete="off" autocorrect="off" spellcheck={false} wrap={wrap() ? "soft" : "off"} onInput={(e) => setDraft({ ...draft()!, text: e.currentTarget.value })} />
          </>
        )}
      </Show>
      <Show when={!draft()}>
      <div class="file-acts">
        <Show when={canEdit() !== null}><button class="btn small" data-file-edit-start onClick={edit}>{t("Edit")}</button></Show>
        <Show when={canReply(props.id)}><button class="btn small" data-file-insert onClick={() => insertIntoReply(props.id, `${pathInText(props.at.path)} `)}>{t("Put in the message")}</button></Show>
        <button class="btn small" onClick={copy}>{t("Copy path")}</button>
        <Show when={file() && !file()!.cut}><button class="btn small" data-file-share onClick={() => void share()}>{t("Share")}</button></Show>
        <Show when={kind === "markdown" && text() !== null}><button class="btn small" onClick={() => setSource(!source())}>{source() ? t("Read") : t("Source")}</button></Show>
        <Show when={text() !== null && source()}><button class="btn small" aria-pressed={wrap()} onClick={toggleWrap}>{wrap() ? t("Do not wrap") : t("Wrap lines")}</button></Show>
        <Show when={note()}><span class="muted" role="status">{note()}</span></Show>
      </div>
      <div class="files-body" data-file={props.at.path}>
        <Switch>
          <Match when={got.loading}>
            <div class="muted center" role="status"><div class="load-bar" />{done()?.[1] ? t("{done} of {all}", { done: sizeText(done()![0]), all: sizeText(done()![1]) }) : t("Opening…")}</div>
          </Match>
          <Match when={got() && !got()!.ok && (got() as { code: string; message?: string })}>{(e) => <Trouble code={e().code} message={e().message} retry={() => void refetch()} />}</Match>
          <Match when={kind === "pdf" && file()}>{(f) => <Suspense fallback={<div class="muted center"><div class="load-bar" /></div>}><PdfView bytes={f().bytes} /></Suspense>}</Match>
          <Match when={(kind === "image" || kind === "video" || kind === "audio") && file()}>{(f) => <Media path={props.at.path} bytes={f().bytes} kind={kind as "image"} />}</Match>
          <Match when={text() !== null}>
            <Show when={file()!.cut}><p class="files-note">{t("Only the beginning is shown: the file is {size}.", { size: sizeText(file()!.size) })}</p></Show>
            <Show when={source()} fallback={<Markdown text={text()!} />}>
              <CodeLines path={props.at.path} text={text()!} line={props.at.line} picked={picked()?.line} onPick={canReply(props.id) ? (line, code) => setPicked({ path: props.at.path, line, code }) : undefined} />
            </Show>
          </Match>
          <Match when={file()}>{(f) => <div class="files-trouble"><p>{t("This is not a text file ({size}). Share it to open it in another app.", { size: sizeText(f().size) })}</p></div>}</Match>
        </Switch>
      </div>
      <Show when={picked()} keyed fallback={<NotesBar id={props.id} />}>{(at) => <NoteBox id={props.id} at={at} done={() => setPicked(null)} />}</Show>
      </Show>
    </>
  );
}

// ---- the tree ----

/** Each part of a path leads to its folder. */
function Crumbs(props: { path: string }) {
  let row!: HTMLDivElement;
  const parts = () => crumbs(props.path);
  onMount(() => { row.scrollLeft = row.scrollWidth; });
  return (
    <div class="crumbs" ref={row} data-crumbs>
      <button onClick={() => goTo({ v: "tree", path: "" })}>{t("Project")}</button>
      <For each={parts()}>
        {(p, i) => (
          <>
            <span aria-hidden="true">/</span>
            <Show when={i() < parts().length - 1} fallback={<b>{p.name}</b>}><button data-crumb onClick={() => goTo({ v: "tree", path: p.path })}>{p.name}</button></Show>
          </>
        )}
      </For>
    </div>
  );
}

const EMPTY: Tree = { read: {}, open: {} };

function TreeView(props: { id: string; path: string }) {
  const [error, setError] = createSignal<{ code: string; message?: string } | null>(null);
  const [q, setQ] = createSignal("");
  const [hits, setHits] = createSignal<string[] | null>(null);
  let host!: HTMLDivElement;
  const tree = () => trees()[props.id] ?? EMPTY;
  const change = (f: (was: Tree) => Tree) => setTrees((all) => ({ ...all, [props.id]: f(all[props.id] ?? EMPTY) }));
  const load = async (path: string): Promise<boolean> => {
    const r = await askFiles(props.id)<{ path: string; entries: Entry[]; more: boolean; up?: string | null }>({ op: "list", path });
    if (!r.ok) {
      // A folder that was read before stays as it was while the computer is away.
      if (!tree().read[path]) setError(r);
      return false;
    }
    setError(null);
    change((was) => ({ ...was, read: { ...was.read, [path]: r.value } }));
    return true;
  };
  /** Where this tree begins: the project, or a folder outside it. */
  const top = isWhole(props.path) ? props.path : "";
  const start = async () => {
    const down = top ? [top] : ["", ...crumbs(props.path).map((c) => c.path)];
    change((was) => ({ ...was, open: { ...was.open, ...Object.fromEntries(down.map((d) => [d, true])) } }));
    // What is open is read again: files come and go while the agent works.
    const open = Object.keys(tree().open).filter((d) => tree().open[d] && !down.includes(d) && tree().read[d]);
    await Promise.all(down.map(load));
    if (props.path && !top) requestAnimationFrame(() => host?.querySelector(`[data-row="${CSS.escape(props.path)}"]`)?.scrollIntoView({ block: "center" }));
    for (const d of open.slice(0, 20)) void load(d);
  };
  onMount(() => void start());
  let timer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(timer));
  createEffect(on(q, (text) => {
    clearTimeout(timer);
    if (!text.trim()) return void setHits(null);
    timer = setTimeout(async () => {
      const r = await askFiles(props.id)<{ hits: string[] }>({ op: "find", q: text });
      if (q() !== text) return;
      if (r.ok) setHits(r.value.hits);
      else setError(r);
    }, 200);
  }));
  const [said, setSaid] = createSignal<string | null>(null);
  const port: TreePort = { id: props.id, note: setSaid, canReply: canReply(props.id), changed: (folder) => { change((was) => ({ ...was, open: { ...was.open, [folder]: true } })); void load(folder); } };
  const tap = (path: string, e: Entry) => {
    if (!e.dir) return goTo({ v: "file", path });
    const open = !tree().open[path];
    change((was) => ({ ...was, open: { ...was.open, [path]: open } }));
    if (open) void load(path);
  };
  const Folder = (p: { path: string; level: number }) => (
    <>
      <For each={tree().read[p.path]?.entries}>
        {(e) => {
          const path = within(p.path, e.name);
          const open = () => e.dir && !!tree().open[path];
          return (
            <>
              <div class="tree-line">
              <button class="tree-row" classList={{ dir: e.dir, at: path === props.path }} data-row={path} aria-expanded={e.dir ? open() : undefined} style={{ "padding-left": `${12 + p.level * 16}px` }} onClick={() => tap(path, e)}>
                <Icon name={e.dir ? (open() ? "folderOpen" : "folder") : "file"} size={18} />
                <span class="tree-name">{e.name}</span>
                <Show when={!e.dir}><span class="tree-size">{sizeText(e.size)}</span></Show>
              </button>
              <button class="icon" data-row-menu={path} aria-label={t("What to do with {name}", { name: e.name })} onClick={() => pathMenu(port, path, e.dir)}><Icon name="dots" size={20} /></button>
              </div>
              <Show when={open()}><Folder path={path} level={p.level + 1} /></Show>
            </>
          );
        }}
      </For>
      <Show when={tree().read[p.path]?.more}><p class="files-note">{t("This folder has more files than are listed: search for the one you want.")}</p></Show>
    </>
  );
  return (
    <>
      <Show when={top}><Crumbs path={top} /></Show>
      <div class="files-search">
        <input class="field" type="search" data-files-search placeholder={t("Find a file by name or part of its path")} autocapitalize="off" autocomplete="off" spellcheck={false} value={q()} onInput={(e) => setQ(e.currentTarget.value)} />
        <button class="icon" data-tree-add aria-label={t("Add files here")} onClick={() => pathMenu(port, top, true, true)}><Icon name="plus" size={22} /></button>
      </div>
      <Show when={!top && !q().trim()}><NamedHere id={props.id} /></Show>
      <Show when={said()}><p class="files-note" role="status" data-tree-note>{said()}</p></Show>
      <div class="files-body" ref={host} data-files-tree={top}>
        <Show when={error()}>{(e) => <Trouble code={e().code} message={e().message} retry={() => void start()} />}</Show>
        <Show when={isWhole(fromHere(q())) || q().trim().startsWith("~")}>
          <button class="tree-row hit" data-open-whole onClick={() => goTo({ v: "find", path: fromHere(q()) })}><Icon name="forward" size={18} /><span class="tree-name">{t("Open this path")}<small>{q()}</small></span></button>
        </Show>
        <Show when={hits()} fallback={
          <Show when={tree().read[top]} fallback={<Show when={!error()}><div class="muted center"><div class="load-bar" /></div></Show>}>
            {(at) => (
              <>
                <Show when={at().up}>{(up) => <button class="tree-row dir" data-tree-up onClick={() => goTo({ v: "tree", path: up() })}><Icon name="back" size={18} /><span class="tree-name muted">{t("Folder above")}</span></button>}</Show>
                <Folder path={top} level={0} />
              </>
            )}
          </Show>
        }>
          {(h) => <Hits paths={h()} onPick={(path) => goTo({ v: "file", path })} />}
        </Show>
      </div>
    </>
  );
}

/** The files the open session's own text names, the last named first: most often the ones wanted. As they were when the files opened. */
function NamedHere(props: { id: string }) {
  const said = () => (chat()?.state.items ?? []).flatMap((i) => ("text" in i && typeof i.text === "string" ? i.text.split("\n") : []));
  const refs = openId() === props.id ? namedFiles([...said(), ...screen().rows]) : [];
  return (
    <Show when={refs.length}>
      <div class="named" role="group" aria-label={t("Files this session named")}>
        <span class="named-title">{t("Files this session named")}</span>
        <div class="named-row">
          <For each={refs}>{(r) => <button type="button" class="quick-chip" data-named-file={r.path} title={r.path} onClick={() => goTo({ v: "find", path: r.path, line: r.line })}>{nameOf(fromHere(r.path))}</button>}</For>
        </div>
      </div>
    </Show>
  );
}

function Hits(props: { paths: string[]; onPick: (path: string) => void }) {
  return (
    <Show when={props.paths.length} fallback={<p class="files-trouble">{t("No file by that name in this project.")}</p>}>
      <For each={props.paths}>
        {(p) => <button class="tree-row hit" data-hit={p} onClick={() => props.onPick(p)}><Icon name="file" size={18} /><span class="tree-name">{nameOf(p)}<small>{p}</small></span></button>}
      </For>
    </Show>
  );
}

/** A path as an agent printed it: opened when it is one place, chosen from when it may be several. */
function FindView(props: { id: string; at: Extract<Place, { v: "find" }> }) {
  const [hits, setHits] = createSignal<string[] | null>(null);
  const [error, setError] = createSignal<{ code: string; message?: string } | null>(null);
  let gone = false;
  onCleanup(() => { gone = true; });
  const file = (path: string) => turnInto({ v: "file", path, line: props.at.line });
  const look = async () => {
    setError(null);
    const r = await askFiles(props.id)<{ path?: string; dir?: boolean; hits?: string[] }>({ op: "resolve", path: props.at.path });
    if (gone) return;
    if (!r.ok) setError(r);
    else if (r.value.hits) setHits(r.value.hits);
    else if (r.value.dir) turnInto({ v: "tree", path: r.value.path! });
    else file(r.value.path!);
  };
  onMount(() => void look());
  return (
    <div class="files-body">
      <Switch fallback={<div class="muted center" role="status"><div class="load-bar" />{t("Looking for {path}…", { path: props.at.path })}</div>}>
        <Match when={error()}>
          {(e) => (
            <Trouble code={e().code} message={e().message} retry={() => void look()}>
              <p class="mono">{props.at.path}</p>
              <Show when={e().code === "outside"}><button class="btn" onClick={() => turnInto({ v: "tree", path: "" })}>{t("Show the project's files")}</button></Show>
            </Trouble>
          )}
        </Match>
        <Match when={hits()}>{(h) => <><p class="files-note">{t("Several files end in {path}:", { path: props.at.path })}</p><Hits paths={h()} onPick={file} /></>}</Match>
      </Switch>
    </div>
  );
}

// ---- a difference ----

function DiffView(props: { id: string; at: Extract<Place, { v: "diff" }> }) {
  const [got, { refetch }] = createResource(() => askFiles(props.id)<{ diff: string; cut: boolean }>({ op: "diff", path: props.at.path, staged: props.at.staged }));
  const [picked, setPicked] = createSignal<Omit<Note, "text"> | null>(null);
  const lines = createMemo(() => { const g = got(); return g?.ok ? parseDiff(g.value.diff) : []; });
  /** Each line in its colours: the file's old and new text are read apart. */
  const colours = createMemo(() => {
    const ext = extOf(props.at.path);
    const side = (skip: "add" | "del") => highlight(lines().map((l) => (l.kind === skip || l.kind === "hunk" ? "" : l.text)).join("\n"), ext);
    const now = side("del");
    const old = side("add");
    return lines().map((l, i) => (l.kind === "del" ? old[i] : now[i]));
  });
  const [shown, setShown] = createSignal(600);
  const [wrong, setWrong] = createSignal("");
  const stage = async () => {
    const r = await askFiles(props.id)({ op: props.at.staged ? "unstage" : "stage", paths: [props.at.path] });
    if (r.ok) filesBack();
    else setWrong(whyText(r.code, r.message));
  };
  const pick = (i: number) => {
    const l = lines()[i];
    const line = l.now ?? l.old;
    if (line && canReply(props.id) && getSelection()?.isCollapsed) setPicked({ path: props.at.path, line, code: l.text, gone: l.kind === "del" });
  };
  return (
    <>
      <Crumbs path={props.at.path} />
      <div class="file-acts">
        <Show when={props.at.state !== "D"}><button class="btn small" data-diff-file onClick={() => goTo({ v: "file", path: props.at.path })}>{t("Open the file")}</button></Show>
        <button class="btn small" data-diff-stage disabled={!connected()} onClick={() => void stage()}>{props.at.staged ? t("Unstage") : t("Stage")}</button>
        <Show when={!props.at.staged && props.at.state !== "U"}><button class="btn small danger" data-diff-discard disabled={!connected()} onClick={() => askDiscard(props.id, [props.at], filesBack)}>{t("Discard")}</button></Show>
        <Show when={wrong()}><span class="err" role="alert">{wrong()}</span></Show>
        <button class="btn small" aria-pressed={wrap()} onClick={toggleWrap}>{wrap() ? t("Do not wrap") : t("Wrap lines")}</button>
      </div>
      <div class="files-body" data-diff={props.at.path}>
        <Switch fallback={<div class="muted center"><div class="load-bar" /></div>}>
          <Match when={got() && !got()!.ok && (got() as { code: string; message?: string })}>{(e) => <Trouble code={e().code} message={e().message} retry={() => void refetch()} />}</Match>
          <Match when={got()?.ok && !lines().length}><p class="files-note">{props.at.state === "?" ? t("A new file: open it to read it.") : t("No lines to compare: the file is not text, or only its mode changed.")}</p></Match>
          <Match when={lines().length}>
            <div class="code-lines diff" classList={{ wrap: wrap() }} style={{ "--digits": `${String(lines().reduce((m, l) => Math.max(m, l.now ?? l.old ?? 0), 0)).length}ch` }}>
              <Index each={lines().slice(0, shown())}>
                {(l, i) => (
                  <div class={`cl d-${l().kind}`} classList={{ picked: !!picked() && picked()!.line === (l().now ?? l().old) && !!picked()!.gone === (l().kind === "del") }} on:click={() => pick(i)}>
                    <Show when={l().kind !== "hunk"} fallback={<span class="hunk">{l().text}</span>}>
                      <i>{l().now ?? l().old}</i><em>{l().kind === "add" ? "+" : l().kind === "del" ? "−" : " "}</em><span><Toks line={colours()[i]} /></span>
                    </Show>
                  </div>
                )}
              </Index>
            </div>
            <Show when={lines().length > shown()}><button class="btn block" onClick={() => setShown(shown() + 2000)}>{t("Show more lines")}</button></Show>
            <Show when={(got() as { value?: { cut: boolean } })?.value?.cut}><p class="files-note">{t("This difference is too long to show whole.")}</p></Show>
          </Match>
        </Switch>
      </div>
      <Show when={picked()} keyed fallback={<NotesBar id={props.id} />}>{(at) => <NoteBox id={props.id} at={at} done={() => setPicked(null)} />}</Show>
    </>
  );
}

export function FilesView() {
  const tab = () => { const v = place()?.v; return v === "tree" || v === "changes" ? v : null; };
  return (
    <Show when={filesOf()}>
      {(id) => (
        <div class="files" role="dialog" aria-label={t("Files")} data-files={place()?.v} on:click={pathTapped}>
          <div class="files-head">
            <button class="icon" data-files-back aria-label={t("Back")} onClick={filesBack}><Icon name="back" size={26} /></button>
            <Show when={tab()} fallback={<h2>{(() => { const p = place(); return p && "path" in p ? nameOf(p.path) : t("Files"); })()}</h2>}>
              <div class="files-tabs" role="tablist">
                <button role="tab" aria-selected={tab() === "tree"} onClick={() => tab() !== "tree" && turnInto({ v: "tree", path: "" })}>{t("Files")}</button>
                <button role="tab" aria-selected={tab() === "changes"} data-tab-changes onClick={() => tab() !== "changes" && turnInto({ v: "changes" })}>{t("Changes")}</button>
              </div>
            </Show>
            <Show when={depth() > 1 || !tab()}><button class="icon" data-files-close aria-label={t("Close")} onClick={closeFiles}><Icon name="close" size={22} /></button></Show>
          </div>
          <Show when={place()} keyed>
            {(at) => (
              <Switch>
                <Match when={at.v === "tree" && at}>{(p) => <TreeView id={id()} path={(p() as { path: string }).path} />}</Match>
                <Match when={at.v === "changes"}><ChangesView id={id()} /></Match>
                <Match when={at.v === "file"}><FileView id={id()} at={at as Extract<Place, { v: "file" }>} /></Match>
                <Match when={at.v === "diff"}><DiffView id={id()} at={at as Extract<Place, { v: "diff" }>} /></Match>
                <Match when={at.v === "find"}><FindView id={id()} at={at as Extract<Place, { v: "find" }>} /></Match>
              </Switch>
            )}
          </Show>
          <FileSheet />
        </div>
      )}
    </Show>
  );
}
