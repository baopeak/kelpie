// The live keyboard: every key goes to the computer as it is typed, so shortcuts and key combinations work there. A phone's own keyboard says
// little of which key was pressed (Android reports none at all, and Telex, autocorrect and swipes rewrite what stands before the caret), so what
// is read is the text field: its text before and after each edit is compared, and the difference is what the computer gets, as Backspaces and the
// new letters. Letters go at once, also in the middle of a word an input method is still composing. Pure logic, no DOM.
import type { Mod } from "./screen";

/** The daemon API level that takes the live keyboard: `live` on the text (one audit line a minute), more keys (`crates/kelpie-proto`). */
export const LIVE_KEYS_API = 65;

export type LiveOp = { t: "text"; text: string } | { t: "key"; key: string; mods: Mod[] };

/** What stands in the field before anything typed, so that Backspace on an "empty" field still edits something and is seen. New lines: a word
 *  starts after them (no capital, no autocorrect against what is not there), and two spaces after them make no full stop. */
export const PAD = "\n".repeat(8);
/** A field longer than this starts again at the next chance: only the words near the caret are ever rewritten. */
const LONG = 200;

type Segments = { segment(s: string): Iterable<{ segment: string }> };
const segmenter: Segments | null = (() => {
  const S = (Intl as unknown as { Segmenter?: new (l?: string, o?: { granularity: "grapheme" }) => Segments }).Segmenter;
  return S ? new S(undefined, { granularity: "grapheme" }) : null;
})();
/** Characters as a person counts them, which is what one Backspace takes. */
export const graphemes = (s: string): string[] => (segmenter ? [...segmenter.segment(s)].map((x) => x.segment) : [...s]);

/** The typographic signs a phone puts in by itself, as the keys that were pressed: a shell and code want these. */
export function plainPunctuation(s: string): string {
  return s.replace(/[\u201c\u201d\u201e]/g, '"').replace(/[\u2018\u2019\u201a]/g, "'").replace(/\u2014/g, "--").replace(/\u2026/g, "...").replace(/\u00a0/g, " ").replace(/\r\n?/g, "\n");
}

/** What turns `before` into `after`, typed at its end: how many Backspaces, then which text. */
export function editOf(before: string, after: string): { back: number; text: string } {
  const a = graphemes(before);
  const b = graphemes(after);
  let same = 0;
  while (same < a.length && same < b.length && a[same] === b[same]) same++;
  return { back: a.length - same, text: b.slice(same).join("") };
}

/** What was put into `before` to make `after`, when nothing was taken out; else "". */
function insertedInto(before: string, after: string): string {
  let head = 0;
  while (head < before.length && before[head] === after[head]) head++;
  return after.length > before.length && after.endsWith(before.slice(head)) ? after.slice(head, after.length - (before.length - head)) : "";
}

const CODES: Record<string, [string, boolean]> = {
  "/": ["Slash", false], "?": ["Slash", true], "`": ["Backquote", false], "~": ["Backquote", true], "-": ["Minus", false], _: ["Minus", true],
  "=": ["Equal", false], "+": ["Equal", true], ",": ["Comma", false], "<": ["Comma", true], ".": ["Period", false], ">": ["Period", true],
  ";": ["Semicolon", false], ":": ["Semicolon", true], "[": ["BracketLeft", false], "{": ["BracketLeft", true], "]": ["BracketRight", false], "}": ["BracketRight", true],
  "\\": ["Backslash", false], "|": ["Backslash", true], "'": ["Quote", false], '"': ["Quote", true], " ": ["Space", false],
};

/** The key that types `char` on a US keyboard, held with `mods`; null for a character that has none (then it is text). A capital is the phone's
 *  own doing, not Shift. */
export function chordFor(char: string, mods: readonly Mod[]): LiveOp | null {
  if (/^[A-Za-z0-9]$/.test(char)) return { t: "key", key: char.toUpperCase(), mods: [...mods] };
  const code = Object.hasOwn(CODES, char) ? CODES[char] : null;
  return code ? { t: "key", key: code[0], mods: code[1] && !mods.includes("shift") ? [...mods, "shift"] : [...mods] } : null;
}

export interface Edited {
  ops: LiveOp[];
  /** What is in the field is of no more use (a key moved the computer's caret, or the padding was eaten): start it again, once nothing is composed. */
  restart: boolean;
}

/** What was typed in the field since it last started again. */
export class LiveField {
  private typed = "";

  /** The field now holds only its padding. */
  restart() {
    this.typed = "";
  }

