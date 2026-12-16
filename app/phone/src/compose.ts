// What the phone's text boxes share beyond composer-core: quick chips (a short list of the person's own, one tap puts one in the box),
// the remote screen's text (how its new lines are typed on the computer, and whether Enter follows), its history and draft, and how tall a
// growing box may get. Pure logic and this browser's storage, no DOM.
import { Composer } from "../../src/lib/composer-core";
import { flag, pref } from "./prefs";
import { store } from "./storage";

// ---------- quick chips ----------

/** Where the person's chips are kept (this browser only). */
export const CHIPS_KEY = "kelpie-chips";
/** What a coding agent is asked most from a phone: carry on, answer yes or no, the slash commands that clean up, a file mention. */
export const DEFAULT_CHIPS: readonly string[] = ["continue", "yes", "no", "/clear", "/compact", "@", "Run the tests and fix what fails", "Commit and push"];
export const MAX_CHIPS = 24;
export const MAX_CHIP_CHARS = 200;

/** The chips from the text of the editor (one a line): trimmed, blank lines and repeats dropped, at most `MAX_CHIPS` of `MAX_CHIP_CHARS`. */
export function parseChips(text: string): string[] {
  const out: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const chip = line.trim().slice(0, MAX_CHIP_CHARS);
    if (chip && !out.includes(chip)) out.push(chip);
    if (out.length >= MAX_CHIPS) break;
  }
  return out;
}

/** The kept chips, or the defaults when none are kept or what is kept is not a list of text. An empty list kept on purpose stays empty. */
export function readChips(raw: string | null): string[] {
  if (raw === null) return [...DEFAULT_CHIPS];
  try {
    const v: unknown = JSON.parse(raw);
    if (Array.isArray(v) && v.every((x) => typeof x === "string")) return parseChips(v.join("\n"));
  } catch {
    /* not ours */
  }
  return [...DEFAULT_CHIPS];
}

export const chips = pref<string[]>(CHIPS_KEY, [...DEFAULT_CHIPS], (raw) => readChips(raw), (list) => JSON.stringify(list));

/** The box after a chip goes in at the caret (replacing a selection): a space before it when it would stick to a word, none after (so `@`
 *  and `/` are followed by what the person types next). */
export function insertChip(value: string, start: number, end: number, chip: string): { value: string; caret: number } {
  const before = value.slice(0, start);
  const text = (before && !/\s$/.test(before) ? " " : "") + chip;
  return { value: before + text + value.slice(end), caret: before.length + text.length };
}

/** Prefix chips (`@`, `/` or chips ending with a space) are meant to be completed before sending. */
export function isPrefixChip(chip: string): boolean {
  const s = chip.trim();
  return s === "@" || s === "/" || chip.endsWith(" ");
}

/** Whether a single tap on `chip` sends immediately instead of inserting into the draft box. */
export function shouldTapSend(chip: string, opts: { tapSends?: boolean; hasOnSend: boolean; sendDisabled?: boolean }): boolean {
  return !!opts.tapSends && opts.hasOnSend && !opts.sendDisabled && !isPrefixChip(chip);
}

// ---------- the remote screen's text ----------

/** The daemon API level that types a new line as Shift+Enter and presses Enter after a text when asked (`sc_text {nl, enter}`). */
export const SCREEN_TEXT_OPTS_API = 62;

/** How a new line in the text is typed on the computer: Shift+Enter (a chat box keeps it as a new line) or Enter. */
export type NewLine = "shift_enter" | "enter";
export const screenNewLine = pref<NewLine>("kelpie-screen-newline", "shift_enter", (raw) => (raw === "enter" || raw === "shift_enter" ? raw : undefined));
/** Enter is pressed after the text: what sends it in a chat box. */
export const screenSubmit = flag("kelpie-screen-submit", false);

/** What `sc_text` carries for `text`, and whether Enter is still to be pressed after it as a key of its own (a computer below
 *  `SCREEN_TEXT_OPTS_API` types the text as before: a new line as Enter, so the phone presses Enter itself once the text is typed). */
export function screenTextRequest(text: string, opts: { newline: NewLine; submit: boolean }, api: number): { text: string; nl?: "shift_enter"; enter?: true; enterAfter: boolean } {
  const normal = text.replace(/\r\n?/g, "\n");
  if (api < SCREEN_TEXT_OPTS_API) return { text: normal, enterAfter: opts.submit };
  return { text: normal, ...(opts.newline === "shift_enter" ? { nl: "shift_enter" as const } : {}), ...(opts.submit ? { enter: true as const } : {}), enterAfter: false };
}

/** The most the computer types from one `sc_text` (`MAX_TEXT` in crates/kelpie-screen is 4096 characters; UTF-16 units count at least as many). */
export const SCREEN_TEXT_PIECE = 4000;

/** A long text in the pieces it is typed in, one `sc_text` each, in order: each ends at a new line where one is near the end, never inside a
 *  character outside the BMP. Joined, they are the text. */
export function typingPieces(text: string, max = SCREEN_TEXT_PIECE): string[] {
  const out: string[] = [];
  let rest = text;
  while (rest.length > max) {
    let cut = rest.lastIndexOf("\n", max - 1) + 1;
    if (cut < max / 2) cut = max;
    const code = rest.charCodeAt(cut - 1);
    if (code >= 0xd800 && code <= 0xdbff) cut -= 1;
    out.push(rest.slice(0, cut));
    rest = rest.slice(cut);
  }
  if (rest) out.push(rest);
  return out;
}

/** The screen's box: its own history and draft, kept in this browser (and wiped with the rest of what was typed when the device is forgotten,
 *  `wipeTypedText`). Nothing typed while hidden (a password) is kept. */
export const SCREEN_HISTORY_KEY = "kelpie-history:screen";
export const SCREEN_DRAFT_KEY = "kelpie-draft:screen";
/** At most this many texts are kept for the screen. */
export const SCREEN_HISTORY_MAX = 50;

/** A history kept in `key`, read once when made. */
export class KeptHistory extends Composer {
  constructor(private key: string, private max: number) {
    super(readHistory(store.get(key), max));
  }

  override sent(text: string) {
    super.sent(text);
    this.history = this.history.slice(0, this.max);
    store.set(this.key, JSON.stringify(this.history));
  }

  override clear() {
    super.clear();
    store.del(this.key);
  }
}

/** A kept history, or none when what is kept is not a list of text. */
export function readHistory(raw: string | null, max: number): string[] {
  try {
    const v: unknown = raw ? JSON.parse(raw) : [];
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string" && !!x.trim()).slice(0, max) : [];
  } catch {
    return [];
  }
}

// ---------- the box ----------

/** How tall a growing box may get, in CSS pixels: 40% of what the page shows (the keyboard's room left out), and at least three lines.
 *  `tight` (the computer's screen above it) stops at five lines: every line more is one less of the picture. */
export function growCap(viewportHeight: number, tight = false): number {
  const cap = Math.max(72, Math.round(viewportHeight * 0.4));
  return tight ? Math.min(cap, 112) : cap;
}
