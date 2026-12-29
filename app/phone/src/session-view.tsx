// One open session: a terminal's text with the prompt card, reply box and key bar; or a chat. What the
// person may do depends on the device's permission and on whether the connection is up.
import { createMemo, createSignal, Show } from "solid-js";
import { CommandBlock } from "./command-block";
import { ChatView } from "./chat-view";
import { ago, clock } from "./conn-text";
import { Composer, recentSentFor } from "./composer";
import { KeyBar, pressKey } from "./key-bar";
import { PromptCard } from "./prompt-card";
import { PullLine } from "./pull-line-view";
import { TerminalText } from "./terminal-text";
import { isAgentTerminalKind, parseTerminalScreen } from "./term-blocks";
import { compactActionBar, termView } from "./prefs";
import { labelOf, needsSessions } from "./inbox-order";
import { canReadOlder, canType, connected, dataState, device, dismissNotice, lastLiveAt, loadOlder, notice as sessionNotice, now, openSession, paintedFrom, screen, sessions, stateBannerShown } from "./phone-state";
import { Icon } from "./icons";
import { keepFocusOnPointerDown } from "./screen-page-guard";
import { promptKey } from "./screen-sync";
import { t } from "./i18n";

/** Says how old what is shown is: amber when the computer's updates arrive slowly, red when they stopped. */
function AgeChip() {
  return (
    <Show when={connected() && dataState() !== "fresh"}>
      <div class={`age ${dataState()}`} role="status">{dataState() === "slow" ? t("Updating slowly") : t("The computer is not responding")}</div>
    </Show>
  );
}

/** Alert pill when another live session needs the person while they are viewing this one: 1 tap jumps straight there. */
function OtherWaitingPill(props: { currentId: string }) {
  const other = createMemo(() => needsSessions(sessions()).find((x) => x.id !== props.currentId));
  return (
    <Show when={other()}>
      {(s) => (
        <button type="button" class="other-waiting" data-other-waiting={s().id} onClick={() => openSession(s().id)}>
          <Icon name="needs" size={16} />
          <span class="other-waiting-text">{t("{name} needs you", { name: labelOf(s()) })}</span>
          <Icon name="forward" size={16} />
        </button>
      )}
    </Show>
  );
}

export function SessionView(props: { id: string }) {
  const row = createMemo(() => sessions().find((s) => s.id === props.id));
  const [notice, setNotice] = createSignal<string | null>(null);
  const [actionDeck, setActionDeck] = createSignal<"keys" | "chips">("keys");
  const waiting = () => !!row()?.alive && row()?.status === "waiting";
  const stale = () => !connected();
  const isAgent = () => isAgentTerminalKind(row()?.kind);
  const parsed = createMemo(() =>
    isAgent()
      ? parseTerminalScreen(screen().rows, screen().styles, {
          kind: row()?.kind,
          hasPrompt: waiting() && !!screen().prompt,
          recentSent: recentSentFor(props.id),
        })
      : undefined,
  );
  const sendKeyNow = (key: string) => pressKey(props.id, key, setNotice);
  const sendInterrupt = (hint: "esc2" | "esc") => {
    pressKey(props.id, "esc", setNotice);
    if (hint === "esc2") setTimeout(() => pressKey(props.id, "esc", setNotice), 120);
  };

  return (
    <Show when={row()}>
      {(s) => (
        <Show
          when={!s().chat}
          fallback={<><OtherWaitingPill currentId={props.id} /><PullLine project={s().project_id} /><ChatView row={s()} dim={stale()} /></>}
        >
          <div class="session" data-id={props.id} classList={{ dim: stale() }}>
            <div class="session-top">
              <AgeChip />
              <OtherWaitingPill currentId={props.id} />
              <PullLine project={s().project_id} />
              {/* The banner says it already, when it shows. */}
              <Show when={stale() && !stateBannerShown() && (paintedFrom() ?? lastLiveAt())}>
                <div class="asof">{t("As of {time} ({ago})", { time: clock((paintedFrom() ?? lastLiveAt())!, true), ago: ago((paintedFrom() ?? lastLiveAt())!, now()) })}</div>
              </Show>
              <Show when={sessionNotice()?.session === props.id ? sessionNotice() : null}>
                {(n) => (
                  <div class="notice-bar" role="status">
                    <span>{n().text}</span>
                    <button class="icon" aria-label={t("Dismiss")} onClick={dismissNotice}><Icon name="close" size={18} /></button>
                  </div>
                )}
              </Show>
            </div>
            <Show when={waiting() && screen().prompt} fallback={<Show when={waiting()}><div class="needs"><Icon name="needs" size={18} />{t("This agent is waiting for you.")}</div><Show when={screen().wait?.command}><CommandBlock command={screen().wait?.command} risk={screen().wait?.risk} /></Show></Show>}>
              {/* Keyed by the question: the next prompt gets a fresh card, not the last one's "Sent". */}
              <Show when={promptKey(screen().prompt!, screen().waitingSince ?? s().waiting_since)} keyed>
                {(_key) => <PromptCard id={props.id} prompt={screen().prompt!} waitingSince={screen().waitingSince ?? s().waiting_since} canType={canType()} wait={screen().wait} />}
              </Show>
            </Show>
            <TerminalText
              rows={screen().rows.length ? screen().rows : ["…"]}
              styles={screen().rows.length ? screen().styles : []}
              dim={stale()}
              parsed={parsed()}
              mode={isAgent() ? termView.get() : "raw"}
              canSwitchMode={isAgent()}
              onModeChange={(m) => termView.set(m)}
              canType={canType() && s().alive && connected()}
              onSendKey={sendKeyNow}
              onInterrupt={sendInterrupt}
              loadOlder={canReadOlder() ? (request) => loadOlder(props.id, request) : undefined}
            />
            <Show
              when={canType() && s().alive}
              fallback={
                <div class="readonly">
                  <Icon name={!s().alive ? "stopped" : "lock"} size={18} />
                  <span>{!s().alive ? t("This session has stopped.") : device()?.capped ? t("This device can only read at this address. To type, pair it through Tailscale or at an HTTPS name.") : t("This device can only read. To type, allow it in Kelpie → Settings → Mobile, or use the Kelpie app or Tailscale/HTTPS.")}</span>
                </div>
              }
            >
              <div class="composer" onPointerDown={keepFocusOnPointerDown}>
                <Show when={!compactActionBar.get() || actionDeck() === "keys"}>
                  <KeyBar
                    id={props.id}
                    onResult={setNotice}
                    hints={parsed()?.hints}
                    mode={parsed() && (parsed()!.mode || parsed()!.hints.includes("shift-tab") || (s().kind === "claude" && !waiting())) ? { now: parsed()!.mode } : undefined}
                    onInterrupt={sendInterrupt}
                    switchLabel={compactActionBar.get() ? t("Quick") : undefined}
                    onSwitch={compactActionBar.get() ? () => setActionDeck("chips") : undefined}
                  />
                </Show>
                <Composer
                  id={props.id}
                  notice={notice()}
                  setNotice={setNotice}
                  tuiDraft={parsed()?.tuiDraft?.text ?? null}
                  showQuickChips={!compactActionBar.get() || actionDeck() === "chips"}
                  chipSwitchLabel={compactActionBar.get() ? t("Keys") : undefined}
                  onChipSwitch={compactActionBar.get() ? () => setActionDeck("keys") : undefined}
                />
              </div>
            </Show>
          </div>
        </Show>
      )}
    </Show>
  );
}
