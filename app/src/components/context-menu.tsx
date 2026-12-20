// App-wide context menu: one instance rendered by <App>, opened from anywhere.
import { For, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import { setCovering } from "../lib/overlays";

export type MenuItem = { label: string; run: () => void; danger?: boolean; hint?: string; disabled?: boolean; title?: string } | null;

const [menu, setMenu] = createSignal<{ x: number; y: number; items: MenuItem[] } | null>(null);

export function openContextMenuAt(x: number, y: number, items: MenuItem[]) {
  setMenu({ x, y, items });
}

export function openContextMenu(e: MouseEvent, items: MenuItem[]) {
  e.preventDefault();
  e.stopPropagation();
  setMenu({ x: e.clientX, y: e.clientY, items });
}

export function ContextMenuHost() {
  let menuEl: HTMLDivElement | undefined;
  const [pos, setPos] = createSignal<{ left: number; top: number } | null>(null);
  createEffect(() => {
    const m = menu();
    setCovering("context-menu", !!m);
    if (!m) return setPos(null);
    const estH = Math.min(window.innerHeight - 16, 30 * m.items.length + 12);
    setPos({
      left: Math.max(8, Math.min(m.x, window.innerWidth - 240)),
      top: Math.max(8, Math.min(m.y, window.innerHeight - estH - 8)),
    });
    queueMicrotask(() => {
      if (!menuEl) return;
      const r = menuEl.getBoundingClientRect();
      setPos({
        left: Math.max(8, Math.min(m.x, window.innerWidth - r.width - 8)),
        top: Math.max(8, Math.min(m.y, window.innerHeight - r.height - 8)),
      });
    });
  });
  onMount(() => {
    const close = () => setMenu(null);
    // Capture phase: a focused terminal would otherwise swallow Escape and pass it to the agent.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !menu()) return;
      e.preventDefault();
      e.stopPropagation();
      close();
    };
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", close);
    onCleanup(() => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", close);
    });
  });
  return (
    <Show when={menu()}>
      {(m) => (
        <div
          ref={menuEl}
          class="ctx-menu"
          style={{ left: `${pos()?.left ?? m().x}px`, top: `${pos()?.top ?? m().y}px` }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          <For each={m().items}>
            {(item) =>
              item ? (
                <div
                  class={`ctx-item${item.danger ? " danger" : ""}${item.disabled ? " disabled" : ""}`}
                  title={item.title}
                  onClick={() => {
                    if (item.disabled) return;
                    setMenu(null);
                    item.run();
                  }}
                >
                  <span>{item.label}</span>
                  <Show when={item.hint}><span class="kbd">{item.hint}</span></Show>
                </div>
              ) : (
                <div class="ctx-sep" />
              )
            }
          </For>
        </div>
      )}
    </Show>
  );
}
