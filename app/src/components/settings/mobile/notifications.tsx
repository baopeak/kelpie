import { For, Show, type Accessor } from "solid-js";
import { store } from "../../../lib/store";
import { HOSTED_API } from "../../../lib/attention";
import { optionState, screenDoubtedNote, screenRemoteShown, telegramChoice, type OptionFacts, type OptionId } from "../../../lib/mobile-options";
import { telegramProblems, type PushState, type TelegramMode } from "../../../lib/push-config";
import { t, errorText } from "../../../lib/i18n";
import { OptionRow } from "../option-row";
import type { MobileStatus } from "./types";

export interface MobileNotificationsCtx {
  s: () => MobileStatus | null | undefined;
  push: Accessor<PushState | null | undefined>;
  option: (id: OptionId) => ReturnType<typeof optionState>;
  alertsOn: () => string;
  setLock: (patch: Partial<NonNullable<MobileStatus["lock"]>>) => Promise<void>;
  busy: Accessor<boolean>;
  facts: () => OptionFacts;
  answerControl: (yes: boolean) => Promise<void>;
  setChannel: (name: "ntfy" | "telegram", on: boolean) => unknown;
  setScreen: (patch: { remote?: boolean; methods?: Partial<NonNullable<MobileStatus["screen"]>["methods"]>; turn_session_mb?: number; turn_day_mb?: number; turn_month_mb?: number }) => Promise<void>;
  telegramWarning: () => string;
  telegram: () => ReturnType<typeof telegramChoice>;
  telegramMode: () => TelegramMode;
  setTelegramMode: (mode: TelegramMode) => Promise<void>;
  bindingOpen: () => boolean;
  binding: Accessor<{ command: string; until: number } | null>;
  now: Accessor<number>;
  boundAccount: () => string;
}

const IDLE_SECONDS = [60, 300, 900, 1800, 3600];

