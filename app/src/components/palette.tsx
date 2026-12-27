// One search box for everything: recents, sessions, projects, files, commands and settings.
// Prefixes narrow the scope (`>` commands, `@` sessions & projects, `#` files, `/` settings);
// Tab cycles the scope. Keyboard shortcuts open it pre-scoped (Go to File → files, Jump → sessions).
import { For, Show, createEffect, createMemo, createSignal, on, onMount, type JSX } from "solid-js";
import { open as pickDialog } from "@tauri-apps/plugin-dialog";
import { store, sessionLabel } from "../lib/store";
import { visibleSessions } from "../lib/session-visibility";
import { chordOf, commands } from "../lib/commands";
import { basename, chordLabel, isMac, relTime } from "../lib/platform";
import { fileOpenDefault, quickOpen, revealEntry, statLocal, type QuickOpenHit, type ResolvedPath } from "../lib/ipc";
import { expandLocalPath, hasHomePrefix, isOutsideFile, outsideParts } from "../lib/outside-file";
import { entryAvailable, settingsCatalog } from "../lib/settings-catalog";
import { focusedSession, quickCommandsFor, runQuickCommand } from "../lib/quick-commands";
import { resolvePath } from "../lib/path-resolve";
import { revealInTree } from "../lib/tree-reveal";
import { searchHistory } from "../lib/prompt-history";
import { composeWith } from "../lib/send-to-agent";
import {
  consumeQuickOpenPrefill,
  distinguishingSegments,
  fileKindBadge,
  formatFileSize,
  looksLikePathSelection,
  rankFileHits,
  sanitizePathQuery,
  type FinderScope,
} from "../lib/file-finder";
import { openQuickPeek } from "../lib/quick-peek-state";
import { isRemote } from "../lib/remote";
import { projectRelative } from "../chat/chat-links";
import { Icon, KindGlyph } from "./icons";
import { KeyHints } from "./key-hints";
import { Modal } from "./modal";
import { StatusDot, STATUS_WORDS } from "./sidebar";
import { openWorktreeDialog } from "./worktree-dialog";
import type { Project, SessionInfo } from "../lib/types";
import { needsYou } from "../lib/session-state";
import { t, msg } from "../lib/i18n";

export type SearchScope = "all" | "commands" | "sessions" | "files" | "settings" | "history";
const SCOPES: { id: SearchScope; label: string; prefix: string }[] = [
  { id: "all", label: msg("All"), prefix: "" },
  { id: "sessions", label: msg("Sessions"), prefix: "@" },
  { id: "files", label: msg("Files"), prefix: "#" },
  { id: "commands", label: msg("Commands"), prefix: ">" },
  { id: "settings", label: msg("Settings"), prefix: "/" },
  { id: "history", label: msg("Prompts"), prefix: "!" },
];

interface FileActionMeta {
  project: Project;
  path: string;
  isDir: boolean;
  line?: number;
  uniqueSeg?: string;
  sizeText?: string;
  timeText?: string;
  kindBadge?: string | null;
  ignored?: boolean;
  projectLabel?: string;
}

interface Item {
  key: string;
  label: string;
  hint?: string;
  chord?: string;
  marks?: number[];
  icon?: () => JSX.Element;
  file?: FileActionMeta;
  run: () => void;
}

interface Group {
  title: string;
  items: Item[];
}

interface ScopedHit extends QuickOpenHit {
  project: Project;
  showProject?: boolean;
}

/** Subsequence fuzzy scorer for small in-memory lists. */
function fuzzy(query: string, text: string): { score: number; marks: number[] } | null {
  if (!query) return { score: 0, marks: [] };
  const q = query.toLowerCase();
  const lower = text.toLowerCase();
  const marks: number[] = [];
  let ti = 0;
  let score = 0;
  let prev = -2;
  let midWordRuns = 0;
  for (const ch of q) {
    if (ch === " ") continue;
    const i = lower.indexOf(ch, ti);
    if (i < 0) return null;
    marks.push(i);
    const wordStart = i === 0 || " /-_.·›".includes(lower[i - 1]);
    if (i !== prev + 1 && !wordStart) midWordRuns++;
    score += i === prev + 1 ? 8 : 1;
    if (wordStart) score += 6;
    prev = i;
    ti = i + 1;
  }
  if (midWordRuns > 1) return null;
  return { score: score - lower.length * 0.02, marks };
}

