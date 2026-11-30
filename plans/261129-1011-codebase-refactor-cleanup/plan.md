---
title: "Codebase refactor and cleanup: shared modules, smaller files, no behaviour change"
description: "Consolidate duplicated helpers into canonical shared modules, split oversized modules, remove dead code, and fix the Devin gate-hook command found on the way."
status: "completed locally; CI and GUI e2e pending on push"
priority: P1
effort: "8 PRs"
tags: [refactor, cleanup, rust, solidjs, tech-debt]
created: 2026-11-29
related: [261128-1026-cross-project-session-orchestrator]
---

# Codebase refactor and cleanup

Status: **completed locally; CI and GUI e2e pending on push**
Base: `origin/master` at `c72dcfbc` (release 0.1.32), worktree `D:\Works\Kelpie-worktrees\refactor-plan`, branch `refactor/codebase-cleanup`.

## Outcome

The codebase does the same things with less code that is easier to find:

1. every cross-cutting helper (hidden child processes, `PATH` lookup, time, home folder, error text, sleep, path names, modal dialogs) has **one canonical home**, and the copies are gone;
2. no hand-written source module carries more than about 1,500 lines of non-test code, and large inline test blocks live in sibling `tests.rs` files, as the repository already does in `agent_config/`, `automations/` and `checkpoints/`;
3. dead exports, unused dependencies and stray files are removed;
4. guard rails (AGENTS.md entries and a CI grep check) keep the copies from coming back.

**Non-goals.** No user-visible change, except the bug fixes named in phase 0 and phase 4. No protocol or wire change: method names, serialized fields and snake_case wire names stay as they are. No new runtime dependency. No change to `plans/`, the historical design assets or the release scripts, except where phase 7 asks the owner.

## Evidence (measured on `origin/master`, 2026-11-29)

| Area | Finding |
| --- | --- |
| Size | 707 `.ts/.tsx/.rs` files, about 228 k lines (app, crates, relay; scripts and docs excluded). |
| Hidden child processes | `creation_flags(0x0800_0000)` (CREATE_NO_WINDOW) written by hand in **28 places** across 26 files in `kelpie-proto`, `kelpied` and `app/src-tauri`, mixing `std` and `tokio` commands. |
| `PATH` lookup | 4 implementations with subtly different rules: `kelpied::agents::which`, `kelpied::automations::resolve_program` (cached, 2 s timeout), `app/src-tauri/src/git_finish.rs::resolve_program` (never the cwd), `app/src-tauri/src/external_editor.rs::which` (no handling of a name that already has an extension). |
| Git runners | Separate sync `git` helpers in `kelpied/pulls.rs`, `kelpied/daemon.rs::run_git`, `kelpied/checkpoints.rs`, `src-tauri/integrations.rs`, `kelpie-proto/worktree_lock.rs` and `materialize.rs`; async ones in `src-tauri/git.rs` (with a semaphore) and `remote.rs`. |
| Time | `SystemTime::now().duration_since(UNIX_EPOCH)` written out in **20 places**; `now_millis`, `now_ms` and `now()` each defined separately. |
| Home folder | The same `home()` (`USERPROFILE`/`HOME`) is defined **4 times** in `src-tauri` (`agent_history.rs`, `accounts.rs`, `usage.rs`, `ssh_hosts.rs`). |
| Error plumbing (`src-tauri`) | `fs_ops::err` / `CmdResult` used 132 times, but 20 inline `map_err(\|e\| e.to_string())`; four modules define a private `type Res<T> = Result<T, String>`; 18 direct `spawn_blocking` calls beside 113 uses of `fs_ops::blocking`. |
| Thin wrappers | `ssh_hosts::write_atomic` only forwards to `kelpie_proto::durable::write`. (Durable writes themselves are already consolidated in `kelpie_proto::durable`; this is not a target.) |
| Frontend helpers | `sleep` defined 5 times (`worktrees.ts`, `takeover.ts`, `agent-actions.ts`, `quick-commands.ts`, `chat/mode-switch.ts`); path base name 4 times (`platform.basename`, `chat/tool-view.basename`, `file-pane.baseName`, `chat/chat-model.fileName`); UTF-8 byte length 4 times; "strip `Error: `" 3 times beside the canonical `i18n.errorText`. |
| Same name, different meaning | `formatDuration` exists 3 times with 3 different outputs (`i18n`: coarse, localized minutes; `run-compare`: `3m 05s` and hours; `chat/agent-runs`: `3m 5s`). These are **not** duplicates; they get distinct names only. |
| Dialogs | **19 components** hand-write the same overlay: `<div class="overlay">` + backdrop `pointerdown` + `Escape` + optionally `setCovering`. There is no shared `Modal`. Only 6 register `setCovering`; most of the rest are mounted through `store.overlay()`, which hides browser panes anyway. `root-user-dialog`, `files/conflict-dialog`, `files/permissions-dialog` and `palette` are mounted elsewhere; whether a browser pane paints over them is a **hypothesis** that phase 4 checks first. |
| Oversized modules (non-test lines) | `kelpied/mobile.rs` 4,126 (+4,692 inline tests), `daemon.rs` 2,942 (one `impl Daemon` of ~2,400 lines; 91 dispatched methods, 22 `mobile.*`, 18 `session.*`, 9 `run.*`, 9 `checkpoint.*`, 7 `notify.*` still inline), `chat.rs` 2,342 (+2,343 tests), `files/queue.rs` 1,853, `checkpoints.rs` 1,807, `session.rs` 1,732, `src-tauri/browser/agent.rs` 1,562, `automations.rs` 1,557. Frontend: `lib/store.ts` 2,129 (one closure with 13 sections), `settings/mobile-settings.tsx` 1,132, `hosts-page.tsx` 903, `styles.css` 1,820. |
| Bug found on the way | Kelpie writes Devin's command-gate hook as a bare backslash path; Devin runs hooks with Git Bash, which drops the backslashes, so every hook exits 127 and the gate never runs for Devin (phase 0). |

