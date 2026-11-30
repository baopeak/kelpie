// Hosts page (Termius-style): saved SSH hosts with groups and tags, one-click terminals and
// agents on a host, its files (two panes and a transfer queue, see files/), keys, known hosts and port forwards.
import { For, Show, createEffect, createMemo, createResource, createSignal, onCleanup, onMount } from "solid-js";
import { OsBadge } from "./host-target";
import { store } from "../lib/store";
import { kindInfo } from "../lib/agents";
import { tmuxInstall, type HostCheck } from "../lib/remote";
import { openRootUserGuide } from "../lib/root-user";
import {
  CLAUDE_INSTALL, checkHost, connectHost, hostAddress, hostById, hostKeys, knownHosts,
  hostProject, importSshConfig, isHostKeyError, loadVault, newHost, parseDestination, removeHost, removeKnownHosts, runOnHosts,
  saveVault, trustHost, vault, type HostKeys, type SshHost,
} from "../lib/ssh-hosts";
import { Icon } from "./icons";
import { LoadBar } from "./load-bar";
import { t, errorText } from "../lib/i18n";
import { relTimeShort } from "../lib/platform";
import { confirmDialog } from "../lib/confirm-dialog";
import { FilesPanes } from "./files/files-panes";
import { ForwardsTab, HostForwards } from "./hosts/forwards";
import { KeysTab } from "./hosts/keys";
import { KnownHostsTab } from "./hosts/known-hosts";
import { HostEditor } from "./hosts/editor";

type Tab = "hosts" | "keys" | "known" | "forwards";
const [tab, setTab] = createSignal<Tab>("hosts");
const [selected, setSelected] = createSignal<string | null>(null);
/** Host whose fingerprint check opens with the page (a launcher hit an unknown host key). */
const [trustFor, setTrustFor] = createSignal<string | null>(null);
/** Terminals and agents of a host open in the local project behind the page ("Open in"),
 *  instead of the host's own remote project. */
const [openInHere, setOpenInHere] = createSignal(false);
const localProject = () => {
  const p = store.activeProject();
  return p && !p.remote ? p : null;
};

/** Host whose Files view opens with the page (the status bar's transfer chip). */
const [filesFor, setFilesFor] = createSignal<string | null>(null);

/** The Hosts page with a host's Files view and its transfer queue open. */
export function openFiles(hostId: string) {
  setFilesFor(hostId);
  openHosts("hosts", hostId);
}

export function openHosts(which: Tab = "hosts", hostId?: string, opts: { trust?: boolean } = {}) {
  setTab(which);
  if (hostId) setSelected(hostId);
  setTrustFor(opts.trust && hostId ? hostId : null);
  store.setOverlay("hosts");
}

export function HostsPage() {
  let el!: HTMLDivElement;
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.defaultPrevented && document.activeElement?.closest(".hosts-page")) store.setOverlay(null);
  };
  onMount(() => {
    window.addEventListener("keydown", onKey);
    el.focus();
    // The vault may have changed since the app started (another window, a script).
    void loadVault().catch(() => {});
  });
  onCleanup(() => window.removeEventListener("keydown", onKey));
  const tabs: [Tab, string][] = [["hosts", t("Hosts")], ["keys", t("Keychain")], ["known", t("Known hosts")], ["forwards", t("Port forwarding")]];
  return (
    <div class="runs-page hosts-page" ref={el} tabIndex={-1}>
      <div class="board-head">
        <button class="settings-back" onClick={() => store.setOverlay(null)} title={t("Back (Esc)")}><Icon name="back" size={14} /></button>
        <h2>{t("SSH hosts")}</h2>
        <div class="seg hosts-tabs">
          <For each={tabs}>{([id, label]) => <button class={tab() === id ? "on" : ""} data-tab={id} onClick={() => setTab(id)}>{label}</button>}</For>
        </div>
        <span style={{ flex: 1 }} />
      </div>
      <Show when={tab() === "hosts"}><HostsTab /></Show>
      <Show when={tab() === "keys"}><div class="hosts-single"><KeysTab /></div></Show>
      <Show when={tab() === "known"}><div class="hosts-single"><KnownHostsTab /></div></Show>
      <Show when={tab() === "forwards"}><div class="hosts-single"><ForwardsTab /></div></Show>
    </div>
  );
}

