// Opens what the transcript or terminal names. Agent output is untrusted: a file goes to Kelpie's own viewer only,
// by a path relative to the project, or read-only by its absolute path for a local file outside it, and nothing is
// ever handed to the OS to launch automatically.
import { openUrl } from "@tauri-apps/plugin-opener";
import { type FileRef, parseChatLink, projectRelative } from "../chat/chat-links";
import { openContextMenu } from "./context-menu";
import { basename } from "../chat/tool-view";
import { setQuickOpenPrefill } from "../lib/file-finder";
import { t } from "../lib/i18n";
import * as ipc from "../lib/ipc";
import { drivePath, isOutsideFile, normalized, outsideParts } from "../lib/outside-file";
import { openQuickPeek } from "../lib/quick-peek-state";
import { isRemote } from "../lib/remote";
import { store } from "../lib/store";
import { revealInTree } from "../lib/tree-reveal";
import type { Project } from "../lib/types";

const isRooted = (path: string) => /^([a-zA-Z]:|[\\/])/.test(path);

/** `rel` joined to the folder `cwd`, with `.` and `..` worked out (by name only; the result is then placed in or out of the project). */
const underFolder = (cwd: string, rel: string) => normalized(`${cwd}/${rel}`);

/** Where `ref` is in the project, relative to its folder (with `isDir` when it is a folder); or, for a local file outside a local
 *  project, its absolute path (shown read-only); or why it cannot be named. The native resolver stats the absolute path, then the
 *  path under `cwd` (the folder the text was written in), then under the project root — all of which reach git-ignored and
 *  not-yet-indexed paths — and last tries the index by suffix (including non-noise git-ignored files when tracked has no hits). */
export async function resolveChatFile(project: Project, ref: FileRef, cwd?: string): Promise<{ rel: string; isDir?: boolean } | { abs: string } | { choices: string[] } | { error: string }> {
  // A Git Bash path (`/d/w/a.ts`, as agents running in it print) names a drive on this computer.
  const path = isRemote(project) ? ref.path : drivePath(ref.path);
  const hit = await ipc.pathResolve(project.path, cwd, [ref.path]).then((r) => r[0], () => null);
  if (hit) return { rel: hit.rel, isDir: hit.is_dir };
  const fromCwd = cwd && !isRooted(path) ? projectRelative(project, underFolder(cwd, path)) : null;
  const rel = projectRelative(project, path);
  const tries = [...new Set([fromCwd, rel].filter((p): p is string => p !== null))];
  if (!tries.length) return outside(project, path, ref.path, cwd);
  const name = basename(tries[0].replace(/[\\/]+$/, ""));
  let hits = await ipc.quickOpen(project.path, name, 50).catch(() => []);
  let exactHits = hits.filter((h) => !h.is_dir && basename(h.path) === name);
  if (!exactHits.length && !isRemote(project)) {
    hits = await ipc.quickOpen(project.path, name, 50, false, { includeIgnored: true, withMeta: true }).catch(() => []);
    exactHits = hits.filter((h) => !h.is_dir && basename(h.path) === name);
  }
  const exact = exactHits
    .map((h) => ({ rel: projectRelative(project, h.path), mtime: h.mtime }))
    .filter((x): x is { rel: string; mtime: number | undefined } => x.rel !== null);
  if (!exact.length) return { error: t("File not found: {path}", { path: ref.path }) };
  // The name was often written relative to a subfolder the agent worked in (`package\x.md` for `content/items/…/package/x.md`):
  // the hit whose path ends with what was named, by whole segments, is the one meant.
  const named = (isRooted(path) ? name : path).replace(/\\/g, "/").replace(/^(\.\/)+/, "");
  const suffix = exact.filter((p) => p.rel === named || p.rel.endsWith(`/${named}`));
  if (suffix.length === 1) return { rel: suffix[0].rel };
  if (exact.length === 1) return { rel: exact[0].rel };
  // Within each group the newest file comes first (the agent most likely wrote about the one it just made); a file whose time cannot be
  // read goes last, then shorter paths and the name decide.
  const times = new Map(
    await Promise.all(
      exact.map(async (p) => [p.rel, p.mtime ?? (await ipc.readFile(project.path, p.rel, 1).then((f) => f.mtime || 0, () => 0))] as const),
    ),
  );
  const suffixSet = new Set(suffix.map((s) => s.rel));
  const choices = [...exact]
    .map((x) => x.rel)
    .sort((a, b) => {
      const ai = suffixSet.has(a) ? 0 : 1;
      const bi = suffixSet.has(b) ? 0 : 1;
      return ai - bi || (times.get(b) ?? 0) - (times.get(a) ?? 0) || a.length - b.length || a.localeCompare(b);
    });
  return { choices: choices.slice(0, 10) };
}

