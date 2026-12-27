// What changed in the project's repository: staged and not, the commit, and what goes to and comes from the remote.
import { createResource, createSignal, For, Match, Show, Switch } from "solid-js";
import { nameOf, type Change, type Changes, type FilesAnswer } from "./files";
import { canReply, NotesBar, notesOf, Trouble } from "./file-notes";
import { setSheet, type Act } from "./file-sheets";
import { askFiles, goTo, insertIntoReply } from "./files-state";
import { whyText } from "./files-why";
import { Icon } from "./icons";
import { t } from "./i18n";
import { connected, hostOf } from "./phone-state";

const STATE_NAMES: Record<string, () => string> = { M: () => t("changed"), A: () => t("added"), D: () => t("deleted"), "?": () => t("new"), U: () => t("in conflict") };

/** The commit message of each session as it was left. */
const [drafts, setDrafts] = createSignal<Record<string, string | undefined>>({});

/** Puts the unstaged changes of `files` back, after asking. */
export function askDiscard(id: string, files: readonly Pick<Change, "path" | "state">[], done: () => void) {
  const fresh = files.filter((f) => f.state === "?").map((f) => f.path);
  const rest = files.filter((f) => f.state !== "?").map((f) => f.path);
  setSheet({
    v: "ask", danger: true, go: t("Discard"),
    title: files.length === 1 ? t("Discard the changes to {name}?", { name: nameOf(files[0].path) }) : t("Discard the changes to {n} files?", { n: files.length }),
    words: [rest.length ? t("Changes that are not staged are lost for good.") : "", fresh.length ? (hostOf(id) ? t("New files are deleted for good: {host} has no trash.", { host: hostOf(id)! }) : t("New files go to the computer's trash.")) : ""].filter(Boolean).join(" "),
    run: async () => {
      const r = await askFiles(id)({ op: "discard", paths: rest, untracked: fresh, forever: true });
      done();
      return r.ok ? null : whyText(r.code, r.message);
    },
  });
}

