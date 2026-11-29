---
phase: 2
title: "Rust shared primitives in kelpie-proto"
status: completed
priority: P1
effort: "1 PR (2-3 commits)"
dependencies: [1]
---

# Phase 2: Rust shared primitives in `kelpie-proto`

## Overview
`kelpie-proto` is already the crate both `kelpied` and the Tauri bridge use for shared helpers (`durable`, `procs`, `ssh`, `redact`). Give hidden child processes, `PATH` lookup and wall-clock milliseconds one home there, and move every copy onto it.

## Requirements
- Functional: identical behaviour at every call site, including the rules where the copies differ today (see table).
- Non-functional: no new dependency (`tokio` and `windows-sys` are already dependencies of `kelpie-proto`).

| Copy | Rule to keep |
| --- | --- |
| `kelpied::agents::which` | Windows: `PATHEXT`, extension-less files skipped, a name that already has an extension is tried as is first; a path with a separator is returned if it exists. |
| `kelpied::automations::resolve_program` | Relative paths resolve against the automation's folder; bare names cached per `PATH` (found: forever; not found: 30 s); lookup bounded to 2 s on a separate thread (dead network shares). |
| `src-tauri::git_finish::resolve_program` | Never the working folder; a path with a separator is relative to `cwd`. |
| `src-tauri::external_editor::which` | Today it does not try a name with an extension first; switching to the canonical rule is a strict improvement (`code.cmd` still found). Pin it with a test. |

## Architecture
New module `crates/kelpie-proto/src/command.rs`:

```rust
/// CREATE_NO_WINDOW: a GUI app's child gets no console window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Marks a command so that it opens no console window on Windows; no-op elsewhere.
pub trait NoWindow { fn no_window(&mut self) -> &mut Self; }
impl NoWindow for std::process::Command { ... }
impl NoWindow for tokio::process::Command { ... }

/// PATH lookup with Windows' PATHEXT rules (the `agents::which` rules above).
pub fn which(program: &str) -> Option<PathBuf>;
/// The same lookup over explicit folders (callers that cache or bound the search).
pub fn which_in(program: &str, dirs: &[PathBuf]) -> Option<PathBuf>;
```

New module `crates/kelpie-proto/src/time.rs` (or functions in `lib.rs` if the owner prefers fewer files): `pub fn now_ms() -> u64` and `pub fn epoch_ms(t: SystemTime) -> u64`.

Callers that combine CREATE_NO_WINDOW with other flags (`daemon_client.rs`: `CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`) use the constant, not the trait. `automations::resolve_program` and `git_finish::resolve_program` keep their extra rules as thin wrappers over `which_in`.

Out of scope here, decided: the git runners stay separate. Their error types, timeouts and concurrency limits differ (`src-tauri/git.rs` has a semaphore and `CmdResult`; `checkpoints.rs` uses an index file; `pulls.rs` returns `String` errors). Each gets `.no_window()` and keeps its own shape; merging them is not worth the risk.

## Related Code Files
- Create: `crates/kelpie-proto/src/command.rs`, `crates/kelpie-proto/src/time.rs`
- Modify: `crates/kelpie-proto/src/lib.rs` (`pub mod`), and the 26 files that set `0x0800_0000` (list in the phase-1 report), `crates/kelpied/src/agents.rs`, `crates/kelpied/src/automations.rs`, `app/src-tauri/src/git_finish.rs`, `app/src-tauri/src/external_editor.rs`, and the `now`/`UNIX_EPOCH` sites in `kelpied` and `src-tauri` (`session.rs::now_millis`, `files/queue.rs::now`, `browser/takeover.rs::now_ms`, and the inline ones).
- Not touched: `crates/kelpie-screen`, `crates/kelpie-rtc` (they do not depend on `kelpie-proto`; adding the edge is not worth it for one line).

## Implementation Steps
1. Tests first in `command.rs`: `which` on a temp `PATH` with `x.cmd`, `x` (extension-less, skipped on Windows), `x.exe` given with its extension, and a path with a separator; `which_in` with explicit folders; `no_window` builds for both command types.
2. Add `command.rs` and `time.rs`; export them.
3. Commit A: replace every `creation_flags(0x0800_0000)` with `.no_window()` (or `CREATE_NO_WINDOW` where flags are combined). Remove the `use std::os::windows::process::CommandExt;` lines that become unused.
4. Commit B: `agents::which` re-exports or calls `kelpie_proto::command::which` (keep the public name, it has callers); `automations` and `git_finish` wrap `which_in`; `external_editor` calls `which`.
5. Commit C: `now_ms()`/`epoch_ms()` at the `now` sites. File modification times converted for display use `epoch_ms(mtime)`.

## Success Criteria
- [x] `rg "0x0800_0000" crates app/src-tauri` only matches `command.rs` (and its test).
- [x] `rg "fn which|fn resolve_program" crates app/src-tauri` shows the canonical function plus the two documented wrappers.
- [ ] `cargo test -p kelpie-proto -p kelpied -p kelpie` green; `cargo build` with no new warnings on Windows; CI green on macOS (the `cfg(windows)` paths must still compile away). Note: the focused regression tests for this phase were green (`kelpie-proto`; `kelpied` `agents` and `automations`; `kelpie` `git_finish` and `external_editor`) and the Windows build had no new warnings. The unfiltered baseline suite was already red on this machine for the pre-existing `agent_config::tests::reading_everything_on_open_is_fast`, recorded in phase 1; macOS CI is outside this local run.

## Risk Assessment
- A call site's `Command` is built in a `cfg(windows)` block that also sets other options. Signal: a compile error after the swap. Response: keep the block, replace only the flag line.
- `which` semantics drift for an automation. Signal: `automations` tests fail. Response: the wrapper keeps the old rule; the canonical function is not bent to fit.
