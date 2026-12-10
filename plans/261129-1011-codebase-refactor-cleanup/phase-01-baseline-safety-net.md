---
phase: 1
title: "Baseline and safety net"
status: completed
priority: P1
effort: "0.5 PR (report + no code change)"
dependencies: []
---

# Phase 1: Baseline and safety net

## Overview
Record what "unchanged" means before anything moves, and produce the inputs that phase 7 needs (dead-code and unused-dependency lists). No source change.

## Requirements
- Functional: a baseline report under `plans/reports/` with test counts, warning counts, bundle size and the size table of the largest modules.
- Non-functional: no new dependency in any manifest; analysis tools run ad hoc (`pnpm dlx`, `cargo install` into the user's toolchain), never added to `package.json` or `Cargo.toml`.

## Architecture
Not applicable (measurement only).

## Related Code Files
- Create: `plans/reports/refactor-baseline-<date>.md`

## Implementation Steps
1. From the repository root: `cargo build` and `cargo test -p kelpie-proto -p kelpied -p kelpie`; record pass counts and warning count.
2. From `app/`: `pnpm install --frozen-lockfile`, `pnpm typecheck`, `pnpm test`, `pnpm i18n:check`, `pnpm build`; record test counts and the bundle sizes that `scripts/perf/perf_gate.py` checks in CI.
3. Size table: non-test lines per file for the 30 largest `.rs`/`.ts`/`.tsx` files (method: last `#[cfg(test)]` line as the split point, as in the plan's evidence table).
4. Dead-code inputs: `pnpm dlx knip --reporter compact` from `app/` (unused files, exports, dependencies) and `cargo machete` (unused crate dependencies). Save raw outputs next to the report; do not act on them yet.
5. Duplicate-pattern counts that the acceptance criteria use (`0x0800_0000`, `UNIX_EPOCH`, `fn home()`, `const sleep`, `class="overlay"`), so phase 8 can show the before and after.

## Success Criteria
- [x] The report exists and every later phase can compare against it.
- [ ] All baseline checks are green on `origin/master`; any red check is recorded as pre-existing, not fixed here. Note: one pre-existing performance-sensitive Rust test, `agent_config::tests::reading_everything_on_open_is_fast`, was red on the constrained baseline machine and is recorded in `plans/reports/refactor-baseline-261129.md`; every other recorded check was green.

## Risk Assessment
- knip reports false positives for entry points it does not know (the phone bundle, workers, the Vite virtual modules). Signal: entry files listed as unused. Response: phase 7 adds a `knip` configuration passed on the command line, or reviews each finding by hand; nothing is deleted on knip's word alone.
