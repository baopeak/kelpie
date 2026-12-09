// Revealing a file or folder in the project's tree: the panel opens, every ancestor expands, the
// row is selected and scrolled into view. The tree registers itself per project when mounted;
// whoever asks (a Ctrl/Cmd-clicked folder link, Go to File, a chat reply) only names the path.
import { store } from "./store";

type Reveal = (rel: string) => Promise<void> | void;

const apis = new Map<string, Reveal>();

/** The tree of `projectId` is mounted; the disposer goes with its unmount. */
export function registerTreeReveal(projectId: string, reveal: Reveal): () => void {
  apis.set(projectId, reveal);
  return () => {
    if (apis.get(projectId) === reveal) apis.delete(projectId);
  };
}

/** `rel` (project-relative, a folder without trailing slash) in the explorer's tree. */
export async function revealInTree(projectId: string, rel: string): Promise<void> {
  store.showRightPanel("files");
  // The panel may have been hidden: the tree mounts right after the state update.
  for (let i = 0; i < 40; i++) {
    const reveal = apis.get(projectId);
    if (reveal) {
      await reveal(rel.replace(/\/+$/, ""));
      return;
    }
    await new Promise((r) => setTimeout(r, 50));
  }
}
