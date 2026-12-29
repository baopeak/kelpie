// The bar under a pane's header for a session that is part of a sub-session tree: the pane's sub-tabs. One chip for the session at
// the top and one for each session below it (status, agent, name, what it last reported); a click shows that session in this pane,
// so a family of sessions lives in one tab instead of one tab each.
import { For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { onEvent, subBoard } from "../lib/ipc";
import { relTimeShort } from "../lib/platform";
import { msg, t } from "../lib/i18n";
import { ancestorsOf, boardLeadOf, familyOf, familyRoot, openBoards, toggleBoard, type FamilyMember } from "../lib/sub-sessions";
import { pulseSession } from "../lib/reveal-pulse";
import { closeFinishedSubSessions, finishedOf } from "../lib/sub-session-actions";
import { KindGlyph } from "./icons";
import { StatusDot } from "./sidebar";
import { openContextMenu } from "./context-menu";
import type { SessionInfo, SubBoardPost, SubReport } from "../lib/types";

/** Chips shown before "+N" (the one on screen is always among them). */
const MAX_CHIPS = 6;

/** What a report says as one word. */
const REPORT_WORDS: Record<string, string> = {
  progress: msg("working on it"),
  blocked: msg("blocked"),
  needs_user: msg("needs you"),
  done: msg("done"),
  failed: msg("failed"),
  idle: msg("idle"),
  exited: msg("exited"),
};
const reportWord = (r: SubReport) => t(REPORT_WORDS[r.status] ?? r.status);

function chipTitle(s: SessionInfo, top: boolean): string {
  if (top) return `${sessionLabel(s)}\n${t("The session that opened the others")}`;
  const r = s.report;
  if (!r) return `${sessionLabel(s)}\n${t("No report yet")}`;
  return [`${sessionLabel(s)} · ${reportWord(r)} · ${relTimeShort(r.at)}`, r.summary].filter(Boolean).join("\n");
}

function Chip(props: { m: FamilyMember; active: boolean; onPick: () => void }) {
  const s = () => props.m.s;
  return (
    <button
      class={`sub-chip${s().report && props.m.depth ? ` r-${s().report!.status}` : ""}${props.active ? " active" : ""}${props.m.depth ? "" : " top"}`}
      role="tab"
      aria-selected={props.active}
      title={chipTitle(s(), !props.m.depth)}
      onClick={() => props.onPick()}
    >
      {/* Deeper than one level: one mark per extra level, so a grandchild reads as one. */}
      <Show when={props.m.depth > 1}><span class="sub-chip-depth">{"›".repeat(props.m.depth - 1)}</span></Show>
      <StatusDot s={s()} />
      <KindGlyph kind={s().kind} size={13} />
      <span class="sub-chip-name">{sessionLabel(s())}</span>
      <Show when={props.m.depth ? s().report : undefined}>{(r) => <span class="sub-chip-report">{reportWord(r())}</span>}</Show>
    </button>
  );
}

export function SubSessionsBar(props: { sessionId: string; projectId: string; tabId: string; paneId: string }) {
  const root = () => store.sessions[familyRoot(store.sessionTree(), props.sessionId)];
  // Compared by identity so a status tick does not rebuild the chips.
  const family = createMemo<FamilyMember[]>((prev) => {
    const r = root();
    const next = r ? familyOf(store.sessionTree(), r) : [];
    return prev && prev.length === next.length && prev.every((x, i) => x.s === next[i].s && x.depth === next[i].depth) ? prev : next;
  });
  const shown = createMemo(() => {
    const all = family();
    if (all.length <= MAX_CHIPS) return all;
    const first = all.slice(0, MAX_CHIPS);
    const here = all.find((m) => m.s.id === props.sessionId);
    return here && !first.includes(here) ? [...first.slice(0, MAX_CHIPS - 1), here] : first;
  });
  const rest = () => family().filter((m) => !shown().includes(m));
  /** Where the session on screen sits when it is a sub-session: the sessions above it, top first. */
  const above = createMemo(() => ancestorsOf(store.sessionTree(), props.sessionId).reverse().map((id) => store.sessions[id]).filter((s): s is SessionInfo => !!s));
  const here = () => store.sessions[props.sessionId];
  const pick = (id: string) => {
    store.showInPane(props.projectId, props.tabId, props.paneId, id);
    pulseSession(id);
    store.focusSessionInput(id);
  };
  const closable = () => {
    const r = root();
    return r ? finishedOf(r, true) : [];
  };
  const [boardPosts, setBoardPosts] = createSignal<SubBoardPost[]>([]);
  // The board a session here would use by default: its children's when it leads, otherwise its parent's.
  const boardLead = createMemo(() => {
    const r = root();
    return r ? boardLeadOf(family(), props.sessionId, r.id) : undefined;
  });
  const loadBoard = async (leadId: string) => {
    try {
      const board = await subBoard(leadId);
      if (boardLead() === leadId) setBoardPosts(board.posts);
    } catch {
      setBoardPosts([]);
    }
  };
  createEffect(() => {
    const id = boardLead();
    if (id) void loadBoard(id);
  });
  const unBoard = onEvent<{ event: string; params?: { lead_id?: string } }>("daemon-event", (m) => {
    const id = boardLead();
    if (id && m.event === "sub.board_changed" && m.params?.lead_id === id) void loadBoard(id);
  });
  onCleanup(() => void unBoard.then((un) => un()));
  const boardOpen = () => boardPosts().length > 0 && !!openBoards[boardLead() ?? ""];
  const newestFirst = createMemo(() => [...boardPosts()].reverse());
  const senderLabel = (post: SubBoardPost) => {
    const s = store.sessions[post.from_id];
    return s ? sessionLabel(s) : post.from_label;
  };
  const revealSender = (post: SubBoardPost) => {
    if (!store.sessions[post.from_id]) return;
    pick(post.from_id);
  };
  const menu = (e: MouseEvent) => {
    const r = root();
    if (!r || family().length < 2) return;
    openContextMenu(e, [
      ...(closable().length ? [{ label: t("Close finished sub-sessions ({n})", { n: closable().length }), run: () => void closeFinishedSubSessions(r, true) }] : []),
      ...(closable().length && rest().length ? [null] : []),
      ...rest().map((m) => ({ label: `${sessionLabel(m.s)}${m.s.report ? ` · ${reportWord(m.s.report)}` : ""}`, run: () => pick(m.s.id) })),
    ]);
  };
  return (
    <Show when={family().length > 1}>
      <div class="sub-strip" role="group" aria-label={t("Sub-sessions")} onContextMenu={menu}>
        {/* A sub-session on screen says so, with the way back up: "Claude › child · sub-session". */}
        <Show when={above().length && here()}>
          <nav class="sub-crumbs" aria-label={t("Where this sub-session sits")}>
            <For each={above()}>
              {(s) => (
                <>
                  <button class="sub-crumb" title={t("Back to {name}", { name: sessionLabel(s) })} onClick={() => pick(s.id)}>{sessionLabel(s)}</button>
                  <span class="sub-crumb-sep" aria-hidden="true">›</span>
                </>
              )}
            </For>
            <span class="sub-crumb here" aria-current="page">{sessionLabel(here()!)}</span>
            <span class="sub-crumb-tag">{t("sub-session")}</span>
          </nav>
        </Show>
        {/* First: the pane's floating tools cover the strip's right end. */}
        <Show when={boardPosts().length}>
          <button class="sub-board-toggle" classList={{ active: boardOpen() }} aria-expanded={boardOpen()} title={t("Notes the agents of this family left each other")} onClick={() => toggleBoard(boardLead()!)}>
            {t("Board")}<span class="sub-chip-report">{boardPosts().length}</span>
          </button>
        </Show>
        <div class="sub-chips" role="tablist">
          <For each={shown()}>{(m) => <Chip m={m} active={m.s.id === props.sessionId} onPick={() => pick(m.s.id)} />}</For>
          <Show when={rest().length}>
            <button class="sub-chip more" title={t("More sub-sessions")} onClick={menu}>+{rest().length}</button>
          </Show>
        </div>
        <Show when={closable().length}>
          <button class="link-btn sub-close" title={t("Close the sub-sessions that are done or have exited")} onClick={() => void closeFinishedSubSessions(root()!, true)}>{t("Close finished")}</button>
        </Show>
      </div>
      <Show when={boardOpen()}>
        <section class="sub-board" aria-label={t("Shared board")}>
          <For each={newestFirst()}>
            {(post) => (
              <article class="sub-board-post">
                <header class="sub-board-head">
                  <Show when={store.sessions[post.from_id]} fallback={<span class="sub-board-from">{senderLabel(post)}</span>}>
                    <button class="link-btn sub-board-from" title={t("Show this session")} onClick={() => revealSender(post)}>{senderLabel(post)}</button>
                  </Show>
                  <time class="sub-board-time">{relTimeShort(post.at)}</time>
                </header>
                <div class="sub-board-text">{post.text}</div>
                <Show when={post.paths.length}>
                  <div class="sub-board-paths">
                    <For each={post.paths}>{(path) => <code class="sub-board-path">{path}</code>}</For>
                  </div>
                </Show>
              </article>
            )}
          </For>
        </section>
      </Show>
    </Show>
  );
}