function Highlight(props: { text: string; marks?: number[] }) {
  const parts = createMemo(() => {
    const set = new Set(props.marks ?? []);
    const out: { s: string; m: boolean }[] = [];
    for (let i = 0; i < props.text.length; i++) {
      const m = set.has(i);
      if (out.length && out[out.length - 1].m === m) out[out.length - 1].s += props.text[i];
      else out.push({ s: props.text[i], m });
    }
    return out;
  });
  return <For each={parts()}>{(p) => (p.m ? <mark>{p.s}</mark> : <>{p.s}</>)}</For>;
}

const projectOf = (id: string | null | undefined) => store.state.projects.find((p) => p.id === id);

function sessionItem(s: SessionInfo, marks?: number[]): Item {
  const proj = projectOf(s.project_id);
  const label = sessionLabel(s);
  return {
    key: "s" + s.id,
    label,
    marks: marks?.filter((i) => i < label.length),
    hint: `#${s.handle} · ${proj?.name ?? "—"} · ${t(STATUS_WORDS[s.alive ? s.status : "exited"])}${s.model ? " · " + s.model : ""} · ${relTime(s.last_activity || s.created_at)}`,
    icon: () => <><StatusDot s={s} /><KindGlyph kind={s.kind} size={16} /></>,
    run: () => store.revealSession(s.id),
  };
}

function projectChord(index: number): string | undefined {
  const c = index >= 0 && index < 9 ? commands.find((x) => x.id === `project.${index + 1}`) : undefined;
  const k = c && chordOf(c);
  return k ? chordLabel(k) : undefined;
}

function projectItem(p: Project, marks?: number[]): Item {
  const i = store.topProjects().indexOf(p);
  const info = store.projectInfo[p.id];
  const parent = p.parentId ? store.state.projects.find((x) => x.id === p.parentId) : undefined;
  return {
    key: "p" + p.id,
    label: parent ? `${parent.name} › ${p.name}` : p.name,
    marks: parent && marks ? marks.map((m) => m + parent.name.length + 3) : marks,
    hint: `${info?.branch ? info.branch + (info.dirty ? "*" : "") + " · " : ""}${p.path}`,
    chord: projectChord(i),
    icon: () => <span class="project-swatch" style={{ "--kc": p.color, width: "16px", height: "16px", "font-size": "9px" }}>{p.name[0]?.toUpperCase()}</span>,
    run: () => store.switchProject(p.id),
  };
}

function openFileForProject(project: Project, path: string, opts: { line?: number; pin?: boolean } = {}) {
  const real = store.state.projects.find((p) => p.id === project.id);
  if (real) {
    if (store.state.activeProject !== real.id) store.switchProject(real.id);
    store.openFile(real.id, path, opts);
    return;
  }
  // Folder-scope ad-hoc root: open inside Quick Peek or active project as an outside file.
  const abs = `${project.path.replace(/[\\/]+$/, "")}/${path.replace(/^[\\/]+/, "")}`;
  const active = store.activeProject();
  if (active && !isRemote(active)) store.openFile(active.id, abs, opts);
  else openQuickPeek(project, path, opts.line);
}

