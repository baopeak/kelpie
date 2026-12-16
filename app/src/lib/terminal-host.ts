// xterm.js lifecycle for terminal panes.
//
// Policy (performance is the point of the whole app):
// - A view exists only for terminals the user has looked at. Visible views get a WebGL
//   renderer. Hidden ("parked") views unsubscribe from the daemon but keep their buffer, so
//   re-showing is a tiny delta replay; the most recently hidden ones also keep their WebGL
//   context (rebuilding one costs 100–400 ms per switch), older ones drop it because
//   browsers cap live contexts at ~16.
// - At most MAX_PARKED parked views are kept; older ones are disposed and rebuilt from the
//   daemon's snapshot when shown again.
// - The daemon owns the truth. Background sessions cost the UI nothing.
import { Terminal, type IMarker } from "@xterm/xterm";
import { createSignal } from "solid-js";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { WebglAddon } from "@xterm/addon-webgl";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import { openUrl } from "@tauri-apps/plugin-opener";
import { isCtrlLeftClickReport } from "./terminal-mouse";
import { attachTerminal, b64ToBytes, daemon, detachTerminal, sendInput } from "./ipc";
import { isMac } from "./platform";
import { resolveAppearance, type Appearance, type AppearanceOverrides } from "./terminal-appearance";
import { typedText } from "./typed-text";
import { osc52Text } from "./osc52";
import { deviceQueryGate } from "./device-query-gate";
import type { Settings } from "./types";
import { parseChatLink, type FileRef } from "../chat/chat-links";
import { fileLinkProvider, linkOpenHint } from "./terminal-file-links";
import { fitChunk } from "./stream-continuity";
import { extractPromptText, railPositions, type PromptEntry, type PromptSource, type RailTick } from "./terminal-prompts";

/** A session's own appearance over the app's (its host's overrides, a theme picked for its pane); set by lib/ssh-hosts.ts. */
let appearanceOf: (sessionId: string) => { host?: AppearanceOverrides; pane?: string } = () => ({});
export const setSessionAppearanceResolver = (fn: (sessionId: string) => { host?: AppearanceOverrides; pane?: string }) => (appearanceOf = fn);
/** What a session's pane is drawn with now. */
export const sessionAppearance = (sessionId: string, s: Settings): Appearance => {
  const { host, pane } = appearanceOf(sessionId);
  return resolveAppearance(s, host, pane);
};

const MAX_PARKED = 16;
/** Hidden views that keep their WebGL context (visible ones always have one). */
const MAX_HIDDEN_WEBGL = 6;

