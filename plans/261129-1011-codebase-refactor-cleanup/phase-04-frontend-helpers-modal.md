---
phase: 4
title: "Frontend shared helpers and <Modal>"
status: completed
priority: P1
effort: "2 PRs (helpers; Modal)"
dependencies: [1]
---

# Phase 4: Frontend shared helpers and `<Modal>`

## Overview
Small helpers in the frontend are written again in each module that needs them, and 19 dialogs hand-write the same overlay. This phase gives the helpers one home in the existing `lib/platform.ts` and `lib/i18n.ts`, and adds one `Modal` component that every dialog uses.

## Requirements
- Functional: no visible change, with two named exceptions:
  1. errors in `lib/finish.ts` and `settings/mobile-settings.tsx` go through `i18n.errorText`, which also translates known backend messages in Vietnamese (today those two strip `Error: ` only);
  2. if step 1 of PR B confirms that a browser pane paints over some dialog, `Modal` fixes that by registering with `lib/overlays.ts`.
- Non-functional: the phone bundle keeps building (`pnpm build:phone`); `app/phone/src` files that import desktop modules by path must keep resolving.

## Architecture

### PR A: helpers
| Helper | Canonical home | Copies to remove |
| --- | --- | --- |
| `sleep(ms)` | `lib/platform.ts` | `lib/worktrees.ts`, `lib/takeover.ts`, `lib/agent-actions.ts`, `lib/quick-commands.ts`, `chat/mode-switch.ts` |
| `basename(p)` | `lib/platform.ts` (exists) | `chat/tool-view.ts` (identical: re-export from platform so its importers keep working), `lib/file-pane.ts::baseName` (differs only for a root-only path such as `/`; check its callers, then switch), `chat/chat-model.ts::fileName` (does not strip a trailing slash; switch only if no caller passes a folder path) |
| `utf8Bytes(text)` | `lib/platform.ts` | `lib/mentions.ts`, `lib/phone-launch.ts`, `phone/src/chat-send.ts` (the phone may import it from `../../src/lib/platform` only if that module has no Tauri import; otherwise keep the phone copy) |
| `errorText(e)` | `lib/i18n.ts` (exists) | `lib/finish.ts`, `settings/mobile-settings.tsx`, `hosts-page.tsx::errText`. `theme-editor.tsx::errText` reads `.message` from its own error class and stays. |
| `formatDuration` (3 different outputs) | rename only, no merge | `i18n.formatDuration` becomes `formatTimeLeft`, `run-compare.formatDuration` becomes `formatElapsedPadded`, `chat/agent-runs.formatDuration` becomes `formatElapsed`. |

Tests first: `lib/platform.test.ts` pins `basename` (Windows and POSIX paths, a trailing slash, a root), `sleep` (fake timers) and `utf8Bytes` (ASCII, Vietnamese, emoji).

### PR B: `Modal`
`app/src/components/modal.tsx`:

```tsx
export function Modal(props: {
  /** Classes of the dialog box, added after "modal". */
  class?: string;
  /** Classes of the overlay, added after "overlay". */
  overlayClass?: string;
  onClose: () => void;
  /** False while the dialog must not close (a running update, a save in flight). */
  canClose?: () => boolean;
  /** Close on a click on the backdrop (default true). */
  backdropCloses?: boolean;
  /** Extra attributes kept by e2e selectors, such as data-close-dialog. */
  ref?: (el: HTMLDivElement) => void;
  children: JSX.Element;
}): JSX.Element
```

Behaviour: an `Escape` key on the dialog box and a `pointerdown` on the backdrop itself call `onClose` when `canClose()` allows; on mount it calls `setCovering(key, true)` with a per-instance key from `uid()` and clears it on cleanup, so a browser pane always hides while any dialog is open. Focus handling stays in each dialog (the dialogs focus different fields today).

## Related Code Files
- Create: `app/src/components/modal.tsx`, `app/src/lib/platform.test.ts`
- Modify (PR A): the files in the helper table.
- Modify (PR B): `finish-dialog.tsx`, `files/permissions-dialog.tsx`, `files/conflict-dialog.tsx`, `close-dialog.tsx`, `worktree-dialog.tsx`, `update-dialog.tsx`, `turn-timeline.tsx`, `bookmarks-panel.tsx`, `try-dialog.tsx`, `agent-map.tsx`, `theme-editor.tsx`, `palette.tsx`, `new-session-menu.tsx`, `image-lightbox.tsx`, `settings/mobile-settings.tsx`, `root-user-dialog.tsx`, `review-with-dialog.tsx`, `remote-dialog.tsx`, `quick-answer.tsx`.

## Implementation Steps
1. PR A: write the tests, add the helpers, switch the callers module by module, and delete the copies.
2. PR B, step 1 (check the hypothesis): with a browser pane open, open each dialog that is not mounted through `store.overlay()` (`root-user-dialog`, `files/conflict-dialog`, `files/permissions-dialog`, `palette`) and note whether the page paints over it. Record the result in the PR.
3. Add `Modal`; migrate the dialogs one per commit, keeping their class names and `data-*` attributes so CSS and e2e selectors still match.
4. Run the e2e scenarios that open dialogs (`scripts/e2e/confirm_dialogs.py` and the scenarios that grep for `.overlay`/`.modal` selectors: `rg -l "overlay|modal" scripts/e2e`).

## Completion notes
- The GUI browser-pane painting check in step 2 was not run: this machine cannot run the GUI app. `Modal` registers `setCovering` with a per-instance key regardless, so every migrated dialog hides browser panes while open under the documented `lib/overlays.ts` contract.
- Escape is handled by one document-level listener per `Modal`, acting only for the top-most open modal. Dialogs that already had capture-phase keyboard handling, or no Escape close at all, keep that behavior through `escapeCloses={false}`; inner key handlers that do more than close stay in their dialogs.
- `image-lightbox` intentionally keeps its hand-written overlay: its stage, caption and close button are direct children of the overlay, and clicks outside the caption close it, a structure the shared two-element Modal cannot express without changing the DOM. The file carries a comment saying so.

## Success Criteria
- [x] `rg -n 'class="overlay' app/src/components` matches only `modal.tsx` (and non-modal overlays, if any, each with a comment that says why).
- [x] `rg -n "const sleep|const errText|const bytes = " app/src` finds none outside `platform.ts`/`i18n.ts` (the theme-editor exception aside).
- [ ] `pnpm typecheck && pnpm test && pnpm i18n:check && pnpm build && pnpm build:phone` are green; the dialog e2e scenarios pass. The frontend chain is green; the GUI/dialog e2e scenarios were not run on this machine and remain for the final gate.

## Risk Assessment
- A dialog relied on `Escape` bubbling from an inner field (the composer inside `quick-answer`). Signal: `Escape` in a field closes the dialog where it used to clear the field. Response: the inner handler calls `stopPropagation`, as it must already do today if it works.
- `setCovering` for every dialog hides a browser pane where it used to stay visible behind a small dialog. Signal: a user-visible change in the e2e screenshots. Response: this is the documented contract in `lib/overlays.ts` (anything that could overlap a pane must register); keep it.
