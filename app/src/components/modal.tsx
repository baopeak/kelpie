import { type JSX, onCleanup, onMount } from "solid-js";
import { setCovering } from "../lib/overlays";
import { uid } from "../lib/platform";

const openModals: string[] = [];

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
  /** Extra attributes of the overlay element. */
  overlay?: JSX.HTMLAttributes<HTMLDivElement>;
  /** Extra attributes of the dialog box. */
  box?: JSX.HTMLAttributes<HTMLDivElement>;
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
      if (e.key === "Escape" && openModals[openModals.length - 1] === key) close();
    };
    document.addEventListener("keydown", onKey);
    onCleanup(() => {
      document.removeEventListener("keydown", onKey);
      openModals.splice(openModals.indexOf(key), 1);
      setCovering(key, false);
    });
  });

  return (
    <div
      {...props.overlay}
      class={`overlay ${props.overlayClass ?? ""}`}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget && (props.backdropCloses ?? true)) close();
      }}
    >
      <div {...props.box} class={`modal ${props.class ?? ""}`} ref={props.ref}>
        {props.children}
      </div>
    </div>
  );
}
