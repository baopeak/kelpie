---
phase: 8
title: "Guard rails and final gate"
status: completed
priority: P2
effort: "0.5 PR"
dependencies: [2, 3, 4, 5, 6, 7]
---

# Phase 8: Guard rails and final gate

## Overview
Keep the copies from coming back, and prove the whole refactor changed nothing it should not have.

## Requirements
- Functional: contributors (people and agents) find the canonical helper before writing a new one; CI rejects the two most common copies.
- Non-functional: the CI check is a plain grep step, with no new tool.

## Completion status (2026-11-30)
The guard rails are in place locally: `AGENTS.md` lists the canonical helpers, and the CI grep step runs immediately after checkout on every operating system. The exact step was extracted from the workflow and passed on the clean tree; with one temporary hidden-process constant copy and one temporary overlay copy it failed and printed both lines, after which both files were restored. PyYAML parses the workflow. `pnpm install --frozen-lockfile --offline` passes, proving the phase-7 lockfile state. The Rust and frontend suites were green on the phase-7 tree and were not rerun because phase 8 changes only agent instructions, CI and plan documentation.

The closing measurements and deferred evidence are consolidated in `plans/reports/refactor-final-261130.md`. This phase is complete locally; workspace testing with `kelpie-stt`, release throughput, GUI performance and GUI e2e remain deferred to CI or a GUI-capable machine.

## Architecture
- **AGENTS.md**, section "Code Conventions & Common Patterns", gets a short "Shared helpers" list:
  - hidden child processes: `kelpie_proto::command::NoWindow` / `CREATE_NO_WINDOW`; `PATH` lookup: `kelpie_proto::command::which`; time: `kelpie_proto::time::now_ms`;
  - Tauri bridge: `fs_ops::{CmdResult, err, blocking, home}`; durable files: `kelpie_proto::durable`;
  - frontend: `lib/platform.ts` (`basename`, `joinPath`, `sleep`, `utf8Bytes`, `uid`), `lib/i18n.ts` (`errorText`, formatters), `components/modal.tsx` for every modal dialog, `lib/overlays.ts` for anything else that floats over a browser pane;
  - large files: tests in a sibling `tests.rs`; daemon RPC families in `daemon/<family>_rpc.rs`.
- **CI** (`.github/workflows/ci.yml`): one step that fails when `0x0800_0000` appears outside `crates/kelpie-proto/src/command.rs`, or when `class="overlay` appears in `app/src/components` outside `modal.tsx`.

## Related Code Files
- Modify: `AGENTS.md`, `.github/workflows/ci.yml`

## Implementation Steps
1. Add the AGENTS.md list.
2. Add the CI grep step and check that it fails on a deliberate copy in a scratch commit (not pushed).
3. Final gate from a clean checkout: `cargo test --workspace` (includes `kelpie-stt`), `cd app && pnpm install --frozen-lockfile && pnpm typecheck && pnpm test && pnpm i18n:check && pnpm build && pnpm build:phone`, `python scripts/perf/perf_gate.py --label refactor --compare scripts/perf/baseline.json`, and the e2e scenarios touched by phases 4 and 5.
4. Write the closing report (`plans/reports/refactor-final-<date>.md`) with the before and after of the phase-1 counts.

## Success Criteria
- [ ] Every acceptance criterion in `plan.md` is checked with the command that proves it. Local proof is green or recorded in the closing report; workspace `kelpie-stt`, release throughput, GUI performance and GUI e2e are explicitly deferred, so this stays unticked here.
- [ ] Bundle size and daemon throughput are within `scripts/perf/baseline.json` (the baseline is not edited). Bundle size is within budget locally; daemon throughput needs the deferred release bench, so this stays unticked here.

## Risk Assessment
- The grep check flags a legitimate use (a test that asserts the constant). Signal: CI fails on a test file. Response: exclude test paths explicitly in the step, never the whole crate.
