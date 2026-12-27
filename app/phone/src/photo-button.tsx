// The picture button next to a text box: a photo, a screenshot or (daemon API 66) any file for the agent, whose path on the computer goes into
// the box (photo.ts).
import { createEffect, createSignal, Show, untrack } from "solid-js";
import { Icon } from "./icons";
import { FILES_API } from "../../src/lib/attention";
import { t } from "./i18n";
import { canSendPhotos, connected, daemonApi, photoPort } from "./phone-state";
import { dropShared, setSharedFor, sharedFor } from "./shared";
import { MAX_FILE, pathInText, photoJpeg, sendPhoto } from "./photo";

function photoErrorText(code: string, message?: string): string {
  switch (code) {
    case "offline": return t("Offline: the picture was not sent.");
    case "unknown": return t("The computer did not answer in time. Try again.");
    case "remote": return t("This session runs on another machine, which cannot open a picture kept on your computer.");
    case "rate_limited": return t("Sending pictures too fast: wait a moment, then try again.");
    case "too_long": return t("That file is too large to send (25 MB at most).");
    case "decode": return t("This phone could not read that file.");
    default: return message || t("The picture could not be sent.");
  }
}

export function PhotoButton(props: { id: string; onPath: (path: string) => void; setNote: (message: string | null) => void; disabled?: boolean }) {
  let pick!: HTMLInputElement;
  const [busy, setBusy] = createSignal(false);
  const anyFile = () => daemonApi() >= FILES_API;
  const words = () => (anyFile() ? t("Send a picture or a file to the agent") : t("Send a picture to the agent"));
  const chosen = async () => {
    const files = [...(pick.files ?? [])];
    pick.value = "";
    for (const file of files) if (!(await sendOne(file))) return;
  };
  const sendOne = async (file: File): Promise<boolean> => {
    const failed = (code: string, message?: string) => (props.setNote(photoErrorText(code, message)), false);
    const id = props.id;
    setBusy(true);
    props.setNote(null);
    try {
      // A drawing made of shapes (SVG) is text to an agent, and more use to it as such.
      const picture = file.type.startsWith("image/") && file.type !== "image/svg+xml" ? await photoJpeg(file).catch(() => null) : null;
      if (!picture && !anyFile()) return failed("decode");
      if (!picture && file.size > MAX_FILE) return failed("too_long");
      const bytes = picture ?? new Uint8Array(await file.arrayBuffer());
      if (!bytes.length) return failed("decode");
      const r = await sendPhoto(photoPort(id), crypto.randomUUID(), bytes, undefined, picture ? undefined : file.name || "file");
      if (!r.ok) return failed(r.code, r.message);
      // Another session opened meanwhile: its box is not where this belongs.
      if (props.id !== id) return false;
      props.onPath(`${pathInText(r.path)} `);
      return true;
    } finally {
      setBusy(false);
    }
  };
  // What Android's Share sheet gave for this session, once: what did not get there is offered again when the app next opens.
  createEffect(() => {
    const it = sharedFor();
    if (!it || it.id !== props.id || busy() || props.disabled || !connected()) return;
    untrack(() => {
      setSharedFor(null);
      void (async () => {
        for (const file of it.files) if (!(await sendOne(file))) return;
        await dropShared();
      })();
    });
  });
  return (
    <Show when={canSendPhotos()}>
      <button type="button" class="btn mic-btn photo-btn" disabled={props.disabled || busy() || !connected()} aria-label={busy() ? t("Sending the picture…") : words()} title={words()} data-photo={busy() ? "busy" : "idle"} onClick={() => pick.click()}>
        <Icon name={busy() ? "working" : "image"} size={20} />
      </button>
      <input ref={pick} type="file" accept={anyFile() ? undefined : "image/*"} multiple={anyFile()} hidden data-photo-input onChange={() => void chosen()} />
    </Show>
  );
}
