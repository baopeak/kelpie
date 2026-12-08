import { For, Match, Show, Switch, createEffect, createMemo, createResource, createSignal, lazy, on, onCleanup, onMount } from "solid-js";
import { Portal } from "solid-js/web";
import DOMPurify from "dompurify";
import { sessionLabel, store } from "../lib/store";
import { CHECKPOINT_API } from "../lib/checkpoint-api";
import { bookmarks, findReply } from "../lib/chat-bookmarks";
import { listTurns, turnsByMessage } from "../lib/checkpoints";
import { findPane } from "../lib/layout";
import { getController, switchToTerminal } from "../chat/mode-switch";
import { CHAT_SANITIZE, chatMarkdownHtml, fileRefInCode, findFileRefs, linkifyText, parseChatLink } from "../chat/chat-links";
import { imageUrl } from "../chat/chat-images";
import { type AgentRun, formatDuration, mergeRuns } from "../chat/agent-runs";
import { mountAttach, type ChatItem, type UserImage } from "../chat/chat-model";
import { fromDaemonEvent } from "../chat/chat-queue";
import { followsLatest } from "../chat/follow-latest";
import { PINNED_REACH, lastPromptBefore, pinnedPromptId, renderedPrompts } from "../chat/pinned-prompt";
import { openTable, stableEnd } from "../chat/streaming-markdown";
import { describeTool, diffStats, unifiedFiles } from "../chat/tool-view";
import type { Project } from "../lib/types";
import { Icon } from "./icons";
import { ChatComposer } from "./chat-composer";
import { BookmarkButton, CopyButton, copyText } from "./chat-copy";
import { openChatFile, openChatLink } from "./chat-open-file";
import { openContextMenu } from "./context-menu";
import { forkMenuItems } from "../lib/fork";
import { fileRefMenuItems, linkMenuItems } from "./path-menu";
import { clock, type FileChange, fullClock, PermissionCard, ThinkingRow, ToolRow, ToolRun, TurnFiles } from "./chat-rows";
import { openLightbox } from "./image-lightbox";
import { isAgentKind, kindInfo } from "../lib/agents";
import { t } from "../lib/i18n";

const RENDER_WINDOW = 300;
/** A jump has landed once its scrolling has been quiet this long (not every WebView has `scrollend`). */
const JUMP_QUIET_MS = 150;
const FLASH_MS = 1200;
const BOTTOM_FRAMES = 60;
const BOTTOM_CALM_FRAMES = 3;
/** A thumbnail is read when its row comes this close to the transcript's view. */
const THUMBNAIL_NEAR_PX = 600;

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** The turn panel's undo preview, loaded the first time a chat offers an undo. */
const UndoDialog = lazy(() => import("./turn-timeline").then((m) => ({ default: m.UndoDialog })));
const AgentMapDialog = lazy(() => import("./agent-map").then((m) => ({ default: m.AgentMapDialog })));

// The code block copy button's icons (our own constant markup); `.copied` shows the tick.
const COPY_ICONS =
  '<svg class="i-copy" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M3.5 10.5h-1v-8h8v1"/></svg>' +
  '<svg class="i-done" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7"/></svg>';

const toHtml = (text: string) => DOMPurify.sanitize(chatMarkdownHtml(text), CHAT_SANITIZE);

/** Dragging over text to select it ends in a click too: that one should not follow anything. */
const selecting = () => window.getSelection()?.isCollapsed === false;

/** Sanitized markdown whose code blocks get a copy button and whose inline code naming a file gets
 *  marked (given a project; nothing is looked up until a click). Both are added to the DOM
 *  afterwards, never spliced into the sanitized markup: some WebKit builds serialize `<` and `>`
 *  unescaped in attribute values, so a string edit could turn an attribute into live markup. */
function MarkdownHtml(props: { text: string; project?: Project; class?: string; onClick?: (e: MouseEvent) => void; onContextMenu?: (e: MouseEvent) => void }) {
  let el!: HTMLDivElement;
  createEffect(() => {
    el.innerHTML = toHtml(props.text);
    for (const pre of el.querySelectorAll("pre")) {
      const block = document.createElement("div");
      block.className = "code-block";
      const button = document.createElement("button");
      button.type = "button";
      button.className = "code-copy";
      button.title = t("Copy");
      button.setAttribute("aria-label", t("Copy"));
      button.innerHTML = COPY_ICONS;
      pre.replaceWith(block);
      block.append(button, pre);
    }
    if (!props.project) return;
    for (const code of el.querySelectorAll<HTMLElement>(":not(pre) > code")) {
      const text = code.textContent ?? "";
      if (code.closest("a") || !fileRefInCode(text)) continue;
      code.dataset.fileRef = text;
      code.classList.add("file-ref");
    }
    markProseFiles(el);
  });
  return <div ref={el} class={props.class} onClick={props.onClick} onContextMenu={props.onContextMenu} />;
}