function fileItem(
  project: Project,
  path: string,
  indices: number[] = [],
  opts: { exact?: boolean; line?: number; mtime?: number; size?: number; ignored?: boolean; uniqueSeg?: string; showProject?: boolean } = {},
): Item {
  const dir = path.endsWith("/");
  const clean = path.replace(/\/+$/, "");
  const name = basename(clean);
  const offset = path.length - name.length - (dir ? 1 : 0);
  const meta: FileActionMeta = {
    project,
    path: clean,
    isDir: dir,
    line: opts.line,
    uniqueSeg: opts.uniqueSeg,
    sizeText: formatFileSize(opts.size),
    timeText: opts.mtime ? relTime(opts.mtime * 1000) : "",
    kindBadge: fileKindBadge(clean, dir),
    ignored: opts.ignored,
    projectLabel: opts.showProject ? project.name : undefined,
  };
  return {
    key: (opts.exact ? "x" : "f") + project.id + ":" + path,
    label: name,
    hint: (opts.exact ? t("Exact path") + " · " : "") + clean,
    marks: indices.filter((i) => i >= offset && i < offset + name.length).map((i) => i - offset),
    icon: () => <Icon name={dir ? "folder" : "files"} size={14} />,
    file: meta,
    run: () => {
      if (dir) {
        if (store.state.projects.some((p) => p.id === project.id)) {
          if (store.state.activeProject !== project.id) store.switchProject(project.id);
          void revealInTree(project.id, path);
        } else if (!isRemote(project)) {
          void revealEntry(project.path, clean).catch((e) => store.notify(String(e)));
        }
      } else {
        openFileForProject(project, clean, { line: opts.line });
      }
    },
  };
}

const sessionOrder = { waiting: 0, working: 1, idle: 2, exited: 3 } as const;

