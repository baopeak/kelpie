// Display-only masking for account names and e-mail addresses (Settings → Appearance →
// Hide account names and emails). Stored values, copy actions and launch environments never
// change; these helpers only shape what a view renders.
import type { JSX } from "solid-js";
import { store } from "./store";

const MASK = "•••";
const first = (v: string) => Array.from(v)[0] ?? "";
const EMAIL_SHAPE = /^[^\s@]+@[^\s@]+\.[^\s@.]+$/u;
const EMAIL_IN_TEXT = /[\p{L}\p{N}._%+-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)+/gu;

/** `name` as its first character and bullets; an empty value stays empty. */
export function maskName(value: string): string {
  return value ? `${first(value)}${MASK}` : "";
}

/** `bao.peak@gmail.com` → `b•••@g•••.com`: the first character of the local part and of
 *  the domain, with the domain's last label kept. Anything not email-shaped is a name. */
export function maskEmail(value: string): string {
  if (!EMAIL_SHAPE.test(value)) return maskName(value);
  const [local, domain] = value.split("@");
  const labels = domain.split(".");
  const tld = labels[labels.length - 1];
  return `${first(local)}${MASK}@${first(domain)}${MASK}.${tld}`;
}

/** Masks every e-mail address inside free text, leaving the rest of the text as it is. */
export function maskIdentityText(text: string): string {
  return text.replace(EMAIL_IN_TEXT, (m) => maskEmail(m));
}

/** Masks the user part of SSH destinations (`user@host`, including comma-separated hops). */
export function maskSshTarget(value: string): string {
  return value.replace(/([^\s@/,]+)@/g, (_m, user: string) => `${maskName(user)}@`);
}

const hidden = () => store.state.settings.hideIdentity === true;

/** `value`, masked when the setting is on; reactive through the settings store. */
export function shownEmail(value: string): string {
  return hidden() ? maskEmail(value) : value;
}

/** `value`, masked as a name when the setting is on; reactive through the settings store. */
export function shownName(value: string): string {
  return hidden() ? maskName(value) : value;
}

/** Free text with its e-mail addresses masked when the setting is on. */
export function shownIdentityText(text: string): string {
  return hidden() ? maskIdentityText(text) : text;
}

/** SSH destinations with their user names masked when the setting is on. */
export function shownSshTarget(value: string): string {
  return hidden() ? maskSshTarget(value) : value;
}

/** Inline JSX for one identity value. */
export function Identity(props: { value: string; kind: "email" | "name" }): JSX.Element {
  return (() => (props.kind === "email" ? shownEmail(props.value) : shownName(props.value))) as unknown as JSX.Element;
}
