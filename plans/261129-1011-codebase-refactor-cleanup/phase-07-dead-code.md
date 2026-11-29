---
phase: 7
title: "Dead code, dependencies and stray files"
status: pending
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
- [ ] knip reports no unused files or exports except the ones documented as kept.
- [ ] `cargo machete` reports nothing.
- [ ] Full gate green (see phase 8).

## Risk Assessment
- Code reached only from the phone bundle, a worker, an e2e-only Tauri command or a `cfg(target_os)` branch looks dead on one platform. Signal: knip/machete flag it, but `rg` finds a string reference or a `cfg` gate. Response: keep it; when the reason is not obvious, add a one-line comment that says who uses it.
