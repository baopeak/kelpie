import { For, Show, createResource, createSignal } from "solid-js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { store } from "../../lib/store";
import { agentAdd, agentList, deleteKey, generateKey, importKey, installKey, listKeys, setSecret, vault } from "../../lib/ssh-hosts";
import { Icon } from "../icons";
import { t, errorText } from "../../lib/i18n";
import { confirmDialog } from "../../lib/confirm-dialog";
import { AskRow, type Ask } from "../ask-row";

// ---------- keys ----------

export function KeysTab() {
  const [keys, { refetch }] = createResource(() => listKeys().catch(() => []));
  const [agent, { refetch: refetchAgent }] = createResource(() => agentList().catch((e) => ({ running: false, keys: [], error: String(e) })));
  const [gen, setGen] = createSignal<{ name: string; kind: string; passphrase: string; comment: string; save: boolean } | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const [installFor, setInstallFor] = createSignal<string | null>(null);
  const [ask, setAsk] = createSignal<Ask | null>(null);
  const act = async (fn: () => Promise<unknown>, done?: string) => {
    setError(null);
    try {
      await fn();
      if (done) store.notify(done);
      void refetch();
      void refetchAgent();
    } catch (e) {
      setError(errorText(e));
    }
  };
  const doImport = async () => {
    const f = await openDialog({ multiple: false, directory: false, title: t("Choose a private key") });
    if (typeof f !== "string") return;
    setAsk({
      label: t("Name for the key in ~/.ssh"), value: f.split(/[\\/]/).pop() ?? "imported_key",
      ok: (name) => name.trim() && setAsk({ label: t("Passphrase (leave empty if it has none)"), value: "", secret: true, ok: (pass) => void act(() => importKey(f, name.trim(), pass), t("Key imported")) }),
    });
  };
  const savePassphrase = (path: string) =>
    setAsk({ label: t("Passphrase of this key (kept in the system credential store; empty forgets it)"), value: "", secret: true, ok: (p) => void act(() => setSecret("passphrase", path, p), p ? t("Passphrase saved") : t("Passphrase forgotten")) });
  return (
    <div class="hosts-section">
      <div class="inline-fields">
        <button class="btn primary" data-action="generate-key" onClick={() => setGen({ name: "id_ed25519_kelpie", kind: "ed25519", passphrase: "", comment: "", save: true })}><Icon name="plus" size={13} /> {t("Generate key")}</button>
        <button class="btn" onClick={() => void doImport()}>{t("Import key…")}</button>
        <span style={{ flex: 1 }} />
        <span class="muted-inline">{agent()?.running ? t("SSH agent: {n} key(s) loaded", { n: agent()!.keys.length }) : t("SSH agent not running")}</span>
        <button class="icon-btn" data-action="refresh-keys" title={t("Refresh")} onClick={() => { setError(null); void refetch(); void refetchAgent(); }}><Icon name="refresh" size={14} /></button>
      </div>
      <Show when={ask()} keyed>{(a) => <AskRow ask={a} onClose={() => setAsk(null)} />}</Show>
      <Show when={gen()}>
        {(g) => (
          <div class="forward-editor">
            <div class="form-row"><label>{t("File name")}</label><input class="text-input mono" data-field="key-name" value={g().name} onInput={(e) => setGen({ ...g(), name: e.currentTarget.value })} /></div>
            <div class="form-row"><label>{t("Type")}</label>
              <div class="seg" style={{ width: "100%", "max-width": "260px" }}>
                <For each={[["ed25519", "Ed25519"], ["rsa", "RSA 4096"], ["ecdsa", "ECDSA"]]}>{([k, l]) => <button class={g().kind === k ? "on" : ""} onClick={() => setGen({ ...g(), kind: k })}>{l}</button>}</For>
              </div>
            </div>
            <div class="form-row"><label>{t("Passphrase")}</label><input class="text-input" type="password" autocomplete="off" value={g().passphrase} placeholder={t("optional")} onInput={(e) => setGen({ ...g(), passphrase: e.currentTarget.value })} /></div>
            <div class="form-row"><label>{t("Comment")}</label><input class="text-input" value={g().comment} placeholder={t("e.g. you@laptop")} onInput={(e) => setGen({ ...g(), comment: e.currentTarget.value })} /></div>
            <div class="form-row"><label /><label class="check-label"><input type="checkbox" checked={g().save} onChange={(e) => setGen({ ...g(), save: e.currentTarget.checked })} /> {t("Save the passphrase so Kelpie can unlock the key")}</label></div>
            <div class="inline-fields">
              <button class="btn primary" data-action="create-key" onClick={() => void act(async () => { await generateKey(g().name.trim(), g().kind, g().passphrase, g().comment, g().save); setGen(null); }, t("Key created"))}>{t("Create")}</button>
              <button class="btn" onClick={() => setGen(null)}>{t("Cancel")}</button>
            </div>
          </div>
        )}
      </Show>
      <Show when={error()}><div class="form-note error">{error()}</div></Show>
      <For each={keys() ?? []} fallback={<div class="muted">{t("No keys in ~/.ssh yet.")}</div>}>
        {(k) => (
          <div class="key-row" data-key={k.name}>
            <Icon name="target" size={16} />
            <div style={{ flex: 1, "min-width": 0 }}>
              <div><b>{k.name}</b> <span class="muted-inline">{k.kind.replace("ssh-", "")} {k.bits ? `· ${k.bits}` : ""} {k.comment ? `· ${k.comment}` : ""}</span></div>
              <div class="mono muted-inline" style={{ "font-size": "11.5px" }}>{k.fingerprint}</div>
              <div class="muted-inline" style={{ "font-size": "11.5px" }}>{k.encrypted ? (k.passphraseSaved ? t("passphrase saved") : t("protected by a passphrase")) : t("no passphrase")}</div>
            </div>
            <button class="btn" onClick={() => void writeText(k.public).then(() => store.notify(t("Public key copied")))}>{t("Copy public key")}</button>
            <button class="btn" disabled={!vault().hosts.length} onClick={() => setInstallFor(installFor() === k.path ? null : k.path)}>{t("Install on host…")}</button>
            <Show when={k.encrypted}><button class="btn" onClick={() => savePassphrase(k.path)}>{t("Passphrase…")}</button></Show>
            <button class="btn" onClick={() => void act(() => agentAdd(k.path), t("Added to the SSH agent"))}>{t("Add to agent")}</button>
            <button class="btn" onClick={async () => (await confirmDialog(t("Move {name} and {name}.pub to the trash?", { name: k.name }))) && void act(() => deleteKey(k.path))}>{t("Delete")}</button>
            <Show when={installFor() === k.path}>
              <div class="key-install">
                <For each={vault().hosts}>{(h) => <button class="btn" onClick={() => void act(() => installKey(h.alias, k.path), t("Key installed on {host}", { host: h.label }))}>{h.label}</button>}</For>
              </div>
            </Show>
          </div>
        )}
      </For>
      <Show when={agent() && !agent()!.running && agent()!.error}><div class="form-note">{t("The SSH agent is not running. On Windows, start the \"OpenSSH Authentication Agent\" service to use it.")}</div></Show>
    </div>
  );
}

