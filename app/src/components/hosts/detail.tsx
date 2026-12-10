import { For, Show, createEffect, createResource, createSignal } from "solid-js";
import { OsBadge } from "../host-target";
import { store } from "../../lib/store";
import { kindInfo } from "../../lib/agents";
import { tmuxInstall, type HostCheck } from "../../lib/remote";
import { openRootUserGuide } from "../../lib/root-user";
import { CLAUDE_INSTALL, checkHost, connectHost, hostAddress, hostKeys, hostProject, isHostKeyError, knownHosts, removeHost, removeKnownHosts, trustHost, type HostKeys, type SshHost } from "../../lib/ssh-hosts";
import { Icon } from "../icons";
import { LoadBar } from "../load-bar";
import { t, errorText } from "../../lib/i18n";
import { relTimeShort } from "../../lib/platform";
import { shownSshTarget } from "../../lib/identity-mask";
import { confirmDialog } from "../../lib/confirm-dialog";
import { FilesPanes } from "../files/files-panes";
import { HostForwards } from "./forwards";
import type { HostsPageCtx } from "./page-context";

export function HostDetail(props: { host: SshHost; onEdit: () => void; ctx: HostsPageCtx }) {
  const { trustFor, setTrustFor, filesFor, setFilesFor, localProject, openInHere, setOpenInHere, setSelected } = props.ctx;
  const h = () => props.host;
  const [check, setCheck] = createSignal<HostCheck | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [trust, setTrust] = createSignal(false);
  // Asked for by a launcher or the drawer's Connect (also when this host is already shown).
  createEffect(() => {
    if (trustFor() !== props.host.id) return;
    setTrust(true);
    setTrustFor(null);
  });
  const [files, setFiles] = createSignal(false);
  createEffect(() => {
    if (filesFor() !== props.host.id) return;
    setFiles(true);
    setFilesFor(null);
  });
  const here = localProject;
  const inHere = openInHere;
  const setInHere = setOpenInHere;
  /** Runs `fn`; a host-key failure opens the fingerprint check instead of an error. */
  const guarded = async (label: string, fn: () => Promise<unknown>) => {
    setBusy(label);
    setError(null);
    try {
      await fn();
    } catch (e) {
      if (isHostKeyError(e)) setTrust(true);
      else setError(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const probe = () => guarded("check", async () => setCheck(await checkHost(h())));
  const open = (kind: string, prompt?: string) =>
    guarded(kind, async () => {
      const c = check() ?? (await checkHost(h()));
      setCheck(c);
      // Closed once started: an error (an agent without a folder there) shows on this page.
      await connectHost(h(), kind, { check: c, prompt, projectId: inHere() ? here()?.id : undefined });
      store.setOverlay(null);
    });
  const asProject = () => guarded("project", async () => {
    const id = await hostProject(h(), check() ?? undefined);
    store.setOverlay(null);
    store.switchProject(id);
  });
  const remove = async () => {
    if (!(await confirmDialog(t("Remove the host {name}? Its saved password and port forwards are removed too.", { name: h().label })))) return;
    await removeHost(h().id).catch((e) => setError(errorText(e)));
    setSelected(null);
  };
  const agents = () => (check()?.agents ?? []).map((bin) => bin);
  const hasClaude = () => agents().includes("claude");
  return (
    <div class="run-detail host-detail" data-host-detail={h().alias}>
      <LoadBar when={busy()} />
      <div class="run-detail-head">
        <div style={{ flex: 1, "min-width": 0 }}>
          <h3><OsBadge os={h().os} size={24} /><span class="host-dot" style={{ background: h().color || "transparent" }} />{h().label}</h3>
          <div class="run-objective mono">{hostAddress(h())}{h().jump ? ` ${t("via")} ${shownSshTarget(h().jump)}` : ""} · {t("alias")} <b>{h().alias}</b></div>
          <div class="run-task-meta">
            <span>{h().auth === "password" ? t("Password login") : h().identityFile ? t("Key {file}", { file: h().identityFile.split(/[\\/]/).pop() ?? "" }) : t("Key or agent")}</span>
            <Show when={h().lastConnected}><span>{t("connected {when}", { when: relTimeShort(h().lastConnected) })}</span></Show>
            <For each={h().tags}>{(tag) => <span class="chip">{tag}</span>}</For>
          </div>
        </div>
        <button class="btn" onClick={props.onEdit}>{t("Edit")}</button>
        <button class="btn" onClick={() => void remove()}>{t("Remove")}</button>
      </div>
      <Show when={here()}>
        {(p) => (
          <div class="host-open-in">
            <span class="muted-inline">{t("Open in")}</span>
            <div class="seg">
              <button class={inHere() ? "" : "on"} data-open-in="host" onClick={() => setInHere(false)}>{t("The host's own project")}</button>
              <button class={inHere() ? "on" : ""} data-open-in="current" onClick={() => setInHere(true)}>{t("Current project: {name}", { name: p().name })}</button>
            </div>
          </div>
        )}
      </Show>
      <div class="host-actions">
        <button class="btn primary" data-action="terminal" disabled={!!busy()} onClick={() => void open("shell")}><Icon name="terminal" size={13} /> {t("Terminal")}</button>
        <button class="btn primary" data-action="claude" disabled={!!busy() || (!!check() && !hasClaude())} title={check() && !hasClaude() ? t("Claude Code is not installed on this host") : ""} onClick={() => void open("claude")}>
          <Icon name="sparkle" size={13} /> {t("Claude Code here")}
        </button>
        <For each={agents().filter((a) => a !== "claude")}>
          {(a) => <button class="btn" disabled={!!busy()} onClick={() => void open(a)}>{kindInfo(a).label}</button>}
        </For>
        <button class={`btn${files() ? " active" : ""}`} data-action="files" onClick={() => setFiles(!files())}><Icon name="files" size={13} /> {t("Files")}</button>
        <button class="btn" disabled={!!busy()} onClick={() => void asProject()}><Icon name="folder" size={13} /> {t("Open as project")}</button>
        <button class="btn" data-action="check" disabled={!!busy()} onClick={() => void probe()}><Icon name="refresh" size={13} /> {busy() === "check" ? t("Connecting…") : t("Check connection")}</button>
      </div>
      <Show when={busy() && busy() !== "check"}><div class="form-note">{t("Connecting…")}</div></Show>
      <Show when={error()}><div class="form-note error" data-host-error>{error()}</div></Show>
      <Show when={trust()}><TrustPanel alias={h().alias} onDone={(ok) => { setTrust(false); if (ok) void probe(); }} /></Show>
      <Show when={check()}>
        {(c) => (
          <div class="remote-check" data-host-check>
            <span><Icon name="check" size={12} /> {c().os}</span>
            <Show when={c().root}>
              <span class="warn" data-host-root title={t("Claude Code refuses Yolo mode as root: on this host it asks for permissions.")}>{t("logs in as root")}</span>
            </Show>
            <span class={c().git ? "ok" : "warn"}>{c().git ? t("git ✓") : t("git missing")}</span>
            <span class={c().tmux ? "ok" : "muted-inline"} title={c().tmux ? "" : t("Without tmux a session ends when its connection drops; with it, sessions keep running on the host.")}>{c().tmux ? t("tmux ✓") : t("tmux not installed")}</span>
            <span>{agents().length ? t("agents: {list}", { list: agents().map((k) => kindInfo(k).label).join(", ") }) : t("no agent CLIs found on its PATH")}</span>
            <Show when={!hasClaude()}>
              <button class="btn" title={CLAUDE_INSTALL} onClick={() => void open("shell", CLAUDE_INSTALL)}>{t("Install Claude Code")}</button>
            </Show>
            <Show when={!c().tmux && tmuxInstall(c())}>
              {(cmd) => <button class="btn" title={cmd()} onClick={() => void open("shell", cmd())}>{t("Install tmux")}</button>}
            </Show>
            <Show when={c().root}>
              <button class="btn" data-action="root-user-guide" onClick={() => { store.setOverlay(null); openRootUserGuide(h().id, here()?.id); }}>{t("Set up a regular user…")}</button>
              <Show when={store.state.settings.rootYoloOk?.includes(h().id)}>
                <button class="btn" data-action="root-yolo-explain" title={t("Claude Code in Yolo mode on this host starts asking for permissions without saying why first.")}
                  onClick={() => store.setSettings({ rootYoloOk: (store.state.settings.rootYoloOk ?? []).filter((id) => id !== h().id) })}>{t("Explain again before Claude starts")}</button>
              </Show>
            </Show>
          </div>
        )}
      </Show>
      <Show when={!check() && !error() && !trust()}><div class="form-note">{h().folder ? t("Terminals and agents start in {folder}, inside tmux when the host has it.", { folder: h().folder }) : t("Terminals start in the login folder, inside tmux when the host has it. Agents need a start folder, or a project linked to its folder here.")}</div></Show>
      <Show when={files()}><FilesPanes host={h()} onHostKey={() => setTrust(true)} /></Show>
      <HostProjects host={h()} />
      <HostForwards host={h()} />
      <Show when={h().notes.trim()}><div class="host-notes">{h().notes}</div></Show>
    </div>
  );
}

/** Projects this host is linked to (offered first in their launchers), with the folder used in
 *  each; links never own the host. */
function HostProjects(props: { host: SshHost }) {
  const [folder, setFolder] = createSignal("");
  const links = () => store.state.projects.flatMap((p) => (p.hosts ?? []).filter((l) => l.hostId === props.host.id).map((l) => ({ project: p, path: l.path })));
  const here = () => {
    const p = store.activeProject();
    return p && !links().some((l) => l.project.id === p.id) ? p : null;
  };
  return (
    <div class="host-forwards" data-host-projects>
      <div class="section-label">{t("Used in projects")}</div>
      <For each={links()} fallback={<div class="muted-inline" style={{ "font-size": "12px" }}>{t("Not linked to any project. Any project can still run panes here; linking offers it first.")}</div>}>
        {(l) => (
          <div class="forward-row" data-host-link={l.project.id}>
            <span class="host-dot" style={{ background: l.project.color }} />
            <div style={{ flex: 1, "min-width": 0 }}>
              <div>{l.project.name}</div>
              <div class="mono muted-inline" style={{ "font-size": "11.5px" }}>{l.path || props.host.folder || t("the login folder")}</div>
            </div>
            <button class="btn" onClick={() => store.unlinkHost(l.project.id, props.host.id)}>{t("Unlink")}</button>
          </div>
        )}
      </For>
      <Show when={here()}>
        {(p) => (
          <div class="inline-fields">
            <input class="text-input mono" style={{ flex: 1, width: "auto" }} data-field="link-folder" placeholder={props.host.folder || t("the login folder")} value={folder()} onInput={(e) => setFolder(e.currentTarget.value)} />
            <button class="btn" data-action="link-current" onClick={() => { store.linkHost(p().id, { hostId: props.host.id, path: folder().trim() }); setFolder(""); }}>{t("Link to {name}", { name: p().name })}</button>
          </div>
        )}
      </Show>
    </div>
  );
}

/** Fingerprints of a host ssh does not know (or whose key changed), to compare and trust. */
function TrustPanel(props: { alias: string; onDone: (trusted: boolean) => void }) {
  const [keys] = createResource(() => props.alias, (a) => hostKeys(a).catch((e) => ({ error: errorText(e) }) as unknown as HostKeys & { error: string }));
  const [error, setError] = createSignal<string | null>(null);
  const k = () => keys() as (HostKeys & { error?: string }) | undefined;
  const accept = async () => {
    const r = k();
    if (!r?.keys) return;
    try {
      if (r.known && !r.matches) {
        const stale = (await knownHosts()).filter((x) => x.hosts.split(",").includes(r.name));
        if (stale.length) await removeKnownHosts(stale);
      }
      await trustHost(r.keys.map((x) => x.line));
      props.onDone(true);
    } catch (e) {
      setError(errorText(e));
    }
  };
  return (
    <div class={`trust-panel${k()?.known && !k()?.matches ? " changed" : ""}`} data-trust>
      <Show when={k()} fallback={<div class="form-note">{t("Reading the host's keys…")}</div>}>
        {(r) => (
          <Show when={!r().error} fallback={<div class="form-note error">{r().error}</div>}>
            <div class="trust-title">
              {r().known && !r().matches
                ? t("WARNING: the host key of {name} changed. This happens after a reinstall — or when someone intercepts the connection. Trust the new key only if you expected the change.", { name: r().name })
                : t("Kelpie has not connected to {name} before. Check that a fingerprint matches what the server's owner gave you:", { name: r().name })}
            </div>
            <For each={r().keys}>{(key) => <div class="mono trust-fp"><span class="muted-inline">{key.kind}</span> {key.fingerprint}</div>}</For>
            <div class="inline-fields">
              <button class="btn primary" data-action="trust" onClick={() => void accept()}>{r().known && !r().matches ? t("Replace the key and connect") : t("Trust and connect")}</button>
              <button class="btn" onClick={() => props.onDone(false)}>{t("Cancel")}</button>
            </div>
          </Show>
        )}
      </Show>
      <Show when={error()}><div class="form-note error">{error()}</div></Show>
    </div>
  );
}
