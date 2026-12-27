// A chat session on the phone: the conversation as the desktop's adapters read it from the agent's log (in
// observer mode), and the agent's questions answered with a tap. Messages to a chat are written on the
// computer; the phone never starts, configures or talks to the agent.
import { createEffect, createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js";
import type { ChatItem } from "../../src/chat/chat-model";
import { describeTool } from "../../src/chat/tool-view";
import { CommandBlock } from "./command-block";
import { Follower } from "./follow";
import { Rich } from "./rich";
import { Linked } from "./linked";
import { t } from "./i18n";
import { ChatComposer, PendingChips } from "./composer";
import { lastingText } from "./notice";
import { canManage } from "./manage-state";
import { resumeEnded } from "./manage-sheets";
import { canLast, canType, chat, chatPending, connected, device, openId, requestInfoFor } from "./phone-state";
import type { SessionRow } from "./link";

type Permission = Extract<ChatItem, { kind: "permission" }>;
type Tool = Extract<ChatItem, { kind: "tool" }>;
type User = Extract<ChatItem, { kind: "user" }>;

const SHOWN = 200;

/** The phone shows no pictures: a message that is only pictures shows their names, not an empty bubble. */
const userText = (u: User) => u.text || (u.images ?? []).map((i) => `[${i.name}]`).join(" ");

function ToolRow(props: { item: Tool }) {
  const v = () => describeTool(props.item);
  return (
    <details class="tool" data-status={props.item.status}>
      <summary>
        <span class="tverb">{v().verb}</span> <span class="ttarget"><Linked text={v().target ?? ""} /></span>
        <Show when={v().detail}><span class="tdetail"> · {v().detail}</span></Show>
        <Show when={props.item.status === "error"}><span class="terr"> ✕</span></Show>
      </summary>
      <Show when={v().command}><pre class="code">{v().command}</pre></Show>
      <Show when={props.item.output}><pre class="code out"><Linked text={props.item.output!.length > 1500 ? `${props.item.output!.slice(0, 1500)}…` : props.item.output!} /></pre></Show>
    </details>
  );
}

function PermissionCard(props: { item: Permission }) {
  const ctrl = () => chat()!;
  const p = () => props.item;
  const [message, setMessage] = createSignal("");
  const [picked, setPicked] = createSignal<Record<string, string[]>>({});
  // What the daemon said of this request: its label, and the command as it holds it. A long one is read to its end before it can be approved.
  const info = () => requestInfoFor(openId() ?? "", String(p().id));
  const [seen, setSeen] = createSignal(true);
  const open = () => !p().resolved && !p().answering;
  const enabled = () => open() && canType() && connected();
  const answer = (o: { id: string; label: string; tone?: string }) =>
    ctrl().respond(p().id, o.id, o.label, o.tone === "deny" && message().trim() ? { message: message().trim() } : undefined);
  const toggle = (q: string, label: string, multi: boolean) =>
    setPicked((cur) => {
      const now = cur[q] ?? [];
      return { ...cur, [q]: multi ? (now.includes(label) ? now.filter((x) => x !== label) : [...now, label]) : [label] };
    });
  const answers = () => {
    const out: Record<string, string> = {};
    for (const q of p().ask ?? []) if ((picked()[q.question] ?? []).length) out[q.question] = picked()[q.question].join(", ");
    return out;
  };
  const complete = () => (p().ask ?? []).every((q) => answers()[q.question]);
  return (
    <div class="perm" classList={{ resolved: !!p().resolved }} data-perm={p().id}>
      <Show when={!p().resolved}><CommandBlock command={info()?.command || p().command} risk={info()?.risk} onSeen={setSeen} /></Show>
      <div class="q">{p().title}</div>
      <Show when={p().detail}><div class="muted">{p().detail}</div></Show>
      <Show when={p().resolved && p().command}><pre class="code">{p().command}</pre></Show>
      <Show when={p().diff?.length}>
        <For each={p().diff}>{(d) => <details><summary>{d.path.split(/[\\/]/).pop()}</summary><pre class="code">{d.text.split("\n").slice(0, 60).join("\n")}</pre></details>}</For>
      </Show>
      <Show when={p().plan}><Rich text={p().plan!} /></Show>
      <Show when={p().resolved}><div class="muted resolved">→ {p().resolved}</div></Show>
      <Show when={p().answering}><div class="muted" role="status">{t("Sending…")}</div></Show>
      <Show when={p().answerError}><div class="muted err" role="status">{p().answerError}</div></Show>
      <Show when={!p().resolved}>
        <Show when={p().ask?.length}>
          <For each={p().ask}>
            {(q) => (
              <div class="ask">
                <div class="ask-q">{q.question}</div>
                <div class="actions">
                  <For each={q.options}>
                    {(o) => (
                      <button class="btn" classList={{ sel: (picked()[q.question] ?? []).includes(o.label) }} disabled={!enabled()} onClick={() => toggle(q.question, o.label, !!q.multiSelect)}>
                        {o.label}
                      </button>
                    )}
                  </For>
                </div>
              </div>
            )}
          </For>
          <div class="actions">
            <Show when={!p().retry}>
              <button class="btn primary" disabled={!enabled() || !complete()} onClick={() => ctrl().respond(p().id, "answer", Object.values(answers()).join(" · "), { answers: answers() })}>{t("Submit answers")}</button>
            </Show>
          </div>
        </Show>
        <Show when={p().feedback}>
          <textarea class="field" rows="2" placeholder={t("Tell the agent what to do instead (sent with Deny)…")} value={message()} disabled={!enabled()} onInput={(e) => setMessage(e.currentTarget.value)} />
        </Show>
        <div class="actions">
          <For each={p().options.filter((o) => canLast() || !o.lasting)}>
            {(o) => (
              <Show when={!p().retry}>
                <button class="btn" classList={{ primary: o.tone === "allow" && !p().ask?.length, danger: o.tone === "deny" }} disabled={!enabled() || (o.tone !== "deny" && !seen())} onClick={() => answer(o)}>
                  {o.label}
                </button>
              </Show>
            )}
          </For>
          <Show when={!canLast() && p().options.some((o) => o.lasting)}><div class="muted" data-lasting-hidden>{lastingText()}</div></Show>
          <Show when={p().retry}>
            <button class="btn primary" disabled={!enabled()} onClick={() => ctrl().retryAnswer(p().id)}>{t("Send again: {answer}", { answer: p().retry! })}</button>
          </Show>
        </div>
        <Show when={!canType()}><div class="muted">{t("This device can only read.")}</div></Show>
      </Show>
    </div>
  );
}

function Row(props: { item: ChatItem }) {
  return (
    <Switch>
      <Match when={props.item.kind === "user"}>
        <div class="msg user">
          <Show when={(props.item as User).from && (props.item as User).from !== device()?.name}>
            <div class="muted from">{t("from {device}", { device: (props.item as User).from! })}</div>
          </Show>
          <Rich text={userText(props.item as User)} />
        </div>
      </Match>
      <Match when={props.item.kind === "assistant"}><div class="msg assistant"><Rich text={(props.item as { text: string }).text} /></div></Match>
      <Match when={props.item.kind === "thinking"}>
        <details class="thinking"><summary>{t("Thinking")}</summary><p class="prose">{(props.item as { text: string }).text}</p></details>
      </Match>
      <Match when={props.item.kind === "tool"}><ToolRow item={props.item as Tool} /></Match>
      <Match when={props.item.kind === "permission"}><PermissionCard item={props.item as Permission} /></Match>
      <Match when={props.item.kind === "system"}><div class="msg system">{(props.item as { text: string }).text}</div></Match>
      <Match when={props.item.kind === "result"}><div class="msg system">{(props.item as { text: string }).text}</div></Match>
    </Switch>
  );
}

/** No box: the chat is not running (after a restart every chat comes back stopped) or this device may only read. What this phone
 *  sent and was not sent stays on screen with its text, above the way to start the chat again. */
function NotRunning(props: { alive: boolean }) {
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const resume = async () => {
    setBusy(true);
    setNotice(await resumeEnded(openId()!));
    setBusy(false);
  };
  return (
    <>
      <Show when={chatPending().some((p) => p.state !== "queued")}>
        <div class="chips kept-chips"><PendingChips setNotice={setNotice} /></div>
      </Show>
      <div class="readonly">
        <span>{!props.alive ? t("This chat is not running.") : t("This device can only read.")}</span>
        <Show when={!props.alive && canManage()}>
          <button class="btn primary" data-resume-chat disabled={!connected() || busy()} onClick={() => void resume()}>{busy() ? t("Resuming…") : t("Resume")}</button>
        </Show>
        <Show when={notice()}><div class="notice" role="status">{notice()}</div></Show>
      </div>
    </>
  );
}

export function ChatView(props: { row: SessionRow; dim: boolean }) {
  let scroller!: HTMLDivElement;
  const follower = new Follower();
  let touching = false;
  /** The first message shown while the reader is away from the end (null: the last `SHOWN` as they come). */
  const [first, setFirst] = createSignal<number | null>(null);
  const all = () => chat()?.state.items ?? [];
  const from = () => first() ?? Math.max(0, all().length - SHOWN);
  const items = () => all().slice(from());
  const stick = () => {
    if (first() === null && !touching && scroller) follower.stick(scroller);
  };
  const older = () => {
    if (first() === null) {
      follower.leave(scroller);
      setFirst(from());
    }
    follower.keep(scroller, () => setFirst(Math.max(0, from() - SHOWN)));
  };
  const scrolled = () => {
    if (follower.scrolled(scroller)) setFirst(null);
    else if (first() === null) setFirst(from());
  };
  const touched = (e: TouchEvent) => {
    touching = e.touches.length > 0;
    stick();
  };
  createEffect(() => {
    const list = items();
    void list.length;
    const last = list[list.length - 1];
    void (last && "text" in last ? last.text : last);
    queueMicrotask(stick);
  });
  onMount(() => {
    const size = new ResizeObserver(stick);
    size.observe(scroller);
    onCleanup(() => size.disconnect());
  });
  return (
    <div class="session chat" data-id={props.row.id} classList={{ dim: props.dim }}>
      <div class="chat-log" ref={scroller} onScroll={scrolled} onTouchStart={touched} onTouchEnd={touched} onTouchCancel={touched}>
        <Show when={chat()?.state.ready} fallback={<div class="muted center">{connected() ? <><div class="load-bar" />{t("Loading the conversation…")}</> : t("This chat is not available offline. It opens when the connection is back.")}</div>}>
          <Show when={from() > 0}><button type="button" class="btn" data-older onClick={older}>{t("Show older messages")}</button></Show>
          <For each={items()}>{(item) => <Row item={item} />}</For>
          <Show when={chat()?.state.busy}><div class="muted working" role="status">{t("Working…")}</div></Show>
        </Show>
      </div>
      <Show when={canType() && props.row.alive} fallback={<NotRunning alive={props.row.alive} />}>
        <ChatComposer id={props.row.id} alive={props.row.alive} />
      </Show>
    </div>
  );
}