export function Palette(props: { scope: SearchScope }) {
  let input!: HTMLInputElement;
  let list!: HTMLDivElement;

  const prefill = consumeQuickOpenPrefill();
  const initialPrefix = SCOPES.find((s) => s.id === (prefill ? "files" : props.scope))?.prefix ?? "";
  let initialQuery = prefill?.query ?? "";
  // If user pressed Ctrl+Shift+O while highlighting a path in the page, pre-fill it automatically.
  if (!initialQuery && props.scope === "files" && typeof window !== "undefined") {
    const selText = window.getSelection?.()?.toString().trim() ?? "";
    if (looksLikePathSelection(selText)) initialQuery = sanitizePathQuery(selText).query;
  }

  const [raw, setRaw] = createSignal(initialPrefix + initialQuery);
  const [sel, setSel] = createSignal(0);
  const [files, setFiles] = createSignal<ScopedHit[]>([]);
  const [fileScope, setFileScope] = createSignal<FinderScope>(prefill?.scope ?? "project");
  const [customFolder, setCustomFolder] = createSignal<string>(prefill?.folder ?? "");
  const [subpath, setSubpath] = createSignal<string>(prefill?.subpath ?? "");
  const [includeIgnored, setIncludeIgnored] = createSignal<boolean>(prefill?.includeIgnored ?? false);
  const [autoIgnored, setAutoIgnored] = createSignal<boolean>(false);

  const project = () => store.activeProject();
  onMount(() => {
    input.focus();
    input.setSelectionRange(raw().length, raw().length);
  });

  // Scope from the prefix, query without it.
  const scope = createMemo<SearchScope>(() => SCOPES.find((s) => s.prefix && raw().startsWith(s.prefix))?.id ?? "all");
  const parsedQuery = createMemo(() => {
    const p = SCOPES.find((s) => s.id === scope())?.prefix ?? "";
    const text = raw().slice(p.length).trim();
    if (scope() === "files") return sanitizePathQuery(text);
    return { query: text, line: undefined };
  });
  const query = () => parsedQuery().query;

  const targetProjects = createMemo<Project[]>(() => {
    const p = project();
    const fScope = fileScope();
    if (fScope === "folder" && customFolder()) {
      const folder = customFolder();
      return [{ id: `__folder__:${folder}`, name: basename(folder.replace(/[\\/]+$/, "")) || folder, path: folder, color: "var(--accent)" }];
    }
    if (fScope === "all") return store.state.projects;
    if (fScope === "repo" && p) {
      const rootId = p.parentId ?? p.id;
      return store.state.projects.filter((x) => x.id === rootId || x.parentId === rootId);
    }
    return p ? [p] : [];
  });

  const [exact, setExact] = createSignal<{ project: Project; hit: ResolvedPath } | null>(null);
  let seq = 0;

  createEffect(on([query, scope, fileScope, customFolder, subpath, includeIgnored], ([q, sc, fScope, _cf, sub, incIgn]) => {
    const targets = targetProjects();
    if (!targets.length || (sc !== "files" && sc !== "all") || (sc === "all" && !q)) {
      setFiles([]);
      setExact(null);
      setAutoIgnored(false);
      return;
    }
    const mine = ++seq;
    const perLimit = sc === "files" ? (targets.length > 1 ? 30 : 60) : 8;
    const active = project();
    const s = focusedSession();
    const cwdRel = active && s?.project_id === active.id ? projectRelative(active, s.cwd) ?? undefined : undefined;
    const recentDirs = (store.state.recent ?? [])
      .filter((r) => r.kind === "file" && r.projectId === active?.id)
      .map((r) => {
        const clean = r.id.replace(/\\/g, "/");
        const i = clean.lastIndexOf("/");
        return i > 0 ? clean.slice(0, i) : "";
      })
      .filter(Boolean);

    const runSearch = async (withIgn: boolean): Promise<ScopedHit[]> => {
      const all = await Promise.all(
        targets.map(async (proj) => {
          const hits = await quickOpen(proj.path, q, perLimit, true, {
            includeIgnored: withIgn && !isRemote(proj),
            subpath: fScope === "project" && sub ? sub : undefined,
            withMeta: sc === "files" && !isRemote(proj),
          }).catch(() => []);
          return hits.map((h) => ({ ...h, project: proj, showProject: targets.length > 1 }));
        }),
      );
      return rankFileHits(all.flat(), { query: q, cwdRel, recentDirs }).slice(0, sc === "files" ? 80 : 8);
    };

    void (async () => {
      let res = await runSearch(incIgn);
      let fellBack = false;
      // Zero-hit auto-fallback into non-noise git-ignored files (e.g. `output/*.mp4`).
      if (!res.length && q && sc === "files" && !incIgn && targets.some((t) => !isRemote(t))) {
        res = await runSearch(true);
        fellBack = res.length > 0;
      }
      if (mine !== seq) return;
      setFiles(res);
      setAutoIgnored(fellBack);
    })();

    // A query written as a path: stat it in parallel so exact/absolute/ignored files appear first.
    if (/[\\/]/.test(q) && active) {
      void resolvePath(active.path, s?.project_id === active.id ? s.cwd : undefined, q)
        .then(async (hit) => {
          if (mine !== seq) return;
          if (hit) {
            setExact({ project: active, hit });
            return;
          }
          if (!isRemote(active) && typeof statLocal === "function" && (hasHomePrefix(q) || isOutsideFile(expandLocalPath(q)))) {
            const local = await statLocal(q).catch(() => null);
            if (mine !== seq) return;
            if (local) {
              const { root, name } = outsideParts(local.abs);
              if (name) {
                setExact({
                  project: { id: `__outside__:${root}`, name: basename(root) || root, path: root, color: "var(--accent)" },
                  hit: { rel: name, is_dir: local.is_dir },
                });
                return;
              }
            }
          }
          setExact(null);
        })
        .catch(() => mine === seq && setExact(null));
    } else {
      setExact(null);
    }
  }));

  const pickCustomFolder = async () => {
    try {
      const picked = await pickDialog({ directory: true, multiple: false, title: t("Search files in folder…") });
      if (typeof picked === "string" && picked) {
        setCustomFolder(picked);
        setSubpath("");
        setFileScope("folder");
        setIncludeIgnored(true);
        input.focus();
      }
    } catch {
      /* user cancelled */
    }
  };

  const groups = createMemo<Group[]>(() => {
    const q = query();
    const sc = scope();
    const out: Group[] = [];

    if (sc === "all" && !q) {
      const recent: Item[] = [];
      for (const r of store.state.recent ?? []) {
        if (recent.length >= 8) break;
        if (r.kind === "session" && store.sessions[r.id]) recent.push(sessionItem(store.sessions[r.id]));
        else if (r.kind === "project" && projectOf(r.id) && r.id !== store.state.activeProject) recent.push(projectItem(projectOf(r.id)!));
        else if (r.kind === "file" && r.projectId === store.state.activeProject && project()) recent.push(fileItem(project()!, r.id));
      }
      if (recent.length) out.push({ title: t("Recent"), items: recent });
      const attention = visibleSessions(Object.values(store.sessions)).filter((s) => s.alive && (needsYou(s) > 0 || s.unread));
      if (attention.length) out.push({ title: t("Needs attention"), items: attention.map((s) => sessionItem(s)) });
      out.push({ title: t("Commands"), items: commandItems("").slice(0, 6) });
      return out;
    }

    if (sc === "all" || sc === "sessions") {
      const ranked: (Item & { score: number })[] = [];
      for (const s of visibleSessions(Object.values(store.sessions))) {
        const proj = projectOf(s.project_id);
        const label = sessionLabel(s);
        const m = fuzzy(q, `${label} #${s.handle} ${proj?.name ?? ""} ${s.model ?? ""} ${s.doing ?? ""}`);
        if (m) ranked.push({ ...sessionItem(s, m.marks), score: m.score - sessionOrder[s.alive ? s.status : "exited"] * 0.5 });
      }
      ranked.sort((a, b) => b.score - a.score);
      if (ranked.length) out.push({ title: t("Sessions"), items: ranked.slice(0, sc === "all" ? 5 : 50) });
      const projects = store.state.projects
        .map((p) => ({ p, m: fuzzy(q, p.name) }))
        .filter((x) => x.m)
        .sort((a, b) => b.m!.score - a.m!.score)
        .map((x) => projectItem(x.p, x.m!.marks));
      if (projects.length) out.push({ title: t("Projects"), items: projects.slice(0, sc === "all" ? 5 : 50) });
      const active = store.activeProject();
      const repo = active?.parentId ? projectOf(active.parentId) : active;
      const exactProj = store.state.projects.some((p) => p.name.toLowerCase() === q.toLowerCase());
      if (q && repo && store.projectInfo[repo.id]?.is_repo && !exactProj && sc === "sessions") {
        out.push({ title: t("Create"), items: [{ key: "new-wt", label: t("Create worktree “{name}”", { name: q }), hint: t("in {project}", { project: repo.name }), icon: () => <Icon name="branch" size={14} />, run: () => openWorktreeDialog(repo.id, q) }] });
      }
    }
    if ((sc === "all" || sc === "files") && targetProjects().length) {
      const exactHit = exact();
      const rawHits = files().filter((h) => !exactHit || h.project.id !== exactHit.project.id || h.path.replace(/\/+$/, "") !== exactHit.hit.rel);
      const uniqueMap = distinguishingSegments(rawHits.map((h) => h.path));
      const line = parsedQuery().line;
      const items = rawHits.map((h) =>
        fileItem(h.project, h.path, h.indices, {
          line,
          mtime: h.mtime,
          size: h.size,
          ignored: h.ignored,
          uniqueSeg: uniqueMap.get(h.path),
          showProject: h.showProject,
        }),
      );
      if (exactHit) {
        const p = exactHit.hit.is_dir ? exactHit.hit.rel + "/" : exactHit.hit.rel;
        items.unshift(fileItem(exactHit.project, p, [], { exact: true, line }));
      }
      if (items.length) {
        const title =
          fileScope() === "all"
            ? t("Files across all projects")
            : fileScope() === "repo"
              ? t("Files in repo & worktrees")
              : fileScope() === "folder" && customFolder()
                ? t("Files in {project}", { project: customFolder() })
                : subpath()
                  ? t("Files in {project}", { project: `${project()?.name ?? ""}/${subpath()}` })
                  : t("Files in {project}", { project: project()?.name ?? "" });
        out.push({ title, items });
      }
    }
    if (sc === "all" || sc === "commands") {
      const items = commandItems(q);
      if (items.length) out.push({ title: t("Commands"), items: sc === "all" ? items.slice(0, 6) : items });
    }
    if (((sc === "all" && q) || sc === "history") && project()) {
      const p = project()!;
      const items = searchHistory(store.promptsFor(p.id), q, sc === "all" ? 3 : 50).map((text, i): Item => ({
        key: `h${i}${text}`,
        label: text.split("\n")[0].slice(0, 90),
        hint: t("Earlier prompt"),
        icon: () => <Icon name="history" size={14} />,
        run: () => composeWith(p.id, text),
      }));
      if (items.length) out.push({ title: t("Prompt history"), items });
    }
    if (sc === "all" || sc === "settings") {
      const items = settingsCatalog
        .filter((c) => entryAvailable(c, store.daemonApi()))
        .map((c) => ({ c, shown: t(c.label) }))
        .map(({ c, shown }) => ({ c, shown, m: fuzzy(q, `${shown} ${c.label} ${c.keywords}`) }))
        .filter((x) => x.m)
        .sort((a, b) => b.m!.score - a.m!.score)
        .map(({ c, shown, m }) => ({
          key: "st" + c.label,
          label: shown,
          marks: m!.marks.filter((i) => i < shown.length),
          hint: t("Settings"),
          icon: () => <Icon name="settings" size={14} />,
          run: () => store.openSettings(c.section, c.id),
        }));
      if (items.length) out.push({ title: t("Settings"), items: sc === "all" ? items.slice(0, 4) : items });
    }
    return out;
  });

  function commandItems(q: string): Item[] {
    const ranked: (Item & { score: number })[] = [];
    for (const c of commands) {
      if (c.when && !c.when()) continue;
      const shown = t(c.label);
      const m = fuzzy(q, `${shown} ${c.label}`);
      if (!m) continue;
      const k = chordOf(c);
      ranked.push({ key: c.id, label: shown, chord: k ? chordLabel(k) : undefined, marks: m.marks.filter((i) => i < shown.length), score: m.score, run: c.run, icon: () => <Icon name="bolt" size={14} /> });
    }
    for (const c of quickCommandsFor(store.state.activeProject)) {
      const shown = t("Run: {label}", { label: c.label });
      const m = fuzzy(q, shown);
      if (!m) continue;
      ranked.push({
        key: `qc${c.id}`, label: shown, hint: c.action === "agent" ? t("Quick prompt") : t("Quick command"), marks: m.marks, score: m.score,
        run: () => void runQuickCommand(c), icon: () => <Icon name={c.action === "agent" ? "chat" : "terminal"} size={14} />,
      });
    }
    return q ? ranked.sort((a, b) => b.score - a.score) : ranked;
  }

  const flat = createMemo(() => groups().flatMap((g) => g.items));
  let selKey: string | undefined;
  createEffect(() => (selKey = flat()[sel()]?.key));
  createEffect(on(flat, (items) => {
    const i = selKey ? items.findIndex((x) => x.key === selKey) : -1;
    setSel(i >= 0 ? i : 0);
  }, { defer: true }));
  createEffect(on([query, scope, fileScope, includeIgnored], () => setSel(0), { defer: true }));
  createEffect(() => list?.querySelector(`[data-index="${sel()}"]`)?.scrollIntoView({ block: "nearest" }));

  const choose = (item?: Item, mode: "open" | "peek" | "reveal" | "default" = "open") => {
    if (!item) return;
    if (mode !== "open" && item.file) {
      const f = item.file;
      if (mode === "peek" && !f.isDir) {
        store.setOverlay(null);
        openQuickPeek(f.project, f.path, f.line);
        return;
      }
      if (mode === "reveal" && !isRemote(f.project)) {
        store.setOverlay(null);
        void revealEntry(f.project.path, f.path).catch((e) => store.notify(String(e)));
        return;
      }
      if (mode === "default" && !f.isDir && !isRemote(f.project)) {
        store.setOverlay(null);
        void fileOpenDefault(f.project.path, f.path).catch((e) => store.notify(String(e)));
        return;
      }
    }
    store.setOverlay(null);
    item.run();
  };

  const setScope = (id: SearchScope) => {
    const next = SCOPES.find((s) => s.id === id)!;
    setRaw(next.prefix + query());
    input.focus();
  };
  const cycleScope = (delta: number) => {
    const i = SCOPES.findIndex((s) => s.id === scope());
    setScope(SCOPES[(i + delta + SCOPES.length) % SCOPES.length].id);
  };

  const placeholder = () =>
    ({
      all: t("Search sessions, projects, files, commands and settings…"),
      sessions: t("Jump to a session or project…"),
      files: project() ? t("Go to file in {project}… (paste any path)", { project: project()!.name }) : t("Go to file in project…"),
      commands: t("Run a command…"),
      settings: t("Find a setting…"),
      history: t("Search earlier prompts…"),
    })[scope()];

  return (
    <Modal onClose={() => store.setOverlay(null)} escapeCloses={false} boxClass="palette">
      <div class="palette-input">
        <Icon name="search" size={15} />
        <input
          ref={input}
          placeholder={placeholder()}
          value={raw()}
          onInput={(e) => setRaw(e.currentTarget.value)}
          onPaste={(e) => {
            if (scope() !== "files") return;
            const pasted = e.clipboardData?.getData("text");
            if (!pasted || (!pasted.includes("\\") && !pasted.includes("\n") && !pasted.startsWith("file://"))) return;
            e.preventDefault();
            const clean = sanitizePathQuery(pasted);
            const pfx = SCOPES.find((s) => s.id === "files")!.prefix;
            setRaw(pfx + clean.query + (clean.line ? `:${clean.line}` : ""));
          }}
          onKeyDown={(e) => {
            const n = flat().length;
            if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => (s + 1) % Math.max(1, n)); }
            else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => (s - 1 + n) % Math.max(1, n)); }
            else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); choose(flat()[sel()], "peek"); }
            else if (e.key === "Enter" && e.altKey) { e.preventDefault(); choose(flat()[sel()], "default"); }
            else if (e.key === "Enter" && e.shiftKey) { e.preventDefault(); choose(flat()[sel()], "reveal"); }
            else if (e.key === "Enter") { e.preventDefault(); choose(flat()[sel()], "open"); }
            else if (e.key === "Escape") { e.preventDefault(); store.setOverlay(null); }
            else if (e.key === "Tab") { e.preventDefault(); cycleScope(e.shiftKey ? -1 : 1); }
          }}
        />
      </div>
      <div class="scopes">
        <For each={SCOPES}>
          {(s) => (
            <button class={`scope${scope() === s.id ? " on" : ""}`} onPointerDown={(e) => { e.preventDefault(); setScope(s.id); }}>
              {t(s.label)}{s.prefix ? <span class="pfx">{s.prefix}</span> : null}
            </button>
          )}
        </For>
      </div>
      <Show when={scope() === "files"}>
        <div class="palette-file-bar">
          <div class="palette-file-scopes">
            <button
              type="button"
              class={`pf-pill${fileScope() === "project" ? " on" : ""}`}
              onPointerDown={(e) => { e.preventDefault(); setFileScope("project"); setSubpath(""); input.focus(); }}
            >
              {t("This project")}
            </button>
            <button
              type="button"
              class={`pf-pill${fileScope() === "repo" ? " on" : ""}`}
              onPointerDown={(e) => { e.preventDefault(); setFileScope("repo"); setSubpath(""); input.focus(); }}
            >
              {t("Repo & worktrees")}
            </button>
            <button
              type="button"
              class={`pf-pill${fileScope() === "all" ? " on" : ""}`}
              onPointerDown={(e) => { e.preventDefault(); setFileScope("all"); setSubpath(""); input.focus(); }}
            >
              {t("All projects")}
            </button>
            <button
              type="button"
              class={`pf-pill${fileScope() === "folder" ? " on" : ""}`}
              onClick={() => void pickCustomFolder()}
            >
              {customFolder() && fileScope() === "folder" ? `📁 ${basename(customFolder())}` : t("Folder…")}
            </button>
            <Show when={subpath()}>
              <button
                type="button"
                class="pf-pill on"
                title={t("Clear folder filter")}
                onClick={() => { setSubpath(""); input.focus(); }}
              >
                /{subpath()} ×
              </button>
            </Show>
          </div>
          <button
            type="button"
            class={`pf-pill${includeIgnored() || autoIgnored() ? " on" : ""}`}
            title={t("Include git-ignored output folders (media, builds, logs) while skipping node_modules/.git")}
            onPointerDown={(e) => { e.preventDefault(); setIncludeIgnored(!includeIgnored()); setAutoIgnored(false); input.focus(); }}
          >
            + {t("Ignored")}{autoIgnored() && !includeIgnored() ? " (auto)" : ""}
          </button>
        </div>
      </Show>
      <div class="items" ref={list}>
        <For each={groups()}>
          {(g) => (
            <>
              <div class="group">{g.title}</div>
              <For each={g.items}>
                {(item) => {
                  const i = () => flat().indexOf(item);
                  const f = item.file;
                  return (
                    <div class={`item${i() === sel() ? " sel" : ""}`} data-index={i()} onPointerMove={() => setSel(i())} onClick={() => choose(item, "open")}>
                      <Show when={item.icon}>{item.icon!()}</Show>
                      <span class="label"><Highlight text={item.label} marks={item.marks} /></span>
                      <Show when={f?.uniqueSeg}>
                        <span class="pf-unique" title={f!.path}>{f!.uniqueSeg}</span>
                      </Show>
                      <Show when={f?.projectLabel}>
                        <span class="pf-proj">{f!.projectLabel}</span>
                      </Show>
                      <Show when={item.hint}><span class="hint">{item.hint}</span></Show>
                      <Show when={f?.kindBadge}>
                        <span class="pf-badge">{f!.kindBadge}</span>
                      </Show>
                      <Show when={f?.ignored}>
                        <span class="pf-badge muted">{t("ignored")}</span>
                      </Show>
                      <Show when={f?.sizeText}>
                        <span class="pf-meta">{f!.sizeText}</span>
                      </Show>
                      <Show when={f?.timeText}>
                        <span class="pf-meta">{f!.timeText}</span>
                      </Show>
                      <Show when={f && !f.isDir}>
                        <span class="pf-actions" onClick={(e) => e.stopPropagation()}>
                          <button
                            type="button"
                            class="icon-btn"
                            title={t("Quick Peek") + ` (${isMac ? "⌘" : "Ctrl"}+Enter)`}
                            onClick={() => choose(item, "peek")}
                          >
                            <Icon name="eye" size={12} />
                          </button>
                          <Show when={!isRemote(f!.project)}>
                            <button
                              type="button"
                              class="icon-btn"
                              title={(isMac ? t("Reveal in Finder") : t("Reveal in Explorer")) + " (Shift+Enter)"}
                              onClick={() => choose(item, "reveal")}
                            >
                              <Icon name="folder" size={12} />
                            </button>
                            <button
                              type="button"
                              class="icon-btn"
                              title={t("Open with Default App") + " (Alt+Enter)"}
                              onClick={() => choose(item, "default")}
                            >
                              <Icon name="external" size={12} />
                            </button>
                          </Show>
                        </span>
                      </Show>
                      <Show when={item.chord}><span class="kbd">{item.chord}</span></Show>
                    </div>
                  );
                }}
              </For>
            </>
          )}
        </For>
        <Show when={flat().length === 0}>
          <div class="muted">{scope() === "files" && !query() ? t("Type to search files") : t("No matches")}</div>
        </Show>
      </div>
      <KeyHints
        items={
          scope() === "files"
            ? [
                ["Enter", t("Open")],
                [isMac ? "⌘+Enter" : "Ctrl+Enter", t("Quick Peek")],
                ["Shift+Enter", t("Reveal")],
                ["Alt+Enter", t("Open App")],
                ["Esc", t("Close")],
              ]
            : [
                ["Enter", t("Open")],
                ["Esc", t("Close")],
                ["↑↓", t("Move")],
                ["Tab", t("Scope")],
              ]
        }
      />
    </Modal>
  );
}
