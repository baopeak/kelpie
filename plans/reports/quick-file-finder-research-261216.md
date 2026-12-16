# Research & Design: Quick File Finder & Smart Path Opening in Kelpie

Date: 2026-12-16

## 1. Root Causes Found in Current Codebase

Tracing `content\items\261215-pilot-castle-warm\output\hedingham-no-chimney.en.mp4` and bare `hedingham-no-chimney.en.mp4` through Kelpie's code revealed **6 concrete issues**:

1. **Missing media/office extensions in `PROSE_EXTENSIONS`** ([chat-links.ts](file:///D:/Works/Kelpie/app/src/chat/chat-links.ts#L78-L82)):
   - Kelpie has a built-in media player ([media-kind.ts](file:///D:/Works/Kelpie/app/src/lib/media-kind.ts)) supporting `mp4, m4v, webm, mov, mkv, mp3, wav, m4a, aac, ogg, opus, flac`, yet `PROSE_EXTENSIONS` omits all of them (as well as `srt, vtt, ass, docx, xlsx, pptx, zip`).
   - Result: bare `hedingham-no-chimney.en.mp4` is never recognized as a clickable link in terminals or chat prose.

2. **Regex & TUI wrapping gaps in `findFileRefs`** ([chat-links.ts](file:///D:/Works/Kelpie/app/src/chat/chat-links.ts#L116-L141)):
   - Uses ASCII `\w`, so non-ASCII/Vietnamese filenames fail to match.
   - Negative lookbehind `(?<![\w.\\/:@%~+-])` rejects paths prefixed by `:` (e.g., `output:content\items\...\a.mp4` or `file:content\...`).
   - Hard-wrapped output inside TUI boxes/tables (e.g. Claude Code / Codex / Rich box `│` borders + indentation spaces) breaks `isWrapped` continuity in xterm, splitting long paths across two non-linked lines.

3. **`.gitignore` hides output/media artifacts from `FileIndex`** ([search.rs](file:///D:/Works/Kelpie/app/src-tauri/src/search.rs#L51-L66)):
   - `walk_index` runs with `git_ignore(true)`. Media/render folders (`output/`, `dist/`, `*.mp4`) are routinely git-ignored.
   - Bare filename lookups (`hedingham-no-chimney.en.mp4`) in `Go to File` (`Ctrl+Shift+O`) or `resolveChatFile` rely on `FileIndex` (`quick_open` / `suffix_match`) and return **0 hits**, even when the file exists on disk inside the project.

4. **Windows backslashes fail fuzzy matching in `rank_on`** ([rank.rs](file:///D:/Works/Kelpie/app/src-tauri/src/search/rank.rs#L129)):
   - `FileIndex` stores `/`-separated paths, while `Pattern::new(query, ...)` passes raw `\` from pasted Windows paths directly to `nucleo_matcher` (only `segment_bonus` normalizes `\`).
   - Pasting `content\items\...\hedingham-no-chimney.en.mp4` into Explorer's filter or Go to File fails fuzzy matching.

5. **Weak duplicate-filename disambiguation** ([chat-open-file.ts](file:///D:/Works/Kelpie/app/src/components/chat-open-file.ts#L79-L88)):
   - Multiple matches open a flat text-only context menu with full paths (no modified time, file size, media badge, unique folder highlight, or Explorer/OS-app open action).
   - Without a `MouseEvent`, it only shows a dead-end toast (`"N files named ..."`).

6. **Single-project scope & no "Find Selected Path" escape hatch** ([palette.tsx](file:///D:/Works/Kelpie/app/src/components/palette.tsx#L166-L185), [terminal-pane.tsx](file:///D:/Works/Kelpie/app/src/components/terminal-pane.tsx)):
   - `Go to File` only searches the active project (cannot search across worktrees, all open projects, or an arbitrary picked folder).
   - No terminal/chat selection menu item to sanitize and find/open a broken/wrapped path, and no automatic pre-fill of `Ctrl+Shift+O` from selected text.

---

## 2. Complete Taxonomy of User Use Cases

| # | Use Case | Example | Desired UX |
|---|---|---|---|
| UC1 | Full Windows relative path in output | `content\items\261215-pilot-castle-warm\output\hedingham-no-chimney.en.mp4` | Direct Ctrl+click opens in built-in media player; pasting into `Ctrl+Shift+O` normalizes `\` → `/` and matches instantly. |
| UC2 | Bare filename only | `hedingham-no-chimney.en.mp4` | Recognized as link (media extensions added to `PROSE_EXTENSIONS`), resolves uniquely if 1 match or opens Smart Disambiguation Picker if multiple. |
| UC3 | Duplicate identical filenames across folders | `261215-pilot-castle-warm/output/hedingham-no-chimney.en.mp4` vs `261214-draft/output/hedingham-no-chimney.en.mp4` | Ranked by: (1) current `cwd` / recent active folder, (2) **newest `mtime` first**, (3) shorter path. Distinguishing folder segment highlighted; shows `2m ago · 14.2 MB · Video`. |
| UC4 | Similar/sibling variants | `hedingham-no-chimney.en.mp4`, `hedingham-no-chimney.vi.mp4`, `hedingham-no-chimney.en.srt` | Fuzzy search surfaces all siblings cleanly with extension/language badge & size so user picks or previews the exact variant. |
| UC5 | File inside git-ignored folder | `output/*.mp4`, `build/`, `dist/`, `.cache/` | Automatic fallback (and explicit `+ Ignored` toggle) searches non-noise git-ignored directories while still skipping `.git`, `node_modules`, `__pycache__`, `target`, `.venv`. |
| UC6 | Broken/wrapped path or noisy clipboard text | Wrapped across 2 lines with `│` / spaces, wrapped in quotes/backticks, `file:///...`, or trailing `:42:7` | Sanitizer strips quotes/backticks/box chars, rejoins wrapped path fragments on paste/selection, and extracts `:line` cleanly. |
| UC7 | Path with spaces or Vietnamese/Unicode | `content\items\Báo cáo (final).mp4` | Quoted paths & Unicode letters (`\p{L}\p{N}`) match in links and search. |
| UC8 | TUI mouse capture blocks or complicates Ctrl+click | Claude Code fullscreen TUI, OMP, vim | Select text → right-click *"Find & Open File…"* (or `Ctrl+Shift+O` pre-filled with selection when selection looks path-like). |
| UC9 | File lives in another worktree, another project, or an external folder | Working in main repo while output was generated in a worktree or shared media folder | Scope pills in Go to File: **This project** / **Repo & worktrees** / **All projects** / **Folder…** (pick any folder on disk, plus scoped search from Explorer folder right-click). |
| UC10 | Quick actions beyond in-app preview | Need to watch `.mp4` in VLC, upload file from Explorer, or copy absolute path | Inline row actions & shortcuts: `Enter` (open in Kelpie), `Shift+Enter` (Reveal in Explorer/Finder), `Alt+Enter` (Open with OS default app), `Ctrl+Enter` (Reveal in tree), plus Copy Path button. |

---

## 3. Recommended Architecture

### A. Rust Backend (`app/src-tauri/src/search.rs` & `search/rank.rs`)
1. **Normalize query in `rank_on`**: replace `\` with `/`, trim surrounding quotes/backticks, and strip trailing `:line[:col]` before `Pattern::new(...)` so Windows paths always match the `/`-normalized index.
2. **Optional `include_ignored` search (two-tier index)**:
   - Keep default `FileIndex` fast and `.gitignore`-aware.
   - Add an on-demand `IgnoredIndex` (cached with short TTL / invalidated by `fs-changed`) walking with `git_ignore(false)` while still hard-skipping noise folders (`.git`, `node_modules`, `__pycache__`, `pyvenv.cfg`, `target/debug`, `target/release`, `.next`, `.nuxt`, `.venv`, `venv`).
   - Expose `include_ignored: Option<bool>` on `quick_open` (or `quick_open_rich`) and return lightweight metadata (`mtime`, `size`, `ignored`) ONLY for the final top `limit` (e.g. 30–60) hits — zero overhead during index walk!
3. **Multi-root / arbitrary folder support**: allow passing a subfolder (`subpath`) or querying multiple project roots cleanly in parallel.

### B. Shared Pure Frontend Helpers (`app/src/lib/file-finder.ts`)
1. `sanitizePathQuery(raw: string)`: strips quotes, backticks, `file:///`, terminal box-drawing/newline wrap artifacts, extracts optional `:line[:col]`, normalizes `\` → `/`.
2. `distinguishingSegments(paths: string[])`: computes the shortest unique folder segment(s) distinguishing duplicate filenames (e.g. highlighting `261215-pilot-castle-warm` among `content/items/*/output/hedingham-no-chimney.en.mp4`).
3. `rankDuplicateChoices(hits, { cwd, recentDirs })`: scores by cwd affinity → suffix match → `mtime` descending (newest first!) → shortest path.

### C. Link Recognition (`app/src/chat/chat-links.ts`)
1. Expand `PROSE_EXTENSIONS` with video/audio/subtitle/archive/office extensions (`mp4 m4v webm mov mkv avi mp3 wav m4a aac ogg opus flac srt vtt ass docx xlsx pptx zip tar gz`).
2. Upgrade `findFileRefs` regex with Unicode (`/u`, `\p{L}\p{N}`), allow `:` / `=` prefix boundaries (like `output:content\...` or `--out=content\...`), and support quoted paths with spaces.

### D. UX Entry Points
1. **Upgraded Go to File (`Palette` in `files` scope, `Ctrl+Shift+O`)**:
   - Auto-sanitizes pasted paths (including wrapped multi-line pastes!).
   - Scope bar: **This project** · **Repo & worktrees** · **All projects** · **Pick folder…** + **`+ Ignored`** toggle (auto-enables fallback when tracked index returns 0 hits!).
   - Rich file rows: filename + highlighted distinguishing parent segment + `relTime(mtime) · formatSize(size)` + badges (`Video`, `Audio`, `Ignored`) + inline quick buttons (`Reveal in Explorer`, `Open with OS app`, `Reveal in tree`, `Copy path`).
   - Keyboard shortcuts on focused row: `Enter` (open in Kelpie), `Shift+Enter` (Reveal in Explorer), `Alt+Enter` (Open with default app), `Ctrl+Enter` (Reveal in tree).
2. **Smart Disambiguation on Click (`chat-open-file.ts`)**:
   - When clicking a filename that has 0 tracked hits, automatically fall back to `include_ignored: true`.
   - When multiple matches exist (e.g. 2+ copies of `hedingham-no-chimney.en.mp4`), open `Go to File` pre-filled with that filename (or a rich picker showing `mtime`, `size`, and highlighted unique folder) instead of a flat unlabeled menu or dead-end toast.
3. **Selection Escape Hatch (`terminal-pane.tsx`, `chat-rows.tsx`, `explorer.tsx`)**:
   - Terminal & Chat selection right-click: **"Find & Open File…"** (sanitizes selection and opens immediately if 1 exact match, else opens Go to File pre-filled).
   - Explorer folder right-click: **"Quick Open in Folder…"** (opens Go to File scoped to that specific folder).
