# Refactor baseline, 2026-11-29

Measured on branch `refactor/codebase-cleanup` at source commit `ac7ed3c7` (`origin/master` `c72dcfbc` plus the three phase-0/plan commits). No source files were changed for this phase. Cargo commands ran with `CARGO_BUILD_JOBS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0` because of the 8 GB machine constraint.

## Check summary

| Check | Result | Evidence |
| --- | --- | --- |
| `cargo build` | pass; 8 warnings | [raw output](./refactor-baseline-261129/cargo-build-warnings.txt) |
| `cargo test -p kelpie-proto -p kelpied -p kelpie` | red | [raw output](./refactor-baseline-261129/cargo-test.txt) |
| `pnpm install --frozen-lockfile --offline` | pass | [raw output](./refactor-baseline-261129/frontend.txt) |
| `pnpm typecheck` | pass | [raw output](./refactor-baseline-261129/frontend.txt) |
| `pnpm test` | pass | [raw output](./refactor-baseline-261129/frontend.txt) |
| `pnpm i18n:check` | pass | [raw output](./refactor-baseline-261129/frontend.txt) |
| bundle-size gate | pass; entry verdict `ok` | [raw output](./refactor-baseline-261129/bundle.txt) |

Red checks are pre-existing baseline facts; this phase did not fix them:
- `agent_config::tests::reading_everything_on_open_is_fast` failed in the `kelpie` lib tests: first pass 996.0 ms, best of five 323.7 ms. The failing assertion prints the best time at `app/src-tauri/src/agent_config/tests.rs:811`. Because the command stopped there, the same package set was rerun with `--no-fail-fast` only to collect the other crates' baseline counts.

## Rust build warnings

| Metric | Count | Counting method |
| --- | ---: | --- |
| `warning:` lines | 11 | `grep -c '^warning:'` |
| Cargo per-target summary lines | 3 | lines matching `generated N warning(s)` |
| Warning instances | 8 | warning lines minus Cargo summary lines |

## Rust tests

The prescribed three-package command stopped after the pre-existing `kelpie` test failure below. It was then rerun as the same package set with cargo's `--no-fail-fast`, using the same cargo environment, so every crate's count is recorded; both raw files are linked with the artifacts.

| Crate | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| `kelpie` | 367 | 1 | 6 |
| `kelpie-proto` | 60 | 0 | 2 |
| `kelpied` | 1500 | 0 | 3 |

## Frontend checks

| Command | Exit status |
| --- | ---: |
| `pnpm install --frozen-lockfile --offline` | 0 |
| `pnpm typecheck` | 0 |
| `pnpm test` | 0 |
| `pnpm i18n:check` | 0 |

| Vitest files passed / failed / total | Vitest tests passed / failed / total |
| --- | --- |
| 134 / 0 / 134 | 2354 / 0 / 2354 |

## Bundle size

Measured with the prescribed perf-gate command; `--out` was added only so the JSON report lands beside the other raw artifacts. `scripts/perf/baseline.json` was not modified.

| Metric | Value |
| --- | ---: |
| Entry gzip | 310.85 KB |
| Lazy chunks | 269 |
| Lazy chunks total gzip | 2009.15 KB |

Largest lazy chunks as reported by `perf_gate.py`:

| Chunk | gzip KB |
| --- | ---: |
| `chunk-FOHPRMQF-DD4dKubD.js` | 143.15 |
| `terminal-host-Dth95xMs.js` | 141.4 |
| `cytoscape.esm-BegBNzOV.js` | 137.75 |
| `i18n-DG9hPa_9.js` | 134.45 |
| `katex-DJhrJSbw.js` | 77.43 |

## Top-30 file-size table

