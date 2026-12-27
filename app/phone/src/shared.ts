// What Android's Share sheet handed to Kelpie (`share_target` in the manifest): files, a link or text. The service worker takes the request and
// keeps what came with it (sw.ts), the app opens on it, the person picks the session, and it goes into that session's box like a file picked there.
// Nothing is sent to an agent by itself. It is kept until it has reached the computer or the person lets it go, so a locked or offline app loses nothing.
import { createSignal } from "solid-js";

/** The names here are the worker's too: it can import nothing. */
const SHARED = "kelpie-shared";
const META = "/shared/meta";

export interface Shared { text: string; files: File[] }
interface Meta { text: string; files: { at: string; name: string; type: string }[] }

/** What waits for a session to be picked. */
export const [shared, setShared] = createSignal<Shared | null>(null);
/** The files on their way into the box of session `id`. */
export const [sharedFor, setSharedFor] = createSignal<{ id: string; files: File[] } | null>(null);

export async function readShared(store: Pick<CacheStorage, "open"> | undefined = globalThis.caches): Promise<Shared | null> {
  try {
    const cache = await store!.open(SHARED);
    const meta = (await (await cache.match(META))?.json()) as Meta | undefined;
    if (!meta) return null;
    const files: File[] = [];
    for (const f of meta.files) {
      const kept = await cache.match(f.at);
      if (kept) files.push(new File([await kept.blob()], f.name, { type: f.type }));
    }
    return meta.text || files.length ? { text: meta.text, files } : null;
  } catch {
    return null;
  }
}

export async function dropShared(): Promise<void> {
  setShared(null);
  await globalThis.caches?.delete(SHARED).catch(() => false);
}

/** On opening the page: what was shared, asked about once, and the address without the mark the worker put there. */
export async function lookForShared(): Promise<void> {
  if (new URLSearchParams(location.search).has("shared")) history.replaceState(history.state, "", location.pathname + location.hash);
  setShared(await readShared());
}
