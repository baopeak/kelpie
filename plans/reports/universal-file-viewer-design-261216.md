# Master Design: Kelpie Universal File Experience for Coding-CLI Workflows

Date: 2026-12-16
Companion research: `plans/reports/quick-file-finder-research-261216.md`

## Vision

Turn Kelpie into the fastest, least-disruptive **Universal File Workbench** for developers living in coding CLIs (Claude Code, Codex, OMP, Gemini, shells):
- **Find any file in <1s** — whether pasted with Windows `\`, bare filename, broken across wrapped terminal lines, inside `.gitignore`'d `output/` folders, or duplicated across folders.
- **Inspect without polluting tabs & dismiss in 1 keystroke** — Quick Peek (`Space` / `Esc`) that snaps keyboard focus right back to the exact CLI prompt.
- **Keep audio/music playing while you code** — Global background media engine surviving tab & project switches, with a compact status-bar mini-player, OS Media Session keys, and Video Picture-in-Picture.
- **View almost every file format natively** — Hybrid Rust + lazy-loaded SolidJS viewers that add zero startup bloat.

---

## Pillar 1: Zero-Friction Open & Dismiss for Coding-CLI Users

Developers working in CLI agents check 10–30 artifacts per hour (rendered `.mp4`, screenshots, diffs, logs, JSON responses, specs) and rarely want 20 leftover file tabs cluttering their terminal workspace.

### 1.1 Three Viewing Modes (Escalation Ladder)
| Mode | How it opens | Tab bar impact | How to dismiss / escalate |
|---|---|---|---|
| **1. Quick Peek (Ephemeral Modal — macOS Quick Look / PowerToys Peek style)** | `Space` on a file in Explorer/Go to File, `Alt+Click` on a terminal/chat link, or *"Quick Peek"* on terminal selection. | **Zero tabs created.** Renders over workspace with translucent backdrop. | **`Esc` or `Space`** closes immediately and **snaps focus straight back to the exact terminal/chat cursor**. `Enter` promotes to a full tab; `←`/`→` or `↑`/`↓` cycles sibling files (e.g. `.en.mp4`, `.vi.mp4`, screenshots in `output/`). |
| **2. Preview Tab (VS Code italic single-click tab)** | Single-click a file in Explorer or `Ctrl+Click` a link (configurable default: *Preview tab* vs *Quick Peek*). | **At most 1 preview tab** per workspace (italic title). Opening the next file **replaces** it instead of spawning 15 tabs. | **`Ctrl+W` / `Esc` (when viewer focused and not editing)** closes and returns focus to the previous terminal pane. Editing, double-clicking the tab, or clicking Pin promotes it to a permanent tab. |
| **3. Pinned / Split Pane (Full Citizen)** | Double-click in Explorer, *"Open to Side"*, or promote from Quick Peek / Preview Tab. | Permanent tab or side-by-side split next to your CLI agent. | Standard pane close (`Ctrl+Shift+W`) or *Close All Editor Tabs* (`Ctrl+Alt+W`). |

### 1.2 The "CLI Focus-Return Contract"
Whenever a Quick Peek closes OR a Preview Tab is closed (`Ctrl+Shift+W` / `Esc` on read-only media/image/PDF/log viewer):
- Remember `lastFocusedSessionId` before opening the file.
- Restore focus directly to `peekView(sessionId).focus()` or `.chat-composer textarea` in the next microtask — never leave focus stranded on `<body>`.

---

## Pillar 2: Universal Quick File Finder & Smart Disambiguation

Builds directly on `plans/reports/quick-file-finder-research-261216.md`:
1. **Fix link recognition (`chat-links.ts`)**: add video/audio/subtitle/office/archive extensions to `PROSE_EXTENSIONS`, support Unicode/Vietnamese (`\p{L}\p{N}`), allow `:` / `=` prefix boundaries, and strip quotes/wrapped box borders on selected text.
2. **Fix Windows `\` matching (`search/rank.rs`)**: normalize `\` → `/` and strip quotes/`:line` before `nucleo_matcher`.
3. **Two-tier `.gitignore`-aware + Ignored fallback (`search.rs`)**: fast tracked index first; automatic fallback (and explicit `+ Ignored` toggle) to non-noise ignored folders (`output/`, `dist/`, `build/`, media) while still hard-skipping `.git`, `node_modules`, `__pycache__`, `.venv`, `target/debug`, `target/release`.
4. **Smart Duplicate Disambiguation**: when multiple files match `hedingham-no-chimney.en.mp4`:
   - Rank by: `cwd` affinity → multi-segment suffix match → **newest `mtime` first** → shorter path.
   - Highlight the **unique distinguishing folder segment** (e.g. `261215-pilot-castle-warm` vs `261214-draft`), show `relTime(mtime) · size · kind badge`.
   - 1-key row actions: `Enter` (open/peek), `Shift+Enter` (Reveal in Explorer/Finder), `Alt+Enter` (Open with OS default app), `Ctrl+Enter` (Reveal in tree).
5. **Multi-scope search**: *This project* · *Repo & worktrees* · *All projects* · *Pick folder…* + Explorer folder right-click *"Quick Open in Folder…"*.

---

## Pillar 3: Persistent Background Media Engine (Audio + Video PiP)

Currently `MediaView` (`app/src/components/media-view.tsx`) owns `<audio>` and closes the `kelpie-file` stream in `onCleanup()`, killing playback the instant you switch tabs or projects.

### 3.1 Global Audio Player Service (`app/src/lib/audio-player.ts`)
- A **single persistent `HTMLAudioElement`** mounted at app root (`App`), completely decoupled from `WorkspaceView` and tab lifecycles.
- Holds reactive state: `{ project, path, title, streamUrl, playing, currentTime, duration, volume, muted, loop, playbackRate, queue: Track[] }`.
- **Survives tab switches, project switches, and closing the file tab!**
- Automatically loads sibling audio files in the same folder into a lightweight **folder queue** (Prev / Next track) — ideal for listening to music folders or reviewing generated voiceover clips (`01.mp3`, `02.mp3`, ...).
- **OS Media Session API (`navigator.mediaSession`)**: wires hardware keyboard media keys (`Play/Pause`, `Next`, `Previous`, `Seek`) and Windows/macOS system media OSD automatically.
- **Smart stream token lifecycle**: only revokes the `kelpie-file` token when the user stops/closes the mini-player or switches to a different track (not on tab unmount!).

### 3.2 Status-Bar Mini-Player Widget (`app/src/components/mini-player.tsx`)
- Renders compactly in `<StatusBar />` ONLY while an audio track is loaded:
  - `[▶/⏸] [⏮] [⏭]  hedingham-vo.mp3  0:42 / 2:15  [mini progress bar]  [1×]  [↗ Jump to file]  [× Stop]`
- Hover or click the track pill to expand a tiny floating popover with full scrubber, volume slider, loop toggle, playback speed (`0.75×`, `1×`, `1.25×`, `1.5×`, `2×`), and folder playlist!
- Keyboard shortcut: e.g. `Alt+Shift+P` (or configurable in Settings → Shortcuts) to Play/Pause without leaving your CLI.

### 3.3 Video Picture-in-Picture (PiP) & Audio-Only Detach
- In `MediaView` for video (`.mp4`, `.webm`, `.mov`, `.mkv`):
  - Add a **Picture-in-Picture (`PiP`)** button (`video.requestPictureInPicture()`) so users can pop out a rendered video (like `hedingham-no-chimney.en.mp4`) into an always-on-top floating window while coding in another tab/project!
  - Add **"Play audio in background"** button on video files (hands the stream to the global background player if you only want to listen while switching tabs).
  - Add playback speed (`0.5×`–`2×`), frame-step (`,` / `.` when paused — huge for video QA!), and auto-load sibling `.srt` / `.vtt` subtitle tracks when present in the same folder (`hedingham-no-chimney.en.srt` next to `hedingham-no-chimney.en.mp4`!).

---

## Pillar 4: Comprehensive Universal File Viewer Matrix

All specialized viewers are **lazy-loaded chunks** (`lazy(() => import(...))`) or **Rust IPC paginated readers** so initial app startup stays untouched.

| Category | Formats | Current Status | Planned Upgrade / Implementation |
|---|---|---|---|
| **Code & Text** | All programming langs, `.env`, `.toml`, `.yaml`, `.ini` | ✅ CodeMirror 6 | Add Preview Tab / Quick Peek, jump to `:line`, outline/symbols |
| **Markdown & Diagrams** | `.md`, `.mdx`, `.mmd` (Mermaid) | ✅ Preview + Mermaid + Plannotator annotations | Add KaTeX math (`$...$`), TOC outline toggle |
| **Video** | `.mp4`, `.m4v`, `.webm`, `.mov`, `.mkv` | ✅ Basic `<video>` | **PiP button, playback speed, frame-step (`,`/`.`), auto-attach sibling `.srt`/`.vtt` subtitles, background audio handoff** |
| **Audio** | `.mp3`, `.wav`, `.m4a`, `.aac`, `.ogg`, `.opus`, `.flac` | ⚠️ Dies on tab switch | **Persistent global audio engine, Status-Bar Mini-Player, folder playlist (Next/Prev), waveform/scrubber, speed, OS Media Keys** |
| **Subtitles** | `.srt`, `.vtt`, `.ass` | ❌ Plain text only | **Structured Subtitle Viewer**: timestamp table, search cue text, jump to companion video timestamp |
| **Images & Vector** | `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.svg`, `.ico`, `.bmp`, `.avif` | ✅ Zoom + fit | Add pan-drag when zoomed, checkerboard toggle for transparent PNG/SVG, dimensions & file size bar, Prev/Next sibling image arrows |
| **Structured Data** | `.csv`, `.tsv`, **`.json`, `.jsonl` / `.ndjson`** | ✅ CSV/TSV only | **Interactive JSON Tree Viewer** (expand/collapse, copy JSONPath, search keys/values) + **JSONL Table/Stream Viewer** (virtualized rows, huge for AI agent logs & datasets!) |
| **Logs** | `.log`, `.out` | ❌ Plain text (raw ANSI garbage) | **ANSI Log Viewer**: renders ANSI colors cleanly, level filter chips (`ERROR` / `WARN` / `INFO`), live tail toggle |
| **PDF & Notebooks** | `.pdf`, `.ipynb` | ✅ Both built-in | Keep + allow Quick Peek |
| **Office Documents** | **`.xlsx`, `.xls`, `.ods`**, **`.docx`** | ❌ Binary "not shown" | **Spreadsheet Viewer** (multi-sheet tabs, filter/sort via Rust `calamine` or lazy JS) + **DOCX Reader** (lazy `docx-preview`, read-only sanitized) |
| **Archives** | **`.zip`, `.tar`, `.tar.gz`, `.tgz`** | ❌ Binary "not shown" | **Archive Inspector** (Rust `zip`/`flate2`/`tar` lists internal file tree + sizes without extracting, with preview of text/image entries inside!) |
| **Databases & Columnar** | **`.sqlite`, `.db`, `.sqlite3`**, **`.parquet`** | ❌ Binary "not shown" | **Read-only SQLite Browser** (Rust paginated table list + schema + row table, read-only `SQLITE_OPEN_READ_ONLY` for safety) + **Parquet Table Viewer** (lazy `hyparquet` or Rust) |
| **Web & Fonts** | **`.html`**, **`.ttf`, `.otf`, `.woff`, `.woff2`** | ❌ Source / binary only | **Sandboxed HTML Preview** (`sandbox=""` iframe toggle next to Source) + **Font Specimen Preview** (live sample text + sizes + Vietnamese/Latin pangrams) |
| **Unknown Binaries** | `.bin`, `.exe`, `.wasm`, `.dat`, any unknown binary | ❌ Static "Binary file — not shown" | **Paged Hex & ASCII Inspector** (Rust chunked byte-range read, 64 KB pages, offset/hex/ASCII columns + "Open with default app" button) |

---

## Phased Implementation Roadmap

- **Phase 1 (Immediate Pain Relief — highest ROI):**
  1. Fix path link recognition (`mp4`/media/office extensions, Unicode, `:`/`=` prefixes) & Windows `\` ranking in Rust `search/rank.rs`.
  2. Add two-tier git-ignored fallback (`+ Ignored`), rich metadata (`mtime`, `size`), multi-project/folder scope, smart duplicate disambiguation (unique folder highlight + newest first), and terminal selection *"Find & Open File…"* / `Ctrl+Shift+O` auto-fill.
  3. Add **Quick Peek Overlay (`Space` / `Esc`)** with guaranteed CLI focus return + **Preview Tab** (single ephemeral italic tab) so inspecting files never litters tabs.
- **Phase 2 (Media Powerhouse):**
  1. Global persistent **Background Audio Engine** + **Status-Bar Mini-Player** + folder queue + OS Media Session keys.
  2. Video upgrades: **PiP**, playback speed, frame-step, auto-loaded sibling `.srt`/`.vtt` subtitles, and **Subtitle Viewer**.
- **Phase 3 (Universal Data & Dev Viewers — zero heavy deps):**
  1. **JSON Tree & JSONL Table Viewer**, **ANSI Log Viewer** (level filter + color), **Sandboxed HTML Preview**, **Font Preview**, **Image Viewer upgrades** (pan, checkerboard, sibling nav), and **Chunked Hex Inspector**.
- **Phase 4 (Heavy Document, Archive & DB Viewers — lazy/Rust-backed):**
  1. **Archive Tree Inspector (`.zip`/`.tar.gz`)** in Rust.
  2. **Excel (`.xlsx`) & Word (`.docx`)** read-only viewers.
  3. **SQLite (`.db`/`.sqlite`)** & **Parquet** read-only table viewers.
