import { For, Show, createSignal, onCleanup } from "solid-js";
import { forwardStart, forwardStatus, forwardStop, hostById, newForward, removeForward, saveForward, vault, type SshForward, type SshHost } from "../../lib/ssh-hosts";
import { Icon } from "../icons";
import { LoadBar } from "../load-bar";
import { t, errorText } from "../../lib/i18n";

// ---------- port forwards ----------

const [states, setStates] = createSignal<Record<string, { running: boolean; error: string }>>({});
const refreshStates = () => forwardStatus().then(setStates).catch(() => {});

function ForwardRow(props: { f: SshForward; onEdit?: () => void }) {
  const [error, setError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const st = () => states()[props.f.id];
  const host = () => hostById(props.f.hostId);
  const toggle = async () => {
    setBusy(true);
    setError(null);
    try {
      if (st()?.running) await forwardStop(props.f.id);
      else await forwardStart(props.f.id);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
      void refreshStates();
    }
  };
  const describe = () => {
    const f = props.f;
    const bind = `${f.bindAddress || "localhost"}:${f.bindPort}`;
    if (f.kind === "dynamic") return t("SOCKS proxy on {bind}", { bind });
    if (f.kind === "remote") return t("{host} port {bind} → {dest} here", { host: host()?.label ?? "?", bind, dest: `${f.destHost}:${f.destPort}` });
    return t("{bind} here → {dest} from {host}", { bind, dest: `${f.destHost}:${f.destPort}`, host: host()?.label ?? "?" });
  };
  return (
    <div class="forward-row" data-forward={props.f.id}>
      <LoadBar when={busy()} />
      <span class={`fw-state ${st()?.running ? "on" : st()?.error ? "err" : ""}`} />
      <div style={{ flex: 1, "min-width": 0 }}>
        <div>{props.f.label || describe()}</div>
        <div class="muted-inline" style={{ "font-size": "11.5px" }}>{props.f.label ? describe() : ""}{props.f.autoStart ? ` · ${t("starts with Kelpie")}` : ""}</div>
        <Show when={error() || (!st()?.running && st()?.error)}><div class="form-note error">{error() || st()?.error}</div></Show>
      </div>
      <button class={`btn${st()?.running ? "" : " primary"}`} data-action="toggle-forward" disabled={busy()} onClick={() => void toggle()}>{st()?.running ? t("Stop") : t("Start")}</button>
      <Show when={props.onEdit}><button class="btn" onClick={props.onEdit}>{t("Edit")}</button></Show>
    </div>
  );
}

function ForwardEditor(props: { f: SshForward; onDone: () => void }) {
  const [f, setF] = createSignal<SshForward>(props.f);
  const [error, setError] = createSignal<string | null>(null);
  const set = <K extends keyof SshForward>(k: K, v: SshForward[K]) => setF({ ...f(), [k]: v });
  const save = async () => {
    try {
      await saveForward(f());
      props.onDone();
    } catch (e) {
      setError(errorText(e));
    }
  };
  const del = async () => {
    await removeForward(f().id).catch((e) => setError(errorText(e)));
    props.onDone();
  };
  return (
    <div class="forward-editor">
      <div class="form-row"><label>{t("Host")}</label>
        <select class="text-input" value={f().hostId} onChange={(e) => set("hostId", e.currentTarget.value)}>
          <For each={vault().hosts}>{(h) => <option value={h.id}>{h.label}</option>}</For>
        </select>
      </div>
      <div class="form-row"><label>{t("Type")}</label>
        <div class="seg" style={{ width: "100%", "max-width": "360px" }}>
          <button class={f().kind === "local" ? "on" : ""} onClick={() => set("kind", "local")}>{t("Local (-L)")}</button>
          <button class={f().kind === "remote" ? "on" : ""} onClick={() => set("kind", "remote")}>{t("Remote (-R)")}</button>
          <button class={f().kind === "dynamic" ? "on" : ""} onClick={() => set("kind", "dynamic")}>{t("SOCKS (-D)")}</button>
        </div>
      </div>
      <div class="form-row"><label>{f().kind === "remote" ? t("Listen on the host") : t("Listen here")}</label>
        <div class="inline-fields">
          <input class="text-input mono" placeholder="localhost" value={f().bindAddress} onInput={(e) => set("bindAddress", e.currentTarget.value)} /> {/* i18n-ignore */}
          <span>:</span>
          <input class="text-input mono" data-field="bind-port" style={{ width: "80px" }} placeholder="8080" value={f().bindPort || ""} onInput={(e) => set("bindPort", Number(e.currentTarget.value) || 0)} />
        </div>
      </div>
      <Show when={f().kind !== "dynamic"}>
        <div class="form-row"><label>{f().kind === "remote" ? t("Send to (from here)") : t("Destination (from the host)")}</label>
          <div class="inline-fields">
            <input class="text-input mono" data-field="dest-host" value={f().destHost} onInput={(e) => set("destHost", e.currentTarget.value)} />
            <span>:</span>
            <input class="text-input mono" data-field="dest-port" style={{ width: "80px" }} placeholder="80" value={f().destPort || ""} onInput={(e) => set("destPort", Number(e.currentTarget.value) || 0)} />
          </div>
        </div>
      </Show>
      <div class="form-row"><label>{t("Name (optional)")}</label><input class="text-input" value={f().label} onInput={(e) => set("label", e.currentTarget.value)} /></div>
      <div class="form-row"><label /><label class="check-label"><input type="checkbox" checked={f().autoStart} onChange={(e) => set("autoStart", e.currentTarget.checked)} /> {t("Start when Kelpie opens")}</label></div>
      <Show when={error()}><div class="form-note error">{error()}</div></Show>
      <div class="inline-fields">
        <button class="btn primary" data-action="save-forward" disabled={!f().hostId || !f().bindPort} onClick={() => void save()}>{t("Save")}</button>
        <button class="btn" onClick={props.onDone}>{t("Cancel")}</button>
        <Show when={f().id}><button class="btn" onClick={() => void del()}>{t("Delete")}</button></Show>
      </div>
    </div>
  );
}

function usePolling() {
  void refreshStates();
  const timer = setInterval(() => void refreshStates(), 2000);
  onCleanup(() => clearInterval(timer));
}

export function HostForwards(props: { host: SshHost }) {
  usePolling();
  const [editing, setEditing] = createSignal<SshForward | null>(null);
  const mine = () => vault().forwards.filter((f) => f.hostId === props.host.id);
  return (
    <div class="host-forwards">
      <div class="section-label">{t("Port forwarding")}<span class="spacer" /><button class="btn" data-action="new-forward" onClick={() => setEditing(newForward(props.host.id))}><Icon name="plus" size={12} /> {t("Add")}</button></div>
      <Show when={editing()} keyed>{(f) => <ForwardEditor f={f} onDone={() => setEditing(null)} />}</Show>
      <For each={mine()} fallback={<div class="muted-inline" style={{ "font-size": "12px" }}>{t("No port forwards for this host.")}</div>}>{(f) => <ForwardRow f={f} onEdit={() => setEditing({ ...f })} />}</For>
    </div>
  );
}

export function ForwardsTab() {
  usePolling();
  const [editing, setEditing] = createSignal<SshForward | null>(null);
  return (
    <div class="hosts-section">
      <div class="inline-fields">
        <div class="form-note" style={{ flex: 1 }}>{t("Forwards run while Kelpie is open; the ones marked to start with Kelpie come back when it opens.")}</div>
        <button class="btn primary" disabled={!vault().hosts.length} onClick={() => setEditing(newForward(vault().hosts[0]?.id ?? ""))}><Icon name="plus" size={13} /> {t("New forward")}</button>
      </div>
      <Show when={editing()} keyed>{(f) => <ForwardEditor f={f} onDone={() => setEditing(null)} />}</Show>
      <For each={vault().forwards} fallback={<div class="muted">{t("No port forwards yet.")}</div>}>{(f) => <ForwardRow f={f} onEdit={() => setEditing({ ...f })} />}</For>
    </div>
  );
}