  /** The field's text after an edit, with the modifiers held on the key bar. */
  edit(raw: string, mods: readonly Mod[] = []): Edited {
    const whole = plainPunctuation(raw);
    const padded = whole.startsWith(PAD);
    // Typed before or inside the padding: a tap had put the caret there. The new letters are what counts, not where the phone put them.
    const stray = padded ? "" : insertedInto(PAD + this.typed, whole);
    if (stray) {
      const chord = mods.length && graphemes(stray).length === 1 ? chordFor(stray, mods) : null;
      return { ops: [chord ?? { t: "text", text: stray }], restart: true };
    }
    const now = padded ? whole.slice(PAD.length) : whole.replace(/^\n+/, "");
    const { back, text } = editOf(this.typed, now);
    this.typed = now;
    // Into the padding: one Backspace of its own, however much of it the phone took (a held Backspace takes whole words).
    const backs = back + (padded ? 0 : 1);
    const ops: LiveOp[] = Array.from({ length: backs }, () => ({ t: "key" as const, key: "Backspace", mods: [...mods] }));
    if (text === "\n") return { ops: [...ops, { t: "key", key: "Enter", mods: [...mods] }], restart: true };
    if (text) {
      const chord = mods.length && !backs && graphemes(text).length === 1 ? chordFor(text, mods) : null;
      if (chord) return { ops: [chord], restart: true };
      ops.push({ t: "text", text });
    }
    return { ops, restart: !padded || (mods.length > 0 && backs > 0) || text.includes("\n") || now.length > LONG };
  }
}

/** The keys that are not text, by the name a browser gives them, as they are sent. */
const NAMED = new Set(["Enter", "Tab", "Escape", "Delete", "Insert", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown", "ContextMenu", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"]);

export interface Pressed {
  key: string;
  code: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  isComposing?: boolean;
  keyCode?: number;
}

/** What a key press is, when it says so itself (a hardware keyboard, and Enter on a phone's own); null leaves it to the field's edit. */
export function keyPressed(e: Pressed, held: readonly Mod[] = []): LiveOp | null {
  // The input method's own key (Telex, a word being composed), or Android's "some key".
  if (e.isComposing || e.keyCode === 229) return null;
  const down: Record<Mod, boolean> = { ctrl: e.ctrlKey, shift: e.shiftKey, alt: e.altKey, meta: e.metaKey };
  const mods = (["ctrl", "shift", "alt", "meta"] as Mod[]).filter((m) => down[m] || held.includes(m));
  if (NAMED.has(e.key)) return { t: "key", key: e.key, mods };
  if (!e.ctrlKey && !e.altKey && !e.metaKey) return null;
  // The phone's own paste, whose text then comes as an edit.
  if (e.metaKey && !e.ctrlKey && e.key.toLowerCase() === "v") return null;
  if (e.key === "Backspace") return { t: "key", key: "Backspace", mods };
  const letter = /^Key([A-Z])$/.exec(e.code)?.[1] ?? /^Digit([0-9])$/.exec(e.code)?.[1];
  // Alt (Option) alone with a key that types something else is a character of the layout (é, ß, €), not a shortcut.
  if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.length === 1 && e.key.toLowerCase() !== letter?.toLowerCase()) return null;
  if (letter) return { t: "key", key: letter, mods };
  const named = Object.values(CODES).find(([code]) => code === e.code);
  return named ? { t: "key", key: named[0], mods } : null;
}

// ---------- to a terminal ----------

const TERMINAL_KEYS: Record<string, string> = {
  Enter: "enter", Escape: "esc", Tab: "tab", Backspace: "backspace", Delete: "delete", ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left", ArrowRight: "right",
  Home: "home", End: "end", PageUp: "pgup", PageDown: "pgdn", Space: "space",
};

/** The name a terminal session takes for a key (`key_bytes` in crates/kelpied), or null for one that no terminal program reads. */
export function terminalKey(op: Extract<LiveOp, { t: "key" }>): string | null {
  const mods = op.mods.filter((m) => m !== "meta" || !/^[A-Z]$/.test(op.key));
  const has = (m: Mod) => op.mods.includes(m);
  const name = Object.hasOwn(TERMINAL_KEYS, op.key) ? TERMINAL_KEYS[op.key] : null;
  // A new line in an agent's box, not a message sent: Shift+Enter and Alt+Enter are the same to a terminal.
  if (op.key === "Enter" && (has("alt") || has("shift"))) return "alt-enter";
  if (op.key === "Tab" && has("shift")) return "shift-tab";
  if (has("ctrl") && (op.key === "ArrowLeft" || op.key === "ArrowRight")) return `ctrl-${name}`;
  if (/^F([1-9]|1[0-2])$/.test(op.key) && !mods.length) return op.key.toLowerCase();
  if (/^[A-Z]$/.test(op.key) && has("ctrl") && !has("alt")) return `ctrl-${op.key.toLowerCase()}`;
  if (/^[A-Z0-9]$/.test(op.key) && has("alt") && !has("ctrl")) return `alt-${op.key.toLowerCase()}`;
  return name && !mods.some((m) => m === "ctrl" || m === "alt" || m === "meta") ? name : null;
}

