# Research Report: Hot 2026 AI IDE & Coding-Agent Workbench Features vs. Kelpie

Date: 2026-12-16

## 1. Hot Repositories & Products Surveyed

| Project / Repo | Category | Standout / Unique Features | Status in Kelpie |
|---|---|---|---|
| **Paradev (formerly Superset)** | Parallel agent desktop workbench | Isolated Git worktrees, `.superset/setup.sh`, diff viewer, built-in browser preview, BYOK | Already in Kelpie (`.kelpie.yaml`, worktrees, Review & Finish, browser panes) |
| **T3 Code (`pingdotgg/t3code`)** | Multi-surface BYOS agent control plane | Desktop + web + mobile sync, worktrees, unified chat/terminal, one-click PR | Already in Kelpie (daemon + desktop + PWA phone + chat/terminal + GitHub/GitLab PR) |
| **Conductor (`conductor.build`)** | Multi-agent workspace & SDD | Parallel worktrees, spec-driven markdown artifacts, remote sandboxes | Already in Kelpie (worktrees, Plan tab, SSH remote sessions) |
| **Emdash (`emdash`)** | Local-first multi-agent workspace | Worktrees + SSH, Linear/Jira/GitLab issues, diff review, scratchpad/context | Already in Kelpie (worktrees, SSH, Issues, Notes scratchpad) |
| **Vibe Kanban** | Kanban board for AI coding agents | Kanban task board (`Todo / In Progress / Review / Done`), DevTools browser | Already in Kelpie (Workspace Board + Tasks Board + Browser Design Mode) |
| **cmux** | Native agent terminal multiplexer | Agent attention rings, in-app scriptable browser panes, computer use, mobile sync | Already in Kelpie (attention badges, agent browser tools, agent window tools, mobile) |
| **`muxel` (ProjectHax) & `Chloe`** | Rust multi-agent terminal multiplexers | **Broadcast one prompt to multiple live parallel agents**, split panes, Kanban | **Gap identified -> Integrated (`Broadcast Prompt…`)** |
| **Plannotator (`backnotprop/plannotator`)** | Local plan & diff review annotator | **Typed review annotations (`Comment`, `Suggest replacement`, `Cut / remove`) on Markdown plans, specs, code & diffs** with structured agent feedback loop | **Gap identified -> Integrated (Typed Annotations + In-File Review Notes Bar)** |
| **OpenCode v2 (`v2.2.2`)** | Open-source agent harness & desktop | **Unified Quotes & Annotations** (collect quotes from editor, diff, terminal, browser with per-quote optional comments into one draft) | **Gap identified -> Integrated (Unified Quote Staging Tray + `@quotes`)** |
| **Warp Terminal & WaveTerm** | Agentic terminals | Warp Drive parameterized workflows, **one-click Fix/Explain terminal output with Agent**, rich media blocks | Prompt Library already in branch; **Fix/Explain terminal output -> Integrated** |
| **Cursor / Kiro / `context-mode`** | AI-native IDEs & context tools | **Live prompt token budget awareness**, spec/history context mentions (`@plan`, `@commits`), spec-driven workflows | Plan tab already in Kelpie; **`@plan`, `@commits`, live token estimate -> Integrated** |
| **Zed / Claude Code / Codex App / Antigravity** | Fast editors & official agent harnesses | ACP protocol, `/rewind` checkpoints, read-only side subagents, browser-in-the-loop | Already in Kelpie (ACP, Turn snapshots & Undo, Side questions, Browser tools) |

## 2. Features Integrated into Kelpie

1. **Multi-Agent Prompt Broadcast (`Ctrl+Shift+X` / `⌘⇧X`)** — `app/src/lib/broadcast.ts`, `app/src/lib/broadcast-state.ts`, `app/src/components/broadcast-modal.tsx`:
   - Sends one redacted prompt to multiple live terminal and chat sessions across the current project, its repository + worktrees, or all projects.
   - Filters by `Agents`, `All`, `Idle only`, `Shells`.
   - Safety defaults: sessions currently `waiting` for user approval are unchecked by default (with an explicit amber warning if opted in); shell sessions receive text without pressing Enter unless explicitly checked.
   - Isolates delivery failures per recipient via `Promise.allSettled` and retains failed recipients checked for one-click retry.

2. **Plannotator-Style Typed Review Annotations & In-File Review Bar** — `app/src/lib/review-annotations.ts`, `app/src/components/review-notes-bar.tsx`, updated `diff-view.tsx` and `file-viewer.tsx`:
   - Adds typed annotation kinds (`Comment`, `Suggest`, `Cut`) wire-compatibly encoded on top of `ReviewNote` (daemon API 13+ compatible with zero protocol breakage).
   - Brings the review notes bar directly into `FileViewer` (Markdown plans/specs and source code files) alongside `DiffView`, with inline typed annotation drafting on code selections and Markdown selections.
   - Formats structured agent feedback prompts clearly distinguishing comments, suggested replacements, and scope cuts.

3. **Unified Quote Staging Tray (`@quotes`)** — `app/src/lib/quote-tray.ts`, wired into `file-viewer.tsx`, `diff-view.tsx`, `terminal-pane.tsx`, `browser-pane.tsx`, `composer.tsx`, `mentions.ts`:
   - Collects up to 20 deduplicated snippets per project from Code Editors, Markdown Previews, Diff Views, Terminals, and Browser Panes via *Stage Quote for Prompt*.
   - Displays staged quotes in Composer with source badges, previews, inline optional per-quote comments, remove/clear actions, and automatic attachment (with secret redaction for terminal/page quotes and safe backtick fencing).

4. **Composer `@plan` / `@commits` Mentions, Live Token Estimate & Terminal Diagnostics** — `app/src/lib/terminal-diagnostics.ts`, `app/src/lib/mentions.ts`, `app/src/components/composer.tsx`, `app/src/components/terminal-pane.tsx`:
   - Adds `@plan` (active specs/plans task summary) and `@commits` (last 15 git commits, redacted) to Composer.
   - Adds a live approximate UTF-8 token counter chip (`~N tok`, amber warning above 4k tokens) in Composer and Broadcast modal.
   - Adds *Fix Output with Agent…* / *Explain Output with Agent…* (or selection variants when text is selected) to the terminal right-click menu.