// ---------- hosts ----------

function HostsTab() {
  const [query, setQuery] = createSignal("");
  const [editing, setEditing] = createSignal<SshHost | null>(null);
  const [picked, setPicked] = createSignal<string[]>([]);
  const [runText, setRunText] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const matches = (h: SshHost) => {
    const q = query().trim().toLowerCase();
    return !q || [h.label, h.alias, h.hostname, h.user, h.group, ...h.tags].some((x) => x.toLowerCase().includes(q));
  };
  /** `user@host[:port]` typed in the search box that no saved host matches: a new host to add. */
  const typed = () => (vault().hosts.some(matches) ? null : parseDestination(query()));
  const quickConnect = () => {
    const d = parseDestination(query());
    const only = vault().hosts.filter(matches);
    if (only.length === 1 && !typed()) return setSelected(only[0].id);
    if (d) setEditing(newHost({ user: d.user, hostname: d.hostname, port: d.port }));
  };
  /** Hosts by group ("" last), recently used first inside a group. */
  const groups = createMemo(() => {
    const map = new Map<string, SshHost[]>();
    for (const h of vault().hosts.filter(matches)) map.set(h.group, [...(map.get(h.group) ?? []), h]);
    return [...map.entries()].sort((a, b) => (a[0] === "" ? 1 : b[0] === "" ? -1 : a[0].localeCompare(b[0]))).map(([g, hs]) => [g, hs.sort((a, b) => b.lastConnected - a.lastConnected || a.label.localeCompare(b.label))] as const);
  });
  const current = () => hostById(selected() ?? "") ?? vault().hosts[0];
  const importConfig = async () => {
    setError(null);
    try {
      const found = (await importSshConfig()).filter((h) => !vault().hosts.some((x) => x.alias === h.alias));
      if (!found.length) return store.notify(t("No new hosts in the SSH config"));
      await saveVault({ ...vault(), hosts: [...vault().hosts, ...found] });
      store.notify(found.length === 1 ? t("Imported {n} host", { n: 1 }) : t("Imported {n} hosts", { n: found.length }));
    } catch (e) {
      setError(errorText(e));
    }
  };
  const runPicked = async () => {
    const hosts = picked().map(hostById).filter((h): h is SshHost => !!h);
    if (!hosts.length || !runText().trim()) return;
    store.setOverlay(null);
    const failed = await runOnHosts(hosts, runText().trim());
    if (failed.length) store.notify(t("Could not connect to {list}", { list: failed.join(", ") }));
  };
  const snippets = () => (store.state.settings.quickCommands ?? []).filter((c) => c.action === "terminal");
  return (
    <div class="runs-body">
      <div class="runs-list hosts-list">
        <div class="quick-connect">
          <input class="text-input" data-field="quick-connect" placeholder={t("Find a host or ssh user@hostnameâ€¦")} value={query()} onInput={(e) => setQuery(e.currentTarget.value)}
            onKeyDown={(e) => e.key === "Enter" && quickConnect()} />
          <button class="btn" data-action="quick-connect" disabled={!parseDestination(query()) && vault().hosts.filter(matches).length !== 1} onClick={quickConnect}>{t("Connect")}</button>
        </div>
        <div class="inline-fields">
          <button class="btn primary" data-action="new-host" onClick={() => setEditing(newHost())}><Icon name="plus" size={13} /> {t("New host")}</button>
          <button class="btn" title={t("Add the hosts of your SSH config")} onClick={() => void importConfig()}>{t("Import")}</button>
          <span style={{ flex: 1 }} />
          <button class="icon-btn" data-action="refresh-hosts" title={t("Refresh")} onClick={() => { setError(null); void loadVault().catch((e) => setError(errorText(e))); }}><Icon name="refresh" size={14} /></button>
        </div>
        <Show when={error()}><div class="form-note error">{error()}</div></Show>
        <Show when={typed()}>
          {(d) => (
            <div class="runs-item host-item host-new" data-action="add-typed-host" onClick={quickConnect}>
              <div class="host-item-top"><OsBadge os="" size={22} /><span class="runs-item-name">{t("Add {dest}", { dest: `${d().user ? d().user + "@" : ""}${d().hostname}${d().port ? ":" + d().port : ""}` })}</span></div>
              <div class="run-task-meta">{t("Opens the new host form with this address")}</div>
            </div>
          )}
        </Show>
        <For each={groups()} fallback={<Show when={!typed()}><div class="muted">{t("No saved hosts yet.")}</div></Show>}>
          {([group, hosts]) => (
            <>
              <div class="section-label">{group || t("Ungrouped")}</div>
              <For each={hosts}>
                {(h) => (
                  <div class={`runs-item host-item${current()?.id === h.id ? " on" : ""}`} data-host={h.alias} onClick={() => { setSelected(h.id); setEditing(null); }}>
                    <div class="host-item-top">
                      <input type="checkbox" title={t("Select for running a command")} checked={picked().includes(h.id)} onClick={(e) => e.stopPropagation()}
                        onChange={(e) => setPicked(e.currentTarget.checked ? [...picked(), h.id] : picked().filter((x) => x !== h.id))} />
                      <OsBadge os={h.os} size={22} />
                      <span class="runs-item-name">{h.label}</span>
                      <span class="host-dot" style={{ background: h.color || "transparent" }} />
                    </div>
                    <div class="run-task-meta"><span class="mono">{hostAddress(h)}</span><For each={h.tags}>{(tag) => <span class="chip">{tag}</span>}</For></div>
                  </div>
                )}
              </For>
            </>
          )}
        </For>
        <Show when={picked().length}>
          <div class="hosts-run">
            <div class="form-note">{t("Run a command on {n} selected host(s), one terminal each", { n: picked().length })}</div>
            <Show when={snippets().length}>
              <select class="text-input" data-field="run-snippet" value="" onChange={(e) => { const c = snippets().find((x) => x.id === e.currentTarget.value); if (c) setRunText(c.text); e.currentTarget.value = ""; }}>
                <option value="">{t("Quick commandâ€¦")}</option>
                <For each={snippets()}>{(c) => <option value={c.id}>{c.label}</option>}</For>
              </select>
            </Show>
            <input class="text-input mono" placeholder="uptime" value={runText()} onInput={(e) => setRunText(e.currentTarget.value)} onKeyDown={(e) => e.key === "Enter" && void runPicked()} /> {/* i18n-ignore */}
            <div class="inline-fields">
              <button class="btn primary" disabled={!runText().trim()} onClick={() => void runPicked()}>{t("Run")}</button>
              <button class="btn" onClick={() => setPicked([])}>{t("Clear selection")}</button>
            </div>
          </div>
        </Show>
      </div>
      <div class="runs-main">
        {/* Keyed by id: saving the host (e.g. its last connection time) must not reset the view. */}
        <Show when={current()?.id} keyed fallback={
          <div class="empty"><div class="welcome">
            <h1>{t("SSH hosts")}</h1>
            <div style={{ color: "var(--text-dim)" }}>{t("Save your servers once, then open a terminal or start Claude Code on any of them in one click. Sessions run in tmux on the server, so they survive dropped connections.")}</div>
            <div class="actions"><button class="btn primary" onClick={() => setEditing(newHost())}>{t("New host")}</button><button class="btn" onClick={() => void importConfig()}>{t("Import from SSH config")}</button></div>
          </div></div>
        }>
          {(id) => <HostDetail host={hostById(id) ?? current()!} onEdit={() => { const h = hostById(id)!; setEditing({ ...h, env: { ...h.env }, tags: [...h.tags] }); }} />}
        </Show>
      </div>
      {/* Termius-style drawer over the page: the form scrolls, Save / Connect stay at the bottom. */}
      <Show when={editing()} keyed>
        {(h) => (
          <div class="drawer-scrim" onPointerDown={(e) => e.target === e.currentTarget && setEditing(null)}>
            <HostEditor host={h} ctx={{ trustFor, setTrustFor, filesFor, setFilesFor, localProject, openInHere, setOpenInHere, setSelected, openHosts }} onDone={(id) => {
              setEditing(null);
              if (!id) return;
              setSelected(id);
              // Saved from an address typed in the box: the box would now hide the new host.
              if (parseDestination(query())) setQuery("");
            }} />
          </div>
        )}
      </Show>
    </div>
  );
}

