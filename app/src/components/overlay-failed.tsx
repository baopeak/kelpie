// Shown in place of a full page or dialog that failed while it was drawn. Without it the overlay stays set with nothing (or half
// a page) on screen: the page's own Escape never comes, and the terminals refuse keys while an overlay is open, so the window
// looks frozen until it is restarted. Here Escape, the backdrop and Close end the overlay.
import { onCleanup, onMount } from "solid-js";
import { errorText, t } from "../lib/i18n";

export function OverlayFailed(props: { error: unknown; close: () => void }) {
  console.error("overlay failed", props.error);
  onMount(() => {
    // Capture phase: a focused terminal must not take this Escape.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      props.close();
    };
    window.addEventListener("keydown", onKey, true);
    onCleanup(() => window.removeEventListener("keydown", onKey, true));
  });
  return (
    <div class="overlay" onPointerDown={(e) => e.target === e.currentTarget && props.close()}>
      <div class="modal" role="alertdialog" data-overlay-failed>
        <h2>{t("This page could not be shown")}</h2>
        <p class="update-error">{errorText(props.error)}</p>
        <div class="footer">
          <span style={{ flex: 1 }} />
          <button class="btn primary" onClick={props.close}>{t("Close")}</button>
        </div>
      </div>
    </div>
  );
}