// ---------- in order ----------

export interface LivePort {
  /** Types `text`; false when it was not typed. */
  text(text: string): Promise<boolean>;
  /** Presses keys, in order; false when they were not. */
  keys(keys: Extract<LiveOp, { t: "key" }>[]): Promise<boolean>;
  wait(ms: number): Promise<void>;
  now(): number;
}

/** After a failure nothing goes until the typing has paused this long: the Enter after a command that did not arrive must not go by itself. */
const PAUSE_AFTER_FAILURE_MS = 1000;

/** Keys in one message at most (a screen takes 32 operations). */
const KEYS_AT_ONCE = 16;

/** Sends what is typed in the order it was typed, one message at a time: letters typed while one is on its way go together in the next. What
 *  fails is not tried again, and neither is what was typed after it: the person looks at the screen first. */
export class LiveQueue {
  private ops: LiveOp[] = [];
  private busy = false;
  private textAt = -Infinity;
  private sent: (() => void)[] = [];
  private deadAt = -Infinity;

  /** `enterGap`: an Enter this soon after text is held back that long: agents take one that comes with a burst of text as part of a paste. */
  constructor(private port: LivePort, private failed: () => void, private enterGap = 0) {}

  get waiting(): number {
    return this.ops.length;
  }

  push(ops: readonly LiveOp[]) {
    if (this.port.now() - this.deadAt < PAUSE_AFTER_FAILURE_MS) {
      this.deadAt = this.port.now();
      this.failed();
      return;
    }
    for (const op of ops) {
      const last = this.ops[this.ops.length - 1];
      if (op.t === "text" && last?.t === "text") this.ops[this.ops.length - 1] = { t: "text", text: last.text + op.text };
      else this.ops.push(op);
    }
    if (!this.busy) void this.run();
  }

  /** Once everything typed so far has gone (or failed): a key pressed beside the field never overtakes the letters before it. */
  settled(): Promise<void> {
    return this.busy ? new Promise((done) => this.sent.push(done)) : Promise.resolve();
  }

  private async run() {
    this.busy = true;
    try {
      while (this.ops.length) {
        const head = this.ops[0];
        let ok: boolean;
        if (head.t === "text") {
          this.ops.shift();
          ok = await this.port.text(head.text);
          this.textAt = this.port.now();
        } else {
          if (head.key === "Enter") {
            const left = this.enterGap - (this.port.now() - this.textAt);
            if (left > 0) await this.port.wait(left);
          }
          const keys: Extract<LiveOp, { t: "key" }>[] = [];
          while (keys.length < KEYS_AT_ONCE && this.ops[0]?.t === "key") keys.push(this.ops.shift() as Extract<LiveOp, { t: "key" }>);
          ok = !keys.length || (await this.port.keys(keys));
        }
        if (!ok) {
          this.ops = [];
          this.deadAt = this.port.now();
          this.failed();
        }
      }
    } finally {
      this.busy = false;
      for (const done of this.sent.splice(0)) done();
    }
  }
}

// ---------- what was typed, shown ----------

const SIGNS: Record<string, string> = { Enter: "⏎", Tab: "⇥", Escape: "Esc", Backspace: "⌫", Delete: "Del", ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→", Space: "␣", Slash: "/", Backquote: "`", Minus: "-", Equal: "=", Comma: ",", Period: ".", Semicolon: ";", BracketLeft: "[", BracketRight: "]", Backslash: "\\", Quote: "'" };
const ECHO = 40;

/** The line that says what was typed last: `prev` with `ops` after it. A Backspace takes back a letter the line still shows. */
export function echoOf(prev: readonly string[], ops: readonly LiveOp[], modName: (m: Mod) => string): string[] {
  const out = [...prev];
  for (const op of ops) {
    if (op.t === "text") out.push(...graphemes(op.text.replace(/\n/g, "⏎")));
    else if (op.key === "Backspace" && !op.mods.length && graphemes(out[out.length - 1] ?? "").length === 1 && !"⏎⇥⌫".includes(out[out.length - 1])) out.pop();
    else out.push([...op.mods.map(modName), Object.hasOwn(SIGNS, op.key) ? SIGNS[op.key] : op.key].join("+"));
  }
  return out.slice(-ECHO);
}
