import { For, Show, createResource, createSignal } from "solid-js";
import { knownHosts, removeKnownHosts, type KnownHost } from "../../lib/ssh-hosts";
import { Icon } from "../icons";
import { t, errorText } from "../../lib/i18n";
import { confirmDialog } from "../../lib/confirm-dialog";

// ---------- known hosts ----------

export function KnownHostsTab() {
  const [list, { refetch }] = createResource(() => knownHosts().catch(() => []));
  const [query, setQuery] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const shown = () => (list() ?? []).filter((k) => !query().trim() || k.hosts.toLowerCase().includes(query().trim().toLowerCase()) || k.fingerprint.includes(query().trim()));
  const remove = async (k: KnownHost) => {
    const name = k.hashed ? k.fingerprint : k.hosts;
    if (!(await confirmDialog(t("Forget the key of {name}? ssh asks to trust it again on the next connection.", { name })))) return;
    setError(null);
    try {
      await removeKnownHosts([k]);
    } catch (e) {
      setError(errorText(e));
    }
    void refetch();
  };
  return (
    <div class="hosts-section">
      <div class="inline-fields">
        <input class="text-input" style={{ flex: 1, width: "auto" }} placeholder={t("Search known hosts")} value={query()} onInput={(e) => setQuery(e.currentTarget.value)} />
        <button class="icon-btn" data-action="refresh-known" title={t("Refresh")} onClick={() => { setError(null); void refetch(); }}><Icon name="refresh" size={14} /></button>
      </div>
      <Show when={error()}><div class="form-note error">{error()}</div></Show>
      <For each={shown()} fallback={<div class="muted">{t("No known hosts.")}</div>}>
        {(k) => (
          <div class="key-row" data-known={k.line}>
            <div style={{ flex: 1, "min-width": 0 }}>
              <div class="mono">{k.hashed ? t("(hashed host name)") : k.hosts} <Show when={k.marker}><span class="chip">{k.marker}</span></Show></div>
              <div class="mono muted-inline" style={{ "font-size": "11.5px" }}>{k.kind} {k.fingerprint}</div>
            </div>
            <button class="btn" onClick={() => void remove(k)}>{t("Forget")}</button>
          </div>
        )}
      </For>
    </div>
  );
}
