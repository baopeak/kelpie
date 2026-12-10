---
phase: 0
title: "Fix Devin gate-hook command"
status: completed
priority: P1
effort: "1 PR"
dependencies: []
---

# Phase 0: Fix Devin gate-hook command

## Overview
Kelpie's command gate writes its hook entries into Devin CLI's `config.json` with a command that Devin cannot run on Windows. This phase makes the command run in every shell the agents use and replaces the broken entries in users' files.

## Root cause (verified)
- `crates/kelpied/src/gate_hooks.rs::windows_command` turns `/` into `\` and writes the path bare: `C:\Users\me\AppData\Local\Kelpie\kelpied.exe hook devin-gate`.
- Devin CLI runs hook commands with Git Bash on Windows (PowerShell only when Git Bash is missing). Bash treats `\` as an escape, so the program becomes `C:UsersmeAppData...`, which is not found (exit 127). The gate therefore never runs for Devin, and every tool call shows two "Hook failed" lines.
- Reproduced: `bash -c 'C:\Windows\System32\where.exe where'` gives 127. The forward-slash bare form `C:/Windows/System32/where.exe where` runs in Bash, in `powershell -Command` and in `cmd /C` (all three verified).

## Requirements
- Functional: the hook command runs in Bash, PowerShell and `cmd` for the usual install path; Gemini and Codex keep working; existing broken Devin entries are replaced in place on the next write, not duplicated.
- Functional: an install path with spaces or non-ASCII characters (for example a Vietnamese user name) still runs.
- Non-functional: no change to the file-update rules (backup once, keep the person's hooks and their order).

## Architecture
- `pub enum WinShell { PowerShell, Bash }`; `windows_command(exe, args, shell)`.
- A path with characters other than ASCII letters, digits and `/\:._-` is first replaced by its 8.3 short name (`GetShortPathNameW`, ASCII by construction), when that exists.
- A safe path is written bare with forward slashes (runs in all three shells).
- An unsafe path (8.3 names disabled) falls back per shell: PowerShell keeps today's `. "C:\..."`; Bash gets the single-quoted POSIX form.
- `command_for(cli, exe, args)` picks `Bash` for Devin and `PowerShell` for Gemini; `agents::codex_gate_args` passes `PowerShell`.

## Related Code Files
- Modify: `crates/kelpied/src/gate_hooks.rs`, `crates/kelpied/src/agents.rs`

## Implementation Steps
1. Add `WinShell`, `short_path`, the new `windows_command` and `command_for`.
2. Update the Codex caller.
3. Tests: string forms for each shell; an old backslash Devin entry is replaced, not duplicated; `hook_commands_run_for_real` also runs the Bash form through Git Bash (skipped when Git Bash is absent) from a temp folder whose name has a space and a non-ASCII character.

## Success Criteria
- [x] `cargo test -p kelpied gate_hooks` passes, including the real-shell test (6/6 on 2026-11-29; Git Bash, PowerShell and `cmd` exercised, a temp path with a space and `ả` resolved through its 8.3 short name).
- [x] `cargo build -p kelpied` with no new warnings (the 6 existing warnings are in untouched files).
- [x] On this machine the corrected entry runs: `bash -c 'C:/Users/BaoPeakHub/AppData/Local/Kelpie/kelpied.exe hook devin-gate'` exits 0 (done by hand for the local config on 2026-11-29; the original was saved as `config.json.pre-hook-fix`).

## Risk Assessment
- 8.3 short names can be disabled per volume. Signal: the short-path lookup returns nothing. Response: the per-shell fallback still runs in the agent's primary shell.
- Devin may later change its hook shell. Signal: hooks fail again with a new Devin release. Response: the bare forward-slash form covers Bash, PowerShell and `cmd`, so only the unsafe-path fallback would need a new rule.
