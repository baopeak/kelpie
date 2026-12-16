// Virtualized, lazily-loaded file tree. Only rows inside the viewport exist in the DOM, and a
// directory is read from disk the first time it is expanded (then refreshed by the watcher).
import { For, Show, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { createStore, produce, reconcile } from "solid-js/store";
import { setSearchFolder } from "./search-panel";
import { store } from "../lib/store";
import { createEntry, deleteEntry, listDir, onEvent, renameEntry } from "../lib/ipc";
import { gitState } from "../lib/git-state";
import { allPanes } from "../lib/layout";
import { peekView } from "../lib/terminal-host";
import type { DirEntry, Project } from "../lib/types";
import { openContextMenu, type MenuItem } from "./context-menu";
import { pathMenuItems } from "./path-menu";
import { registerTreeReveal } from "../lib/tree-reveal";
import { isMac } from "../lib/platform";
import { isRemote } from "../lib/remote";
import { openEntry } from "../lib/ipc";
import { sendPathToAgent } from "../lib/send-to-agent";
import { t } from "../lib/i18n";
import { confirmDialog } from "../lib/confirm-dialog";
import { refreshFiles } from "../lib/file-refresh";
import { setQuickOpenPrefill } from "../lib/file-finder";
import { openQuickPeek } from "../lib/quick-peek-state";
import { watchTree } from "../lib/remote-live";

const ROW_H = 24;

const extIcon: Record<string, [string, string]> = {
  rs: ["◆", "#ff8f5a"], ts: ["TS", "#4f9cf9"], tsx: ["⚛", "#5fd7d7"], js: ["JS", "#f2c96d"], jsx: ["⚛", "#5fd7d7"],
  json: ["{}", "#f2c96d"], md: ["M↓", "#8fc8ff"], py: ["Py", "#6cb6ff"], go: ["Go", "#5fd7d7"], toml: ["⚙", "#9aa4b5"],
  yml: ["⚙", "#c592ff"], yaml: ["⚙", "#c592ff"], html: ["<>", "#ff8f5a"], css: ["#", "#6cb6ff"], svg: ["◇", "#f2c96d"],
  png: ["▣", "#c592ff"], jpg: ["▣", "#c592ff"], jpeg: ["▣", "#c592ff"], gif: ["▣", "#c592ff"], webp: ["▣", "#c592ff"],
  lock: ["🔒", "#636c7d"], sh: ["$", "#8bd58b"], ps1: ["$", "#8fc8ff"], txt: ["≡", "#9aa4b5"],
};

function FileIcon(props: { entry: DirEntry; open: boolean }) {
  if (props.entry.is_dir) return <span class="ficon" style={{ "--ic": "#8fa6c8" }}>{props.open ? "▾" : "▸"}</span>;
  const ext = props.entry.name.split(".").pop()?.toLowerCase() ?? "";
  const [g, c] = extIcon[ext] ?? ["·", "#636c7d"];
  return <span class="ficon" style={{ "--ic": c, "font-size": g.length > 1 ? "8.5px" : "11px", "font-weight": 700 }}>{g}</span>;
}

interface Row { entry: DirEntry; depth: number; index: number; ignored: boolean }

export interface FileTreeApi {
  collapseAll(): void;
  refresh(): void;
  /** Expands every ancestor of `rel` (loading them as needed), selects the row and scrolls it
   *  into view. Works for git-ignored entries too: the tree lists everything on disk. */
  reveal(rel: string): Promise<void>;
}

export function FileTree(props: { project: Project; api?: (api: FileTreeApi) => void }) {
  const root = () => props.project.path;
  const [children, setChildren] = createStore<Record<string, DirEntry[]>>({});
  const [expanded, setExpanded] = createStore<Record<string, boolean>>({ "": true });
  const [selected, setSelected] = createSignal<string | null>(null);
  const [scrollTop, setScrollTop] = createSignal(0);
  const [height, setHeight] = createSignal(600);
  const [editing, setEditing] = createSignal<{ dir: string; kind: "file" | "dir" | "rename"; entry?: DirEntry } | null>(null);
  let scroller!: HTMLDivElement;

  /** `keep`: a live update's reload, which keeps what is listed when the host cannot be read just now. */
  async function load(dir: string, keep = false) {
    try {
      const list = await listDir(root(), dir);
      setChildren(dir, list);
    } catch (e) {
      if (keep) return;
      // A folder deleted behind our back simply disappears; only the root is worth a toast.
      setChildren(produce((c) => delete c[dir]));
      if (!dir) store.notify(String(e));
    }
  }

  /** The root and the folders shown now (expanded, with all their parents expanded). */
  const shownDirs = () => {
    const open = (d: string): boolean => !d || (!!expanded[d] && open(d.includes("/") ? d.slice(0, d.lastIndexOf("/")) : ""));
    return Object.keys(children).filter(open);
  };

  const reveal = async (rel: string) => {
    const parts = rel.replace(/\/+$/, "").split("/").filter(Boolean);
    if (!parts.length) return;
    let parent = "";
    for (const part of parts.slice(0, -1)) {
      if (!children[parent]) await load(parent);
      const dir = parent ? `${parent}/${part}` : part;
      setExpanded(dir, true);
      parent = dir;
    }
    if (!children[parent]) await load(parent);
    setSelected(parts.join("/"));
    // Virtualized rows: scroll by row number, not scrollIntoView (the row may not exist yet).
    const index = rows().findIndex((r) => r.entry.path === parts.join("/"));
    if (index >= 0) scroller.scrollTop = Math.max(0, index * ROW_H - height() / 2);
  };

  onMount(() => {
    void load("");
    props.api?.({
      collapseAll: () => setExpanded(reconcile({ "": true })),
      refresh: () => {
        for (const d of shownDirs()) void load(d);
      },
      reveal,
    });
    const unregister = registerTreeReveal(props.project.id, reveal);
    onCleanup(unregister);
    // A remote project has no watcher: its shown folders are polled while the window is shown.
    // One folder at a time: each read is an ssh connection, and a host limits how many it takes at once.
    onCleanup(watchTree(props.project, shownDirs, async (dirs) => {
      for (const d of dirs) if (children[d]) await load(d, true);
    }));
    const ro = new ResizeObserver(() => setHeight(scroller.clientHeight));
    ro.observe(scroller);
    const un = onEvent<{ root: string; dirs: string[] }>("fs-changed", (e) => {
      if (e.root !== root()) return;
      for (const d of e.dirs) if (children[d]) void load(d);
    });
    onCleanup(() => {
      ro.disconnect();
      void un.then((f) => f());
    });
  });

  const rows = createMemo<Row[]>(() => {
    const out: Row[] = [];
    const walk = (dir: string, depth: number, parentIgnored: boolean) => {
      for (const entry of children[dir] ?? []) {
        const ignored = parentIgnored || entry.ignored;
        out.push({ entry, depth, index: out.length, ignored });
        if (entry.is_dir && expanded[entry.path]) walk(entry.path, depth + 1, ignored);
      }
    };
    walk("", 0, false);
    return out;
  });

  const visible = createMemo(() => {
    const start = Math.max(0, Math.floor(scrollTop() / ROW_H) - 8);
    const end = Math.min(rows().length, Math.ceil((scrollTop() + height()) / ROW_H) + 8);
    // Same Row objects while scrolling, so <For> keeps existing DOM rows.
    return rows().slice(start, end);
  });

  const deco = createMemo(() => gitState.decorations());

  const toggle = (entry: DirEntry) => {
    const open = !expanded[entry.path];
    setExpanded(entry.path, open);
    if (open && !children[entry.path]) void load(entry.path);
  };

  const activate = (entry: DirEntry) => {
    setSelected(entry.path);
    if (entry.is_dir) toggle(entry);
    else store.openFile(props.project.id, entry.path);
  };

  const parentOf = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");

  const focusedTerminal = () => {
    const tab = store.activeTab(props.project.id);
    const pane = tab && allPanes(tab.root).find((p) => p.id === tab.focus);
    return pane?.sessionId ? peekView(pane.sessionId) : undefined;
  };

  const commit = async (value: string) => {
    const ed = editing();
    setEditing(null);
    if (!ed || !value.trim()) return;
    try {
      if (ed.kind === "rename" && ed.entry) {
        await renameEntry(root(), ed.entry.path, (parentOf(ed.entry.path) ? parentOf(ed.entry.path) + "/" : "") + value.trim());
        await load(parentOf(ed.entry.path));
      } else {
        const path = (ed.dir ? ed.dir + "/" : "") + value.trim();
        await createEntry(root(), path, ed.kind === "dir");
        setExpanded(ed.dir, true);
        await load(ed.dir);
        if (ed.kind === "file") store.openFile(props.project.id, path);
      }
    } catch (e) {
      store.notify(String(e));
    }
  };

  const menuItems = (entry: DirEntry | null, e?: MouseEvent) => {
    const dir = entry ? (entry.is_dir ? entry.path : parentOf(entry.path)) : "";
    const items: MenuItem[] = [
      { label: t("New File…"), run: () => { setExpanded(dir, true); setEditing({ dir, kind: "file" }); } },
      { label: t("New Folder…"), run: () => { setExpanded(dir, true); setEditing({ dir, kind: "dir" }); } },
    ];
    if (entry) {
      items.push(
        null,
        { label: t("Insert Path into Terminal"), run: () => { const v = focusedTerminal(); if (v) { v.paste(entry.path.includes(" ") ? `"${entry.path}" ` : entry.path + " "); v.focus(); } } },
        ...(entry.is_dir
          ? [
              {
                label: t("Quick Open in Folder…"),
                run: () => {
                  setQuickOpenPrefill({ query: "", scope: "project", subpath: entry.path, includeIgnored: true });
                  store.setOverlay("quickopen");
                },
              },
              { label: t("Find in Folder…"), run: () => { setSearchFolder(entry.path); store.showRightPanel("search"); } },
            ]
          : [{ label: t("Quick Peek"), run: () => openQuickPeek(props.project, entry.path) }]),
        ...(entry.is_dir && !isRemote(props.project)
          ? [{ label: isMac ? t("Open in Finder") : t("Open in Explorer"), run: () => void openEntry(root(), entry.path).catch((err) => store.notify(String(err))) }]
          : []),
        ...(entry.is_dir && e ? [{ label: t("Send Path to Agent…"), run: () => sendPathToAgent(e, props.project.id, entry.path) }] : []),
        ...pathMenuItems(props.project, entry.path),
        null,
        { label: t("Rename…"), run: () => setEditing({ dir: parentOf(entry.path), kind: "rename", entry }) },
        {
          label: t("Move to Trash"), danger: true,
          run: async () => {
            if (!(await confirmDialog(t("Move \"{name}\" to the trash?", { name: entry.name })))) return;
            try { await deleteEntry(root(), entry.path); await load(parentOf(entry.path)); } catch (e) { store.notify(String(e)); }
          },
        },
      );
    }
    items.push(null, { label: t("Refresh"), run: () => { for (const d of Object.keys(children)) void load(d); refreshFiles(root()); void gitState.refresh(); } });
    return items;
  };

  return (
    <>
      <div
        class="tree"
        ref={scroller}
        tabIndex={0}
        onScroll={(e) => setScrollTop(e.currentTarget.scrollTop)}
        onKeyDown={(e) => {
          if (e.key === " " && !editing()) {
            const cur = rows().find((r) => r.entry.path === selected());
            if (cur && !cur.entry.is_dir) {
              e.preventDefault();
              openQuickPeek(props.project, cur.entry.path);
            }
          }
        }}
        onContextMenu={(e) => openContextMenu(e, menuItems(null))}
      >
        <div style={{ height: `${rows().length * ROW_H + ROW_H}px`, position: "relative" }}>
          <For each={visible()}>
            {(row) => {
              const status = () => deco().get(row.entry.path);
              const renaming = () => editing()?.kind === "rename" && editing()?.entry?.path === row.entry.path;
              return (
                <div
                  class={`tree-row${selected() === row.entry.path ? " selected" : ""}${row.ignored ? " ignored" : ""}${status() ? ` g-${status() === "•" ? "M" : status()}` : ""}`}
                  style={{ top: `${row.index * ROW_H}px`, "padding-left": `${8 + row.depth * 14}px` }}
                  onClick={() => activate(row.entry)}
                  onDblClick={() => !row.entry.is_dir && store.openFile(props.project.id, row.entry.path, { pin: true })}
                  onContextMenu={(e) => { setSelected(row.entry.path); openContextMenu(e, menuItems(row.entry, e)); }}
                  title={row.entry.path}
                >
                  <FileIcon entry={row.entry} open={!!expanded[row.entry.path]} />
                  <Show when={renaming()} fallback={<span class="fname">{row.entry.name}</span>}>
                    <InlineInput initial={row.entry.name} onDone={(v) => void commit(v)} />
                  </Show>
                  <Show when={status() && status() !== "•"}><span class="gstat">{status()}</span></Show>
                </div>
              );
            }}
          </For>
          <Show when={editing() && editing()!.kind !== "rename"}>
            <div class="tree-row" style={{ top: `${rows().length * ROW_H}px`, "padding-left": "8px" }}>
              <span class="ficon">{editing()!.kind === "dir" ? "▸" : "·"}</span>
              <InlineInput initial="" placeholder={editing()!.kind === "dir" ? t("folder name in /{dir}", { dir: editing()!.dir }) : t("file name in /{dir}", { dir: editing()!.dir })} onDone={(v) => void commit(v)} />
            </div>
          </Show>
        </div>
      </div>
    </>
  );
}

function InlineInput(props: { initial: string; placeholder?: string; onDone: (v: string) => void }) {
  let el!: HTMLInputElement;
  let done = false;
  const finish = (v: string) => {
    if (done) return;
    done = true;
    props.onDone(v);
  };
  onMount(() => {
    el.focus();
    const dot = props.initial.lastIndexOf(".");
    el.setSelectionRange(0, dot > 0 ? dot : props.initial.length);
  });
  return (
    <input
      ref={el}
      class="inline-input"
      value={props.initial}
      placeholder={props.placeholder}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(e.currentTarget.value);
        if (e.key === "Escape") finish("");
      }}
      onBlur={(e) => finish(e.currentTarget.value === props.initial ? "" : e.currentTarget.value)}
    />
  );
}

