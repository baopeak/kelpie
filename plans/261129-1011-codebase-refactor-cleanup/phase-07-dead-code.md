---
phase: 7
title: "Dead code, dependencies and stray files"
status: completed
priority: P3
effort: "1 PR"
dependencies: [2, 3, 4, 5, 6]
---

# Phase 7: Dead code, dependencies and stray files

## Overview
After the consolidation, remove what nothing uses any more: unused exports and files in the frontend, unused crate dependencies, `#[allow(dead_code)]` that hides real dead code, and CSS rules for removed markup.

## Requirements
- Functional: nothing reachable is removed; every removal has a reason in the PR (tool finding plus a manual check).
- Non-functional: lock files change only by the removal of unused dependencies (`pnpm install`, `cargo` update the locks; no version bumps).

## Completion status (2026-11-30)
The scan inputs were re-run after phases 2-6. The initial knip report had two unused files, one unused dependency, 69 unused exports and 17 unused exported types; the initial machete report had `keyring` in both `kelpie` and `kelpied`, `hyper` and `tower` in `kelpied`, and `serde_json` in `kelpie-rtc`. Raw reports are in `plans/reports/refactor-phase7-knip.txt` and `plans/reports/refactor-phase7-machete.txt`; final reports are beside them with `-final` in the name.

Removals made, each after a manual cross-tree check:
- Frontend exports: the unused-export findings were narrowed to module-private declarations or removed, including the dead leftovers `isStale`, `closeLayoutMenu`, `openRemoteDialog`, `commandCosts`, `pulsingSession` and `statusColor`. Tests and re-export users were checked before each change; `reportedState` stayed re-exported from `sidebar.tsx` because `status-bar.tsx` imports it there.
- Frontend dependency: the bare `codemirror` metapackage was removed. No bare `codemirror` import exists in the desktop app, phone bundle, Vite configs or scripts; the scoped `@codemirror/*` packages used by `src/lib/codemirror.ts` remain.
- Rust dead code: `Mobile::audit_entries`, `AuditLog::read`, the never-read `Ready::creator` field, `SeatStats`, free `by_seat` and `SubStats::by_seat` were removed. Tests now use `audit_of`, `read_of` and the production by-agent aggregation. The remaining deprecation warning was the compiler-renamed `AtomicU64::fetch_update`, changed to the identical `try_update` spelling; the test-only unnecessary `mut` in `screen/tests.rs` was also removed.
- Crate dependencies: direct `keyring` edges in `kelpie` and `kelpied`, `hyper` and `tower` in `kelpied`, and `serde_json` in `kelpie-rtc` were removed. `keyring` is actually implemented in `kelpie-proto` (including its Linux target backend), while `kelpied` and the Tauri crate call the proto helpers. `hyper` remains transitive through `hyper-util`; no direct `hyper::` or `tower::` use exists. `kelpie-rtc` has no `serde_json` use.
- CSS: `.sr-only` in `phone.css` and `.composer-hint` in `composer.css` had zero class, `classList`, template, phone or e2e references and were removed.

Kept findings and reasons:
- `src-tauri/src/browser_agent.js` and `src-tauri/src/browser_picker.js` remain knip unused-file findings, but both are embedded by Rust with `include_str!` (`browser.rs`; the agent engine is also embedded by `browser/agent.rs`).
- The seven remaining knip export findings are accessor halves of exported Solid signal/store tuples. `searchFolder`'s setter is used by `file-tree.tsx`. The setters in `agent-browser.ts`, `owed.ts`, `processes.ts`, `screen.ts`, `sub-sessions.ts` and `phone-state.ts` share one exported tuple declaration with their externally used getter or are part of `phone-state`'s symmetric accessor API; separating them would restructure working state modules rather than remove dead code.
- Dynamic CSS families were kept: `s-*`, `r-*`, `level-*`, `tier-*`, `pr-*`, `st-*`, `g-*` and `k-*` are composed in template strings; `xterm-viewport`, `xterm-scrollable-element` and scrollbar `vertical` are generated inside xterm; the Kip ear/eye selectors target class names inside raw SVG assets inlined by `brand.tsx`.
- All 32 `allow(dead_code)`/`allow(unused...)` sites were reviewed and kept. They are platform-gated Windows/macOS/Linux/Unix code, debug-only relay helpers, test-only helpers, or one deliberate state-machine assignment; none hid a dead item on every target.

Final scans: machete reports no unused dependencies. knip reports only the two embedded browser scripts and the seven tuple-accessor export halves listed above.

## Architecture
Inputs come from phase 1 (re-run now, since phases 2-6 changed the code):
- `pnpm dlx knip` from `app/`, with the entry points given on the command line: `src/main.tsx`, `phone/src/main.tsx`, `phone/src/sw.ts`, `src/lib/spec-worker.ts`, the Vite configs and `scripts/*.mjs`.
- `cargo machete` for unused dependencies.
- `rg -n "allow\(dead_code\)|allow\(unused" crates app/src-tauri` to review each allowance.
- CSS: selectors in `styles.css` and `components/*.css` whose class names no longer appear in any `.tsx`, nor in `scripts/e2e` selectors. Remove only selectors with zero matches in both.

## Related Code Files
- Modify/Delete: as found; listed in the PR description.

## Implementation Steps
1. Re-run the tools; triage each finding as dead, used dynamically (keep, and add a comment) or a false positive.
2. Remove dead code in one commit per area (frontend exports, frontend files, Rust allowances, crate dependencies, CSS).
3. The historical design assets were already removed with the plan (owner decision 2).

## Success Criteria
- [x] knip reports no unused files or exports except the ones documented as kept.
- [x] `cargo machete` reports nothing.
- [x] Full local gate green for this phase (frontend checks and builds, Cargo build/tests, bundle gate). GUI e2e remains part of the final phase gate.

## Risk Assessment
- Code reached only from the phone bundle, a worker, an e2e-only Tauri command or a `cfg(target_os)` branch looks dead on one platform. Signal: knip/machete flag it, but `rg` finds a string reference or a `cfg` gate. Response: keep it; when the reason is not obvious, add a one-line comment that says who uses it.
