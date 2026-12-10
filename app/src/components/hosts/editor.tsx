import { For, Show, createResource, createSignal, onMount, type JSX } from "solid-js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { store } from "../../lib/store";
import { findTerminalTheme, isCustomTheme, terminalThemes } from "../../lib/terminal-themes";
import { CURSOR_STYLES, FONT_SIZE, LINE_HEIGHT, resolveAppearance } from "../../lib/terminal-appearance";
import { TerminalPreview } from "../terminal-preview";
import { OsBadge } from "../host-target";
import type { HostsPageCtx } from "./page-context";
import { openThemeEditor } from "../theme-editor";
import { connectHost, hasSecret, hostById, isHostKeyError, listKeys, saveHost, setSecret, vault, type SshHost } from "../../lib/ssh-hosts";
import { Icon } from "../icons";
import { t, errorText } from "../../lib/i18n";

export function HostEditor(props: { host: SshHost; onDone: (id?: string) => void; ctx: HostsPageCtx }) {
  const { openInHere, localProject, openHosts } = props.ctx;
  const [h, setH] = createSignal<SshHost>(props.host);
  const [password, setPassword] = createSignal("");
  const [hasPassword] = createResource(() => props.host.id, (id) => (id ? hasSecret("password", id).catch(() => false) : Promise.resolve(false)));
  const [keys] = createResource(() => listKeys().catch(() => []));
  const [error, setError] = createSignal<string | null>(null);
  const set = <K extends keyof SshHost>(k: K, v: SshHost[K]) => setH({ ...h(), [k]: v });
  const inRange = (v: number | null, r: { min: number; max: number }) => v === null || (Number.isFinite(v) && v >= r.min && v <= r.max);
  const sizeOk = () => inRange(h().fontSize, FONT_SIZE);
  const heightOk = () => inRange(h().lineHeight, LINE_HEIGHT);
  const cursorLabel = (c: string) => (c === "block" ? t("Block") : c === "underline" ? t("Underline") : t("Bar"));
  const ownFont = () => !!(h().fontFamily.trim() || h().fontSize !== null || h().lineHeight !== null || h().cursorStyle || h().cursorBlink !== null);
  const hasOwnLook = () => !!h().terminalTheme || ownFont();
  /** The Appearance row's summary: the theme, and whether the font or cursor is the host's own. */
  const appearanceSummary = () => {
    const theme = findTerminalTheme(h().terminalTheme)?.label ?? t("App's terminal theme");
    return ownFont() ? t("{theme} · own font and cursor", { theme }) : theme;
  };
  const envText = () => Object.entries(h().env).map(([k, v]) => `${k}=${v}`).join("\n");
  /** Saves the host (and its password); the saved id, or undefined after showing the error. */
  const save = async (): Promise<string | undefined> => {
    setError(null);
    try {
      const saved = await saveHost(h());
      if (h().auth === "password" && password()) await setSecret("password", saved.id, password());
      if (h().auth !== "password" && props.host.auth === "password") await setSecret("password", saved.id, "");
      return saved.id;
    } catch (e) {
      setError(errorText(e));
    }
  };
  const browseKey = async () => {
    const f = await openDialog({ multiple: false, directory: false, title: t("Choose a private key") });
    if (typeof f === "string") set("identityFile", f);
  };
  const others = () => vault().hosts.filter((x) => x.id !== h().id);
  const [connecting, setConnecting] = createSignal(false);
  /** Saves, then opens a terminal where "Open in" says; a new host key opens its fingerprint
   *  check on the page instead. */
  const connect = async () => {
    const id = await save();
    const saved = id && hostById(id);
    if (!saved) return;
    setConnecting(true);
    try {
      await connectHost(saved, "shell", { projectId: openInHere() ? localProject()?.id : undefined });
      store.setOverlay(null);
    } catch (e) {
      if (!isHostKeyError(e)) return setError(errorText(e));
      props.onDone(saved.id);
      openHosts("hosts", saved.id, { trust: true });
    } finally {
      setConnecting(false);
    }
  };
  /** One collapsed option row: its name, the current value, the field when opened. */
  const Opt = (o: { label: string; value: string; open?: boolean; children: JSX.Element }) => (
    <details class="drawer-opt" open={o.open}>
      <summary><span>{o.label}</span><span class="drawer-opt-value">{o.value}</span></summary>
      <div class="drawer-opt-body">{o.children}</div>
    </details>
  );
  let first!: HTMLInputElement;
  onMount(() => first.focus());
  return (
    <div class="host-drawer" data-host-editor onKeyDown={(e) => { if (e.key === "Escape") { e.preventDefault(); props.onDone(); } }}>
      <div class="drawer-head">
        <h3>{props.host.id ? t("Edit host") : t("New host")}</h3>
        <button class="icon-btn" title={t("Close (Esc)")} onClick={() => props.onDone()}><Icon name="close" size={13} /></button>
      </div>
      <div class="drawer-body">
        <div class="drawer-card">
          <div class="drawer-address">
            <OsBadge os={h().os} size={36} />
            <input ref={first} class="text-input mono" data-field="hostname" placeholder={t("IP or host name")} value={h().hostname} onInput={(e) => set("hostname", e.currentTarget.value)} />
          </div>
          <input class="text-input" data-field="label" value={h().label} placeholder={t("Name, e.g. Production API")} onInput={(e) => set("label", e.currentTarget.value)} />
          <div class="inline-fields">
            <input class="text-input" list="kelpie-host-groups" value={h().group} placeholder={t("Group")} onInput={(e) => set("group", e.currentTarget.value)} />
            <input class="text-input" value={h().tags.join(", ")} placeholder={t("Tags")} onInput={(e) => set("tags", e.currentTarget.value.split(",").map((s) => s.trim()).filter(Boolean))} />
          </div>
          <datalist id="kelpie-host-groups"><For each={[...new Set(vault().hosts.map((x) => x.group).filter(Boolean))]}>{(g) => <option value={g} />}</For></datalist>
        </div>
        <div class="drawer-card">
          <div class="drawer-port">{t("SSH on")} <input class="text-input mono" data-field="port" placeholder="22" value={h().port ?? ""} onInput={(e) => set("port", Number(e.currentTarget.value) || null)} /> {t("port")}</div>
          <div class="drawer-title">{t("Credentials")}</div>
          <input class="text-input mono identity-mask" data-field="user" placeholder={t("Username")} value={h().user} onInput={(e) => set("user", e.currentTarget.value)} />
          <div class="seg">
            <button class={h().auth === "key" ? "on" : ""} onClick={() => set("auth", "key")}>{t("Key or agent")}</button>
            <button class={h().auth === "password" ? "on" : ""} data-auth="password" onClick={() => set("auth", "password")}>{t("Password")}</button>
          </div>
          <Show when={h().auth === "password"}>
            <input class="text-input" type="password" data-field="password" autocomplete="off" placeholder={hasPassword() ? t("Saved — type to replace") : t("Password")} value={password()} onInput={(e) => setPassword(e.currentTarget.value)} />
            <div class="form-note">{t("Kept in the system credential store, never in Kelpie's files.")}</div>
          </Show>
          <div class="inline-fields">
            <select class="text-input" style={{ flex: 1, width: "auto" }} value={h().identityFile} onChange={(e) => set("identityFile", e.currentTarget.value)}>
              <option value="">{t("Default keys and the agent")}</option>
              <For each={keys() ?? []}>{(k) => <option value={k.path}>{k.name} ({k.kind.replace("ssh-", "")})</option>}</For>
              <Show when={h().identityFile && !(keys() ?? []).some((k) => k.path === h().identityFile)}><option value={h().identityFile}>{h().identityFile}</option></Show>
            </select>
            <button class="btn" onClick={() => void browseKey()}>{t("Browse…")}</button>
          </div>
        </div>
        <div class="drawer-card drawer-opts">
          <Opt label={t("Start folder")} value={h().folder || t("the login folder")}>
            <input class="text-input mono" data-field="folder" value={h().folder} placeholder={t("the login folder")} onInput={(e) => set("folder", e.currentTarget.value)} />
          </Opt>
          <Opt label={t("Startup command")} value={h().startup || t("None")}>
            <input class="text-input mono" value={h().startup} placeholder="cd ~/app && git status" onInput={(e) => set("startup", e.currentTarget.value)} /> {/* i18n-ignore */}
          </Opt>
          <Opt label={t("Keep sessions in tmux")} value={h().tmux ? t("On") : t("Off")}>
            <label class="check-label"><input type="checkbox" checked={h().tmux} onChange={(e) => set("tmux", e.currentTarget.checked)} /> {t("Keep sessions in tmux")}</label>
          </Opt>
          <Opt label={t("Agent forwarding")} value={h().forwardAgent ? t("On") : t("Off")}>
            <label class="check-label"><input type="checkbox" checked={h().forwardAgent} onChange={(e) => set("forwardAgent", e.currentTarget.checked)} /> {t("Forward the SSH agent")}</label>
          </Opt>
          <Opt label={t("Jump host")} value={h().jump || t("None")}>
            <input class="text-input mono" list="kelpie-jump-hosts" placeholder={t("none (another saved host's alias, or user@host)")} value={h().jump} onInput={(e) => set("jump", e.currentTarget.value)} />
            <datalist id="kelpie-jump-hosts"><For each={others()}>{(x) => <option value={x.alias}>{x.label}</option>}</For></datalist>
          </Opt>
          <Opt label={t("Environment")} value={Object.keys(h().env).join(", ") || t("None")}>
            <textarea class="text-input mono" rows={2} style={{ height: "auto" }} placeholder={"LANG=C.UTF-8" /* i18n-ignore */} value={envText()}
              onInput={(e) => set("env", Object.fromEntries(e.currentTarget.value.split("\n").map((l) => l.split("=")).filter((p) => p[0]?.trim() && p.length > 1).map(([k, ...v]) => [k.trim(), v.join("=")])))} />
          </Opt>
          <Opt label={t("Keepalive (s)")} value={String(h().keepalive || t("Default"))}>
            <input class="text-input" style={{ width: "80px" }} value={h().keepalive} onInput={(e) => set("keepalive", Number(e.currentTarget.value) || 0)} />
          </Opt>
          <Opt label={t("Appearance")} value={appearanceSummary()}>
            <div class="drawer-sub" id="host-label-colour">{t("Label colour")}</div>
            <div class="inline-fields" role="group" aria-labelledby="host-label-colour">
              <For each={["", "#5b8def", "#3fb950", "#d29922", "#f85149", "#a371f7", "#39c5cf"]}>
                {(c) => <button class={`host-swatch${h().color === c ? " on" : ""}`} style={{ background: c || "var(--bg-elev-2)" }} title={c || t("None")} aria-label={c || t("None")} aria-pressed={h().color === c} onClick={() => set("color", c)} />}
              </For>
            </div>
            <div class="drawer-field">
              <label for="host-terminal-theme">{t("Colour theme")}</label>
              <div class="inline-fields">
                <select id="host-terminal-theme" class="text-input" data-field="terminal-theme" style={{ flex: 1, width: "auto" }} value={h().terminalTheme} onChange={(e) => set("terminalTheme", e.currentTarget.value)}>
                  <option value="">{t("App's terminal theme")}</option>
                  <For each={terminalThemes()}>{(th) => <option value={th.id}>{th.label}</option>}</For>
                </select>
                <button class="btn" data-action="edit-themes" onClick={() => openThemeEditor(isCustomTheme(h().terminalTheme) ? h().terminalTheme : undefined)}>{t("Edit themes…")}</button>
              </div>
            </div>
            <label class="drawer-field">
              <span>{t("Font")}</span>
              <input class="text-input mono" data-field="font-family" value={h().fontFamily} placeholder={t("App's font")} onInput={(e) => set("fontFamily", e.currentTarget.value)} />
            </label>
            <div class="inline-fields">
              <label class="drawer-field">
                <span>{t("Font size")}</span>
                <input class="text-input num" type="number" data-field="font-size" min={FONT_SIZE.min} max={FONT_SIZE.max} placeholder={String(store.state.settings.fontSize)} value={h().fontSize ?? ""}
                  aria-invalid={!sizeOk()} onChange={(e) => set("fontSize", e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} />
              </label>
              <label class="drawer-field">
                <span>{t("Line height")}</span>
                <input class="text-input num" type="number" data-field="line-height" step="0.05" min={LINE_HEIGHT.min} max={LINE_HEIGHT.max} placeholder={String(store.state.settings.lineHeight)} value={h().lineHeight ?? ""}
                  aria-invalid={!heightOk()} onChange={(e) => set("lineHeight", e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} />
              </label>
            </div>
            <Show when={!sizeOk() || !heightOk()}>
              <div class="form-note error">{t("Font size goes from {a} to {b}, line height from {c} to {d}; outside that the app's value is used.", { a: FONT_SIZE.min, b: FONT_SIZE.max, c: LINE_HEIGHT.min, d: LINE_HEIGHT.max })}</div>
            </Show>
            <div class="drawer-sub" id="host-cursor-style">{t("Cursor style")}</div>
            <div class="seg" role="group" aria-labelledby="host-cursor-style" data-field="cursor-style">
              <For each={[["", t("App's")], ...CURSOR_STYLES.map((c) => [c, cursorLabel(c)])]}>
                {([v, label]) => <button class={h().cursorStyle === v ? "on" : ""} aria-pressed={h().cursorStyle === v} data-value={v} onClick={() => set("cursorStyle", v)}>{label}</button>}
              </For>
            </div>
            <div class="drawer-sub" id="host-cursor-blink">{t("Cursor blink")}</div>
            <div class="seg" role="group" aria-labelledby="host-cursor-blink" data-field="cursor-blink">
              <For each={[[null, t("App's")], [true, t("On")], [false, t("Off")]] as [boolean | null, string][]}>
                {([v, label]) => <button class={h().cursorBlink === v ? "on" : ""} aria-pressed={h().cursorBlink === v} data-value={String(v)} onClick={() => set("cursorBlink", v)}>{label}</button>}
              </For>
            </div>
            <TerminalPreview look={resolveAppearance(store.state.settings, h())} host={h().alias || h().hostname || undefined} />
            <div class="inline-fields">
              <div class="form-note" style={{ flex: 1 }}>{t("Panes on this host look like this, so they never look like another machine.")}</div>
              <Show when={hasOwnLook()}>
                <button class="btn" data-action="reset-appearance" onClick={() => setH({ ...h(), terminalTheme: "", fontFamily: "", fontSize: null, lineHeight: null, cursorStyle: "", cursorBlink: null })}>{t("Use the app's")}</button>
              </Show>
            </div>
          </Opt>
          <Opt label={t("SSH alias")} value={h().alias || t("from the name")}>
            <input class="text-input mono" value={h().alias} placeholder={t("from the name")} onInput={(e) => set("alias", e.currentTarget.value)} />
          </Opt>
          <Opt label={t("Notes")} value={h().notes.trim() ? "…" : t("None")}>
            <textarea class="text-input" rows={3} style={{ height: "auto" }} value={h().notes} onInput={(e) => set("notes", e.currentTarget.value)} />
          </Opt>
        </div>
      </div>
      <div class="drawer-foot">
        <Show when={error()}><div class="form-note error">{error()}</div></Show>
        <div class="inline-fields">
          <button class="btn" data-action="save-host" disabled={!h().hostname.trim()} onClick={() => void save().then((id) => id && props.onDone(id))}>{t("Save")}</button>
          <button class="btn primary drawer-connect" data-action="connect-host" disabled={!h().hostname.trim() || connecting()} onClick={() => void connect()}>{connecting() ? t("Connecting…") : t("Connect")}</button>
        </div>
      </div>
    </div>
  );
}
