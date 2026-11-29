---
phase: 3
title: "src-tauri error and blocking plumbing"
status: completed
priority: P2
effort: "1 PR"
dependencies: [2]
---

# Phase 3: `src-tauri` error and blocking plumbing

## Overview
The Tauri bridge already has canonical helpers in `fs_ops.rs` (`CmdResult`, `err`, `blocking`). This phase moves the remaining copies onto them and gives the home folder one definition.

## Requirements
- Functional: the error strings shown to the user stay the same. They are matched by the translations in `app/src/locales/vi/backend.json`, and a changed string loses its Vietnamese text.
- Non-functional: the same work runs on blocking threads as before.

## Architecture
- `fs_ops::home()` is moved from `agent_history.rs` and keeps its `USERPROFILE`/`HOME` rule, which end-to-end tests rely on to sandbox the user folder. Do **not** switch to `dirs::home_dir`, which ignores `USERPROFILE` on Windows. The other three copies call it.
- In `agent_config.rs`, `agent_config/backup.rs`, `formats.rs` and `guides.rs`, `type Res<T>` becomes `use crate::fs_ops::CmdResult` (a pure rename).
- The 20 inline `map_err(|e| e.to_string())` / `map_err(|e| format!("{e}"))` become `map_err(err)`. The output is identical only if `err` is exactly `e.to_string()`; check `fs_ops.rs` before the swap.
- The 18 direct `spawn_blocking` calls: those that wrap `CmdResult` work move to `fs_ops::blocking`; those that return other types or need the `JoinHandle` stay unchanged.
- `ssh_hosts::write_atomic` is removed; its callers call `kelpie_proto::durable::write` directly.

## Related Code Files
- Modify: `app/src-tauri/src/fs_ops.rs`, `agent_history.rs`, `accounts.rs`, `usage.rs`, `ssh_hosts.rs`, `agent_config.rs`, `agent_config/{backup,formats,guides}.rs`, `lib.rs`, `github.rs`, `browser.rs`, `user_presence.rs`, and the `spawn_blocking` sites listed by `rg -n spawn_blocking app/src-tauri/src`.

## Implementation Steps
1. Add `fs_ops::home()`, point the four copies at it, and delete the copies.
2. Rename `Res<T>` to `CmdResult<T>`.
3. Swap the `map_err` closures file by file.
4. Review each `spawn_blocking` site and swap where the rule above allows.
5. Remove `ssh_hosts::write_atomic`.

## Success Criteria
- [x] `rg -n "fn home\(\)" app/src-tauri/src` finds one definition.
- [x] `rg -n "type Res<" app/src-tauri/src` finds none.
- [x] `cargo test -p kelpie` and `pnpm i18n:check` are green (backend message keys unchanged).

## Risk Assessment
- A `map_err` site adds context to the message. Signal: the closure is not exactly `e.to_string()` or `format!("{e}")`. Response: leave that site as it is.
