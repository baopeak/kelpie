// A terminal session on the phone: either raw monospace rows (`mode="raw"`, for shells and full-screen TUIs) or
// structured coding-agent blocks (`mode="smart"`, separating user input, tool calls, tables, unsent desktop TUI drafts
// and compacting the TUI footer into the bar at the top). Follows the bottom while the reader is there. Once they move up, or while a
// finger is on it, the text stands still however fast the agent writes, older text can be brought in above it, and a floating
// jump-to-bottom / previous-prompt pill goes back to what is live. Pinch zoom.
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch, untrack } from "solid-js";
import { segments, sliceRuns } from "./files";
import { canOpenFiles } from "./files-state";
import { Follower } from "./follow";
import { Icon } from "./icons";
import { t } from "./i18n";
import { dropShown, nextRequest, type OlderPage, type OlderRequest, type Said } from "./older";
import { Rich } from "./rich";
import { store } from "./storage";
import { runCss } from "./term-style";
import { parseTerminalScreen, reuseBlocks, type ParsedTerminal, type StyledLine, type TermBlock } from "./term-blocks";
import type { Run } from "./screen-sync";

const ZOOM_KEY = "kelpie-zoom";
const MIN = 8;
const MAX = 24;
/** Older text goes in once the text has stood still this long: putting it in under a moving finger or a flick would stop the flick. */
const STILL_MS = 120;
/** Pages with nothing to show (a long stretch of tool output) passed over in one go. */
const EMPTY_PAGES = 6;

const [size, setSize] = createSignal(Math.min(MAX, Math.max(MIN, Number(store.get(ZOOM_KEY)) || 12)));

/** The new font size after a pinch that started at `start` px with fingers `from` apart and is now `to` apart. */
function pinchSize(start: number, from: number, to: number): number {
  if (!(from > 0) || !(to > 0)) return start;
  return Math.round(Math.min(MAX, Math.max(MIN, start * (to / from))) * 2) / 2;
}

/** One line with its colours, and what can be tapped in it (a path, a web address) as an element of its own around its coloured pieces. */
function appendLine(parent: Node, text: string, runs: Run[] | null) {
  const segs = segments(text, canOpenFiles());
  if (!segs) return appendStyled(parent, text, runs);
  let at = 0;
  for (const s of segs) {
    let into = parent;
    if (s.path || s.url || s.local) {
      const el = document.createElement(s.url ? "a" : "span");
      el.className = "path";
      if (el instanceof HTMLAnchorElement) {
        el.href = s.url!;
        el.target = "_blank";
        el.rel = "noopener noreferrer";
      } else {
        el.setAttribute("role", "link");
        if (s.local) el.dataset.local = s.local;
        else el.dataset.path = s.path!;
        if (s.line) el.dataset.line = String(s.line);
      }
      parent.appendChild(el);
      into = el;
    }
    appendStyled(into, s.text, runs && sliceRuns(runs, at, at + s.text.length));
    at += s.text.length;
  }
}

/** Appends styled spans for one line into a DOM node. */
function appendStyled(parent: Node, was: string, runs: Run[] | null) {
  // Claude's bullet: an iPhone draws this character as a picture, large and white, whatever its colour is.
  const text = was.replaceAll("\u23fa", "\u25cf");
  if (!runs?.length) {
    parent.appendChild(document.createTextNode(text));
    return;
  }
  let at = 0;
  for (const [len, fg, bg, attrs] of runs) {
    const end = Math.min(text.length, at + len);
    if (end > at) {
      const span = document.createElement("span");
      span.textContent = text.slice(at, end);
      const css = runCss(fg, bg, attrs);
      if (css.color) span.style.color = css.color;
      if (css.backgroundColor) span.style.backgroundColor = css.backgroundColor;
      if (css.fontWeight) span.style.fontWeight = css.fontWeight;
      if (css.fontStyle) span.style.fontStyle = css.fontStyle;
      if (css.opacity) span.style.opacity = css.opacity;
      if (css.textDecoration) span.style.textDecoration = css.textDecoration;
      parent.appendChild(span);
    }
    at = end;
  }
  if (at < text.length) parent.appendChild(document.createTextNode(text.slice(at)));
}

/** Renders one `StyledLine` with exact ANSI colour runs. */
function StyledText(props: { line: StyledLine; class?: string }) {
  let el!: HTMLSpanElement;
  createEffect(() => {
    const frag = document.createDocumentFragment();
    appendLine(frag, props.line.text, props.line.runs);
    el.replaceChildren(frag);
  });
  return <span ref={el} class={props.class} />;
}

