import { type JSX, onCleanup, onMount } from "solid-js";
import { setCovering } from "../lib/overlays";
import { uid } from "../lib/platform";

const openModals: string[] = [];

type HtmlAttrs = JSX.HTMLAttributes<HTMLDivElement>;
type Attrs = HtmlAttrs & Record<string, unknown>;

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
  /** Ref of the dialog box. */
  ref?: (el: HTMLDivElement) => void;
  /** Close on Escape (default true). */
  escapeCloses?: boolean;
  /** Complete classes of the dialog box when it is not a "modal". */
  boxClass?: string;
  /** Extra attributes of the overlay element. */
  overlay?: Attrs;
  /** Extra attributes of the dialog box. */
  box?: Attrs;
  children: JSX.Element;
}): JSX.Element {
  const key = uid();
  const close = () => {
    if (props.canClose?.() ?? true) props.onClose();
  };

  onMount(() => {
    openModals.push(key);
    setCovering(key, true);
    const onKey = (e: KeyboardEvent) => {
      // A field inside that handles Escape itself stops it; Solid delegates its handlers to this same
      // document, so only `cancelBubble`, not the propagation itself, tells this listener.
      if (e.cancelBubble || e.key !== "Escape" || !(props.escapeCloses ?? true)) return;
      if (openModals[openModals.length - 1] === key) close();
    };
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("keydown", onKey);
      openModals.splice(openModals.indexOf(key), 1);
      setCovering(key, false);
    });
  });

  const overlayClasses = () => Object.fromEntries((props.overlayClass ?? "").split(/\s+/).filter(Boolean).map((c) => [c, true]));

  return (
    <div
      {...props.overlay}
      class="overlay"
      classList={overlayClasses()}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget && (props.backdropCloses ?? true)) close();
      }}
    >
      <div {...props.box} class={props.boxClass ?? ["modal", props.class].filter(Boolean).join(" ")} ref={props.ref}>
        {props.children}
      </div>
    </div>
  );
}
