// Ask a side question: a short prompt, optional quoted selection / recent output, sent to a
// temporary read-only agent. The answer appears in the right panel's Side question tab.
import { Show, createSignal, onMount } from "solid-js";
import { store, sessionLabel } from "../lib/store";
import { t, errorText } from "../lib/i18n";
import { closeSideQuestion, recentOutputContext, sideAgentFor, sideModelFor, sidePromptText, sideQuestionRequest, sideSessionOf } from "../lib/side-questions";
import { expandMentions } from "../lib/mentions";
import { redact, sideQuestion } from "../lib/ipc";
import { sessionTranscript } from "../lib/agent-actions";
import { typeInto } from "../lib/quick-commands";
import { mentionContext } from "./composer";
import { accountEnv, resolveAccountForLaunch, sessionAccount } from "../lib/accounts";
import { KeyHints } from "./key-hints";
import { kindInfo } from "../lib/agents";
import { Modal } from "./modal";

const windows = /Win/.test(navigator.platform);

export default function SideQuestionDialog() {
  const req = () => sideQuestionRequest();
  const session = () => {
    const id = req()?.sessionId;
    return id ? store.sessions[id] : undefined;
  };
  const project = () => {
    const s = session();
    return store.state.projects.find((p) => p.id === s?.project_id);
  };
  const existing = () => sideSessionOf(session()?.id);
  const [question, setQuestion] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  let touched = false;
  // The selection is prefill text in the question itself, expanded exactly as `@selection` would be.
  onMount(() => {
    const r = req();
    const s0 = session();
    const p0 = project();
    if (!r?.selection?.text.trim() || !s0 || !p0) return;
    void expandMentions("@selection", mentionContext(p0, s0, { sessionId: s0.id, selection: r.selection }), sideAgentFor(s0) ?? s0.kind, { inline: true, windows })
      .then((expanded) => {
        if (!touched && !question()) setQuestion(`${expanded.text.trimEnd()}

`);
      })
      .catch(() => {
        if (!touched && !question()) setQuestion(`Selection:
${r.selection!.text.trimEnd()}

`);
      });
  });
  const close = () => {
    closeSideQuestion();
    store.setOverlay(null);
  };

  async function outputContext(): Promise<string> {
    const s = session();
    const lines = Math.max(0, Math.min(200, Math.round(store.state.settings.sideQuestionLines ?? 0)));
    if (!s || !lines) return "";
    const text = await sessionTranscript(s, lines).then(redact).catch(() => "");
    return recentOutputContext(text, lines);
  }

  async function send() {
    const s = session();
    const text = question().trim();
    if (!s || !text || busy()) return;
    setBusy(true);
    try {
      const side = existing();
      if (side) {
        await typeInto(side, await redact(text), true, 250);
      } else {
        const kind = sideAgentFor(s);
        if (!kind) throw new Error(t("No installed agent has a read-only mode Kelpie trusts."));
        const context = await outputContext();
        const prompt = await redact(sidePromptText(text, context));
        await sideQuestion({
          parent_id: s.id,
          kind,
          model: sideModelFor(kind),
          prompt,
          env: kind === s.kind ? accountEnv(kind, sessionAccount(s)?.id ?? "default") : accountEnv(kind, resolveAccountForLaunch(kind)),
        });
      }
      close();
      store.showRightPanel("side");
    } catch (e) {
      store.notify(t("Could not ask the side question: {error}", { error: errorText(e) }), undefined, 8000);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal class="side-question-dialog" onClose={close} box={{ style: { width: "min(620px, 92vw)" }, onKeyDown: (e) => {
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) void send();
    } }}>
      <Show when={session() && project()} fallback={<p>{t("Focus a running local agent session first.")}</p>}>
          <h2>{existing() ? t("Ask the side question again") : t("Ask a side question")}</h2>
          <p class="muted-inline">
            {existing()
              ? t("The same read-only agent continues in {session}; the main session keeps working.", { session: sessionLabel(session()!) })
              : t("A temporary read-only agent answers in {session}'s folder; the main session keeps working.", { session: sessionLabel(session()!) })}
          </p>
          <textarea class="text-input" rows={5} autofocus placeholder={t("What do you want to know?")} value={question()} onInput={(e) => { touched = true; setQuestion(e.currentTarget.value); }} />
          <Show when={!existing()}>
            <p class="muted-inline">{t("Agent: {agent}", { agent: kindInfo(sideAgentFor(session()!) ?? "").label })}</p>
          </Show>
          <div class="footer">
            <KeyHints items={[["Ctrl+Enter", t("Ask")], ["Esc", t("Cancel")]]} />
            <span style={{ flex: 1 }} />
            <button class="btn" onClick={close}>{t("Cancel")}</button>
            <button class="btn primary" disabled={!question().trim() || busy()} onClick={() => void send()}>{existing() ? t("Ask follow-up") : t("Ask")}</button>
          </div>
      </Show>
    </Modal>
  );
}