/** Strips background fill and inverse attribute so terminal user-prompt pills blend cleanly into the Kelpie Rust user card. */
function stripBg(line: StyledLine): StyledLine {
  if (!line.runs?.length) return line;
  return {
    text: line.text,
    runs: line.runs.map(([len, fg, _bg, attrs]) => [len, fg, -1, attrs & ~16]),
  };
}

function ToolBlock(props: { block: Extract<TermBlock, { kind: "tool" }> }) {
  const collapsible = () => props.block.details.length > 4;
  return (
    <Show
      when={collapsible()}
      fallback={
        <div class={`term-block term-tool st-${props.block.status}`} data-term-block="tool">
          <div class="term-tool-head"><StyledText line={props.block.title} /></div>
          <Show when={props.block.details.length}>
            <div class="term-tool-lines">
              <For each={props.block.details}>{(d) => <div class="term-tool-line"><StyledText line={d} /></div>}</For>
            </div>
          </Show>
        </div>
      }
    >
      <details class={`term-block term-tool st-${props.block.status}`} data-term-block="tool">
        <summary class="term-tool-head">
          <StyledText line={props.block.title} />
          <span class="term-tool-count">{t("{n} lines", { n: props.block.details.length })}</span>
        </summary>
        <div class="term-tool-lines">
          <For each={props.block.details}>{(d) => <div class="term-tool-line"><StyledText line={d} /></div>}</For>
        </div>
      </details>
    </Show>
  );
}

function BlockView(props: { block: TermBlock }) {
  return (
    <Switch>
      <Match when={props.block.kind === "user"}>
        <div class="term-block user" data-term-block="user">
          <div class="term-role">{t("You")}</div>
          <For each={(props.block as Extract<TermBlock, { kind: "user" }>).lines}>
            {(l) => <div class="term-user-line"><StyledText line={stripBg(l)} /></div>}
          </For>
        </div>
      </Match>
      <Match when={props.block.kind === "tool"}>
        <ToolBlock block={props.block as Extract<TermBlock, { kind: "tool" }>} />
      </Match>
      <Match when={props.block.kind === "table"}>
        <div class="term-block table" data-term-block="table">
          <div class="term-hscroll">
            <For each={(props.block as Extract<TermBlock, { kind: "table" }>).lines}>
              {(l) => <div class="term-table-row"><StyledText line={l} /></div>}
            </For>
          </div>
        </div>
      </Match>
      <Match when={props.block.kind === "list"}>
        <div class="term-block list" data-term-block="list">
          <For each={(props.block as Extract<TermBlock, { kind: "list" }>).items}>
            {(it) => (
              <div class="term-list-item">
                <StyledText line={it.marker} class="term-list-marker" />
                <StyledText line={it.body} class="term-list-body" />
              </div>
            )}
          </For>
        </div>
      </Match>
      <Match when={props.block.kind === "prose"}>
        <div class="term-block prose-block" data-term-block="prose">
          <For each={(props.block as Extract<TermBlock, { kind: "prose" }>).paragraphs}>
            {(p) => <p class="term-para"><StyledText line={p} /></p>}
          </For>
        </div>
      </Match>
      <Match when={props.block.kind === "meta"}>
        <div class="term-block meta" data-term-block="meta">
          <StyledText line={(props.block as Extract<TermBlock, { kind: "meta" }>).line} />
        </div>
      </Match>
    </Switch>
  );
}

/** Terminal rows with their colours, filled in one go. */
function RawRows(props: { rows: string[]; styles: (Run[] | null)[] }) {
  let pre!: HTMLPreElement;
  createEffect(() => {
    const { rows, styles } = props;
    const fragment = document.createDocumentFragment();
    rows.forEach((row, i) => {
      appendLine(fragment, row, styles[i] ?? null);
      if (i + 1 < rows.length) fragment.appendChild(document.createTextNode("\n"));
    });
    pre.replaceChildren(fragment);
  });
  return <pre class="screen-rows" ref={pre} />;
}

