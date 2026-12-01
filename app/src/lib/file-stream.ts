// The kelpie-file byte stream: a URL the viewer can point a media element or frame at, one token per open file.
import { convertFileSrc } from "@tauri-apps/api/core";
import { fileStreamClose, fileStreamOpen } from "./ipc";
import type { Project } from "./types";

/** Opens `path` of `project` for streaming: the URL for the element, the size and mime the daemon saw, and `close`
 *  for unmount or a file switch. */
export async function openStream(project: Project, path: string): Promise<{ url: string; size: number; mime: string; close: () => void }> {
  const opened = await fileStreamOpen(project.path, path);
  return {
    url: convertFileSrc(opened.token, "kelpie-file"),
    size: opened.size,
    mime: opened.mime,
    close: () => void fileStreamClose(opened.token).catch(() => {}),
  };
}
