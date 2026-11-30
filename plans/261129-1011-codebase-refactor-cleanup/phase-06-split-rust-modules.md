---
phase: 6
title: "Split oversized Rust modules"
status: completed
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

## Rust split status (2026-11-30)
The Rust half of the phase is complete. `daemon.rs` is 1,418 lines and keeps `dispatch` plus the shared state; `mobile.rs` is 2,035 lines after the specified test, RPC, HTTP, connection and translation moves. The mobile core that remains is the device/store state machine, pairing and rate limiting, server startup and permission rules; it has no further marked seam of the kind this phase moves, so it was not split merely to hit the approximate line guide. The remaining inline dispatch wrappers are the entangled `run.*` guard arm (session-caller creation, orphan adoption and immediate ticking around `run_rpc`) and the threaded `checkpoint.undo*`/`checkpoint.drop` arm; the ordinary checkpoint methods already delegate to `checkpoint_rpc`.

No inline `mod tests` block over 400 lines remains in `crates/kelpied` (largest: 382 lines in `runs.rs`). Re-measured non-test files still over the approximate guide are `chat.rs` 2,344, `files/queue.rs` 1,855, `session.rs` 1,734, `checkpoints.rs` 1,806, `automations.rs` 1,570 and `src-tauri/browser/agent.rs` 1,751; as instructed, these were measured rather than split without a seam. The frontend half is now complete as well.

## Frontend split status (2026-11-30)
The frontend half of the phase is complete. `app/src/components/settings/mobile-settings.tsx` is 369 lines and keeps the page's shared state, data loading, daemon-event handling and actions; the visible access, pairing, alert, advanced and approval sections are under `app/src/components/settings/mobile/`, with shared page state passed through typed context props. `app/src/components/hosts-page.tsx` is 210 lines and keeps the page shell, module-level page navigation state, host list and drawer wiring; the detail, editor, port-forward, keychain and known-host sections are under `app/src/components/hosts/`.

No reactive primitive was moved out of `MobileSettings`; the extracted mobile sections receive the existing accessors and callbacks. Host primitives that already belonged to the extracted components moved with them. The GUI scenarios for mobile settings, phone pairing and SSH hosts remain deferred to the final gate on a GUI-capable machine.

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
- [x] Frontend counterparts are split along their visible sections: `mobile-settings.tsx` 1,132 → 369 lines and `hosts-page.tsx` 903 → 210 lines, with no new file over 400 lines. GUI e2e remains deferred as noted above.
- [ ] `mobile.rs` and `daemon.rs` are each under ~1,500 non-test lines; `daemon.rs` keeps `dispatch` and the shared state. Rust measurement: `daemon.rs` 1,418 lines, `mobile.rs` 2,035 lines after all specified seams (see the Rust split status above).
- [x] No inline `#[cfg(test)] mod tests { … }` above ~400 lines remains in `kelpied`. Largest remaining: 382 lines in `runs.rs`.
- [ ] `cargo test -p kelpie-proto -p kelpied -p kelpie` green on Windows; CI green on macOS. Windows is green (1,500 `kelpied`, 369 `kelpie` and 68 `kelpie-proto` unit tests passed; no failures). macOS CI remains for the final gate.

## Risk Assessment
- Tests use private helpers of the parent module. Signal: errors such as "function is private" after the move. Response: `use super::*;` in the test module (which keeps access, since `tests` stays a child module); never make the helper `pub`.
- Concurrent feature branches edit `mobile.rs`/`daemon.rs`. Signal: open PRs touching them. Response: split those files last, or coordinate a quiet window; land each split quickly.
