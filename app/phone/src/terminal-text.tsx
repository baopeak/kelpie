// A terminal session on the phone: either raw monospace rows (`mode="raw"`, for shells and full-screen TUIs) or
// structured coding-agent blocks (`mode="smart"`, separating user input, tool calls, tables, unsent desktop TUI drafts
// and compacting the TUI footer into one expandable strip). Follows the bottom while the reader is there, with pinch zoom
// and a floating jump-to-bottom / previous-prompt pill when scrolled away.
import { createEffect, createSignal, For, Match, onCleanup, Show, Switch } from "solid-js";
import { Icon } from "./icons";
import { t } from "./i18n";
import { store } from "./storage";
import { runCss } from "./term-style";
import type { ParsedTerminal, StyledLine, TermBlock } from "./term-blocks";
import type { Run } from "./screen-sync";

const ZOOM_KEY = "kelpie-zoom";
const MIN = 8;
const MAX = 24;

const [size, setSize] = createSignal(Math.min(MAX, Math.max(MIN, Number(store.get(ZOOM_KEY)) || 12)));

/** The new font size after a pinch that started at `start` px with fingers `from` apart and is now `to` apart. */
function pinchSize(start: number, from: number, to: number): number {
  if (!(from > 0) || !(to > 0)) return start;
  return Math.round(Math.min(MAX, Math.max(MIN, start * (to / from))) * 2) / 2;
}

/** Appends styled spans for one line into a DOM node. */
function appendStyled(parent: Node, text: string, runs: Run[] | null) {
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
    appendStyled(frag, props.line.text, props.line.runs);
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
}) {
  let scroller!: HTMLElement;
  let rawPre: HTMLPreElement | undefined;
  const pointers = new Map<number, { x: number; y: number }>();
  let pinch: { from: number; start: number } | null = null;
  const [away, setAway] = createSignal(false);
  const [footerOpen, setFooterOpen] = createSignal(false);

  const isSmart = () => props.mode === "smart" && !!props.parsed;

  const distance = () => {
    const [a, b] = [...pointers.values()];
    return Math.hypot(a.x - b.x, a.y - b.y);
  };

  const updateScroll = () => {
    if (!scroller) return;
    const atEnd = scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 36;
    setAway(!atEnd && scroller.scrollHeight > scroller.clientHeight + 40);
  };

  const scrollToBottom = () => {
    if (!scroller) return;
    scroller.scrollTop = scroller.scrollHeight;
    setAway(false);
  };

  const jumpPrevPrompt = () => {
    if (!scroller) return;
    const nodes = [...scroller.querySelectorAll<HTMLElement>('[data-term-block="user"]')];
    const curTop = scroller.scrollTop;
    const target = [...nodes].reverse().find((el) => el.offsetTop < curTop - 12);
    if (target) scroller.scrollTo({ top: Math.max(0, target.offsetTop - 8), behavior: "smooth" });
    else scroller.scrollTo({ top: 0, behavior: "smooth" });
  };

  // Raw mode DOM fill (keeps fast DocumentFragment updates).
  createEffect(() => {
    if (isSmart()) return;
    const pre = rawPre;
    if (!pre) return;
    const rows = props.rows;
    const styles = props.styles ?? [];
    const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 30;
    const fragment = document.createDocumentFragment();
    rows.forEach((row, rowIndex) => {
      appendStyled(fragment, row, styles[rowIndex] ?? null);
      if (rowIndex + 1 < rows.length) fragment.appendChild(document.createTextNode("\n"));
    });
    pre.replaceChildren(fragment);
    if (atEnd) pre.scrollTop = pre.scrollHeight;
    updateScroll();
  });

  // Smart mode auto-follow bottom when reader is already at the bottom.
  createEffect(() => {
    if (!isSmart()) return;
    const p = props.parsed;
    void p?.blocks.length;
    void p?.activity?.text;
    void p?.tuiDraft?.text;
    const el = scroller;
    if (!el) return;
    const atEnd = el.scrollTop + el.clientHeight >= el.scrollHeight - 40;
    if (atEnd) {
      queueMicrotask(() => {
        if (scroller) scroller.scrollTop = scroller.scrollHeight;
        setAway(false);
      });
    } else {
      updateScroll();
    }
  });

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
  onCleanup(() => pointers.clear());

  return (
    <div class="term-card" classList={{ dim: props.dim }} style={{ "--term-size": `${size()}px` }}>
      <Show when={props.canSwitchMode && props.onModeChange}>
        <div class="term-mode-bar">
          <div class="term-mode-seg" role="tablist" aria-label={t("Terminal view")}>
            <button type="button" role="tab" classList={{ on: isSmart() }} aria-selected={isSmart()} data-term-mode="smart" onClick={() => props.onModeChange?.("smart")}>{t("Reader")}</button>
            <button type="button" role="tab" classList={{ on: !isSmart() }} aria-selected={!isSmart()} data-term-mode="raw" onClick={() => props.onModeChange?.("raw")}>{t("Raw")}</button>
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
        </div>
      </Show>
      <Show
        when={isSmart()}
        fallback={
          <pre
            ref={(el) => { rawPre = el; scroller = el; }}
            class="screen"
            classList={{ dim: props.dim }}
            onScroll={updateScroll}
            onPointerDown={down}
            onPointerMove={move}
            onPointerUp={up}
            onPointerCancel={up}
          />
        }
      >
        <div
          ref={(el) => { scroller = el; }}
          class="screen term-smart"
          classList={{ dim: props.dim }}
          onScroll={updateScroll}
          onPointerDown={down}
          onPointerMove={move}
          onPointerUp={up}
          onPointerCancel={up}
        >
          <For each={props.parsed!.blocks}>{(block) => <BlockView block={block} />}</For>
          <Show when={props.parsed!.tuiDraft}>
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
        </div>
      </Show>
      <Show when={isSmart() && props.parsed?.footer}>
        {(foot) => (
          <div class="term-footer" classList={{ open: footerOpen() }} data-term-footer>
            <button type="button" class="term-footer-toggle" aria-expanded={footerOpen()} onClick={() => setFooterOpen(!footerOpen())}>
              <span class="term-footer-summary">{foot().summary}</span>
              <Icon name={footerOpen() ? "chevronUp" : "chevronDown"} size={16} />
            </button>
            <Show when={footerOpen()}>
              <div class="term-footer-raw">
                <For each={foot().rawLines}>{(l) => <div class="term-footer-line"><StyledText line={l} /></div>}</For>
              </div>
            </Show>
          </div>
        )}
      </Show>
      <Show when={away()}>
        <div class="term-jump-pill" data-term-jump>
          <Show when={isSmart() && props.parsed?.blocks.some((b) => b.kind === "user")}>
            <button type="button" class="term-jump-btn" aria-label={t("Previous prompt")} onClick={jumpPrevPrompt}><Icon name="chevronUp" size={16} /></button>
          </Show>
          <button type="button" class="term-jump-btn primary" onClick={scrollToBottom}>
            <Icon name="chevronDown" size={16} />
            <span>{t("Bottom")}</span>
          </button>
        </div>
      </Show>
    </div>
  );
}
