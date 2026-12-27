// A picture for an agent (daemon API 65, `photo`): the phone scales it down and makes a JPEG of it (which leaves out where it was taken and with
// what, and turns an iPhone's HEIC into something agents read), sends it in pieces that each wait for their answer, and puts the path the
// computer kept it at into the box. Nothing is sent to the agent until the person sends the message.
import type { Outcome } from "./link";
import { base64 } from "./voice";

/** The longest side, in pixels: text in a screenshot stays readable, and agents scale larger ones down anyway. */
export const MAX_SIDE = 2000;
const CHUNK = 192 * 1024;

/** Any other file is sent as it is, up to this many bytes (daemon API 66). */
export const MAX_FILE = 25 * 1024 * 1024;

/** The size a picture of `w` × `h` is sent at. */
export function fitSide(w: number, h: number, max = MAX_SIDE): { w: number; h: number } {
  const k = Math.min(1, max / Math.max(w, h, 1));
  return { w: Math.max(1, Math.round(w * k)), h: Math.max(1, Math.round(h * k)) };
}

/** A path as it goes into a message: in quotes when a space would end it. */
export const pathInText = (path: string): string => (/\s/.test(path) ? `"${path}"` : path);

export interface PhotoPort {
  chunk(pid: string, seq: number, data: string, last: boolean, name?: string): Promise<Outcome>;
}
export type PhotoResult = { ok: true; path: string } | { ok: false; code: string; message?: string };

export async function sendPhoto(port: PhotoPort, pid: string, bytes: Uint8Array, size = CHUNK, name?: string): Promise<PhotoResult> {
  for (let seq = 0, at = 0; at < bytes.length; seq++, at += size) {
    const last = at + size >= bytes.length;
    const r = await port.chunk(pid, seq, base64(bytes.subarray(at, at + size)), last, name);
    if (r.t === "error") return { ok: false, code: r.code ?? "error", message: r.message };
    if (r.t !== "ack") return { ok: false, code: r.t };
    if (last && r.text) return { ok: true, path: r.text };
  }
  return { ok: false, code: "error" };
}

/** The chosen file as a JPEG of at most `MAX_SIDE`, the way up it was taken. (Read as a bitmap: the page's content policy allows no blob: images.) */
export async function photoJpeg(file: Blob): Promise<Uint8Array> {
  const img = await createImageBitmap(file, { imageOrientation: "from-image" });
  try {
    const { w, h } = fitSide(img.width, img.height);
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("no canvas");
    // A transparent picture on white, not on the black a JPEG would make of it.
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, w, h);
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, w, h);
    const blob = await new Promise<Blob | null>((done) => canvas.toBlob(done, "image/jpeg", 0.88));
    if (!blob) throw new Error("no picture");
    return new Uint8Array(await blob.arrayBuffer());
  } finally {
    img.close();
  }
}
