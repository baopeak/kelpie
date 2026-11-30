// Hosts page (Termius-style): saved SSH hosts with groups and tags, one-click terminals and
// agents on a host, its files (two panes and a transfer queue, see files/), keys, known hosts and port forwards.
import { For, Show, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { store } from "../lib/store";
import { OsBadge } from "./host-target";
import { hostAddress, hostById, importSshConfig, loadVault, newHost, parseDestination, runOnHosts, saveVault, vault, type SshHost } from "../lib/ssh-hosts";
import { Icon } from "./icons";
import { t, errorText } from "../lib/i18n";
import { ForwardsTab } from "./hosts/forwards";
import { KeysTab } from "./hosts/keys";
import { KnownHostsTab } from "./hosts/known-hosts";
import { HostEditor } from "./hosts/editor";
import { HostDetail } from "./hosts/detail";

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
          {(id) => <HostDetail host={hostById(id) ?? current()!} ctx={{ trustFor, setTrustFor, filesFor, setFilesFor, localProject, openInHere, setOpenInHere, setSelected, openHosts }} onEdit={() => { const h = hostById(id)!; setEditing({ ...h, env: { ...h.env }, tags: [...h.tags] }); }} />}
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