export function MobileNotifications(props: { ctx: MobileNotificationsCtx }) {
  const { s, push, option, alertsOn, setLock, busy, facts, setChannel, setScreen, answerControl, telegramWarning, telegram, telegramMode, setTelegramMode, bindingOpen, binding, now, boundAccount } = props.ctx;
  return (
    <>
      <Show when={s()}>
        <Show when={push() !== undefined}>
          <OptionRow id="mobile-webpush" state={option("mobile-webpush")} control={<span class="muted-inline" data-webpush-state>{alertsOn()}</span>}>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-webpush")}>{t("Send a test alert: Settings → Notifications")}</button>
          </OptionRow>
        </Show>
        <OptionRow id="mobile-lock" state={option("mobile-lock")} onChange={(on) => void setLock({ on })}>
          <Show when={store.daemonApi() >= HOSTED_API}><div class="muted-inline" data-lock-hosted>{t("Phones paired on the hosted app always use the lock, even with this off.")}</div></Show>
        </OptionRow>
        <OptionRow id="mobile-lock-idle" state={option("mobile-lock-idle")} control={
          <select class="text-input" data-lock-idle value={s()!.lock?.idle_s} disabled={busy() || !!option("mobile-lock-idle").disabled} onChange={(e) => {
            const select = e.currentTarget;
            void setLock({ idle_s: +select.value }).then(() => { select.value = String(s()?.lock?.idle_s ?? select.value); });
          }}>
            <For each={IDLE_SECONDS}>{(n) => <option value={n}>{t("{n} min idle", { n: n / 60 })}</option>}</For>
          </select>
        } />
        <OptionRow id="mobile-lock-recheck" state={option("mobile-lock-recheck")} onChange={(recheck) => void setLock({ recheck })} />
        <OptionRow id="mobile-lock-plain" state={option("mobile-lock-plain")} onChange={(plain_read) => void setLock({ plain_read })} />
        <Show when={screenRemoteShown(store.daemonApi())}>
          <OptionRow id="mobile-screen-control" state={option("mobile-screen-control")} onChange={(on) => void answerControl(on)} />
          <OptionRow id="mobile-screen-remote" state={option("mobile-screen-remote")} onChange={(remote) => void setScreen({ remote })}>
            <Show when={screenDoubtedNote(facts())}>{(note) => <div class="form-note warn-note" data-screen-doubted>{note()}</div>}</Show>
          </OptionRow>
        </Show>
        <Show when={push() !== undefined}>
          <OptionRow id="mobile-ntfy" state={option("mobile-ntfy")} onChange={(on) => void setChannel("ntfy", on)}>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-ntfy")}>{t("Server, topic and token: Settings → Notifications")}</button>
          </OptionRow>
          <OptionRow id="mobile-telegram" state={option("mobile-telegram")} onChange={(on) => void setChannel("telegram", on)}>
            <For each={push() ? telegramProblems(push()!.config, push()!.secrets) : []}>{(p) => <div class="form-note warn-note" data-telegram-problem>{p}</div>}</For>
            <button class="link-btn" data-open-notifications onClick={() => store.openSettings("notifications", "push-telegram")}>{t("Bot token and chat id: Settings → Notifications")}</button>
            <Show when={telegram()}>
              <div class="inline-fields" style={{ "align-items": "center" }}>
                <span>{t("Telegram gets")}</span>
                <select class="text-input" style={{ width: "auto", flex: "1 1 220px", "max-width": "100%" }} data-telegram-mode value={telegramMode()} disabled={busy()} onChange={(e) => {
                  const select = e.currentTarget;
                  // Back to what holds now when the person did not go on (nothing else redraws it then).
                  void setTelegramMode(select.value as TelegramMode).then(() => { select.value = telegramMode(); });
                }}>
                  <option value="alert">{t("Alerts only")}</option>
                  <option value="alert_link">{t("Alerts with a link")}</option>
                  <option value="approve_low" disabled={!!telegram()!.approveBlocked && telegramMode() !== "approve_low"}>{t("Alerts with a link, and approvals of low-risk requests")}</option>
                </select>
              </div>
              <Show when={telegram()!.approveBlocked && telegramMode() !== "approve_low"}><div class="muted-inline" data-telegram-approve-blocked>{telegram()!.approveBlocked}</div></Show>
              <Show when={telegramMode() !== "alert"}>
                <div class="form-note" data-telegram-link-note>{t("The link holds this computer's name or address on your network, which Telegram sees. Telegram does not open it, and it holds no code or token.")}</div>
              </Show>
              <Show when={telegramMode() === "approve_low"}><div class="form-note warn-note" data-telegram-warning>{telegramWarning()}</div></Show>
              <Show when={bindingOpen()}>
                <div class="form-note" data-telegram-bind>
                  <div>{t("From the Telegram account that will approve, send this within {n} s in the chat set in Settings → Notifications (your chat with the bot, or the group):", { n: Math.max(0, Math.round((binding()!.until - now()) / 1000)) })}</div>
                  <div class="inline-fields" style={{ "margin-top": "6px" }}>
                    <span class="mono" data-telegram-bind-command>{binding()!.command}</span>
                    <button class="btn mini" data-telegram-bind-copy onClick={() => void navigator.clipboard?.writeText(binding()!.command)}>{t("Copy")}</button>
                  </div>
                </div>
              </Show>
              <Show when={push()?.telegram?.approving && !bindingOpen()}>
                <div class="muted-inline" data-telegram-bound>{t("Approvals are on for Telegram account {user} in chat {chat}. Presses from anyone else do nothing.", { user: boundAccount(), chat: push()!.config.telegram.chat_id })}</div>
              </Show>
              <Show when={push()?.telegram?.error}><div class="form-note error" data-telegram-error>{errorText(push()!.telegram!.error)}</div></Show>
            </Show>
          </OptionRow>
        </Show>
      </Show>
    </>
  );
}