function HostDetail(props: { host: SshHost; onEdit: () => void }) {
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
          <div class="run-objective mono">{hostAddress(h())}{h().jump ? ` ${t("via")} ${h().jump}` : ""} Â· {t("alias")} <b>{h().alias}</b></div>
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
        <button class="btn" data-action="check" disabled={!!busy()} onClick={() => void probe()}><Icon name="refresh" size={13} /> {busy() === "check" ? t("Connectingâ€¦") : t("Check connection")}</button>
      </div>
      <Show when={busy() && busy() !== "check"}><div class="form-note">{t("Connectingâ€¦")}</div></Show>
      <Show when={error()}><div class="form-note error" data-host-error>{error()}</div></Show>
      <Show when={trust()}><TrustPanel alias={h().alias} onDone={(ok) => { setTrust(false); if (ok) void probe(); }} /></Show>
      <Show when={check()}>
        {(c) => (
          <div class="remote-check" data-host-check>
            <span><Icon name="check" size={12} /> {c().os}</span>
            <Show when={c().root}>
              <span class="warn" data-host-root title={t("Claude Code refuses Yolo mode as root: on this host it asks for permissions.")}>{t("logs in as root")}</span>
            </Show>
            <span class={c().git ? "ok" : "warn"}>{c().git ? t("git âœ“") : t("git missing")}</span>
            <span class={c().tmux ? "ok" : "muted-inline"} title={c().tmux ? "" : t("Without tmux a session ends when its connection drops; with it, sessions keep running on the host.")}>{c().tmux ? t("tmux âœ“") : t("tmux not installed")}</span>
            <span>{agents().length ? t("agents: {list}", { list: agents().map((k) => kindInfo(k).label).join(", ") }) : t("no agent CLIs found on its PATH")}</span>
            <Show when={!hasClaude()}>
              <button class="btn" title={CLAUDE_INSTALL} onClick={() => void open("shell", CLAUDE_INSTALL)}>{t("Install Claude Code")}</button>
            </Show>
            <Show when={!c().tmux && tmuxInstall(c())}>
              {(cmd) => <button class="btn" title={cmd()} onClick={() => void open("shell", cmd())}>{t("Install tmux")}</button>}
            </Show>
            <Show when={c().root}>
              <button class="btn" data-action="root-user-guide" onClick={() => { store.setOverlay(null); openRootUserGuide(h().id, here()?.id); }}>{t("Set up a regular userâ€¦")}</button>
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
      <Show when={k()} fallback={<div class="form-note">{t("Reading the host's keysâ€¦")}</div>}>
        {(r) => (
          <Show when={!r().error} fallback={<div class="form-note error">{r().error}</div>}>
            <div class="trust-title">
              {r().known && !r().matches
                ? t("WARNING: the host key of {name} changed. This happens after a reinstall â€” or when someone intercepts the connection. Trust the new key only if you expected the change.", { name: r().name })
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