/** Files the reply names in its plain text (`redraw_element.py`, `src/a.ts:42`) become spans like a file in inline code. Built with the
 *  DOM, never as markup; links, code and code blocks keep their own handling. */
function markProseFiles(root: HTMLElement) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => (n.parentElement?.closest("a, code, pre, .code-block, [data-file-ref]") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT),
  });
  const nodes: Text[] = [];
  while (walker.nextNode()) nodes.push(walker.currentNode as Text);
  for (const node of nodes) {
    const text = node.data;
    const refs = findFileRefs(text).filter((r) => fileRefInCode(r.text));
    if (!refs.length) continue;
    const parts = document.createDocumentFragment();
    let at = 0;
    for (const r of refs) {
      if (r.start > at) parts.append(text.slice(at, r.start));
      const span = document.createElement("span");
      span.className = "file-ref";
      span.dataset.fileRef = r.text;
      span.textContent = r.text;
      parts.append(span);
      at = r.end;
    }
    if (at < text.length) parts.append(text.slice(at));
    node.replaceWith(parts);
  }
}

/** A code block's button copies its code; links and inline code naming a file are followed. All of
 *  it is the agent's text: `data-href` and `data-file-ref` only ever go through the parsers. An
 *  `<a>` the agent wrote as HTML has no `data-href`, only what DOMPurify left of its `href`. No
 *  click navigates the window, even on something the sanitizer should already have removed. */
const onMarkdownClick = (project?: Project, onOpenFile?: () => void) => (e: MouseEvent) => {
  const target = e.target as HTMLElement;
  const copy = target.closest<HTMLElement>(".code-copy");
  if (copy) {
    copyText(copy.parentElement?.querySelector("pre")?.textContent ?? "", copy);
    return;
  }
  if (target.closest("a, area, form, button, input")) e.preventDefault();
  // Only a picture that loaded: a remote one is stopped by the content policy, and is not enlarged either.
  const img = target.closest("img");
  if (img && img.naturalWidth > 0) {
    if (!selecting()) openLightbox([{ url: img.currentSrc || img.src, name: img.alt || t("Picture") }], 0, img);
    return;
  }
  const a = target.closest("a");
  if (a) {
    if (!selecting()) openChatLink(a.dataset.href ?? a.getAttribute("href") ?? "", project, onOpenFile, e);
    return;
  }
  const code = target.closest<HTMLElement>("[data-file-ref]");
  const ref = code && project && !selecting() ? fileRefInCode(code.dataset.fileRef ?? "") : null;
  if (ref) void openChatFile(project!, ref, onOpenFile, undefined, e);
};

/** A right click on a link or a named file: open it, or copy the address or the file's paths. Elsewhere (or over a selection) the
 *  usual menu stays. */
const onMarkdownMenu = (project?: Project, onOpenFile?: () => void) => (e: MouseEvent) => {
  if (selecting()) return;
  const target = e.target as HTMLElement;
  const a = target.closest<HTMLElement>("a");
  if (a) {
    const link = parseChatLink(a.dataset.href ?? a.getAttribute("href") ?? "");
    if (link.kind === "web") openContextMenu(e, linkMenuItems(link.url, () => openChatLink(link.url)));
    else if (link.kind === "file" && project) openContextMenu(e, fileRefMenuItems(project, link, onOpenFile, undefined, e));
    return;
  }
  const code = target.closest<HTMLElement>("[data-file-ref]");
  const ref = code && project ? fileRefInCode(code.dataset.fileRef ?? "") : null;
  if (ref) openContextMenu(e, fileRefMenuItems(project!, ref, onOpenFile, undefined, e));
};

/** `onOpenFile`: a link in it is about to open a file, for a dialog that shows it to get out of the way. */
export function Markdown(props: { text: string; project?: Project; onOpenFile?: () => void }) {
  return (
    <MarkdownHtml class="msg-assistant" text={props.text} project={props.project}
      onClick={onMarkdownClick(props.project, props.onOpenFile)} onContextMenu={onMarkdownMenu(props.project, props.onOpenFile)} />
  );
}

/** A reply that is still arriving: finished blocks as markdown, the open one as plain text (or
 *  as a table once it is one: only that open table is parsed again per delta). */