What is already in good shape and stays: `kelpie_proto::durable` (atomic, durable writes), the typed IPC wrappers in `app/src/lib/*.ts`, the `daemon/*_rpc.rs` split pattern, and the sharing of `chat-model`, `transport` and `attention` between the desktop and the phone bundle.

## Phases

| # | Phase | Priority | Depends on | Status |
| --- | --- | --- | --- | --- |
| 0 | [Fix Devin gate-hook command](./phase-00-devin-gate-hook-fix.md) | P1 | none | completed |
| 1 | [Baseline and safety net](./phase-01-baseline-safety-net.md) | P1 | none | completed |
| 2 | [Rust shared primitives in `kelpie-proto`](./phase-02-rust-shared-primitives.md) | P1 | 1 | completed |
| 3 | [`src-tauri` error and blocking plumbing](./phase-03-tauri-plumbing.md) | P2 | 2 | completed |
| 4 | [Frontend shared helpers and `<Modal>`](./phase-04-frontend-helpers-modal.md) | P1 | 1 | completed |
| 5 | [Split `store.ts` into slices](./phase-05-store-slices.md) | P2 | 4 | completed |
| 6 | [Split oversized Rust modules](./phase-06-split-rust-modules.md) | P2 | 2 | completed |
| 7 | [Dead code, dependencies and stray files](./phase-07-dead-code.md) | P3 | 2-6 | completed |
| 8 | [Guard rails and final gate](./phase-08-guard-rails.md) | P2 | 2-7 | completed locally; CI and GUI e2e pending |

Phases 2/3/6 (Rust) and 4/5 (frontend) touch different files and can proceed in parallel after phase 1.

## Working rules for every phase

- **One branch, one commit series per phase** (owner decision 1). Each commit is behaviour-preserving unless it names the change.
- **Moves are pure moves.** A split commit only moves code and adjusts visibility (`pub(super)`/`pub(crate)`) and `use` lines; it is reviewed with `git diff --color-moved=dimmed-zebra`. Logic edits go in a separate commit.
- **Tests before consolidation.** When two helpers merge, a unit test pins the canonical helper's behaviour on the edge cases where the copies differed, before the callers switch.
- Preserve every comment that still applies; move it with the code.
- Keep the wire: no rename of a serialized field, RPC method name or Tauri command name.
- Verification per PR, narrowest first: the focused `cargo test -p <crate> <filter>` / `pnpm exec vitest run <file>`, then `cargo build` with no new warnings and `cd app && pnpm typecheck`. Rust PRs end with `cargo test -p kelpie-proto -p kelpied -p kelpie`; frontend PRs end with `pnpm test && pnpm i18n:check && pnpm build`. UI PRs also run the affected `scripts/e2e/` scenarios.

## Acceptance criteria (whole plan)

- [ ] `rg "0x0800_0000"` finds the constant only in the shared command module (and tests that assert it).
- [ ] One `PATH` lookup implementation; one home-folder helper in `src-tauri`; one `now_ms` per crate family.
- [ ] No component outside `Modal` writes `class="overlay"` for a modal dialog.
- [ ] No hand-written non-test source file above ~1,500 lines; inline test modules above ~400 lines moved to sibling files.
- [ ] `cargo test -p kelpie-proto -p kelpied -p kelpie`, `pnpm typecheck && pnpm test && pnpm i18n:check && pnpm build` pass; bundle size within `scripts/perf/baseline.json`.
- [ ] AGENTS.md lists the canonical homes; CI fails on new copies of the two most common patterns.

## Risks

| Risk | Signal | Response |
| --- | --- | --- |
| A merged helper changes behaviour where the copies differed (`PATH` lookup, base name) | A pinned edge-case test or an e2e scenario fails | Keep the caller-specific rule as a thin wrapper over the canonical helper instead of forcing one rule. |
| Splitting `daemon.rs`/`mobile.rs` breaks private access or test helpers | Compile errors that need logic edits to fix | Widen visibility to `pub(super)` only; if a split needs logic edits, stop and split differently. |
| Large refactor PRs conflict with feature work on other branches (8 active worktrees) | Rebase conflicts on the same files | Land the mechanical moves quickly, one module at a time, and announce each to the branches that touch it. |
| `store.ts` slices change reactive timing | Store tests or e2e layout scenarios fail | Slices share the same `createStore` root; no new roots, no new effects. |

## Owner decisions (2026-11-29)

1. **PR granularity:** all phases land on one branch (`refactor/codebase-cleanup`) and merge into `master` together. Each phase is still its own commit (or commit series), so it can be reviewed and reverted alone.
2. **Historical design assets:** removed from the tree (`docs/Orca_Native_Design_Canvas.html`, `docs/Orca_Native_Thiet_ke_chi_tiet.docx`); Git history keeps them.
3. **Local main worktree:** the six empty files at its root were deleted. Its branch `phone/phase3-link` has nothing left to merge: six of its seven commits are already on `master` under other hashes (`280649d3`, `96357bc9`, `179176f9`, `bbf43da0`, `93c8e8ea`, `72525589`), the seventh only marks a plan phase done, and 291 of the 312 lines its uncommitted changes add are already in `master`'s files, the rest in newer forms.