function SaidRow(props: { said: Said }) {
  return (
    <Switch fallback={<div class="term-said"><Rich text={props.said.text} /></div>}>
      <Match when={props.said.kind === "user"}>
        <div class="term-block user" data-term-block="user">
          <div class="term-role">{t("You")}</div>
          <div class="term-user-line term-said"><Rich text={props.said.text} /></div>
        </div>
      </Match>
      <Match when={props.said.kind === "tool"}>
        <div class="term-block meta" data-term-block="meta">{props.said.text}</div>
      </Match>
    </Switch>
  );
}

/** One page of older text: the conversation's messages, or terminal lines shown as the screen under them is. */
function OlderView(props: { page: OlderPage; smart: boolean }) {
  const p = props.page;
  if (p.source === "conversation") return <div class="term-older"><For each={p.entries}>{(said) => <SaidRow said={said} />}</For></div>;
  return (
    <Show when={props.smart} fallback={<RawRows rows={p.rows} styles={p.styles} />}>
      {/* `hasPrompt`: no input box or footer is looked for at the end of what is a piece of the middle. */}
      <div class="term-older"><For each={parseTerminalScreen(p.rows, p.styles, { hasPrompt: true }).blocks}>{(b) => <BlockView block={b} />}</For></div>
    </Show>
  );
}