function StreamingMarkdown(props: { text: string; project?: Project }) {
  const cut = createMemo(() => stableEnd(props.text));
  const done = createMemo(() => props.text.slice(0, cut()));
  const tail = () => props.text.slice(cut());
  return (
    <div class="msg-assistant" onClick={onMarkdownClick(props.project)} onContextMenu={onMarkdownMenu(props.project)}>
      <MarkdownHtml text={done()} project={props.project} />
      <Show when={openTable(tail())} fallback={<div style={{ "white-space": "pre-wrap" }}>{tail()}</div>}>
        <MarkdownHtml text={tail()} project={props.project} />
      </Show>
    </div>
  );
}

type Tool = Extract<ChatItem, { kind: "tool" }>;

const isExplore = (it: ChatItem): it is Tool => it.kind === "tool" && ["read", "search"].includes(describeTool(it).category);

/** Runs of 2+ consecutive reads/searches (folded into one row, keyed by their first item), and
 *  the files each turn changed (keyed by its result). Only structure is read here, so streamed
 *  text does not recompute it. */
function transcriptShape(items: ChatItem[]) {
  const runs = new Map<string, Tool[]>();
  const member = new Set<string>();
  const turnFiles = new Map<string, FileChange[]>();
  let run: Tool[] = [];
  const endRun = () => {
    if (run.length >= 2) {
      runs.set(run[0].id, run);
      for (const t of run.slice(1)) member.add(t.id);
    }
    run = [];
  };
  let changed = new Map<string, FileChange>();
  for (const it of items) {
    if (isExplore(it)) run.push(it);
    else endRun();
    if (it.kind === "tool" && it.diff?.length) {
      for (const d of it.diff) {
        const s = diffStats(d.text);
        const f = changed.get(d.path) ?? { path: d.path, adds: 0, dels: 0 };
        changed.set(d.path, { ...f, adds: f.adds + s.adds, dels: f.dels + s.dels });
      }
    } else if (it.kind === "result") {
      const files = it.diff ? unifiedFiles(it.diff) : [...changed.values()];
      if (files.length) turnFiles.set(it.id, files);
      changed = new Map();
    }
  }
  endRun();
  return { runs, member, turnFiles };
}

/** The date and time a message was sent, in the top right corner. */
function Stamp(props: { at?: number }) {
  return <Show when={props.at}><span class="msg-time" title={fullClock(props.at!)}>{clock(props.at!)}</span></Show>;
}

/** A message's pictures, each a thumbnail that enlarges (the caret staying in the composer, for the
 *  lightbox to give the keyboard back to), or its name when it cannot be shown: gone from disk, not in
 *  the log, not a place to read from. Nothing is read until the row nears the view of `root`, the
 *  transcript's scroller: up to 300 rows are mounted, most of them out of sight. `onLoad`: the row
 *  just changed height. */
function UserImages(props: { images: UserImage[]; pending?: boolean; root: () => HTMLElement; onLoad: () => void }) {
  let row!: HTMLDivElement;
  const [near, setNear] = createSignal(false);
  onMount(() => {
    const seen = new IntersectionObserver((entries) => {
      if (!entries.some((e) => e.isIntersecting)) return;
      setNear(true);
      seen.disconnect();
    }, { root: props.root(), rootMargin: `${THUMBNAIL_NEAR_PX}px 0px` });
    seen.observe(row);
    onCleanup(() => seen.disconnect());
  });
  /** Per picture: undefined while it is being fetched, null when there is nothing to show. */
  const [urls, setUrls] = createSignal<(string | null)[]>([]);
  createEffect(() => {
    if (!near()) return;
    let current = true;
    onCleanup(() => (current = false));
    void Promise.all(props.images.map((img) => imageUrl(img))).then((list) => current && setUrls(list));
  });
  const fail = (i: number) => setUrls((list) => list.map((u, at) => (at === i ? null : u)));
  const open = (i: number, from: Element) => {
    const shown = props.images.flatMap((img, at) => (urls()[at] ? [{ url: urls()[at]!, name: img.name, at }] : []));
    openLightbox(shown, shown.findIndex((s) => s.at === i), from);
  };
  return (
    <div class="msg-user-images" ref={row} style={{ opacity: props.pending ? 0.7 : 1 }}>
      <For each={props.images}>
        {(img, i) => (
          <Show
            when={urls()[i()] !== null}
            fallback={<span class="msg-image-missing" title={t("This picture is no longer available")}><Icon name="files" size={13} /><span class="name">{img.name}</span></span>}
          >
            <Show when={urls()[i()]} fallback={<span class="msg-image-wait" title={img.name} />}>
              {(url) => <button class="msg-user-image" title={img.name} aria-label={img.name} onMouseDown={(e) => e.preventDefault()} onClick={(e) => open(i(), e.currentTarget)}><img src={url()} alt={img.name} loading="lazy" onLoad={props.onLoad} onError={() => fail(i())} /></button>}
            </Show>
          </Show>
        )}
      </For>
    </div>
  );
}