/** `path` outside the project: its absolute path when it is a local file that exists, read by its folder and name. A network share, a
 *  drive-relative path (`D:a.ts`) and anything of a project on a host stay refused (`isOutsideFile`). `shown`: the path as it was named. */
async function outside(project: Project, path: string, shown: string, cwd?: string): Promise<{ abs: string } | { error: string }> {
  const refused = { error: t("{path} is outside this project", { path: shown }) };
  if (isRemote(project) || (isRooted(path) && !isOutsideFile(path))) return refused;
  const abs = isRooted(path) ? normalized(path) : underFolder(cwd ?? project.path, path);
  const { root, name } = outsideParts(abs);
  if (!isOutsideFile(abs) || !name) return refused;
  const exists = await ipc.readFile(root, name, 1).then(() => true, () => false);
  return exists ? { abs } : { error: t("File not found: {path}", { path: shown }) };
}

/** Opens `ref` in the viewer (or Quick Peek when `e?.altKey` or `opts?.peek` is set). A folder is revealed in the project's tree
 *  (Shift held: opened in the OS file manager). Several files of the name: the person picks at the spot clicked (`e`), or opens Go to File. */
export async function openChatFile(project: Project, ref: FileRef, onOpen?: () => void, cwd?: string, e?: MouseEvent, opts?: { peek?: boolean; pin?: boolean }) {
  const found = await resolveChatFile(project, ref, cwd);
  if ("error" in found) return store.notify(found.error);
  if ("rel" in found && found.isDir) {
    onOpen?.();
    if (e?.shiftKey && !isRemote(project)) return void ipc.openEntry(project.path, found.rel).catch((err) => store.notify(String(err)));
    return void revealInTree(project.id, found.rel);
  }
  if ("choices" in found) {
    if (!e) {
      if (typeof store.setOverlay === "function") {
        onOpen?.();
        setQuickOpenPrefill({ query: basename(ref.path.replace(/\\/g, "/")), scope: "project", includeIgnored: true });
        store.setOverlay("quickopen");
        return;
      }
      return store.notify(t("{n} files named {name}", { n: found.choices.length, name: basename(ref.path.replace(/\\/g, "/")) }));
    }
    return openContextMenu(e, found.choices.map((rel) => ({
      label: rel,
      run: () => {
        onOpen?.();
        void store.openFile(project.id, rel, { line: ref.line });
      },
    })));
  }
  onOpen?.();
  const targetPath = "abs" in found ? found.abs : found.rel;
  if (opts?.peek || e?.altKey) {
    openQuickPeek(project, targetPath, ref.line);
    return;
  }
  return store.openFile(project.id, targetPath, opts?.pin !== undefined ? { line: ref.line, pin: opts.pin } : { line: ref.line });
}

/** Opens an absolute local path when the session has no owning project (e.g. Floating Terminal). */
export async function openStandaloneLocalFile(ref: FileRef, e?: MouseEvent) {
  const path = drivePath(ref.path);
  if (!isRooted(path) || !isOutsideFile(path)) {
    store.notify(t("File not found: {path}", { path: ref.path }));
    return;
  }
  const abs = normalized(path);
  const { root, name } = outsideParts(abs);
  if (!name) return;
  const exists = await ipc.readFile(root, name, 1).then(() => true, () => false);
  if (!exists) {
    store.notify(t("File not found: {path}", { path: ref.path }));
    return;
  }
  const active = store.activeProject?.();
  if (active && !isRemote(active) && !e?.altKey) {
    return store.openFile(active.id, abs, { line: ref.line });
  }
  const synthetic: Project = { id: "__local__", name: basename(root) || root, path: root, color: "var(--accent)" };
  openQuickPeek(synthetic, abs, ref.line);
}

/** Follows a link from the transcript. Without a project, file links do nothing. */
export function openChatLink(href: string, project?: Project, onOpenFile?: () => void, e?: MouseEvent) {
  const link = parseChatLink(href);
  if (link.kind === "web") void openUrl(link.url);
  else if (link.kind === "file" && project) void openChatFile(project, link, onOpenFile, undefined, e);
}