export function TerminalText(props: {
  rows: string[];
  styles?: (Run[] | null)[];
  dim?: boolean;
  /** Structured blocks parsed for coding agents (when undefined or `mode === "raw"`, renders raw `<pre>`). */
  parsed?: ParsedTerminal;
  mode?: "smart" | "raw";
  canSwitchMode?: boolean;
  onModeChange?: (mode: "smart" | "raw") => void;
  canType?: boolean;
  onSendKey?: (key: string) => void;
  onInterrupt?: (hint: "esc2" | "esc") => void;
  /** Asks the computer for text from before what is shown: a page, "none" when there is none, "failed" when it did not answer. Absent: it cannot. */
  loadOlder?: (request: OlderRequest) => Promise<OlderPage | "none" | "failed">;
}) {
  let scroller!: HTMLDivElement;
  const follower = new Follower();
  const pointers = new Map<number, { x: number; y: number }>();
  let pinch: { from: number; start: number } | null = null;
  const [following, setFollowing] = createSignal(true);
  const [touching, setTouching] = createSignal(false);
  const [footerOpen, setFooterOpen] = createSignal(false);
  /** Older text above the screen, the oldest page first, and how the next one stands ("none": there was never any). */
  const [pages, setPages] = createSignal<OlderPage[]>([]);
  const [older, setOlder] = createSignal<"idle" | "loading" | "none" | "failed">("idle");
  /** Raised when the text goes back to its end: a page asked for before that is not put in any more. */
  let visit = 0;
  /** The last time the text or a finger on it moved. */
  let lastMoved = 0;
  let gone = false;

  // A memo, not a function: `parsed` is new with every frame, and what follows a change of view must not run with each.
  const isSmart = createMemo(() => props.mode === "smart" && !!props.parsed);

  /** What is on the screen: as it comes while the reader follows it, else as it was when they moved away or put a finger down. */
  const shown = createMemo<{ rows: string[]; styles: (Run[] | null)[]; parsed?: ParsedTerminal }>((was) => {
    if (was && (!following() || touching())) return was;
    const parsed = props.parsed;
    return { rows: props.rows, styles: props.styles ?? [], parsed: parsed && { ...parsed, blocks: reuseBlocks(was?.parsed?.blocks ?? [], parsed.blocks) } };
  });
  const behind = createMemo(() => {
    const [now, then] = [props.rows, shown().rows];
    return now !== then && (now.length !== then.length || now.some((r, i) => r !== then[i]));
  });

  const distance = () => {
    const [a, b] = [...pointers.values()];
    return Math.hypot(a.x - b.x, a.y - b.y);
  };

  const stick = () => {
    if (untrack(following) && !untrack(touching) && scroller) follower.stick(scroller);
  };

  /** Back to what is live. The older text goes: the screen moves on meanwhile, and there would be a hole between the two. */
  const follow = () => {
    visit++;
    setPages([]);
    setOlder("idle");
    setFollowing(true);
    queueMicrotask(stick);
  };

  const leave = () => {
    follower.leave(scroller);
    setFollowing(false);
  };

  const scrolled = () => {
    lastMoved = performance.now();
    const now = follower.scrolled(scroller);
    if (now && !following()) return follow();
    setFollowing(now);
    if (!now && older() === "idle" && scroller.scrollTop < scroller.clientHeight) void bringOlder();
  };

  const canBring = () => !!props.loadOlder && older() !== "none" && nextRequest(shown().rows, pages()) !== null;

  /** Brings in the page before the first one shown. */
  const bringOlder = async () => {
    const load = props.loadOlder;
    if (!load || older() === "loading" || !canBring()) return;
    const mine = visit;
    setOlder("loading");
    let got: OlderPage | "none" | "failed" = "none";
    let before = pages();
    for (let i = 0; i < EMPTY_PAGES; i++) {
      const request = nextRequest(shown().rows, before);
      if (!request) break;
      got = await load(request);
      if (mine !== visit || gone) return;
      if (typeof got === "string") break;
      if (got.source === "conversation" && !before.some((p) => p.source === "conversation")) got = { ...got, entries: dropShown(got.entries, [...before.flatMap((p) => (p.source === "rows" ? p.rows : [])), ...shown().rows]) };
      before = [got, ...before];
      if (got.source === "rows" || got.entries.length) break;
    }
    while (touching() || performance.now() - lastMoved < STILL_MS) {
      await new Promise((r) => setTimeout(r, STILL_MS / 2));
      if (mine !== visit || gone) return;
    }
    if (got === "failed") return void setOlder("failed");
    if (got === "none" && !before.some((p) => p.source === "rows" || p.entries.length)) return void setOlder("none");
    const first = got === "none" ? before.map((p, i) => (i ? p : p.source === "rows" ? { ...p, more: false } : { ...p, before: null })) : before;
    follower.keep(scroller, () => {
      setPages(first);
      setOlder("idle");
    });
  };

  /** The button at the top: the reader asked, so some of what came in shows. */
  const askOlder = async () => {
    leave();
    const at = scroller.scrollTop;
    await bringOlder();
    if (!gone && at < 8 && scroller.scrollTop > at) scroller.scrollTo({ top: Math.max(0, scroller.scrollTop - scroller.clientHeight * 0.6) });
  };

  const jumpPrevPrompt = () => {
    leave();
    const box = scroller.getBoundingClientRect();
    const tops = [...scroller.querySelectorAll<HTMLElement>('[data-term-block="user"]')].map((el) => el.getBoundingClientRect().top - box.top + scroller.scrollTop);
    const target = tops.reverse().find((top) => top < scroller.scrollTop - 12);
    scroller.scrollTo({ top: target === undefined ? 0 : Math.max(0, target - 8), behavior: "smooth" });
  };

  // The text or its size changed: at its end again, once everything in it is in place.
  createEffect(() => {
    void shown();
    void size();
    queueMicrotask(stick);
  });
  createEffect(on(isSmart, follow, { defer: true }));
  onMount(() => {
    // The keyboard, a card above or the footer took some of the room.
    const room = new ResizeObserver(stick);
    room.observe(scroller);
    onCleanup(() => room.disconnect());
  });
  onCleanup(() => {
    gone = true;
    pointers.clear();
  });

  const touched = (e: TouchEvent) => {
    // A lift counts too: the browser is still settling the scroll it ends.
    lastMoved = performance.now();
    setTouching(e.touches.length > 0);
    queueMicrotask(stick);
  };
  const down = (e: PointerEvent) => {
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2) pinch = { from: distance(), start: size() };
  };
  const move = (e: PointerEvent) => {
    if (!pointers.has(e.pointerId)) return;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pointers.size === 2 && pinch) setSize(pinchSize(pinch.start, pinch.from, distance()));
  };
  const up = (e: PointerEvent) => {
    pointers.delete(e.pointerId);
    if (pointers.size < 2 && pinch) {
      pinch = null;
      store.set(ZOOM_KEY, String(size()));
    }
  };

  return (
    <div class="term-card" classList={{ dim: props.dim }} style={{ "--term-size": `${size()}px` }}>
      <Show when={props.canSwitchMode && props.onModeChange}>
        <div class="term-mode-bar">
          <div class="term-mode-seg" role="tablist" aria-label={t("Terminal view")}>
            <button type="button" role="tab" classList={{ on: isSmart() }} aria-selected={isSmart()} data-term-mode="smart" onClick={() => props.onModeChange?.("smart")}>{t("Reader")}</button>
            <button type="button" role="tab" classList={{ on: !isSmart() }} aria-selected={!isSmart()} data-term-mode="raw" onClick={() => props.onModeChange?.("raw")}>{t("Raw")}</button>
          </div>
          <Show when={isSmart() && props.parsed?.footer}>
            {(foot) => (
              <button type="button" class="term-footer-toggle" data-term-footer aria-expanded={footerOpen()} onClick={() => setFooterOpen(!footerOpen())}>
                <span class="term-footer-summary">{foot().summary}</span>
                <Icon name={footerOpen() ? "chevronUp" : "chevronDown"} size={16} />
              </button>
            )}
          </Show>
        </div>
        <Show when={isSmart() && footerOpen() && props.parsed?.footer}>
          {(foot) => <div class="term-footer-raw"><For each={foot().rawLines}>{(l) => <div class="term-footer-line"><StyledText line={l} /></div>}</For></div>}
        </Show>
      </Show>
      <div
        ref={scroller}
        class="screen"
        classList={{ dim: props.dim, "term-smart": isSmart() }}
        onScroll={scrolled}
        onTouchStart={touched}
        onTouchEnd={touched}
        onTouchCancel={touched}
        onPointerDown={down}
        onPointerMove={move}
        onPointerUp={up}
        onPointerCancel={up}
      >
        <Show when={props.loadOlder}>
          <div class="term-older-top">
            <Show when={canBring()} fallback={<Show when={older() === "none"} fallback={<Show when={pages().length}><span data-older-start>{t("The beginning.")}</span></Show>}><span data-older-none>{t("There is no older text: the program keeps only what is on its screen.")}</span></Show>}>
              <button type="button" class="term-mini-btn" data-older={older()} disabled={older() === "loading"} onClick={() => void askOlder()}>
                {older() === "loading" ? t("Loading older text…") : older() === "failed" ? t("Older text did not load. Try again") : t("Show older text")}
              </button>
            </Show>
          </div>
        </Show>
        <For each={pages()}>{(page) => <OlderView page={page} smart={isSmart()} />}</For>
        <Show when={pages().some((p) => p.source === "conversation")}>
          <div class="term-older-line" role="separator">{t("Messages above · screen below")}</div>
        </Show>
        <Show when={isSmart()} fallback={<RawRows rows={shown().rows} styles={shown().styles} />}>
          <For each={shown().parsed?.blocks}>{(block) => <BlockView block={block} />}</For>
            <Show when={shown().parsed?.tuiDraft}>
              {(draft) => (
                <div class="term-draft-card" role="status" data-tui-draft>
                  <div class="term-draft-head">
                    <span class="term-role">{t("You · Draft on computer")}</span>
                    <Show when={draft().hasImages}><span class="term-draft-badge">{t("Images attached")}</span></Show>
                  </div>
                  <div class="term-draft-text">{draft().text}</div>
                  <Show when={props.canType && props.onSendKey}>
                    <div class="term-draft-actions">
                      <button type="button" class="btn primary" data-tui-draft-send onClick={() => props.onSendKey?.("enter")}>{t("Send draft (⏎)")}</button>
                      <button type="button" class="btn" data-tui-draft-clear onClick={() => props.onSendKey?.("ctrl-u")}>{t("Clear draft (⌃U)")}</button>
                    </div>
                  </Show>
                </div>
              )}
            </Show>
        </Show>
      </div>
      <Show when={isSmart() && props.parsed?.activity}>
        {(act) => (
          <div class="term-activity-chip" role="status" data-term-activity>
            <span class="term-activity-text">{act().text}</span>
            <Show when={props.canType && act().interruptHint && props.onInterrupt}>
              <button type="button" class="term-mini-btn danger" data-term-interrupt onClick={() => props.onInterrupt?.(act().interruptHint!)}>
                {act().interruptHint === "esc2" ? t("Stop (Esc×2)") : t("Stop (Esc)")}
              </button>
            </Show>
          </div>
        )}
      </Show>
      <Show when={!following()}>
        <div class="term-jump-pill" data-term-jump>
          <Show when={shown().parsed?.blocks.some((b) => b.kind === "user") || pages().length}>
            <button type="button" class="term-jump-btn" aria-label={t("Previous prompt")} onClick={jumpPrevPrompt}><Icon name="chevronUp" size={16} /></button>
          </Show>
          <button type="button" class="term-jump-btn primary" onClick={follow}>
            <Icon name="chevronDown" size={16} />
            <span>{behind() ? t("New output") : t("Bottom")}</span>
          </button>
        </div>
      </Show>
    </div>
  );
}