export function ChangesView(props: { id: string }) {
  const id = props.id;
  const ask = askFiles(id);
  const [got, { refetch }] = createResource(() => ask<Changes>({ op: "changes" }));
  const value = () => { const g = got.latest; return g?.ok ? g.value : null; };
  const [busy, setBusy] = createSignal("");
  const [told, setTold] = createSignal<{ text: string; bad: boolean } | null>(null);
  const staged = () => value()?.changes.filter((c) => c.staged) ?? [];
  const loose = () => value()?.changes.filter((c) => !c.staged) ?? [];
  const message = () => drafts()[id] ?? "";
  const setMessage = (text: string) => setDrafts((all) => ({ ...all, [id]: text }));

  const run = async (label: string, body: Record<string, unknown>, done?: string): Promise<FilesAnswer<{ said?: string }>> => {
    setBusy(label);
    setTold(null);
    const r = await ask<{ said?: string }>(body);
    setBusy("");
    if (!r.ok) setTold({ text: whyText(r.code, r.message), bad: true });
    else if (done) setTold({ text: [done, r.value.said].filter(Boolean).join("\n"), bad: false });
    void refetch();
    return r;
  };
  const stage = (paths: string[], on: boolean) => run(on ? t("Staging…") : t("Unstaging…"), { op: on ? "stage" : "unstage", paths });
  const commit = async (amend = false) => {
    if (!amend && !staged().length && !(await stage(["."], true)).ok) return;
    const r = await run(t("Committing…"), { op: "commit", message: message(), amend }, t("Committed."));
    if (r.ok) setMessage("");
  };
  const remote = (action: string, label: string) => () => void run(label, { op: "remote", action }, t("Done."));
  const switchTo = (branch: string, create: boolean) => run(t("Switching…"), { op: "switch", branch, create }, t("On {branch}.", { branch }));
  const branches = async () => {
    setBusy(t("Reading the branches…"));
    const r = await ask<{ branch: string; branches: string[] }>({ op: "branches" });
    setBusy("");
    if (!r.ok) return setTold({ text: whyText(r.code, r.message), bad: true });
    setSheet({
      v: "menu", title: t("Switch branch"),
      acts: [
        { id: "new-branch", label: t("New branch…"), run: () => setSheet({ v: "ask", title: t("New branch"), words: t("It starts from {branch}, and your changes come along.", { branch: r.value.branch || "HEAD" }), value: "", go: t("Create"), run: async (name) => { const s = await switchTo(name, true); return s.ok ? null : whyText(s.code, s.message); } }) },
        ...r.value.branches.filter((b) => b !== r.value.branch).map((b): Act => ({ id: `branch:${b}`, label: b, run: () => void switchTo(b, false) })),
      ],
    });
  };
  const more = () => {
    const v = value()!;
    const acts: Act[] = [];
    if (v.last) acts.push({ id: "amend", label: t("Amend the last commit"), run: () => setSheet({ v: "ask", title: t("Amend the last commit?"), words: `${v.last}\n${message().trim() ? t("It takes the staged changes and your new message.") : t("It takes the staged changes and keeps its message.")}`, go: t("Amend"), run: async () => { await commit(true); return null; } }) });
    if (v.remote) {
      acts.push({ id: "fetch", label: t("Fetch from the remote"), run: remote("fetch", t("Fetching…")) }, { id: "sync", label: t("Pull, then push"), run: remote("sync", t("Synchronising…")) });
      if (v.ahead != null) acts.push({ id: "force-push", label: t("Force push"), danger: true, run: () => setSheet({ v: "ask", danger: true, title: t("Force push {branch}?", { branch: v.branch ?? "" }), words: t("The remote branch is replaced by yours. Git refuses if it has commits this computer has not seen."), go: t("Force push"), run: async () => { remote("force_push", t("Pushing…"))(); return null; } }) });
    }
    acts.push({ id: "branches", label: t("Switch branch"), run: () => void branches() });
    if (canReply(id)) acts.push({ id: "ask-commit", label: t("Ask the agent to commit"), run: () => insertIntoReply(id, t("Commit these changes with a fitting message. Leave out files that hold secrets, and do not push.")) });
    setSheet({ v: "menu", title: v.branch || t("Changes"), acts });
  };

  const Section = (p: { title: string; rows: Change[]; on: boolean }) => (
    <Show when={p.rows.length}>
      <div class="files-note changes-head" data-section={p.on ? "staged" : "loose"}>
        <b>{p.title} · {p.rows.length}</b>
        <span>
          <Show when={!p.on}><button class="btn small" data-discard-all disabled={!!busy()} onClick={() => askDiscard(id, p.rows.filter((r) => r.state !== "U"), () => void refetch())}>{t("Discard all")}</button></Show>
          <button class="btn small" data-stage-all disabled={!!busy()} onClick={() => void stage(["."], !p.on)}>{p.on ? t("Unstage all") : t("Stage all")}</button>
        </span>
      </div>
      <For each={p.rows}>
        {(c) => (
          <div class="tree-line">
            <button class="tree-row hit" data-change={c.path} data-staged={p.on} onClick={() => goTo({ v: "diff", path: c.path, state: c.state, staged: p.on })}>
              <span class={`ch-state s-${c.state === "?" ? "new" : c.state}`} aria-label={STATE_NAMES[c.state]?.() ?? c.state}>{c.state === "?" ? "N" : c.state}</span>
              <span class="tree-name">{nameOf(c.path)}<small>{c.path}</small></span>
              <span class="ch-count"><Show when={c.add}><b class="add">+{c.add}</b></Show><Show when={c.del}><b class="del">−{c.del}</b></Show></span>
            </button>
            <button class="icon" data-stage={c.path} disabled={!!busy()} aria-label={p.on ? t("Unstage {name}", { name: nameOf(c.path) }) : t("Stage {name}", { name: nameOf(c.path) })} onClick={() => void stage([c.path], !p.on)}><Icon name={p.on ? "minus" : "plus"} size={20} /></button>
          </div>
        )}
      </For>
    </Show>
  );
  return (
    <>
      <div class="files-body" data-changes>
        <Switch fallback={<div class="muted center"><div class="load-bar" /></div>}>
          <Match when={got.latest && !got.latest.ok && (got.latest as { code: string; message?: string })}>{(e) => <Trouble code={e().code} message={e().message} retry={() => void refetch()} />}</Match>
          <Match when={value()}>
            {(v) => (
              <>
                <div class="files-note changes-head">
                  <span>{v().git === false ? t("This project is not in a Git repository.") : [v().branch, !v().total && t("Nothing differs from the last commit.")].filter(Boolean).join(" · ")}</span>
                  <button class="icon" aria-label={t("Refresh")} disabled={got.loading || !connected()} onClick={() => void refetch()}><Icon name="refresh" size={18} /></button>
                </div>
                <Show when={told()}>{(s) => <pre class="git-said" classList={{ err: s().bad }} role="status" data-git-said={s().bad ? "bad" : "ok"}>{s().text}</pre>}</Show>
                <Section title={t("Staged")} rows={staged()} on={true} />
                <Section title={t("Changes")} rows={loose()} on={false} />
                <Show when={v().total > v().changes.length}><p class="files-note">{t("Only the first {n} of {all} are listed.", { n: v().changes.length, all: v().total })}</p></Show>
              </>
            )}
          </Match>
        </Switch>
      </div>
      <Show when={notesOf(id).length} fallback={
        <Show when={value()?.git !== false && value()}>
          {(v) => (
            <div class="commit-box">
              <Show when={v().total}><textarea class="field" rows="2" data-commit-message placeholder={t("Commit message")} value={message()} onInput={(e) => setMessage(e.currentTarget.value)} /></Show>
              <div class="note-acts">
                <Show when={v().total}><button class="btn primary" data-commit disabled={!!busy() || !connected() || !message().trim()} onClick={() => void commit()}>{busy() || (staged().length ? t("Commit") : t("Commit all"))}</button></Show>
                <Show when={!v().total && busy()}><span class="muted" role="status">{busy()}</span></Show>
                <Show when={v().behind}><button class="btn" data-pull disabled={!!busy()} onClick={remote("pull", t("Pulling…"))}>{t("Pull ↓{n}", { n: v().behind! })}</button></Show>
                <Show when={v().remote && v().last && (v().ahead || v().ahead == null)}><button class="btn" data-push disabled={!!busy()} onClick={remote("push", t("Pushing…"))}>{v().ahead ? t("Push ↑{n}", { n: v().ahead! }) : t("Publish the branch")}</button></Show>
                <button class="icon" data-git-more aria-label={t("More")} disabled={!!busy()} onClick={more}><Icon name="dots" size={22} /></button>
              </div>
            </div>
          )}
        </Show>
      }><NotesBar id={id} /></Show>
    </>
  );
}
