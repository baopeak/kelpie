// The picture button next to a text box: a photo or a screenshot for the agent, whose path on the computer goes into the box (photo.ts).
import { createSignal, Show } from "solid-js";
import { Icon } from "./icons";
import { t } from "./i18n";
import { canSendPhotos, connected, photoPort } from "./phone-state";
import { pathInText, photoJpeg, sendPhoto } from "./photo";

function photoErrorText(code: string, message?: string): string {
  switch (code) {
    case "offline": return t("Offline: the picture was not sent.");
    case "unknown": return t("The computer did not answer in time. Try again.");
    case "remote": return t("This session runs on another machine, which cannot open a picture kept on your computer.");
    case "rate_limited": return t("Sending pictures too fast: wait a moment, then try again.");
    case "decode": return t("This phone could not read that picture.");
    default: return message || t("The picture could not be sent.");
  }
}

export function PhotoButton(props: { id: string; onPath: (path: string) => void; setNote: (message: string | null) => void; disabled?: boolean }) {
  let pick!: HTMLInputElement;
  const [busy, setBusy] = createSignal(false);
  const chosen = async () => {
    const file = pick.files?.[0];
    pick.value = "";
    if (!file) return;
    const id = props.id;
    setBusy(true);
    props.setNote(null);
    try {
      const bytes = await photoJpeg(file).catch(() => null);
      if (!bytes) return props.setNote(photoErrorText("decode"));
      const r = await sendPhoto(photoPort(id), crypto.randomUUID(), bytes);
      if (!r.ok) return props.setNote(photoErrorText(r.code, r.message));
      // Another session opened meanwhile: its box is not where this belongs.
      if (props.id === id) props.onPath(`${pathInText(r.path)} `);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Show when={canSendPhotos()}>
      <button type="button" class="btn mic-btn photo-btn" disabled={props.disabled || busy() || !connected()} aria-label={busy() ? t("Sending the picture…") : t("Send a picture to the agent")} title={t("Send a picture to the agent")} data-photo={busy() ? "busy" : "idle"} onClick={() => pick.click()}>
        <Icon name={busy() ? "working" : "image"} size={20} />
      </button>
      <input ref={pick} type="file" accept="image/*" hidden data-photo-input onChange={() => void chosen()} />
    </Show>
  );
}