/** Device reports xterm emits on its own (DA, DSR/CPR, OSC colour replies, focus events). */
export function isTerminalReply(data: string): boolean {
  return /^(\x1b\[[?>=]?[\d;]*[cnR]|\x1b\][\d;]+;[^\x07\x1b]*(\x07|\x1b\\)|\x1b\[[IO])+$/.test(data);
}

/** Set by the keymap: returns true when the event is an app shortcut xterm must not eat. */
let isAppShortcut: (e: KeyboardEvent, fromTerminal: boolean) => boolean = () => false;
export const setAppShortcutMatcher = (fn: (e: KeyboardEvent, fromTerminal: boolean) => boolean) => (isAppShortcut = fn);
/** True while a palette/dialog is open: keys must not reach the terminal underneath. */
let overlayOpen: () => boolean = () => false;
export const setOverlayCheck = (fn: () => boolean) => (overlayOpen = fn);
/** Opens a Ctrl/Cmd-clicked link (the app routes local dev-server URLs to a browser pane). */
let openLink: (uri: string) => void = (uri) => void openUrl(uri);
export const setLinkOpener = (fn: (uri: string) => void) => (openLink = fn);
/** Follows a link from a terminal's menu, the way a Ctrl/Cmd+click would. */
export const openTerminalLink = (uri: string) => openLink(uri);
/** Opens a Ctrl/Cmd-clicked file path in the session's project (the app resolves it against the session's folder). */
let openFileLink: (sessionId: string, ref: FileRef, e?: MouseEvent) => void = () => {};
export const setFileLinkOpener = (fn: (sessionId: string, ref: FileRef, e?: MouseEvent) => void) => (openFileLink = fn);
/** Says which folder candidates of a terminal line exist in the session's project (the app batches
 *  them through the path resolver). */
let probeFileLinks: (sessionId: string, candidates: string[]) => Promise<(unknown | null)[]> = (_id, cs) => Promise.resolve(cs.map(() => null));
export const setFileLinkProber = (fn: (sessionId: string, candidates: string[]) => Promise<(unknown | null)[]>) => (probeFileLinks = fn);
/** Other sessions that receive what is typed into a session (a tab with broadcast input on). */
let inputFanout: (sessionId: string) => number[] = () => [];
export const setInputFanout = (fn: (sessionId: string) => number[]) => (inputFanout = fn);

/** Told which session's terminal just printed something (live output, not a replay). */
let outputListener: ((sessionId: string) => void) | null = null;
export const onTerminalOutput = (fn: (sessionId: string) => void) => void (outputListener = fn);

export class TermView {
  readonly el = document.createElement("div");
  readonly term: Terminal;
  readonly fit = new FitAddon();
  readonly search = new SearchAddon();
  private webgl: WebglAddon | null = null;
  /** The GPU reset count this view's glyphs were last drawn for (see `gpuResets`). */
  private glyphsFor = gpuResets;
  handle: number | null = null;
  /** Subscribed to the daemon (set at the start of attach so effects never double-attach). */
  attached = false;
  /** Stream offset of the last byte written into this buffer (for delta re-attach). */
  lastSeq: number | null = null;
  private opened = false;
  private attachGen = 0;
  private suppressReplies = 0;
  /** Live output that raced ahead of the attach reply, with its stream offset. */
  private early: { seq: number; data: Uint8Array }[] | null = null;
  /** Detach/attach run strictly in order per view (a remount parks then re-attaches). */
  private op: Promise<unknown> = Promise.resolve();
  private sessionSize: [number, number] = [0, 0];
  private resizeObs: ResizeObserver | null = null;
  private resizeTimer = 0;
  focused = false;
  /** The address or the file whose link the pointer is over (for the right-click menu), or null. */
  hoveredUrl: string | null = null;
  hoveredFile: FileRef | null = null;

  /** Keeps the link under the pointer and, while there is one, tells how to open it (links open only on Ctrl/Cmd+click). */
  private hoverLink(next: { url?: string | null; file?: FileRef | null }) {
    if (next.url !== undefined) this.hoveredUrl = next.url;
    if (next.file !== undefined) this.hoveredFile = next.file;
    if (this.hoveredUrl || this.hoveredFile) this.el.title = linkOpenHint();
    else this.el.removeAttribute("title");
  }
  /** Lines where the user pressed Enter (prompts sent to a shell or an agent), oldest first. */
  private marks: IMarker[] = [];
  private markByPromptId = new Map<number, IMarker>();
  private nextPromptId = 1;
  private readonly promptLogState = createSignal<PromptEntry[]>([]);
  readonly prompts = this.promptLogState[0];
  private readonly railTickState = createSignal<RailTick[]>([]);
  readonly promptTicks = this.railTickState[0];
  /** Scrolled away from the bottom, and how many lines arrived since (for "jump to bottom"). */
  private readonly scrollState = createSignal({ away: false, newLines: 0 });
  readonly scrolledAway = this.scrollState[0];
  private awayBase = 0;

  constructor(readonly sessionId: string, private settings: Settings) {
    this.el.className = "term-host";
    // Links open only on Ctrl/Cmd+click: terminal text never triggers actions implicitly. The one under the pointer is kept for the
    // terminal's right-click menu.
    // xterm activates a link on any button: Ctrl+right-click is the menu, not a click.
    const modified = (e: MouseEvent) => e.button === 0 && (isMac ? e.metaKey : e.ctrlKey);
    const look = sessionAppearance(sessionId, settings);
    this.term = new Terminal({
      fontFamily: look.fontFamily,
      fontSize: look.fontSize,
      lineHeight: look.lineHeight,
      scrollback: settings.scrollback,
      cursorBlink: look.cursorBlink,
      cursorStyle: look.cursorStyle,
      cursorWidth: 2,
      allowProposedApi: true,
      theme: look.theme,
      macOptionIsMeta: true,
      drawBoldTextInBrightColors: false,
      rescaleOverlappingGlyphs: true,
      customGlyphs: true,
      fastScrollSensitivity: 5,
      smoothScrollDuration: 0,
      scrollOnUserInput: true,
      // Links a program marks itself (OSC 8: the text shown may differ from the address): route `file://`
      // hyperlinks to Kelpie's file opener and `http(s)` links to `openLink`.
      linkHandler: {
        activate: (e, uri) => {
          if (!modified(e)) return;
          const parsed = parseChatLink(uri);
          if (parsed.kind === "file") openFileLink(this.sessionId, { path: parsed.path, line: parsed.line }, e);
          else openLink(uri);
        },
        hover: (_e, uri) => {
          const parsed = parseChatLink(uri);
          this.hoverLink(parsed.kind === "file" ? { file: { path: parsed.path, line: parsed.line } } : { url: uri });
        },
        leave: () => this.hoverLink({ url: null }),
      },
    });
    this.term.loadAddon(this.fit);
    this.term.loadAddon(this.search);
    this.term.loadAddon(new Unicode11Addon());
    this.term.unicode.activeVersion = "11";
    this.term.loadAddon(new WebLinksAddon((e, uri) => modified(e) && openLink(uri), {
      hover: (_e, uri) => this.hoverLink({ url: uri }),
      leave: () => this.hoverLink({ url: null }),
    }));
    this.term.registerLinkProvider(fileLinkProvider(this.term, {
      activate: (e, ref) => modified(e) && openFileLink(this.sessionId, ref, e),
      hover: (ref) => this.hoverLink({ file: ref }),
      probe: (candidates) => probeFileLinks(this.sessionId, candidates),
    }));
    this.term.onData((d) => this.input(d));
    this.term.onBinary((d) => this.input(d, true));
    // A program's copy (OSC 52; Claude Code's fullscreen mode copies its mouse selection so):
    // taken only from the terminal the user is in, and never from replayed output.
    this.term.parser.registerOscHandler(52, (data) => {
      const text = osc52Text(data);
      if (text != null && this.suppressReplies === 0 && this.term.element?.contains(document.activeElement)) void writeText(text);
      return true;
    });
    // Returning true keeps xterm from answering; false lets it answer as usual. These also run on
    // replayed output, whose queries the daemon already answered: a live copy of them is a repeat too.
    const deviceQueries = deviceQueryGate();
    this.term.parser.registerCsiHandler({ final: "c" }, () => deviceQueries.primaryRepeats());
    this.term.parser.registerCsiHandler({ prefix: ">", final: "c" }, () => deviceQueries.secondaryRepeats());
    this.term.attachCustomKeyEventHandler((e) => this.onKey(e));
    this.term.textarea?.addEventListener("focus", () => (this.focused = true));
    this.term.onScroll(() => this.updateScroll());
    this.term.onWriteParsed(() => {
      if (this.scrollState[0]().away) this.updateScroll();
      if (this.markByPromptId.size) this.refreshRail();
    });
  }

  private updateScroll() {
    const b = this.term.buffer.active;
    const away = b.viewportY < b.baseY;
    const was = this.scrollState[0]();
    if (away && !was.away) this.awayBase = b.baseY;
    const newLines = away ? Math.max(0, b.baseY - this.awayBase) : 0;
    if (away !== was.away || newLines !== was.newLines) this.scrollState[1]({ away, newLines });
  }

  scrollToBottom() {
    this.term.scrollToBottom();
    this.updateScroll();
  }

  /** Scrolls to the previous (-1) or next (1) line where a prompt was sent; past the last one,
   *  back to the bottom. */
  jumpPrompt(dir: -1 | 1) {
    this.marks = this.marks.filter((m) => !m.isDisposed && m.line >= 0);
    const b = this.term.buffer.active;
    // A long command wraps over several rows: jump to its first one.
    const starts = this.marks.map((m) => {
      let y = m.line;
      while (y > 0 && b.getLine(y)?.isWrapped) y--;
      return y;
    });
    // A jump leaves the prompt one row below the top: that row is the current position.
    const here = b.viewportY + 1;
    const target = dir < 0 ? [...starts].reverse().find((y) => y < here) : starts.find((y) => y > here);
    if (target != null) this.term.scrollToLine(Math.max(0, target - 1));
    else if (dir > 0) this.term.scrollToBottom();
    this.updateScroll();
  }

  /** Records a submitted user prompt (keyboard Enter, Composer or Phone) for the Pinned Prompt Strip and Gutter Rail. */
  recordPrompt(rawText: string, source: PromptSource, ts = Date.now()) {
    const text = extractPromptText(rawText);
    const normal = this.term.buffer.active.type === "normal";
    let marker: IMarker | null = null;
    if (normal) {
      const last = this.marks[this.marks.length - 1];
      const line = this.term.buffer.active.baseY + this.term.buffer.active.cursorY;
      if (!last || last.isDisposed || last.line !== line) {
        marker = this.term.registerMarker(0) ?? null;
        if (marker) {
          this.marks.push(marker);
          if (this.marks.length > 1000) this.marks.shift()?.dispose();
        }
      } else {
        marker = last;
      }
    }
    if (!text) {
      if (marker) this.refreshRail();
      return;
    }
    const id = this.nextPromptId++;
    if (marker) this.markByPromptId.set(id, marker);
    const entry: PromptEntry = { id, text, ts, source, line: marker ? marker.line : null };
    const next = [...this.promptLogState[0](), entry].slice(-50);
    // Prune marker references dropped from the 50-entry prompt log.
    if (this.markByPromptId.size > 50) {
      const keep = new Set(next.map((e) => e.id));
      for (const k of this.markByPromptId.keys()) if (!keep.has(k)) this.markByPromptId.delete(k);
    }
    this.promptLogState[1](next);
    this.refreshRail();
  }

  /** Scrolls directly to a recorded prompt entry if its normal-buffer marker is still live. */
  scrollToPrompt(id: number): boolean {
    const m = this.markByPromptId.get(id);
    if (!m || m.isDisposed || m.line < 0) return false;
    const b = this.term.buffer.active;
    let y = m.line;
    while (y > 0 && b.getLine(y)?.isWrapped) y--;
    this.term.scrollToLine(Math.max(0, y - 1));
    this.updateScroll();
    return true;
  }

  private refreshRail() {
    const b = this.term.buffer.active;
    if (b.type !== "normal") {
      if (this.railTickState[0]().length) this.railTickState[1]([]);
      return;
    }
    const total = b.length;
    const entries = this.promptLogState[0]().map((e) => {
      const m = this.markByPromptId.get(e.id);
      return { ...e, line: m && !m.isDisposed && m.line >= 0 ? m.line : null };
    });
    this.railTickState[1](railPositions(entries, total));
  }

  /** Remembers the cursor line when the user submits a line (works for both normal and alt-screen prompt history). */
  private markPrompt() {
    const b = this.term.buffer.active;
    const y = b.baseY + b.cursorY;
    let start = y;
    while (start > 0 && b.getLine(start)?.isWrapped) start--;
    let raw = "";
    for (let row = start; row <= y; row++) raw += b.getLine(row)?.translateToString(true) ?? "";
    this.recordPrompt(raw, "kbd");
  }

  private input(data: string, binary = false) {
    if (this.handle == null) return;
    // While a raw replay is written, xterm re-answers old queries; drop only those replies,
    // never the user's keystrokes.
    if (this.suppressReplies > 0 && isTerminalReply(data)) return;
    // Ctrl+click on a link Kelpie opens: a program reading the mouse (Claude Code's fullscreen
    // mode) would open it a second time, so it does not get that click.
    if (!isMac && (this.hoveredUrl || this.hoveredFile) && isCtrlLeftClickReport(data)) return;
    void sendInput(this.handle, data, binary);
    // Keystrokes and pastes only: a terminal's own replies belong to that terminal.
    if (!isTerminalReply(data)) {
      if (data === "\r") this.markPrompt();
      for (const h of inputFanout(this.sessionId)) void sendInput(h, data, binary);
    }
  }

  write(data: Uint8Array | string) {
    this.term.write(data);
  }

  private onKey(e: KeyboardEvent): boolean {
    if (overlayOpen()) return false;
    if (e.type !== "keydown") return true;
    if (isAppShortcut(e, true)) return false;
    const key = e.key.toLowerCase();
    if (!isMac && e.ctrlKey && !e.altKey) {
      if (key === "c" && (e.shiftKey || this.term.hasSelection())) {
        if (this.term.hasSelection()) {
          void writeText(this.term.getSelection());
          this.term.clearSelection();
        }
        e.preventDefault();
        return false;
      }
      if (key === "v") {
        e.preventDefault();
        void this.pasteFromClipboard();
        return false;
      }
    }
    if (isMac && e.metaKey && key === "v") {
      e.preventDefault();
      void this.pasteFromClipboard();
      return false;
    }
    if (isMac && e.metaKey && key === "c") {
      if (this.term.hasSelection()) void writeText(this.term.getSelection());
      return false;
    }
    // Shift+Enter → ESC CR, the "newline without submit" agents (Claude Code, OMP) accept.
    if (key === "enter" && e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      this.input("\x1b\r");
      return false;
    }
    return true;
  }

  async pasteFromClipboard() {
    const text = await readText().catch(() => "");
    if (text) this.paste(text);
  }

  /** Every paste into a terminal (clipboard, drops, inserted paths, quick commands, prompts
   *  Kelpie types) goes through here, cleaned by `typedText`. */
  paste(text: string) {
    this.term.paste(typedText(text));
  }

  mount(parent: HTMLElement) {
    parent.appendChild(this.el);
    if (!this.opened) {
      this.term.open(this.el);
      this.opened = true;
    }
    this.enableWebgl();
    this.resizeObs = new ResizeObserver(() => {
      clearTimeout(this.resizeTimer);
      this.resizeTimer = window.setTimeout(() => this.fitNow(), 40);
    });
    this.resizeObs.observe(parent);
    this.fitNow();
  }

  /** Leaves the pane. The element moves to a hidden holder instead of leaving the document:
   *  detaching a live WebGL canvas costs Chromium 100–200 ms of synchronous work. The WebGL
   *  context stays until `releaseWebgl` (see MAX_HIDDEN_WEBGL). */
  unmount() {
    this.resizeObs?.disconnect();
    this.resizeObs = null;
    parkingLot().appendChild(this.el);
  }

  /** In a pane on screen (not in the parking lot). */
  get visible() {
    return this.el.isConnected && this.el.parentElement !== lot;
  }

  get hasWebgl() {
    return this.webgl !== null;
  }

  private enableWebgl() {
    if (!this.settings.webgl || this.webgl) return;
    try {
      const addon = new WebglAddon();
      addon.onContextLoss(() => {
        addon.dispose();
        if (this.webgl === addon) this.webgl = null;
      });
      this.term.loadAddon(addon);
      this.webgl = addon;
      // A new renderer reuses the shared glyph images, which a GPU reset since may have wiped.
      this.redrawGlyphs();
    } catch {
      this.webgl = null; // DOM renderer fallback
    }
  }

  /** Draws the text again after a GPU reset (no-op otherwise; the DOM renderer keeps no glyph images). */
  redrawGlyphs() {
    if (!this.webgl || this.glyphsFor === gpuResets) return;
    this.glyphsFor = gpuResets;
    this.term.clearTextureAtlas();
  }

  releaseWebgl() {
    this.webgl?.dispose();
    this.webgl = null;
  }

  /** Window shown again: a context the GPU dropped meanwhile comes back. */
  restoreWebgl() {
    if (this.visible) this.enableWebgl();
  }

  fitNow() {
    if (!this.visible) return;
    const dims = this.fit.proposeDimensions();
    if (!dims || !Number.isFinite(dims.cols) || !Number.isFinite(dims.rows) || dims.cols < 2 || dims.rows < 1) return;
    if (dims.cols !== this.term.cols || dims.rows !== this.term.rows) this.term.resize(dims.cols, dims.rows);
    if (this.handle != null && (this.sessionSize[0] !== dims.cols || this.sessionSize[1] !== dims.rows)) {
      this.sessionSize = [dims.cols, dims.rows];
      void daemon("session.resize", { handle: this.handle, cols: dims.cols, rows: dims.rows }).catch(() => {});
    }
  }

  /** Subscribes to the daemon session; replays only what this buffer is missing. */
  attach(handle: number): Promise<void> {
    // Window hidden: subscribe once it is shown again (see the visibilitychange listener).
    if (document.hidden) {
      waitingForShow.set(this, handle);
      return Promise.resolve();
    }
    const gen = ++this.attachGen;
    this.attached = true;
    const run = this.op.then(() => this.doAttach(handle, gen));
    this.op = run.catch(() => {});
    return run;
  }

  private async doAttach(handle: number, gen: number) {
    if (gen !== this.attachGen) return;
    if (this.handle !== handle) this.lastSeq = null; // different stream (daemon restarted)
    this.handle = handle;
    this.early = [];
    const reply = await attachTerminal(handle, this.lastSeq, (seq, data) => {
      if (gen !== this.attachGen) return;
      if (this.early) {
        this.early.push({ seq, data });
        return;
      }
      this.applyLive(handle, seq, data);
    }).catch((e) => {
      console.warn("attach failed", e);
      if (gen === this.attachGen) this.attached = false;
      return null;
    });
    if (!reply || gen !== this.attachGen) return;
    const output = b64ToBytes(reply.data);
    if (reply.mode === "reset") {
      this.term.reset();
      if (reply.cols > 0 && (reply.cols !== this.term.cols || reply.rows !== this.term.rows)) this.term.resize(reply.cols, reply.rows);
    }
    this.sessionSize = [reply.cols, reply.rows];
    if (output.length) {
      if (reply.raw) {
        // Replayed bytes may contain terminal queries; the app already got its answers.
        this.suppressReplies++;
        this.term.write(output, () => this.suppressReplies--);
      } else {
        this.term.write(output);
      }
    }
    const early = this.early;
    this.early = null;
    this.lastSeq = reply.seq;
    // What the reply already holds is dropped; a gap attaches again (and ends this attach's chunks).
    for (const chunk of early ?? []) {
      if (gen !== this.attachGen) break;
      this.applyLive(handle, chunk.seq, chunk.data);
    }
    this.fitNow();
  }

  /** A live chunk of output: applied only where it continues what this terminal has. A chunk past a gap would leave the screen
   *  wrong for as long as the program redraws only what changed, so the view attaches again from where it is instead, and the
   *  daemon sends what is missing. */
  private applyLive(handle: number, seq: number, data: Uint8Array) {
    const fit = this.lastSeq == null ? ({ kind: "apply", data } as const) : fitChunk(this.lastSeq, seq, data);
    if (fit.kind === "old") return;
    if (fit.kind === "gap") {
      console.warn(`terminal ${this.sessionId}: ${fit.missing} bytes of output missing at ${this.lastSeq} (handle ${handle}); attaching again`);
      // A new attach: chunks still on their way for this one are dropped by their generation.
      void this.attach(handle);
      return;
    }
    this.write(fit.data);
    this.lastSeq = seq;
    outputListener?.(this.sessionId);
  }

  detach(): Promise<void> {
    this.attachGen++;
    this.attached = false;
    this.early = null;
    const handle = this.handle;
    const run = this.op.then(() => (handle != null ? detachTerminal(handle).catch(() => {}) : undefined));
    this.op = run;
    return run;
  }

  focus() {
    this.term.focus();
  }

  dispose() {
    this.attachGen++;
    this.unmount();
    this.term.dispose();
  }

  applySettings(s: Settings) {
    this.settings = s;
    const look = sessionAppearance(this.sessionId, s);
    const o = this.term.options as Record<string, unknown>;
    // Only what changed: each option set makes xterm re-measure or repaint.
    const next: Record<string, unknown> = { fontFamily: look.fontFamily, fontSize: look.fontSize, lineHeight: look.lineHeight, cursorBlink: look.cursorBlink, cursorStyle: look.cursorStyle, scrollback: s.scrollback };
    for (const [k, v] of Object.entries(next)) if (o[k] !== v) o[k] = v;
    if (JSON.stringify(this.term.options.theme) !== JSON.stringify(look.theme)) this.term.options.theme = look.theme;
    // Renderer switch applies now (hidden views keep their context, so no remount does it).
    if (!s.webgl) this.releaseWebgl();
    else if (this.visible) this.enableWebgl();
    this.fitNow();
  }
}

/** Hidden holder for parked terminal elements (kept in the document, never rendered). */
let lot: HTMLDivElement | null = null;
function parkingLot(): HTMLDivElement {
  if (!lot || !lot.isConnected) {
    lot = document.createElement("div");
    lot.className = "term-parking";
    lot.style.display = "none";
    document.body.appendChild(lot);
  }
  return lot;
}

const views = new Map<string, TermView>();

// A GPU reset (display turned off and on, sleep, driver update) wipes the glyph images the WebGL
// renderer keeps. xterm restores its WebGL context but reuses those images, so panes then draw
// cell backgrounds and no text. Each restore counts as a reset; views draw their glyphs again
// once xterm's own restore handler has run.
let gpuResets = 0;
if (typeof document !== "undefined") {
  document.addEventListener("webglcontextlost", () => void gpuResets++, true);
  document.addEventListener("webglcontextrestored", () => setTimeout(() => {
    for (const v of views.values()) v.redrawGlyphs();
  }), true);
}
const parked: string[] = [];

export function getView(sessionId: string, settings: Settings): TermView {
  let v = views.get(sessionId);
  if (!v) {
    v = new TermView(sessionId, settings);
    views.set(sessionId, v);
  }
  const i = parked.indexOf(sessionId);
  if (i >= 0) parked.splice(i, 1);
  return v;
}

export const peekView = (sessionId: string) => views.get(sessionId);
export const allViews = () => [...views.values()];

/** Pane hidden: stop rendering and streaming but keep the buffer for a fast return. */
export function parkView(sessionId: string) {
  const v = views.get(sessionId);
  if (!v) return;
  v.unmount();
  void v.detach();
  if (!parked.includes(sessionId)) parked.push(sessionId);
  while (parked.length > MAX_PARKED) disposeView(parked.shift()!);
  // Oldest hidden views give their WebGL context back first.
  const withGl = parked.filter((id) => views.get(id)?.hasWebgl);
  for (const id of withGl.slice(0, Math.max(0, withGl.length - MAX_HIDDEN_WEBGL))) views.get(id)?.releaseWebgl();
}

export function disposeView(sessionId: string) {
  const v = views.get(sessionId);
  if (!v) return;
  void v.detach();
  v.dispose();
  views.delete(sessionId);
  const i = parked.indexOf(sessionId);
  if (i >= 0) parked.splice(i, 1);
}

// A hidden window (minimized or covered) gets its timers throttled to as little as once a
// minute, and xterm parses incoming output on timers: streams that keep arriving pile up and
// the window takes seconds to catch up when shown. So on-screen views unsubscribe while the
// window is hidden, like parked ones, and replay only what they missed when it is shown.
const waitingForShow = new Map<TermView, number>();
if (typeof document !== "undefined") {
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      for (const v of views.values()) {
        if (!v.visible || !v.attached || v.handle == null) continue;
        waitingForShow.set(v, v.handle);
        void v.detach();
      }
      return;
    }
    const waiting = [...waitingForShow];
    waitingForShow.clear();
    for (const [v, handle] of waiting) {
      // Disposed or parked meanwhile: its pane re-attaches it when shown.
      if (views.get(v.sessionId) !== v || !v.visible || v.attached) continue;
      // The newest handle asked for (a daemon reconnect while hidden asks again).
      void v.attach(handle);
    }
    for (const v of views.values()) v.restoreWebgl();
  });
}

/** Daemon reconnected: handles may have changed, buffers must be rebuilt from snapshots. */
export function resetStreams() {
  for (const v of views.values()) {
    v.lastSeq = null;
    v.handle = null;
    v.attached = false;
  }
}
