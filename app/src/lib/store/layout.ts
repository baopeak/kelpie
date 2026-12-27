import type { StoreCtx, PaneTarget } from "./context";
import { createMemo } from "solid-js";
import * as ipc from "../ipc";
import { t } from "../i18n";
import { paneAfterClose } from "../recent-focus";
import { allPanes, autoGrid, buildGrid, cellCount, equalize, findPane, fromTemplate, gridCellNames, insertBeside, leaf, movePane, removePane, replacePane, splitPane, swapPanes, templateLeaves, toTemplate, type GridSpec, type Side } from "../layout";
import { uid } from "../platform";
import { peekView, setInputFanout } from "../terminal-host";
import { isAgentKind, presetFor } from "../agents";
import { projectTarget, sessionTarget, targetEnv, targetRemote } from "../remote";
import { agentFolder, agentsAt, hostOf, isHostKeyError, layoutTarget, layoutTargetFor } from "../ssh-hosts";
import { confirmRootStart } from "../root-user";
import { LayoutNode, LayoutTemplate, Pane, SessionInfo, SessionKind, SessionTarget, Tab } from "../types";
import { pulseSession } from "../reveal-pulse";
import { activateForSession, activeAccount, isSwapAgent, resolveAccountForLaunch, shellAccountEnv } from "../accounts";

