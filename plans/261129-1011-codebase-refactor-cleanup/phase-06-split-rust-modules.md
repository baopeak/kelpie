---
phase: 6
title: "Split oversized Rust modules"
status: pending
priority: P2
effort: "4-6 PRs (one per module)"
dependencies: [2]
---

# Phase 6: Split oversized Rust modules

## Overview
A few daemon modules hold thousands of lines. This phase splits them along the seams they already mark, with pure moves: no logic change, reviewed with `git diff --color-moved`.

## Requirements
- Functional: none (moves only).
- Non-functional: visibility widened only to `pub(super)`/`pub(crate)`; no new `pub`; each commit compiles and passes the module's tests.

## Architecture
Two patterns that already exist in the repository:
- **Sibling tests:** `#[cfg(test)] mod tests;` with the body in `<module>/tests.rs` (as in `agent_config/tests.rs`, `automations/tests.rs`, `checkpoints/tests.rs`).
- **RPC families:** `daemon/<family>_rpc.rs` with `impl Daemon { … }` blocks (as in `gate_rpc.rs`, `sub_rpc.rs`, `usage_rpc.rs`), dispatched from `Daemon::dispatch`.

| Module (non-test / inline-test lines) | Split |
| --- | --- |
| `kelpied/src/mobile.rs` (4,126 / 4,692) | inline tests → `mobile/tests/mod.rs` (the `mobile/tests/` folder already holds `lock.rs`, `relay.rs`); desktop RPCs (`// ---------- RPCs`, ~1516-1955) → `mobile/rpc.rs`; HTTP (`// ---------- HTTP`, ~2359-2470) → `mobile/http.rs`; `Conn` and `serve` (~2568-3925) → `mobile/conn.rs`; `Translator` and the queue/chat message helpers (~3926-4127) → `mobile/translate.rs`. |
| `kelpied/src/daemon.rs` (2,942 / 753) | dispatch arms that are still inline → `daemon/session_rpc.rs` (18 `session.*`), `daemon/mobile_rpc.rs` (22 `mobile.*`), `daemon/run_rpc.rs` (9 `run.*`), `daemon/checkpoint_rpc.rs` (9 `checkpoint.*`), `daemon/notify_rpc.rs` (7 `notify.*`); worktree helpers (`create_task_worktree`, `run_git`, `discard_worktree`, `create_worktree`) → `daemon/worktree.rs`; inline tests → `daemon/tests.rs`. |
| `kelpied/src/chat.rs` (2,342 / 2,343) | inline tests → `chat/tests.rs`; then re-measure. |
| Inline test modules above ~400 lines elsewhere | `files/queue.rs`, `session.rs`, `control.rs` (kelpie-screen), `subs.rs`, `mobile/sync.rs`, `mobile/store.rs`, `choices.rs`, `takeover.rs`, `procs.rs`, `mobile/risk.rs` → sibling `tests.rs`. |
| `checkpoints.rs`, `automations.rs`, `notify.rs`, `src-tauri/browser/agent.rs`, `files/queue.rs`, `session.rs` (1,500-1,850 non-test) | Re-measure after the moves above; split further only where the file already has section markers; otherwise leave them (a split without a seam costs more than it saves). |

Frontend counterparts in the same phase, as their own PRs: `components/settings/mobile-settings.tsx` (1,132) and `components/hosts-page.tsx` (903) are split into sub-components along their visible sections, each in its own file under `components/settings/mobile/` and `components/hosts/`.

## Related Code Files
- Modify/Create: the modules in the table and their new siblings.

## Implementation Steps
1. Per module: first the tests move (smallest risk, largest line drop), then the code sections, one commit each.
2. After each commit: `cargo test -p kelpied <module filter>`, `cargo build -p kelpied` with no new warnings.
3. Review with `git diff --color-moved=dimmed-zebra --color-moved-ws=allow-indentation-change`: only moved lines, `mod`/`use` lines and visibility changes may appear as added.

## Success Criteria
- [ ] `mobile.rs` and `daemon.rs` are each under ~1,500 non-test lines; `daemon.rs` keeps `dispatch` and the shared state.
- [ ] No inline `#[cfg(test)] mod tests { … }` above ~400 lines remains in `kelpied`.
- [ ] `cargo test -p kelpie-proto -p kelpied -p kelpie` green on Windows; CI green on macOS.

## Risk Assessment
- Tests use private helpers of the parent module. Signal: errors such as "function is private" after the move. Response: `use super::*;` in the test module (which keeps access, since `tests` stays a child module); never make the helper `pub`.
- Concurrent feature branches edit `mobile.rs`/`daemon.rs`. Signal: open PRs touching them. Response: split those files last, or coordinate a quiet window; land each split quickly.
