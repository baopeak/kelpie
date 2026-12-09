# Agent accounts: OMP, Antigravity, Devin (and existing folders for Claude/Codex)

Goal: Settings → Accounts lists Claude, Codex, OMP, Antigravity (`agy`) and Devin. The user picks an account; every
**new** session of that agent starts on it. Running sessions may keep the old credential.
Evidence: `plans/reports/research-261208-agent-account-switching.md` (D:\Works\Kelpie main checkout).

## Two strategies

| Agent | Strategy | What a session gets | Concurrent accounts |
| --- | --- | --- | --- |
| claude | env home (today) | `CLAUDE_CONFIG_DIR=<dir>` | yes |
| codex | env home (today) | `CODEX_HOME=<dir>` | yes |
| omp | env home (new) | `OMP_PROFILE=<basename(dir)>`; dir = `~/.omp/profiles/<name>` | yes |
| agy | swap (new), Windows + macOS only | the single keyring entry is swapped before launch | no (machine-wide) |
| devin | swap (new), all OSes | `credentials.toml` (+ `devin.org_id` in `config.json`) swapped before launch; launched with `--process-model in-process` | no (machine-wide) |

Linux agy: not offered (keyring-rs Secret Service attributes differ from go-keyring's; unverified). The Accounts page
does not show the Antigravity section on Linux.

## Backend (`app/src-tauri/src/accounts.rs` + new `app/src-tauri/src/account_swap.rs`)

- `valid_agent`: claude | codex | omp | agy | devin (agy rejected on Linux).
- `account_create(agent, id) -> dir`:
  - claude/codex: unchanged.
  - omp: `id` must match `^[a-z0-9][a-z0-9._-]{0,63}$` and not be a Windows reserved name. dir = `home()/.omp/profiles/<id>`;
    create `<dir>/agent/`, write the `.kelpie-account` marker in `<dir>`, copy `~/.omp/agent/AGENTS.md` into
    `<dir>/agent/` if present and absent there. Nothing else is seeded (auth and settings live in `agent.db`).
  - agy/devin: `<data>/accounts/<agent>/<id>` with the marker (holds `account.json` metadata, never a secret).
- `account_attach(agent, target) -> dir` (new): claude/codex: `target` is an existing folder (canonicalised, must be a
  directory); omp: `target` is a profile name (regex above) → `home()/.omp/profiles/<name>` (need not exist yet). No marker
  is written and nothing is seeded. Not for agy/devin.
- `account_remove`: unchanged guard (marker required) for claude/codex/omp folders. agy/devin: also delete the slot entry;
  if the account is the live owner: switch to "default" first when a default slot exists (same rules as activate),
  else set owner to none (live sign-in left in place). Attached accounts never reach the backend (frontend just forgets them).
- `account_status(agent, dir)`:
  - omp: `signed_in = <agent dir>/agent.db exists`, `unknown = true` (new optional field; UI says "Sign-in kept by OMP"), no email.
    Default omp agent dir = `home()/.omp/agent`.
  - devin: credential present = live file (if this account is the owner) or slot. Email/plan: for the live one, run
    `devin auth status --process-model in-process` (no shell, no window, 10 s limit), parse `Email:` and `Plan:`;
    cache by sha256 of the live credential bytes so the 3 s settings poll runs it at most once per change. Store the
    email/plan in that account's `account.json` when captured, and show those for non-live accounts.
  - agy: `signed_in` = live entry present (owner) or slot present; no email.
  - All statuses gain `live: bool` (swap agents: this account is the one signed in machine-wide).
- `account_activate(agent, id: Option<String>)` (new; None = default) for agy/devin, under a per-agent `Mutex`:
  1. owner (from `<data>/accounts/<agent>/live.json` = `{ "owner": "<id>|default|null" }`) == target → Ok.
  2. agy only: if any process named `agy`/`agy.exe`/`Antigravity`/`Antigravity.exe` runs (sysinfo), refuse with
     "Close Antigravity (agy sessions, the app and the IDE) before switching its account: a running agy can write the old
     sign-in back." Never kill anything.
  3. Capture: read the live credential; if present and owner is not null, store it in the owner's slot (Devin: also the
     current `devin.org_id` into the owner's `account.json`). A sign-in made outside Kelpie counts as the owner's.
  4. Write the target slot to the live store atomically (Devin: temp file in the same dir + rename via
     `kelpie_proto::durable::write`; then set `devin.org_id` in `config.json` from the target's metadata if it has one,
     preserving every other key and order; compare-before-write). If the target slot is empty, leave the live store
     empty (delete the live credential) — the account is "not signed in".
  5. Re-read the live store and compare a sha256 with what was written; on mismatch restore the captured copy and error.
  6. Write `live.json` (owner = target) atomically.
  Errors never contain credential bytes.
- `account_prepare_sign_in(agent, id: Option<String>)` (new, swap agents): steps 1–3 of activate (owner → target), then
  delete the live credential so the agent's own login starts fresh, owner = target. Never runs `devin auth logout`
  (it may revoke the token).
- `account_live(agent) -> Option<String>` (new): the owner id ("default" or an id), for the UI.
- Slots: `keyring` crate entries, service `Kelpie accounts`, target/user `kelpie-account:<sha8(data_dir)>:<agent>/<id>`
  (Windows `Entry::new_with_target`), raw bytes via `get_secret`/`set_secret`. Tests use `keyring::mock`.
- Live stores (trait `LiveStore { read, write, clear }`):
  - devin: `usage::devin::credentials_file()` / `config_file()` (make them `pub(crate)`).
  - agy: Windows `Entry::new_with_target("gemini:antigravity", "gemini", "antigravity")`; macOS `Entry::new("gemini", "antigravity")`.
  - Test hook: when `KELPIE_E2E` is set and `KELPIE_ACCOUNTS_LIVE_DIR` is set, both live stores become files under
    that dir (`devin/credentials.toml`, `devin/config.json`, `agy/token`), so real-app checks never touch the
    real sign-ins. Document it in AGENTS.md's Testing section next to the `e2e_revealed` note.
- `AccountHomes` (agent_history.rs) gains `omp: Vec<String>` (profile dirs). OMP history/latest-session scan each
  profile's `<dir>/agent/sessions` too and set `HistoryItem.home` = that dir; `agent_latest_session(kind="omp", home)`
  looks in that profile.

## Frontend (`app/src/lib/accounts.ts` and callers)

- `AccountAgent = "claude" | "codex" | "omp" | "agy" | "devin"`; `ACCOUNT_AGENTS` in that order, filtered by platform
  (no agy on Linux); `isSwapAgent(kind)`; `isAccountAgent` covers all five. Types: `AgentAccount.agent` widened,
  optional `external?: boolean` (attached, never trashed); `activeAccounts` keyed by all five.
- Replace `HOME_VAR` uses with `homeEnv(agent, dir): Record<string,string>` (claude/codex var, omp `OMP_PROFILE` =
  basename) and `envHome(agent, env): string | undefined` (omp: the account whose basename matches). Callers:
  mode-switch.ts, history-panel.tsx (incl. the copied shell command), automation-settings.tsx, account-settings.tsx
  (running count), store.ts. Swap agents return `{ KELPIE_ACCOUNT: <id|"default"> }` from `accountEnv` so
  `sessionAccount` can label a running session; `sessionHome` stays undefined for them.
- `accountArgs(kind)`: devin with ≥1 Devin account → `["--process-model", "in-process"]`, prepended in `profileLaunch`.
- `startSession`: for a swap agent on a local target, `await invoke("account_activate", { agent, id })` for the chosen
  account before `createSession`; on error notify and do not start. Then `setActiveAccount` pointer = that account.
  Remote targets: no activation, no `KELPIE_ACCOUNT`.
- `setActiveAccount` for swap agents is async: confirm when Kelpie has live local sessions of that agent ("{n} running
  {agent} sessions keep running and may pick up the new account"), call `account_activate`, then set the pointer;
  a refusal is notified and the pointer stays. Usage-meter right-click menu, new-session account picker and Settings
  all go through it. The usage meter refreshes after a swap.
- `signIn`: omp → `omp login` with `OMP_PROFILE`; devin → `account_prepare_sign_in` then
  `devin auth login --process-model in-process`; agy → `account_prepare_sign_in` then `agy` (it signs in on start).
- Settings → Accounts: one section per agent. Swap sections show a note: "{agent} keeps one sign-in for the whole
  computer (CLI, app and IDE): switching changes it everywhere, and only one account can be in use at a time." The
  button reads "Switch to this account" instead of "Use for new sessions"; the live one is badged "Signed in now".
  Claude/Codex/OMP sections get "Use an existing folder…" (folder picker) / "Use an existing profile…" (name input)
  next to Add. Removing an attached account only forgets it (confirm text says nothing is deleted).
- `switchRefusal` / limit-banner switch stays Claude/Codex only (conversation transfer). Side questions unchanged.
- Settings catalog entry: label "Agent accounts", description and keywords updated (OMP_PROFILE, Antigravity, Devin).
- i18n: every new string in `vi`; `pnpm i18n:check`.

## Docs
`docs/user-guide.md` section "Several Claude Code / Codex accounts" → "Several accounts per agent", covering both
strategies, the machine-wide caveat, the agy "close it first" rule, Devin in-process, attaching existing folders, and
that Kelpie stores the inactive Antigravity/Devin sign-ins in the OS credential store. Update `docs/user-guide.vi.md` and
the README pair where they summarise accounts.

## Tests
- Rust (temp dirs, `keyring::mock`, injected live stores; never real credentials): activate A→B→A round trip restores
  each credential byte for byte; a capture after an outside change goes to the owner; an empty target slot clears live;
  owner unchanged → no write; a failed verify rolls back; Devin org_id swapped and other config.json keys preserved;
  prepare_sign_in leaves live empty and owner = target; removing the live owner restores default / sets owner none;
  omp create/attach paths and name validation; omp status; AccountHomes.omp history scan.
- Vitest: homeEnv/envHome/sessionAccount for all agents; accountEnv for swap agents; accountArgs; startSession
  activates swap agents only for local targets (stub invoke).
- Real app (isolated daemon + `KELPIE_E2E`, `KELPIE_ACCOUNTS_LIVE_DIR`, temp HOME/USERPROFILE for omp): Settings shows
  the sections; add two Devin accounts with fake credential files, switch, see the live file change; an OMP account
  starts a session with `OMP_PROFILE` in its env. Screenshots.

## Not verified (say so in the PR)
agy macOS keychain name ([3p]); whether `agy` prompts for sign-in on start with an empty store; whether a running Devin
picks up a swapped file. No check against the user's real agy/Devin sign-ins.
