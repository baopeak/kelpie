---
phase: 5
title: "Split store.ts into slices"
status: pending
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
- [ ] `store.ts` is under ~400 lines; no slice above ~700.
- [ ] `git diff` of importers outside `lib/store*` is empty.
- [ ] `pnpm typecheck && pnpm test && pnpm build` are green; the layout and session e2e scenarios pass (`scripts/e2e/phase1.py`, `split_picker.py`, and the ones that `rg -l "tab|pane" scripts/e2e` lists).

## Risk Assessment
- A section reads a `let` variable that another section reassigns. Signal: the move needs the variable in two modules. Response: the variable moves into `StoreCtx` as a property (or a getter/setter pair), not into a module-level `let`.
- Evaluation order matters: a section calls a function of a later section during construction. Signal: `undefined is not a function` at boot in tests. Response: keep the current order of `createX` calls and pass late functions as callbacks.