export function createLayout(ctx: StoreCtx) {
  const { state, sessions, setSessions, overlay, zoomed } = ctx;
  const activeTab = (projectId: string): Tab | undefined => {
    const ws = state.workspaces[projectId];
    return ws?.tabs.find((t) => t.id === ws.activeTab) ?? ws?.tabs[0];
  };

  /** `background`: the tab is added without being shown (the tab on screen stays, if there is one). */
  function addTab(projectId: string, pane: Pane, opts: { background?: boolean; preview?: boolean } = {}) {
    ctx.deps.ensureWorkspace(projectId);
    const tab: Tab = { id: uid(), root: leaf(pane), focus: pane.id, ...(opts.preview ? { preview: true } : {}) };
    ctx.deps.update((s) => {
      const ws = s.workspaces[projectId];
      ws.tabs.push(tab);
      if (!opts.background || !ws.activeTab) ws.activeTab = tab.id;
    });
    return tab;
  }

  function setTabRoot(projectId: string, tabId: string, root: LayoutNode, focus?: string) {
    ctx.deps.update((s) => {
      const tab = s.workspaces[projectId]?.tabs.find((t) => t.id === tabId);
      if (!tab) return;
      tab.root = root;
      if (focus) tab.focus = focus;
    });
  }

  function selectTab(projectId: string, tabId: string) {
    ctx.deps.update((s) => (s.workspaces[projectId].activeTab = tabId));
  }

  function cycleTab(delta: 1 | -1) {
    const pid = state.activeProject;
    if (!pid) return;
    const ws = ctx.deps.workspace(pid);
    if (!ws.tabs.length) return;
    const i = ws.tabs.findIndex((t) => t.id === ws.activeTab);
    selectTab(pid, ws.tabs[(i + delta + ws.tabs.length) % ws.tabs.length].id);
  }

  function focusPane(projectId: string, tabId: string, paneId: string) {
    // Focus must never point at a pane hidden by another pane's maximize.
    const z = zoomed()[tabId];
    if (z && z !== paneId) ctx.deps.toggleZoom(tabId, z);
    const ws = state.workspaces[projectId];
    const tab = ws?.tabs.find((t) => t.id === tabId);
    if (!tab || (tab.focus === paneId && ws.activeTab === tabId)) return;
    ctx.deps.update((s) => {
      const w = s.workspaces[projectId];
      w.activeTab = tabId;
      const t = w.tabs.find((x) => x.id === tabId);
      if (t) t.focus = paneId;
    });
  }

  /** Places a pane: in place of an empty pane (`into`, keeping its id), split the focused pane,
   *  or a new tab. */
  function placePane(projectId: string, pane: Pane, where: "tab" | "right" | "down" = "tab", into?: PaneTarget) {
    // Found by pane id (its tab may have been merged meanwhile), and only while still empty: a
    // second start into the same pane must not replace the first session.
    const target = into && ctx.deps.workspace(projectId).tabs.find((t) => findPane(t.root, into.paneId)?.kind === "empty");
    if (target) return setTabRoot(projectId, target.id, replacePane(target.root, into!.paneId, { ...pane, id: into!.paneId }), into!.paneId);
    const tab = activeTab(projectId);
    if (where === "tab" || !tab) return addTab(projectId, pane);
    // Splitting while a pane is maximized would hide the new pane: restore the layout first.
    if (zoomed()[tab.id]) ctx.deps.toggleZoom(tab.id, zoomed()[tab.id]);
    setTabRoot(projectId, tab.id, splitPane(tab.root, tab.focus, pane, where === "right" ? "row" : "col"), pane.id);
  }

  function paneLocation(sessionId: string): { projectId: string; tabId: string; paneId: string } | null {
    for (const [projectId, ws] of Object.entries(state.workspaces)) {
      for (const tab of ws.tabs) {
        const pane = allPanes(tab.root).find((p) => p.sessionId === sessionId);
        if (pane) return { projectId, tabId: tab.id, paneId: pane.id };
      }
    }
    return null;
  }

  function isSessionVisible(sessionId: string) {
    if (state.floating?.open && state.floating.active === sessionId) return true;
    const loc = paneLocation(sessionId);
    if (!loc || loc.projectId !== state.activeProject) return false;
    return activeTab(loc.projectId)?.id === loc.tabId;
  }

  /** `account`: an account id for Claude / Codex ("default" = the agent's own; absent = the
   *  active one); `env` adds to the profile's environment (e.g. a history item's account). */
  /** `target`: run on another machine over SSH instead of where the project is (a local project
   *  can hold panes on any host). */
  type StartOpts = { args?: string[]; name?: string; agentSessionId?: string; cwd?: string; prompt?: string; account?: string; env?: Record<string, string>; target?: SessionTarget };

  /** Starts a session for a project without placing it in a layout. */
  /** An agent saved from the ACP registry: it speaks the protocol over stdio and has no terminal
   *  interface, so it only starts as a chat. */
  const registryAgent = (kind: SessionKind) => (state.settings.registryAgents ?? []).find((a) => a.id === kind);

  async function startSession(projectId: string, kind: SessionKind, opts: StartOpts = {}): Promise<SessionInfo | undefined> {
    const project = state.projects.find((p) => p.id === projectId);
    if (!project) return;
    if (registryAgent(kind)) {
      ctx.deps.notify(t("“{agent}” has no terminal interface: start it as a chat.", { agent: presetFor(kind)?.label ?? kind }));
      return;
    }
    const chosenAccount = resolveAccountForLaunch(kind, opts.account);
    const launch = ctx.deps.profileLaunch(kind, { account: chosenAccount });
    const target = opts.target ?? projectTarget(project);
    // Machine-wide accounts (agy/devin): the sign-in is swapped before launch on this machine,
    // never for a session that runs elsewhere.
    if (isSwapAgent(kind)) {
      if (target) {
        delete launch.env?.KELPIE_ACCOUNT;
      } else if ((state.settings.accounts ?? []).some((a) => a.agent === kind)) {
        const id = chosenAccount === "default" ? null : chosenAccount ?? activeAccount(kind)?.id ?? null;
        if (!(await activateForSession(kind, id))) return;
      }
    }
    // Saved passwords / passphrases are looked up by the session's own host, not the project's.
    const remoteEnv = target ? await targetEnv(target.dest) : {};
    const shellEnv = !target && kind === "shell" ? shellAccountEnv() : undefined;
    if (!target && (kind === "claude" || kind === "codex")) {
      const acctDir = launch.env?.CLAUDE_CONFIG_DIR ?? launch.env?.CODEX_HOME;
      if (acctDir) await ipc.accountSync(kind, acctDir).catch(() => {});
    }
    const env =
      opts.env || shellEnv || Object.keys(remoteEnv).length
        ? { ...(launch.env ?? {}), ...(shellEnv ?? {}), ...remoteEnv, ...(opts.env ?? {}) }
        : launch.env;
    const remote = target ? targetRemote(target) : undefined;
    const args = opts.args ?? (kind === "shell" ? state.settings.shellArgs : launch.args);
    if (!(await confirmRootStart(kind, args, target, projectId))) return;
    try {
      const info = await ipc.createSession({
        kind,
        // Resuming must use the conversation's own folder: agents look transcripts up by cwd.
        // A remote session starts in its folder on the host.
        cwd: opts.cwd ?? (target ? target.path : project.path),
        remote,
        project_id: projectId,
        name: opts.name,
        args,
        env,
        agent_session_id: opts.agentSessionId,
        prompt: opts.prompt,
        cols: 120,
        rows: 32,
      });
      setSessions(info.id, info);
      return info;
    } catch (e) {
      ctx.deps.notify(t("Could not start {kind}: {error}", { kind, error: String(e) }));
    }
  }

  /** Starts a session and shows it: in a new tab, split next to the focused pane, or in place
   *  of an empty pane (`into`). */
  async function newSession(projectId: string, kind: SessionKind, opts: StartOpts & { where?: "tab" | "right" | "down"; into?: PaneTarget } = {}) {
    const info = await startSession(projectId, kind, opts);
    if (!info) return;
    placePane(projectId, { id: uid(), kind: "terminal", sessionId: info.id }, opts.where ?? "tab", opts.into);
    return info;
  }

  // ---------- grids & saved layouts ----------
  const emptyPane = (): Pane => ({ id: uid(), kind: "empty" });

  /** Splits the focused pane (or opens a tab) with an empty pane whose launcher asks what to
   *  run in it: every "split" entry point goes through here. A split of a pane on a host offers
   *  that host first. */
  function splitPicker(projectId: string, where: "tab" | "right" | "down") {
    const tab = activeTab(projectId);
    const focused = where !== "tab" && tab ? findPane(tab.root, tab.focus) : undefined;
    const s = focused?.sessionId ? sessions[focused.sessionId] : undefined;
    const target = (s && sessionTarget(s)) ?? focused?.target;
    placePane(projectId, { ...emptyPane(), ...(target ? { target } : {}) }, where);
  }

  /** Rearranges a tab's panes into a grid (reading order). Cells left over become empty panes;
   *  panes that do not fit move to new tabs in the same arrangement. */
  function arrangeTab(projectId: string, tabId: string, spec: GridSpec) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!tab) return;
    if (zoomed()[tab.id]) ctx.deps.toggleZoom(tab.id, zoomed()[tab.id]);
    const n = cellCount(spec);
    // Empty panes are placeholders: drop them before filling the new grid.
    const panes = allPanes(tab.root).filter((p) => p.kind !== "empty");
    const keep = panes.slice(0, n);
    const rest = panes.slice(n);
    const root = buildGrid(spec, keep, emptyPane);
    setTabRoot(projectId, tabId, root, keep.some((p) => p.id === tab.focus) ? tab.focus : allPanes(root)[0].id);
    for (let i = 0; i < rest.length; i += n) {
      const chunk = rest.slice(i, i + n);
      const extra = addTab(projectId, chunk[0]);
      setTabRoot(projectId, extra.id, buildGrid(spec, chunk, emptyPane), chunk[0].id);
    }
    if (rest.length) {
      selectTab(projectId, tabId);
      ctx.deps.notify(rest.length === 1 ? t("{n} pane did not fit and moved to another tab", { n: rest.length }) : t("{n} panes did not fit and moved to another tab", { n: rest.length }));
    }
  }

  /** Panes that hold something (empty launcher cells do not count). */
  const realPanes = (tab: Tab) => allPanes(tab.root).filter((p) => p.kind !== "empty");

  /** The tabs (other than `tabId`) that "Tile all" would pull into that tab: tabs holding one CLI
   *  (terminal or chat). Tabs with a split are deliberate layouts; file, diff and browser tabs are
   *  not CLIs. */
  function tileCandidates(projectId: string, tabId: string): Tab[] {
    return ctx.deps.workspace(projectId).tabs.filter((t) => {
      if (t.id === tabId) return false;
      const panes = allPanes(t.root);
      return panes.length === 1 && !!panes[0].sessionId;
    });
  }

  /** Tile all would change something: gather another tab, or re-even this tab's own panes. */
  function canTile(projectId: string, tabId: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    return !!tab && (realPanes(tab).length > 1 || (realPanes(tab).length === 1 && tileCandidates(projectId, tabId).length > 0));
  }

  function canSpread(projectId: string, tabId: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    return !!tab && realPanes(tab).length > 1;
  }

  /** Tile all: this tab's panes, then every one-CLI tab in tab-bar order, in the most even grid.
   *  Tabs whose pane joined close; their sessions keep running. Broadcast goes off when other
   *  tabs join, so keystrokes never start reaching agents the user did not pick. */
  function tileTab(projectId: string, tabId: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!tab || !canTile(projectId, tabId)) return;
    if (zoomed()[tab.id]) ctx.deps.toggleZoom(tab.id, zoomed()[tab.id]);
    const cap = cellCount(autoGrid(Infinity));
    const own = realPanes(tab);
    // More panes than the biggest grid: the arrange path spills the rest into new tabs.
    if (own.length >= cap) return arrangeTab(projectId, tabId, autoGrid(cap));
    const others = tileCandidates(projectId, tabId);
    const joining = others.slice(0, cap - own.length);
    const panes = [...own, ...joining.map((t) => allPanes(t.root)[0])];
    const joined = new Set(joining.map((t) => t.id));
    const taken = new Set(panes.map((p) => p.id));
    const root = buildGrid(autoGrid(panes.length), panes, emptyPane);
    ctx.deps.update((s) => {
      const w = s.workspaces[projectId];
      w.tabs = w.tabs.filter((t) => !joined.has(t.id));
      const t = w.tabs.find((x) => x.id === tabId)!;
      t.root = root;
      if (!taken.has(t.focus)) t.focus = panes[0].id;
      if (joined.size) t.broadcast = false;
      w.activeTab = tabId;
    });
    if (joined.size) ctx.deps.notify(joined.size === 1 ? t("{n} tab joined this grid", { n: joined.size }) : t("{n} tabs joined this grid", { n: joined.size }));
    const left = others.length - joining.length;
    if (left) ctx.deps.notify(left === 1 ? t("{n} tab did not fit and stays as it is", { n: left }) : t("{n} tabs did not fit and stay as they are", { n: left }));
  }

  /** Spread into tabs: every pane of this tab gets a tab of its own, right after it; the focused
   *  pane stays here. Empty panes (launchers) are dropped; the tab's name and broadcast described
   *  the group, so they go with it. */
  function spreadTab(projectId: string, tabId: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!tab || !canSpread(projectId, tabId)) return;
    const panes = realPanes(tab);
    if (zoomed()[tab.id]) ctx.deps.toggleZoom(tab.id, zoomed()[tab.id]);
    const keep = panes.find((p) => p.id === tab.focus) ?? panes[0];
    const rest: Tab[] = panes.filter((p) => p.id !== keep.id).map((p) => ({ id: uid(), root: leaf(p), focus: p.id }));
    ctx.deps.update((s) => {
      const w = s.workspaces[projectId];
      const i = w.tabs.findIndex((x) => x.id === tabId);
      if (i < 0) return;
      w.tabs[i].root = leaf(keep);
      w.tabs[i].focus = keep.id;
      w.tabs[i].broadcast = false;
      delete w.tabs[i].name;
      w.tabs.splice(i + 1, 0, ...rest);
      w.activeTab = tabId;
    });
  }

  /** Opens a new tab with a grid; cell i runs `kinds[i]` (null = an empty pane with a
   *  launcher). `prompt` goes to every agent started. A `name` is numbered by cell, in the
   *  order the cells sit on screen ("api 1", "api 2", …); a single cell takes it as given. */
  async function launchGrid(projectId: string, spec: GridSpec, kinds: (SessionKind | null)[], opts: { prompt?: string; args?: string[]; account?: string; target?: SessionTarget; name?: string } = {}) {
    const n = cellCount(spec);
    const wanted = Array.from({ length: n }, (_, i) => kinds[i] ?? null);
    const names = gridCellNames(spec, opts.name);
    const started = await Promise.all(wanted.map((k, i) => (k ? startSession(projectId, k, { args: opts.args, account: opts.account, target: opts.target, name: names[i], prompt: isAgentKind(k) || k === "shell" ? opts.prompt : undefined }) : Promise.resolve(undefined))));
    const panes = started.map((info): Pane => (info ? { id: uid(), kind: "terminal", sessionId: info.id } : { ...emptyPane(), ...(opts.target ? { target: opts.target } : {}) }));
    const tab = addTab(projectId, panes[0]);
    setTabRoot(projectId, tab.id, buildGrid(spec, panes, emptyPane), panes[0].id);
    return tab;
  }

  /** Saves the shape of a tab and what each pane runs (replacing a layout of the same name). */
  function saveLayout(projectId: string, tabId: string, name: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!tab || !name.trim()) return;
    // Panes on a host other than the project's own remember it, so the layout reopens them there.
    const project = state.projects.find((p) => p.id === projectId);
    const own = project && projectTarget(project);
    const leafOf = (p: Pane) => {
      const s = p.sessionId ? sessions[p.sessionId] : undefined;
      const target = s ? sessionTarget(s) : p.target;
      return { kind: s?.kind ?? null, target: target && target.dest !== own?.dest ? layoutTarget(project, target) : undefined };
    };
    const template = toTemplate(tab.root, leafOf);
    ctx.deps.update((s) => {
      s.settings.layouts ??= [];
      const same = s.settings.layouts.find((l) => l.name.toLowerCase() === name.trim().toLowerCase());
      if (same) same.template = template;
      else s.settings.layouts.push({ id: uid(), name: name.trim(), template });
    });
    ctx.deps.notify(t("Layout “{name}” saved", { name: name.trim() }));
  }

  function deleteLayout(id: string) {
    ctx.deps.update((s) => (s.settings.layouts = (s.settings.layouts ?? []).filter((l) => l.id !== id)));
  }

  function renameLayout(id: string, name: string) {
    ctx.deps.update((s) => {
      const l = s.settings.layouts?.find((x) => x.id === id);
      if (l && name.trim()) l.name = name.trim();
    });
  }

  /** Opens a saved layout in a new tab, starting what each pane ran. */
  async function applyLayout(projectId: string, template: LayoutTemplate) {
    const leaves = templateLeaves(template);
    const project = state.projects.find((p) => p.id === projectId);
    // Panes on a host start in this project's folder there; a host that cannot be reached (a new
    // host key, offline), or agents on a host without that folder, leave an empty pane offering it.
    const noFolder = new Set<string>();
    const targets = await Promise.all(leaves.map(async (l) => {
      if (!l.kind || !l.target) return l.target;
      const host = hostOf(l.target);
      if (host && isAgentKind(l.kind) && !agentFolder(host, project, l.target.path)) {
        if (!noFolder.has(host.id)) ctx.deps.notify(t("Type the folder of {project} on {host} first: agents do not start in the login folder", { project: project?.name ?? "", host: host.label }));
        noFolder.add(host.id);
        return null;
      }
      try {
        const tg = await layoutTargetFor(project, l.target);
        const busy = agentsAt(tg, projectId);
        if (busy.length) ctx.deps.notify(t("{n} agent(s) of another project already run in this folder: {list}", { n: busy.length, list: `${tg.dest}:${tg.path}` }));
        return tg;
      } catch (e) {
        const name = hostOf(l.target)?.label ?? l.target.dest;
        ctx.deps.notify(isHostKeyError(e) ? t("Check the fingerprint of {name} first", { name }) : t("Could not connect to {list}", { list: name }));
        return null;
      }
    }));
    const started = await Promise.all(leaves.map((l, i) => (l.kind && targets[i] !== null ? startSession(projectId, l.kind, { target: targets[i] }) : Promise.resolve(undefined))));
    let i = 0;
    const root = fromTemplate(template, () => {
      const target = leaves[i].target;
      const info = started[i++];
      return info ? { id: uid(), kind: "terminal", sessionId: info.id } : { ...emptyPane(), ...(target ? { target } : {}) };
    });
    const first = allPanes(root)[0];
    const tab = addTab(projectId, first);
    setTabRoot(projectId, tab.id, root, first.id);
    return tab;
  }

  function equalizeTab(projectId: string, tabId: string) {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (tab) setTabRoot(projectId, tabId, equalize(tab.root));
  }

  /** Drag and drop of panes: "center" swaps the two panes, an edge moves the pane there. */
  function dropPane(projectId: string, tabId: string, paneId: string, targetId: string, side: "center" | "left" | "right" | "top" | "bottom") {
    const tab = ctx.deps.workspace(projectId).tabs.find((t) => t.id === tabId);
    if (!tab || paneId === targetId) return;
    const root = side === "center" ? swapPanes(tab.root, paneId, targetId) : movePane(tab.root, paneId, targetId, side);
    setTabRoot(projectId, tabId, root, paneId);
  }

  /** Moves a tab to position `to` in the tab bar (clamped). */
  function moveTab(projectId: string, tabId: string, to: number) {
    ctx.deps.update((s) => {
      const tabs = s.workspaces[projectId]?.tabs;
      const from = tabs?.findIndex((t) => t.id === tabId) ?? -1;
      if (!tabs || from < 0) return;
      const dest = Math.max(0, Math.min(tabs.length - 1, to));
      if (dest === from) return;
      const [tab] = tabs.splice(from, 1);
      tabs.splice(dest, 0, tab);
    });
  }

  /** Moves a pane out of its tab: split to the right of another tab's focused pane, or into a
   *  new tab (`toTabId` null). A tab left empty closes; the session keeps running. */
  function movePaneToTab(projectId: string, fromTabId: string, paneId: string, toTabId: string | null) {
    const tabs = ctx.deps.workspace(projectId).tabs;
    const from = tabs.find((t) => t.id === fromTabId);
    const pane = from && findPane(from.root, paneId);
    if (!from || !pane || fromTabId === toTabId) return;
    const dest = toTabId ? tabs.find((t) => t.id === toTabId) : undefined;
    if (toTabId && !dest) return;
    // Alone in its tab, "to a new tab" would change nothing.
    if (!dest && allPanes(from.root).length === 1) return;
    if (zoomed()[fromTabId]) ctx.deps.toggleZoom(fromTabId, zoomed()[fromTabId]);
    const rest = removePane(from.root, paneId);
    ctx.deps.update((st) => {
      const w = st.workspaces[projectId];
      if (!rest) w.tabs = w.tabs.filter((t) => t.id !== fromTabId);
      else {
        const t = w.tabs.find((x) => x.id === fromTabId)!;
        t.root = rest;
        if (t.focus === paneId) t.focus = paneAfterClose(fromTabId, allPanes(rest));
      }
    });
    if (!dest) {
      // The new tab sits right after the one the pane came from.
      const tab = addTab(projectId, pane);
      const at = ctx.deps.workspace(projectId).tabs.findIndex((t) => t.id === fromTabId);
      if (at >= 0) moveTab(projectId, tab.id, at + 1);
      return;
    }
    if (zoomed()[dest.id]) ctx.deps.toggleZoom(dest.id, zoomed()[dest.id]);
    // A stale focus would make the split a no-op and lose the pane.
    const anchor = findPane(dest.root, dest.focus) ? dest.focus : allPanes(dest.root).at(-1)!.id;
    setTabRoot(projectId, dest.id, splitPane(dest.root, anchor, pane, "row"), pane.id);
    selectTab(projectId, dest.id);
  }

  /** Merges a whole tab into another: its layout goes next to pane `targetId` on `side`. */
  function mergeTab(projectId: string, fromTabId: string, toTabId: string, targetId: string, side: Side) {
    const tabs = ctx.deps.workspace(projectId).tabs;
    const from = tabs.find((t) => t.id === fromTabId);
    const dest = tabs.find((t) => t.id === toTabId);
    if (!from || !dest || fromTabId === toTabId || !findPane(dest.root, targetId)) return;
    for (const id of [fromTabId, toTabId]) if (zoomed()[id]) ctx.deps.toggleZoom(id, zoomed()[id]);
    const focus = findPane(from.root, from.focus) ? from.focus : allPanes(from.root)[0].id;
    const root = insertBeside(dest.root, targetId, from.root, side);
    ctx.deps.update((st) => {
      const w = st.workspaces[projectId];
      w.tabs = w.tabs.filter((t) => t.id !== fromTabId);
      const t = w.tabs.find((x) => x.id === toTabId)!;
      t.root = root;
      t.focus = focus;
      w.activeTab = toTabId;
    });
  }

  function setBroadcast(projectId: string, tabId: string, on: boolean) {
    ctx.deps.update((s) => {
      const t = s.workspaces[projectId]?.tabs.find((x) => x.id === tabId);
      if (t) t.broadcast = on;
    });
  }

  function renameTab(projectId: string, tabId: string, name: string) {
    ctx.deps.update((s) => {
      const t = s.workspaces[projectId]?.tabs.find((x) => x.id === tabId);
      if (t) t.name = name.trim() || undefined;
    });
  }

  /** What is typed into a terminal of a tab with broadcast on also goes to its other live
   *  terminals. */
  setInputFanout((sessionId) => {
    const loc = paneLocation(sessionId);
    if (!loc) return [];
    const tab = state.workspaces[loc.projectId]?.tabs.find((t) => t.id === loc.tabId);
    if (!tab?.broadcast) return [];
    return allPanes(tab.root)
      .filter((p) => p.kind === "terminal" && p.sessionId && p.sessionId !== sessionId)
      .map((p) => sessions[p.sessionId!])
      .filter((x): x is SessionInfo => !!x?.alive)
      .map((x) => x.handle);
  });

  /** The session the keyboard is on: the one in the focused pane of the open project's tab (the sidebar marks its row). */
  const focusedSession = createMemo(() => {
    const pid = state.activeProject;
    const tab = pid ? activeTab(pid) : undefined;
    if (!tab) return null;
    return (findPane(tab.root, tab.focus) ?? allPanes(tab.root)[0])?.sessionId ?? null;
  });

  /** The keyboard goes to `sessionId`'s input once its pane shows it: the terminal, or a chat's message field. Never from behind
   *  a dialog or overlay. */
  function focusSessionInput(sessionId: string) {
    requestAnimationFrame(() => {
      if (overlay() !== null) return;
      const loc = paneLocation(sessionId);
      if (!loc || loc.projectId !== state.activeProject) return;
      const pane = document.querySelector<HTMLElement>(`.pane[data-pane="${CSS.escape(loc.paneId)}"]`);
      if (!pane) return;
      if (sessions[sessionId]?.chat) pane.querySelector<HTMLTextAreaElement>(".chat-composer textarea")?.focus();
      else peekView(sessionId)?.focus();
    });
  }

  /** What a click on a session does (its sidebar row): shows it, and the keyboard goes to it. */
  function goToSession(sessionId: string) {
    revealSession(sessionId, { pulse: true });
    focusSessionInput(sessionId);
  }

  /** Reveals a session: switches project/tab, or opens it in a new tab if not in any layout. When the view moves to it (or
   *  `pulse`, a click on it), its pane and sidebar row pulse for a moment, so the eye follows where the window went; revealing
   *  the session already on screen (opening its composer, sending from it) plays nothing. */
  function revealSession(sessionId: string, opts: { pulse?: boolean } = {}) {
    if (opts.pulse || focusedSession() !== sessionId) pulseSession(sessionId);
    const loc = paneLocation(sessionId);
    ctx.deps.recordRecent("session", sessionId, sessions[sessionId]?.project_id ?? loc?.projectId ?? state.activeProject ?? "");
    if (loc) {
      ctx.deps.switchProject(loc.projectId);
      focusPane(loc.projectId, loc.tabId, loc.paneId);
      return;
    }
    const s = sessions[sessionId];
    // A sub-session (or the session that opened it) shows in the pane its family already has, not in a tab of its own.
    const family = ctx.deps.familyPaneOf(sessionId);
    if (family) {
      ctx.deps.switchProject(family.projectId);
      ctx.deps.showInPane(family.projectId, family.tabId, family.paneId, sessionId);
      return;
    }
    const projectId = s?.project_id && state.projects.some((p) => p.id === s.project_id) ? s.project_id : state.activeProject;
    if (!projectId) return;
    ctx.deps.switchProject(projectId);
    addTab(projectId, { id: uid(), kind: s?.chat ? "chat" : "terminal", sessionId });
  }

  return { activeTab, addTab, setTabRoot, selectTab, cycleTab, focusPane, placePane, paneLocation, isSessionVisible, registryAgent, startSession, newSession, emptyPane, splitPicker, arrangeTab, realPanes, tileCandidates, canTile, canSpread, tileTab, spreadTab, launchGrid, saveLayout, deleteLayout, renameLayout, applyLayout, equalizeTab, dropPane, moveTab, movePaneToTab, mergeTab, setBroadcast, renameTab, focusedSession, focusSessionInput, goToSession, revealSession };
}
