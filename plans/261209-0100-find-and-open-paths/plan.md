# Find and open the folders and files agents mention

Branch `feat/find-paths`, worktree `D:\Works\Kelpie-worktrees\find-paths` (from `origin/master`). Research with
citations: `D:\Works\Kelpie\plans\reports\research-261208-find-and-open-paths.md` (read §6 "Kelpie today" and §7).
Motivating case: an agent prints `content/items/261208-ram-ai-gia-laptop-en/output/listen/` and nothing can open it.

Today (verified): the link regex needs an extension (`app/src/chat/chat-links.ts` ~L90) and inline code ending in `/`
is rejected (~L70); `chat-open-file.ts` checks existence by reading a byte (fails on folders, ~L31) and its name
fallback drops folders (~L35); Go to File and the explorer filter ask `quick_open` with `dirs=false`
(`palette.tsx` ~L165, `explorer.tsx` ~L28); the tree has no reveal API (`file-tree.tsx` ~L38-41).

## 1. One resolver (Rust, `app/src-tauri/src/search.rs` or a new `paths.rs`)
- Command `path_resolve(root: String, cwd: Option<String>, candidates: Vec<String>) -> CmdResult<Vec<Option<Resolved>>>`,
  `Resolved { rel: String, is_dir: bool }` (`rel` relative to the project, `/`-separated, a folder without trailing `/`).
  At most 16 candidates per call. `spawn_blocking`.
- Per candidate, normalise `\`→`/`, strip quotes/backticks, a trailing `:line[:col]`, a leading `./`. Then, first hit wins:
  1. absolute path inside the project (`projectRelative` rules: never outside);
  2. joined to `cwd` (the session's folder) when that lies inside the project;
  3. joined to the project root;
  4. by suffix against the cached index (files and folders): entries whose path ends with `/<candidate>`; one match →
     it; several → the shortest path, only if it is unique at that length, else none (the caller offers the chooser that
     exists for ambiguous file links).
  Steps 1-3 are a filesystem stat (they reach git-ignored and not-indexed paths); step 4 uses the index.
  Every path passes `fs_ops::guard`. Symlinks that leave the project resolve to none.
- Remote (SSH) projects: steps 1-3 through the existing remote stat helper if there is one (find it in
  `crate::remote`), else skip to step 4; never block the UI more than the existing remote calls do.
- TS wrapper in `app/src/lib/ipc.ts`; a small frontend cache keyed by (root, cwd, candidate) for 10 s.

## 2. Folder-aware detection (terminal and chat)
- `findFileRefs` also yields **folder candidates**: text with at least one `/` or `\` (or a drive/abs prefix) whose last
  segment has no known extension, when it ends with a separator, or has at least two separators. Exclusions: URLs
  (anything inside an http(s) link), `and/or`-style words, numbers and dates (`1/2`, `12/08/2026`), units (`km/h`),
  segments of only punctuation, paths over 260 chars. Mark these `kind: "maybe-dir"`.
- A `maybe-dir` candidate becomes a link **only after** `path_resolve` says it exists (xterm's `provideLinks` is
  async; resolve the line's candidates in one batch, at most 10 per line, like VS Code). File candidates keep today's
  behaviour (linked without a check).
- Inline code ending in `/` (chat) is accepted as a folder candidate.
- Wrapped rows keep working (`terminal-file-links.ts` joins rows).

## 3. Opening a folder
- New tree API in `app/src/components/file-tree.tsx` (or its store): `revealInTree(projectId, rel)` expands every
  ancestor, selects the row, scrolls it into view, and shows the explorer panel if it is hidden.
- Terminal Ctrl/Cmd+click on a folder link → reveal in tree. Ctrl/Cmd+Shift+click → open in the OS file manager
  (existing reveal/open helper; find it). Chat: click → reveal in tree.
- The tree row menu for folders has: Open in File Explorer / Finder, Copy path, Copy relative path, Send `@path` to
  agent (the composer, as `sendSelectionToAgent`-style does for selections), Find in folder (exists?). Add only what is
  missing.
- File links go through the same resolver: a file found by cwd/suffix opens as today.

## 4. Go to File and the explorer filter
- Palette Go to File asks with `dirs=true`. Folders rank after files at equal score; a query ending with `/` lists
  folders only. Selecting a folder reveals it in the tree.
- Exact path first: when the query looks like a path (has a separator), call `path_resolve` with it (cwd = the
  focused session's folder) and put the hit first, marked as exact; this reaches git-ignored folders.
- Explorer filter (`explorer.tsx`) includes folders too.
- Segment-aware bonus in `search/rank.rs`: when the query has `/`, add a bonus when the query's segments match path
  segments in order (each query segment a prefix or substring of a successive path segment), so
  `items/261208/listen` ranks `content/items/261208-ram-ai-gia-laptop-en/output/listen/` first. Keep nucleo as the
  base score and the filename bonus.

## 5. Index noise
- In the index walk (`search.rs` `walker`/index build), skip by default: `node_modules`, `__pycache__`, and any folder
  containing `pyvenv.cfg` (a Python virtualenv), in addition to what `.gitignore` already skips. Exact path lookup (§1
  steps 1-3) still reaches them. Document it.

## Tests
- TS: detection cases (the motivating path, trailing `\`, two-separator folder without trailing slash, inline code
  with `/`, wrapped line, and the false positives above); resolver cache; palette ordering (exact first, folders after
  files, `/`-suffix folders only).
- Rust: `path_resolve` order (abs, cwd, root, suffix unique/ambiguous/none), outside-project and `..` refused,
  git-ignored folder found by stat, Windows backslashes, `:line` stripped; rank segment bonus; index excludes venv /
  node_modules / __pycache__.
- Real app (debug build, isolated daemon, as previous real checks): a non-git fixture project with
  `content/items/261208-x/output/listen/` and a git fixture with an ignored `output/`; a shell session echoes the paths
  (also relative to a subfolder cwd); Ctrl+click reveals the folder in the tree; Go to File with the pasted path and
  with `items/261208/listen` finds it first; screenshots.

## Docs
`docs/user-guide.md` (+ `.vi.md`): folder links, Go to File folders and pasted paths, the default index excludes.
