// Ephemeral Quick Peek overlay: opens any file (media, PDF, code, office, archive, hex, subtitle,
// JSON/JSONL, SQLite) without creating a tab, supports ←/→ cycling through sibling files in the
// same folder, and returns keyboard focus directly to the coding CLI on Esc.
import { Show, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import * as ipc from "../lib/ipc";
import { t } from "../lib/i18n";
import { isOutsideFile, outsideParts } from "../lib/outside-file";
import { basename, isMac } from "../lib/platform";
import { closeQuickPeek, quickPeekTarget } from "../lib/quick-peek-state";
import { isRemote } from "../lib/remote";
import { store } from "../lib/store";
import type { DirEntry } from "../lib/types";
import { FileViewer } from "./file-viewer";
import { Icon } from "./icons";
import { Modal } from "./modal";

function parentFolder(rel: string): string {
  const clean = rel.replace(/\\/g, "/");
  const idx = clean.lastIndexOf("/");
  return idx > 0 ? clean.slice(0, idx) : "";
}

export function QuickPeekModal() {
  const target = quickPeekTarget;
  const [siblings, setSiblings] = createSignal<string[]>([]);
  const [currentPath, setCurrentPath] = createSignal<string>("");

  createEffect(() => {
    const tgt = target();
    if (!tgt) {
      setSiblings([]);
      setCurrentPath("");
      return;
    }
    setCurrentPath(tgt.path);
    const outside = isOutsideFile(tgt.path) && !isRemote(tgt.project);
    const root = outside ? outsideParts(tgt.path).root : tgt.project.path;
    const dir = outside ? "" : parentFolder(tgt.path);
    let cancelled = false;
    void ipc
      .listDir(root, dir)
      .then((entries: DirEntry[]) => {
        if (cancelled) return;
        const files = entries
          .filter((e) => !e.is_dir)
          .map((e) => (outside ? `${root}/${e.name}` : e.path));
        setSiblings(files);
      })
      .catch(() => {
        if (!cancelled) setSiblings([]);
      });
    onCleanup(() => {
      cancelled = true;
    });
  });

  const siblingIndex = createMemo(() => {
    const cur = currentPath().replace(/\\/g, "/");
    return siblings().findIndex((p) => p.replace(/\\/g, "/") === cur);
  });

  const stepSibling = (delta: -1 | 1) => {
    const list = siblings();
    const idx = siblingIndex();
    if (list.length < 2 || idx < 0) return;
    const next = list[(idx + delta + list.length) % list.length];
    setCurrentPath(next);
  };

  const openInTab = () => {
    const tgt = target();
    const path = currentPath();
    if (!tgt || !path) return;
    const realProject = store.state.projects.find((p) => p.id === tgt.project.id) ?? store.activeProject();
    closeQuickPeek();
    if (realProject) {
      store.openFile(realProject.id, path, { line: tgt.line, pin: true });
    }
  };

  const reveal = () => {
    const tgt = target();
    const path = currentPath();
    if (!tgt || !path || isRemote(tgt.project)) return;
    const outside = isOutsideFile(path);
    const root = outside ? outsideParts(path).root : tgt.project.path;
    const rel = outside ? outsideParts(path).name : path;
    void ipc.revealEntry(root, rel).catch((e) => store.notify(String(e)));
  };

  const openDefault = () => {
    const tgt = target();
    const path = currentPath();
    if (!tgt || !path || isRemote(tgt.project)) return;
    const outside = isOutsideFile(path);
    const root = outside ? outsideParts(path).root : tgt.project.path;
    const rel = outside ? outsideParts(path).name : path;
    void ipc.fileOpenDefault(root, rel).catch((e) => store.notify(String(e)));
  };

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!target()) return;
      const tag = (e.target as HTMLElement | null)?.tagName;
      const editing = tag === "INPUT" || tag === "TEXTAREA" || (e.target as HTMLElement | null)?.isContentEditable;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeQuickPeek();
        return;
      }
      if (editing) return;
      if (e.key === "ArrowLeft" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (siblings().length > 1) {
          e.preventDefault();
          stepSibling(-1);
        }
      } else if (e.key === "ArrowRight" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (siblings().length > 1) {
          e.preventDefault();
          stepSibling(1);
        }
      } else if (e.key === "Enter" && e.altKey) {
        e.preventDefault();
        openDefault();
      } else if (e.key === "Enter" && e.shiftKey) {
        e.preventDefault();
        reveal();
      } else if (e.key === "Enter" && !e.ctrlKey && !e.metaKey) {
        e.preventDefault();
        openInTab();
      }
    };
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => window.removeEventListener("keydown", onKey, true));
  });

  return (
    <Show when={target()}>
      {(tgt) => (
        <Modal onClose={closeQuickPeek} escapeCloses={false} boxClass="quick-peek-modal">
          <div class="quick-peek-head">
            <div class="quick-peek-title">
              <span class="quick-peek-badge">{t("Quick Peek")}</span>
              <strong title={currentPath()}>{basename(currentPath())}</strong>
              <span class="quick-peek-path" title={currentPath()}>{currentPath()}</span>
            </div>
            <div class="quick-peek-actions">
              <Show when={siblings().length > 1 && siblingIndex() >= 0}>
                <button type="button" class="icon-btn" title={t("Previous file in folder (←)")} onClick={() => stepSibling(-1)}>
                  <Icon name="left" size={14} />
                </button>
                <span class="quick-peek-counter">
                  {siblingIndex() + 1} / {siblings().length}
                </span>
                <button type="button" class="icon-btn" title={t("Next file in folder (→)")} onClick={() => stepSibling(1)}>
                  <Icon name="right" size={14} />
                </button>
              </Show>
              <Show when={!isRemote(tgt().project)}>
                <button type="button" class="btn-subtle" title={t("Open with default app") + " (Alt+Enter)"} onClick={openDefault}>
                  <Icon name="external" size={12} /> {t("Open App")}
                </button>
                <button type="button" class="btn-subtle" title={(isMac ? t("Reveal in Finder") : t("Reveal in Explorer")) + " (Shift+Enter)"} onClick={reveal}>
                  <Icon name="folder" size={12} /> {t("Reveal")}
                </button>
              </Show>
              <button type="button" class="btn-subtle" title={t("Open in Tab") + " (Enter)"} onClick={openInTab}>
                <Icon name="files" size={12} /> {t("Open in Tab")}
              </button>
              <button type="button" class="icon-btn" title={t("Close") + " (Esc)"} onClick={closeQuickPeek}>
                <Icon name="close" size={14} />
              </button>
            </div>
          </div>
          <div class="quick-peek-body">
            <Show when={currentPath()} keyed>
              {(path) => (
                <FileViewer
                  project={tgt().project}
                  path={path}
                  line={path === tgt().path ? tgt().line : undefined}
                  focused={true}
                />
              )}
            </Show>
          </div>
        </Modal>
      )}
    </Show>
  );
}
