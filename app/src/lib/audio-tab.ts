// Ties the background audio to the tab it was opened from: once no tab shows the file any more, playback stops.
import { createEffect, createMemo } from "solid-js";
import { audioPlayer } from "./audio-player";
import { allPanes } from "./layout";
import { isOutsideFile, normalized } from "./outside-file";
import type { Project, Workspace } from "./types";

/** One name for a file, however its pane refers to it: relative to the project, or absolute when outside it. */
export function fileKey(root: string, path: string): string {
  return normalized(isOutsideFile(path) ? path : `${root}/${path}`);
}

interface OpenTabs {
  projects: Project[];
  workspaces: Record<string, Workspace>;
}

export function isFileOpen(state: OpenTabs, key: string): boolean {
  return state.projects.some((project) =>
    (state.workspaces[project.id]?.tabs ?? []).some((tab) =>
      allPanes(tab.root).some((pane) => pane.kind === "file" && !pane.rev && !!pane.path && fileKey(project.path, pane.path) === key),
    ),
  );
}

/** Watches the layout rather than the pane's unmount, which also happens on a plain tab switch. `peeking`: Quick Peek is
 *  open; what it plays has no tab, and stops when it closes. */
export function stopAudioWithItsTab(state: () => OpenTabs, peeking: () => boolean) {
  const source = createMemo(() => {
    const s = audioPlayer.state().source;
    return s && fileKey(s.project.path, s.path);
  });
  const track = createMemo(() => {
    const s = audioPlayer.state().track;
    return s && fileKey(s.project.path, s.path);
  });
  const orphaned = createMemo(() => {
    const keys = [source(), track()].filter((k): k is string => !!k);
    return keys.length > 0 && !peeking() && !keys.some((k) => isFileOpen(state(), k));
  });
  createEffect(() => {
    // Quick Peek's "open in tab" closes the overlay just before the tab appears: look again once that is done.
    if (orphaned()) queueMicrotask(() => orphaned() && audioPlayer.stopAudio());
  });
}