| Non-test lines | Total lines | File |
| ---: | ---: | --- |
| 2129 | 2129 | `app/src\lib\store.ts` |
| 1853 | 2498 | `crates\kelpied\src\files\queue.rs` |
| 1728 | 1728 | `crates\kelpied\src\daemon\sub_rpc\tests.rs` |
| 1689 | 1689 | `crates\kelpied\src\checkpoints\tests.rs` |
| 1591 | 2306 | `crates\kelpied\src\session.rs` |
| 1562 | 1751 | `app/src-tauri/src\browser\agent.rs` |
| 1557 | 1559 | `crates\kelpied\src\automations.rs` |
| 1519 | 1884 | `crates\kelpied\src\mobile\relay.rs` |
| 1481 | 8818 | `crates\kelpied\src\mobile.rs` |
| 1443 | 1443 | `crates\kelpied\src\mobile\tests\lock.rs` |
| 1323 | 1323 | `app/src\chat\chat-model.ts` |
| 1315 | 1345 | `crates\kelpied\src\notify.rs` |
| 1273 | 1273 | `app/src-tauri/src\agent_config\tests.rs` |
| 1260 | 1260 | `crates\kelpied\src\notify\destinations\tests.rs` |
| 1231 | 1231 | `crates\kelpied\src\screen\tests.rs` |
| 1207 | 1207 | `crates\kelpied\src\automations\tests.rs` |
| 1197 | 1199 | `app/src-tauri/src\git_finish.rs` |
| 1161 | 1163 | `crates\kelpied\src\screen.rs` |
| 1132 | 1132 | `app/src\components\settings\mobile-settings.tsx` |
| 1092 | 1772 | `crates\kelpie-screen\src\control.rs` |
| 1080 | 1712 | `crates\kelpied\src\subs.rs` |
| 1060 | 1060 | `app/src\lib\spec-index.test.ts` |
| 1011 | 1162 | `app/src-tauri/src\ssh_hosts.rs` |
| 1005 | 1007 | `app/src-tauri/src\session_export.rs` |
| 984 | 1293 | `app/src-tauri/src\browser\takeover.rs` |
| 959 | 959 | `crates\kelpied\src\mobile\tests\relay.rs` |
| 914 | 914 | `crates\kelpied\src\notify\telegram_poll\tests.rs` |
| 904 | 906 | `crates\kelpied\src\notify\telegram_poll.rs` |
| 903 | 903 | `app/src\components\hosts-page.tsx` |
| 897 | 897 | `app/src\lib\config-transfer.ts` |

Raw table: [size-table.txt](./refactor-baseline-261129/size-table.txt).

## Dead-code inputs

### knip

| Category | Count |
| --- | ---: |
| Unused files | 2 |
| Unused dependencies | 1 |
| Unused exports | 69 |
| Unused exported types | 17 |
| **Total listed findings** | **89** |

Raw output: [knip.txt](./refactor-baseline-261129/knip.txt). knip findings are inputs for phase 7 only; entry-point false positives remain possible.

### cargo machete

| Metric | Count |
| --- | ---: |
| Crates/manifests with reported unused dependencies | 3 |
| Reported unused dependencies | 5 |

Raw output: [machete.txt](./refactor-baseline-261129/machete.txt).

## Duplicate-pattern totals

| Pattern | Total `rg -c` count |
| --- | ---: |
| `0x0800_0000` | 30 |
| `UNIX_EPOCH` | 43 |
| `fn home()` | 4 |
| `const sleep` | 8 |
| `class="overlay"` | 16 |
| `map_err(|e| e.to_string())` | 37 |
| `type Res<T>` | 4 |

Counts are fixed-string `rg -c` sums over `crates/`, `app/src/`, `app/src-tauri/src/` and `app/phone/src/`; per-file lines are in [patterns.txt](./refactor-baseline-261129/patterns.txt).

## Raw artifacts

- [cargo-build-warnings.txt](./refactor-baseline-261129/cargo-build-warnings.txt)
- [cargo-test.txt](./refactor-baseline-261129/cargo-test.txt)
- [cargo-test-all.txt](./refactor-baseline-261129/cargo-test-all.txt)
- [frontend.txt](./refactor-baseline-261129/frontend.txt)
- [bundle.txt](./refactor-baseline-261129/bundle.txt)
- [perf-refactor-baseline.json](./refactor-baseline-261129/perf-refactor-baseline.json)
- [knip.txt](./refactor-baseline-261129/knip.txt)
- [knip-stderr.txt](./refactor-baseline-261129/knip-stderr.txt)
- [machete.txt](./refactor-baseline-261129/machete.txt)
- [patterns.txt](./refactor-baseline-261129/patterns.txt)
- [size-table.txt](./refactor-baseline-261129/size-table.txt)
