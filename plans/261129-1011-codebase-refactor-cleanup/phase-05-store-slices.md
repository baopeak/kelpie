---
phase: 5
title: "Split store.ts into slices"
status: completed
priority: P2
effort: "1 PR (one commit per slice)"
dependencies: [4]
---

# Phase 5: Split `store.ts` into slices

## Overview
`app/src/lib/store.ts` (2,129 lines) is one `createAppStore()` closure with 13 sections marked `// ---------- … ----------`. This phase moves each section into its own module under `app/src/lib/store/` and keeps the exported `store` object exactly as it is, so no caller changes.

## Requirements
- Functional: the `store` API (every property returned at the end of `createAppStore`) is unchanged; the `app-state.json` format and its migration are unchanged.
- Non-functional: same reactive behaviour, with one `createRoot`, the same `createStore`, and no new effect or memo.

## Architecture
```ts
// app/src/lib/store/context.ts
export interface StoreCtx {
  state: AppState;
  setState: SetStoreFunction<AppState>;
  // shared internals used by more than one slice (persist, sessions map, …),
  // listed when the split shows which ones cross section borders
}

// app/src/lib/store/inbox.ts
export function createInbox(ctx: StoreCtx) { /* the inbox section, unchanged */ return { … }; }
```
`createAppStore()` builds `ctx` once, calls each `createX(ctx)` in the order the sections run today, and returns `{ ...persistence, ...sessions, ...inbox, … }`.

| Section today (line in `store.ts`) | Slice module |
| --- | --- |
| persistence (111) | `store/persistence.ts` |
| recents and git summaries (150) | `store/recents.ts` |
| sessions, their order, sub-sessions (305, 323, 362) | `store/sessions.ts` |
| inbox (471) | `store/inbox.ts` |
| projects and workspaces (704) | `store/projects.ts` |
| review notes (821) | `store/review-notes.ts` |
| composer prompt history (922) | `store/prompt-history.ts` |
| tabs, panes, grids, saved layouts, sub-session family in a pane (1007, 1151, 1517) | `store/layout.ts` (split in two if it is still above ~700 lines) |
| hibernation, resume (1776, 1840) | `store/hibernation.ts` |
| floating terminal (1930) | `store/floating.ts` |
| boot (2006) | stays in `store.ts` |

## Related Code Files
- Create: `app/src/lib/store/*.ts`
- Modify: `app/src/lib/store.ts`
- Unchanged: every importer of `./store` / `../lib/store`.

## Implementation Steps
1. Read the closure and list the variables each section uses from the others; those become `StoreCtx` members. If one section needs another's function, pass the slice result in, never a module-level import cycle.
2. Move one section per commit, in the order of the table, running `pnpm exec vitest run src/lib/store-*.test.ts` after each.
3. Keep `export const store = createRoot(createAppStore);` and `export { defaultSettings };` in `store.ts`.

## Success Criteria
- [x] `store.ts` is under ~400 lines; no slice above ~700.
- [x] `git diff` of importers outside `lib/store*` is empty.
- [x] `pnpm typecheck && pnpm test && pnpm build` are green.
- [ ] The layout and session e2e scenarios pass (`scripts/e2e/phase1.py`, `split_picker.py`, and the ones that `rg -l "tab|pane" scripts/e2e` lists). Deferred: this machine cannot run the GUI/e2e app; run them in the final gate on a GUI-capable machine.

## Risk Assessment
- A section reads a `let` variable that another section reassigns. Signal: the move needs the variable in two modules. Response: the variable moves into `StoreCtx` as a property (or a getter/setter pair), not into a module-level `let`.
- Evaluation order matters: a section calls a function of a later section during construction. Signal: `undefined is not a function` at boot in tests. Response: keep the current order of `createX` calls and pass late functions as callbacks.

## Completion notes

Completed in the `refactor/codebase-cleanup` branch. `store.ts` is 236 lines; the largest slice is `layout.ts` at 527 lines. The combined layout section would have been over the ~700-line guide, so it is split on the existing section border into `layout.ts` (tabs, panes, grids and saved layouts) and `layout-family.ts` (sub-session family panes and the pane/settings operations in that section). Boot and the single `createRoot`/`createStore` construction remain in `store.ts`.

The exported store still has the same 136 keys in the same order. A type-level comparison against the pre-split store found no `any` or widened property types; remaining type-string differences are only fully qualified import spellings and the shared type aliases used by the slice context. Frontend verification passed with 135 test files / 2,358 tests, desktop and phone production builds, and `pnpm i18n:check`. Importers outside `store.ts` and `store/` are unchanged since `86617716` (the user’s Modal Escape fix); the nominally wider diff since `fa2bdf25` contains only that pre-existing commit.

Cross-slice functions are wired through fully typed callbacks on `StoreCtx.deps`, filled in the original construction order; this avoids module-level import cycles and handles the original forward references without an index-typed `any`. The two mutable values crossing section borders are `persistBlocked` and `closingFromPane`, both held on `StoreCtx` rather than in module-level variables. GUI layout/session e2e remains deferred as noted above.
