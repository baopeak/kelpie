# Side questions (antigravity-ideas item 2)

Branch `feat/side-question`, worktree `D:\Works\Kelpie-worktrees\side-question` (from `origin/master`).
Source brief: `plans/261208-1259-antigravity-ideas/plan.md` §2 (in D:\Works\Kelpie). Decisions below are settled.

## Behaviour
- From a running agent session (the "main" session), the person asks a side question. A temporary **side session**
  starts in the main session's folder, read-only, shown in the right panel's new **Side question** tab, while the
  main agent keeps working. Follow-ups are typed in that same side terminal. **Insert into main conversation** puts
  the selected part of the side terminal into the main session's composer unsent (`openComposer(main.id, { draft })`
  from `app/src/lib/composer-state`). **Close** ends the side session. The main session is never written to except
  by Insert.
- One side question per main session. Asking again while one is open focuses it and sends the new question into it
  as a follow-up (`typeInto(side, text, true)`).
- Not offered for remote (SSH) main sessions in this PR (refuse with a clear message), nor for shells.

## Daemon (`crates/kelpied`)
- `agents.rs` `Preset`: new field `read_only: &'static [&'static str]` (empty = side questions not available for that
  agent). Verified flags: claude `["--permission-mode", "plan"]`; codex `["--sandbox", "read-only",
  "--ask-for-approval", "never"]`; gemini `["--approval-mode", "plan"]`. All others empty (Devin's "normal" mode still
  lets the user approve writes, so it is excluded). Expose it in `agent.presets` so the UI reads availability from
  data (no UI conditions per agent).
- `SessionSpec.side: bool` (`#[serde(default, skip_serializing_if = Not::not)]`), wire field `side`; TS type too.
- New RPC `session.side_question {parent_id, kind, model?, prompt}` (snake_case), allowed for `Role::App` and
  `Role::User` only (not in the session SCRIPTING/OWN lists; add an auth test). It:
  1. finds the parent (alive, not remote, an agent kind) — errors are actionable;
  2. requires `kind`'s preset to have `read_only` non-empty;
  3. applies admission and caps the way sub-sessions do (`admit_sub_session(parent, spec, Some(kind))`,
     `reserve_slot`) so limits/machine load apply;
  4. builds args **itself**: `read_only` + the model args (reuse the helper sub-sessions use to turn a model into args;
     no model → none). Never the user's yolo/permission setting; never parent-inherited bypass;
  5. `create_inner` with `{kind, cwd: parent cwd, project_id: parent's, name: "Side question", args, prompt, side: true}`
     and parent `(parent_id, parent.depth+1)`; returns the SessionInfo like `session.create` (env stripped, auth.rs
     `strip`).
- A side session is invisible as a sub-session: no `ChildWatch` reports or mail to the parent, not counted/listed in
  the parent's sub-session tools (`kelpie_*` list/inbox), not in MCP `session_rows`, not in the phone's session list.
- Lifecycle: closing/ending the parent closes its side session; side sessions are never resumed after a daemon
  restart (dropped when state loads, or excluded from resume — whichever the existing resume code makes clean), and
  never hibernated-resumed.
- Prompt: the daemon passes it via the preset's prompt mode like other creates.

## App
- Settings (Agents section, registered in `app/src/lib/settings-catalog.ts`): **Side questions** — agent to use
  (`"same"` = the main session's agent if it supports read-only, else the first installed supporting one; or a fixed
  agent), and a model per agent (`sideQuestionModels: Record<kind, string>`, default `{ claude: "haiku" }`, empty =
  agent default), and "Include the last lines of the session's output" (number, default 0 = off, max 200).
- Entry points:
  - Keyboard shortcut: pick a free one after checking `docs/user-guide.md` *Keyboard shortcuts* and the keybinding code
    (`app/src/lib/commands.ts`); also a command-palette command "Ask a side question".
  - The composer (a button next to send) for the current session.
  - Context menu of a selection in terminal / file viewer / diff view — the same places that have *Send Selection
    to…* (`terminal-pane.tsx`, `file-viewer.tsx`, `diff-view.tsx`): **Ask a side question…**.
- Asking opens a small dialog: the question (textarea), prefilled with the selection as a quoted block with its source
  (the same text `@selection` would expand to, via `app/src/lib/mentions.ts`), optional last-N output lines of the
  main session (read via `session.read`), and the agent shown. Text goes through `redact()` before sending. Agents
  without read-only show disabled with the reason "This agent has no read-only mode".
- Right panel (`app/src/components/right-panel.tsx`): tab **Side question**, shown when the focused session has a live
  side session (derive from `store.sessions` by `side && parent === focused.id`, so it survives a window reload).
  Hosts a terminal view of the side session (reuse the existing terminal pane component) + toolbar: Insert into main
  conversation (enabled when the side terminal has a selection; hint otherwise), Close.
- Every session list hides `side` sessions: sidebar, dashboard, palette, sub-sessions strip, workspace board, inbox,
  notifications for them. Find all lists (search `store.sessions` consumers); prefer one helper.
- All strings through `t()`/`msg()` with Vietnamese; docs: `docs/user-guide.md` (+ `docs/user-guide.vi.md` if it has
  the section) gets a *Side questions* section.

## Tests
- Rust: argv for each read-only preset with and without model; refusal for an agent without read-only, a remote
  parent, a dead parent, a session-role caller; spec `side` round-trip and default; side session not in sub listings /
  no reports; closing the parent closes it; not resumed after restart.
- TS: the prompt built from a selection (+ output lines), the agent choice ("same" fallback), list helpers hide side
  sessions.
- Real app against the isolated dev daemon: start a Claude (or a fake) session, select terminal text → side question
  answers in the right panel while the main keeps running; Insert fills the main composer unsent; Close ends it; it is
  in no session list. Screenshots kept.