export function ChatPane(props: { sessionId: string; project: Project; focused: boolean }) {
  return (
    <Show when={store.sessions[props.sessionId] ? props.sessionId : null} keyed fallback={<div class="empty">{t("Waiting for session…")}</div>}>
      {(id) => <ChatBody sessionId={id} project={props.project} focused={props.focused} />}
    </Show>
  );
}

function ChatBody(props: { sessionId: string; project: Project; focused: boolean }) {
  let scroller!: HTMLDivElement;
  const session = () => store.sessions[props.sessionId];
  const ctrl = getController(session());
  const [showAll, setShowAll] = createSignal(false);
  const [agentMap, setAgentMap] = createSignal(false);
  /** Only structure is read here, so an agent's progress does not recompute it. */
  const agentRuns = createMemo<AgentRun[]>((previous) => mergeRuns(ctrl.state.agentRuns, ctrl.state.items, ctrl.state.busy && !ctrl.state.exited, previous), []);
  let stick = true;

  // Attach only when the handle or the daemon connection changes — not on every status tick.
  const target = createMemo(() => (store.connected() ? session()?.handle ?? null : null));
  const transcript = mountAttach(ctrl);
  onMount(() => {
    createEffect(on(target, (handle) => handle != null && transcript.attach(handle)));
    // The daemon dropped us for falling behind: re-attach (full replay).
    const onResync = (e: Event) => (e as CustomEvent).detail === props.sessionId && target() != null && transcript.attach(target()!, true);
    window.addEventListener("kelpie:chat-resync", onResync);
    // A phone answered one of the agent's requests first.
    const onResolved = (e: Event) => {
      const d = (e as CustomEvent).detail;
      // `dropped`: an answer sent from here lost to `by`'s, which is what the agent got.
      if (d?.id === props.sessionId && !(d.dropped && d.by === "desktop")) ctrl.resolvedElsewhere(d.request_id, !!d.dropped);
    };
    window.addEventListener("kelpie:chat-resolved", onResolved);
    const onAgentMap = (e: Event) => (e as CustomEvent).detail === props.sessionId && setAgentMap(true);
    window.addEventListener("kelpie:chat-agent-map", onAgentMap);
    // The daemon's queue of messages for this chat, and its offer of the next one to this window.
    const onQueue = (e: Event) => {
      const d = (e as CustomEvent).detail;
      if (d?.id === props.sessionId) ctrl.applyQueue(fromDaemonEvent(d));
    };
    const onTurnReady = (e: Event) => {
      const d = (e as CustomEvent).detail;
      if (d?.handle === session()?.handle) ctrl.turnReady(String(d.qid), String(d.cid));
    };
    window.addEventListener("kelpie:chat-queue", onQueue);
    window.addEventListener("kelpie:chat-turn-ready", onTurnReady);
    onCleanup(() => {
      window.removeEventListener("kelpie:chat-agent-map", onAgentMap);
      window.removeEventListener("kelpie:chat-queue", onQueue);
      window.removeEventListener("kelpie:chat-turn-ready", onTurnReady);
      window.removeEventListener("kelpie:chat-resync", onResync);
      window.removeEventListener("kelpie:chat-resolved", onResolved);
      ctrl.detach();
    });
  });

  const items = createMemo(() => (showAll() ? ctrl.state.items : ctrl.state.items.slice(-RENDER_WINDOW)));
  const shape = createMemo(() => transcriptShape(items()));

  // The prompt the bar over the transcript shows. Looked up by id, so its text updates without
  // reading any layout; positions are read at most once a frame, however often this is asked for.
  const [pinned, setPinned] = createSignal<string | null>(null);
  const pinnedPrompt = createMemo(() => {
    const id = pinned();
    return id ? ctrl.state.items.find((i): i is Extract<ChatItem, { kind: "user" }> => i.kind === "user" && i.id === id) : undefined;
  });
  let promptEls: HTMLElement[] | null = null;
  const earlierPrompt = createMemo(() => lastPromptBefore(ctrl.state.items, ctrl.state.items.length - items().length));
  const updatePinned = () => {
    // Not laid out (a hidden tab): every offset reads 0, which says nothing.
    if (!scroller.clientHeight) return;
    promptEls ??= [...scroller.querySelectorAll<HTMLElement>("[data-user]")];
    // Both are offset from `.chat`, the nearest positioned ancestor; scrolling does not move them.
    const origin = scroller.offsetTop;
    const prompts = promptEls.map((el) => {
      const top = el.offsetTop - origin;
      return { id: el.dataset.item!, top, bottom: top + el.offsetHeight };
    });
    setPinned(pinnedPromptId(prompts, scroller.scrollTop, earlierPrompt(), PINNED_REACH));
  };
  let pinnedFrame = 0;
  const schedulePinned = () => {
    if (pinnedFrame) return;
    pinnedFrame = requestAnimationFrame(() => {
      pinnedFrame = 0;
      updatePinned();
    });
  };
  // The window slides once it is full, so its length alone would not notice a new set of rows.
  createEffect(on(createMemo(() => renderedPrompts(items())), () => {
    promptEls = null;
    schedulePinned();
  }));

  // Keep pinned to the bottom while streaming unless the user scrolled up; then offer a way back.
  const [away, setAway] = createSignal(false);
  let lastTop = 0;
  const syncStick = () => {
    const top = scroller.scrollTop;
    stick = followsLatest(stick, scroller.scrollHeight - top - scroller.clientHeight, top, lastTop);
    lastTop = top;
    setAway(!stick);
  };
  // Sizes, not text: a tool's output, a row first painted at its real height and a composer growing
  // all move the bottom without any text changing.
  onMount(() => {
    const follow = new ResizeObserver(() => {
      if (stick) scroller.scrollTop = scroller.scrollHeight;
      schedulePinned();
    });
    follow.observe(scroller);
    follow.observe(scroller.firstElementChild!);
    onCleanup(() => follow.disconnect());
  });

  /** A smooth scroll on its way to an item. Its first steps, still near the bottom, say nothing about
   *  sticking, and it can land off target: rows not measured yet are estimates. */
  let jump: { id: string; block: ScrollLogicalPosition; quiet: number } | null = null;
  let jumpFrame = 0;
  /** On the way to the bottom: rows not painted yet only estimate their height, so the first bottom is
   *  not the last one. */
  let bottomFrame = 0;
  const stopJump = () => {
    cancelAnimationFrame(jumpFrame);
    cancelAnimationFrame(bottomFrame);
    bottomFrame = 0;
    clearTimeout(jump?.quiet);
    jump = null;
  };
  /** The row an item shows in: one folded into a run shows in the run, under the run's first id. */
  const itemEl = (id: string) => {
    const { member, runs } = shape();
    const first = member.has(id) ? [...runs].find(([, run]) => run.some((t) => t.id === id))?.[0] ?? id : id;
    return scroller.querySelector<HTMLElement>(`[data-item="${CSS.escape(first)}"]`);
  };
  let flashed: HTMLElement | null = null;
  let flashTimer = 0;
  const flash = (el: HTMLElement) => {
    clearTimeout(flashTimer);
    flashed?.classList.remove("chat-flash");
    flashed = el;
    // A row flashing already starts over only if the browser sees the class gone.
    void el.offsetWidth;
    el.classList.add("chat-flash");
    flashTimer = window.setTimeout(() => el.classList.remove("chat-flash"), FLASH_MS);
  };
  const land = () => {
    if (!jump) return;
    const { id, block } = jump;
    stopJump();
    const el = itemEl(id);
    if (el) {
      el.scrollIntoView({ block });
      flash(el);
    }
    syncStick();
  };
  const awaitLanding = () => {
    clearTimeout(jump!.quiet);
    jump!.quiet = window.setTimeout(land, JUMP_QUIET_MS);
  };
  /** Brings an item into view, below the pinned bar, showing earlier items if it needs them. */
  const scrollToItem = (id: string, options: { block?: ScrollLogicalPosition } = {}) => {
    stopJump();
    if (!ctrl.state.items.some((i) => i.id === id)) return;
    if (!items().some((i) => i.id === id)) {
      setShowAll(true);
      jumpFrame = requestAnimationFrame(() => scrollToItem(id, options));
      return;
    }
    const el = itemEl(id);
    if (!el) return;
    stick = false;
    setAway(true);
    const block = options.block ?? "start";
    jump = { id, block, quiet: 0 };
    awaitLanding();
    el.scrollIntoView({ block, behavior: reducedMotion() ? "auto" : "smooth" });
  };
  const onScroll = () => {
    if (jump) awaitLanding();
    else if (!bottomFrame) syncStick();
    schedulePinned();
  };
  // Whatever the user does meanwhile wins over the landing.
  const takeOver = () => {
    if (!jump && !bottomFrame) return;
    stopJump();
    syncStick();
  };
  onMount(() => {
    scroller.addEventListener("scrollend", land);
    // Passive: wheel scrolling must not wait on us.
    for (const type of ["wheel", "pointerdown", "keydown"]) scroller.addEventListener(type, takeOver, { passive: true });
  });
  onCleanup(() => {
    cancelAnimationFrame(pinnedFrame);
    stopJump();
    clearTimeout(flashTimer);
  });

  const toBottom = () => {
    stopJump();
    stick = true;
    setAway(false);
    scroller.scrollTop = scroller.scrollHeight;
    // A frame's callbacks run before its layout: only a bottom that holds for a few frames is the last one.
    let frames = BOTTOM_FRAMES;
    let calm = 0;
    const step = () => {
      const gap = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
      calm = gap > 1 ? 0 : calm + 1;
      if (calm < BOTTOM_CALM_FRAMES && --frames > 0) {
        if (gap > 1) scroller.scrollTop = scroller.scrollHeight;
        bottomFrame = requestAnimationFrame(step);
        return;
      }
      bottomFrame = 0;
      syncStick();
    };
    bottomFrame = requestAnimationFrame(step);
  };
  // A chat opens at its end, with what it already has and again once it is up to date. One scroll does not get there: rows
  // not painted yet only estimate their height. A saved reply being shown decides the position itself.
  const openAtEnd = () => {
    if (stick && ctrl.state.items.length && bookmarks.pendingReveal()?.sessionId !== props.sessionId) toBottom();
  };
  onMount(openAtEnd);
  createEffect(on(transcript.whole, (whole) => whole && openAtEnd()));
  // A saved reply asks to be shown: looked up once this mount has the whole transcript, whether this
  // chat was open already or was only just mounted for it.
  createEffect(() => {
    const want = bookmarks.pendingReveal();
    if (want?.sessionId !== props.sessionId || !transcript.whole()) return;
    const reply = findReply(ctrl.state.items, want.bookmark.anchor);
    bookmarks.settleReveal(want, !!reply);
    // A frame later: the rows of a replay, and the tab just brought forward, need laying out first.
    if (reply) jumpFrame = requestAnimationFrame(() => scrollToItem(reply.id));
  });

  /** An approval nobody answered yet: the pill leads to it. */
  const pending = createMemo(() => ctrl.state.items.find((i): i is Extract<ChatItem, { kind: "permission" }> => i.kind === "permission" && !i.resolved));
  const toPending = () => scrollToItem(pending()!.id, { block: "center" });
  const noAskCards = createMemo(() => !ctrl.state.items.some((i) => i.kind === "permission" && !!i.ask?.length));

  // Elapsed time of the running turn.
  const [now, setNow] = createSignal(Date.now());
  createEffect(() => {
    if (ctrl.state.busySince == null) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    onCleanup(() => clearInterval(timer));
  });
  const elapsed = () => {
    const since = ctrl.state.busySince;
    if (since == null) return "";
    return formatDuration(now() - since);
  };

  /** Continues the conversation in the agent's terminal UI and runs `command` there. */
  const openInTerminal = (command: string) => {
    const loc = store.paneLocation(props.sessionId);
    const tab = loc && store.workspace(loc.projectId).tabs.find((x) => x.id === loc.tabId);
    const pane = tab && findPane(tab.root, loc.paneId);
    if (tab && pane) void switchToTerminal(props.project, tab, pane, command);
  };

  const meta = () => kindInfo(session()?.kind ?? "custom");

  // The turns each message led to, for its undo button. Read again when this session takes a
  // snapshot or an undo finishes.
  const [turnsVersion, setTurnsVersion] = createSignal(0);
  const recorded = () => {
    const s = session();
    return !!s && !s.remote && isAgentKind(s.kind) && store.daemonApi() >= CHECKPOINT_API;
  };
  const [turns] = createResource(() => recorded() && { id: props.sessionId, v: turnsVersion() }, ({ id }) => listTurns(id).catch(() => null));
  onMount(() => {
    const onCheckpoint = (e: Event) => (e as CustomEvent).detail?.session === props.sessionId && setTurnsVersion((v) => v + 1);
    window.addEventListener("kelpie:checkpoint", onCheckpoint);
    onCleanup(() => window.removeEventListener("kelpie:checkpoint", onCheckpoint));
  });
  const undoable = createMemo(() => {
    const list = turns();
    return list?.records.length ? turnsByMessage(list, ctrl.state.items.filter((i) => i.kind === "user")) : new Map();
  });
  const [undoing, setUndoing] = createSignal<number | null>(null);

  return (
    <div class="chat">
      <Show when={pinnedPrompt()}>
        {(u) => (
          <button
            class="chat-pinned"
            title={t("Go to this message")}
            // The caret stays in the composer: Esc there interrupts the agent, and this bar goes away on arrival.
            onMouseDown={(e) => e.preventDefault()}
            onClick={(e) => {
              scrollToItem(u().id);
              if (e.detail === 0) e.currentTarget.parentElement?.querySelector<HTMLTextAreaElement>(".composer-box textarea")?.focus();
            }}
            // Not inside the scroller, so the wheel would stop dead here.
            onWheel={(e) => {
              takeOver();
              scroller.scrollTop += e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * scroller.clientHeight : e.deltaY;
            }}
          >
            <span class="chat-pinned-inner">
              <span class="chat-pinned-text">{u().text.trim() || (u().images?.length === 1 ? t("{n} picture", { n: 1 }) : t("{n} pictures", { n: u().images?.length ?? 0 }))}</span>
              <Stamp at={u().at} />
            </span>
          </button>
        )}
      </Show>
      <div class="chat-scroll" ref={scroller} onScroll={onScroll}>
        <div class="chat-inner">
          <Show when={!showAll() && ctrl.state.items.length > RENDER_WINDOW}>
            <button class="btn chat-earlier" onClick={() => setShowAll(true)}>{t("Show {n} earlier items", { n: ctrl.state.items.length - RENDER_WINDOW })}</button>
          </Show>
          <Show when={!ctrl.state.ready && ctrl.state.items.length === 0}>
            <div class="muted" style={{ "text-align": "center" }} data-chat-loading>{t("Loading the conversation…")}</div>
          </Show>
          <Show when={ctrl.state.ready && ctrl.state.items.length === 0}>
            <div class="muted" style={{ "text-align": "center" }}>
              {t("{agent} chat · {project}. Ask anything — tools, diffs and approvals appear inline.", { agent: meta().label, project: props.project.name })}
            </div>
          </Show>
          <For each={items()}>
            {(item) => (
              <Switch>
                <Match when={item.kind === "user" && item}>
                  {(it) => {
                    const u = it() as Extract<ChatItem, { kind: "user" }>;
                    return (
                      <Show when={u.text || u.images?.length}>
                        <div class="msg-user-wrap" data-item={u.id} data-user>
                          <div class="msg-meta">
                            <For each={undoable().get(u.id) ?? []}>
                              {(rec) => (
                                <button class="msg-action" title={t("Undo turn #{n}…", { n: rec.n })} aria-label={t("Undo turn #{n}…", { n: rec.n })} onClick={() => setUndoing(rec.n)}>
                                  <Icon name="undo" size={12} />
                                  <Show when={(undoable().get(u.id)?.length ?? 0) > 1}><span>#{rec.n}</span></Show>
                                </button>
                              )}
                            </For>
                            <Show when={u.text}><CopyButton text={u.text} /></Show>
                            <Show when={u.from}><span class="msg-time">{t("from {device}", { device: u.from! })}</span></Show>
                            <Stamp at={u.at} />
                          </div>
                          <Show when={u.images?.length}><UserImages images={u.images!} pending={u.pending} root={() => scroller} onLoad={schedulePinned} /></Show>
                          <Show when={u.text}>
                            <div class="msg-user" style={{ opacity: u.pending ? 0.7 : 1 }}>
                              <For each={linkifyText(u.text)}>
                                {(part) => ("url" in part
                                  ? <a href={part.url} draggable={false} onClick={(e) => {
                                      e.preventDefault();
                                      if (!selecting()) openChatLink(part.url);
                                    }}>{part.url}</a>
                                  : part.text)}
                              </For>
                            </div>
                          </Show>
                        </div>
                      </Show>
                    );
                  }}
                </Match>
                <Match when={item.kind === "assistant" && item}>
                  {(it) => (
                    <div
                      class="msg-reply"
                      classList={{ streaming: !!(it() as any).streaming }}
                      data-item={it().id}
                      onContextMenu={(e) => {
                        // Links and file refs inside the markdown open their own menu (it stops propagation).
                        if (selecting()) return;
                        const s = session();
                        if (!s) return;
                        const lastAssistant = items().findLast((x) => x.kind === "assistant");
                        openContextMenu(e, forkMenuItems(s, lastAssistant?.id === it().id && !ctrl.state.busy));
                      }}
                    >
                      <div class="msg-meta">
                        <Show when={!(it() as any).streaming && (it() as any).text}>
                          <CopyButton text={(it() as any).text} />
                          <BookmarkButton text={(it() as any).text} sessionId={props.sessionId} conversationId={ctrl.state.conversationId} project={props.project} />
                        </Show>
                        <Stamp at={it().at} />
                      </div>
                      <Show when={(it() as any).streaming} fallback={<Markdown text={(it() as any).text} project={props.project} />}><StreamingMarkdown text={(it() as any).text} project={props.project} /></Show>
                    </div>
                  )}
                </Match>
                <Match when={item.kind === "thinking" && item}>
                  {(it) => <Show when={(it() as any).text}><ThinkingRow item={it() as any} /></Show>}
                </Match>
                <Match when={item.kind === "tool" && item}>
                  {(it) => (
                    <Show when={!shape().member.has(it().id)}>
                      <Show when={shape().runs.get(it().id)} fallback={<ToolRow item={it() as Tool} project={props.project} noAskCards={noAskCards()} />}>
                        {(run) => <ToolRun items={run()} project={props.project} />}
                      </Show>
                    </Show>
                  )}
                </Match>
                <Match when={item.kind === "permission" && item}>
                  {(it) => <PermissionCard item={it() as any} project={props.project} ctrl={ctrl} markdown={(text) => <Markdown text={text} project={props.project} />} />}
                </Match>
                <Match when={item.kind === "system" && item}>
                  {(it) => {
                    const s = it() as Extract<ChatItem, { kind: "system" }>;
                    return (
                      <div class="result-line" style={{ color: s.tone === "error" ? "var(--danger)" : undefined }} data-item={s.id}>
                        {s.text}
                        <Show when={s.tui}>
                          {" "}<button class="btn" style={{ height: "22px" }} onClick={() => openInTerminal(s.tui!.command)}><Icon name="terminal" size={12} /> {t("Run it in the terminal")}</button>
                        </Show>
                      </div>
                    );
                  }}
                </Match>
                <Match when={item.kind === "result" && item}>
                  {(it) => (
                    <>
                      <Show when={shape().turnFiles.get(it().id)}>{(files) => <TurnFiles itemId={it().id} files={files()} project={props.project} />}</Show>
                      <Show when={(it() as any).text}><div class="result-line" data-item={it().id}>{(it() as any).text}<Show when={it().at}> · {clock(it().at!)}</Show></div></Show>
                    </>
                  )}
                </Match>
              </Switch>
            )}
          </For>
          <Show when={ctrl.state.busy}>
            <div class="typing">
              <span class="dot working" /> {ctrl.state.status === "requesting" ? t("Thinking…") : t("Working…")}
              <Show when={elapsed()}><span class="elapsed">{elapsed()}</span></Show>
              <span class="hint">{t("Esc to interrupt")}</span>
            </div>
          </Show>
        </div>
        <Show when={away()}>
          <div class="chat-pill-dock">
            <Show when={pending()} fallback={<button class="chat-pill" onClick={toBottom}><Icon name="down" size={12} /> {t("Jump to latest")}</button>}>
              <button class="chat-pill warn" onClick={toPending}><Icon name="alert" size={12} /> {t("Waiting for your approval")}</button>
            </Show>
          </div>
        </Show>
      </div>
      <ChatComposer ctrl={ctrl} session={session()} agentLabel={meta().label} focused={props.focused} onSent={toBottom} agents={agentRuns()} onAgentMap={() => setAgentMap(true)} />
      {/* In the body: the work area contains layout, which would hold a fixed overlay inside it. */}
      <Show when={undoing()}>
        {(n) => (
          <Portal>
            <UndoDialog
              sessionId={props.sessionId}
              sessionName={session() ? sessionLabel(session()!) : ""}
              n={n()}
              onClose={(changed) => {
                setUndoing(null);
                if (changed) setTurnsVersion((v) => v + 1);
              }}
            />
          </Portal>
        )}
      </Show>
      <Show when={agentMap()}>
        <Portal>
          <AgentMapDialog
            runs={agentRuns()}
            ctrl={ctrl}
            sessionName={session() ? sessionLabel(session()!) : ""}
            project={props.project}
            markdown={(text) => <Markdown text={text} project={props.project} onOpenFile={() => setAgentMap(false)} />}
            composerField={() => scroller.parentElement?.querySelector(".chat-composer textarea") as HTMLElement | null}
            onClose={() => setAgentMap(false)}
            onShow={(id) => {
              setAgentMap(false);
              scrollToItem(id, { block: "center" });
            }}
          />
        </Portal>
      </Show>
    </div>
  );
}
