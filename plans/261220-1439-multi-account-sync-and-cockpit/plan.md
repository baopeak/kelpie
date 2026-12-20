# Multi-Account Full Sync, Bug Remediation & Telemetry Cockpit

Date: 2026-12-20
Evidence & Audit Basis:
- `plans/reports/research-261220-1247-multi-account-usage-rotation.md`
- `plans/reports/audit-261220-1255-account-sync-bottlenecks.md` (19 findings: F-01..F-19)
- `plans/reports/tester-261220-1255-live-session-account-tests.md` (live isolated `kelpied` multi-session RPC tests)

## Plan Audit Guardrails (Verified Against Codebase & Existing Tests)

1. **No OAuth MITM API Proxy**: Preserve direct first-party CLI → vendor connections (`claude` `cch` signing + BoringSSL PQ TLS, `codex` duplex WebSockets + `previous_response_id` + `encrypted_content`, `agy` native Google OAuth).
2. **Junction Lifecycle Safety**: Reuse `kelpie_proto::materialize::link_dir` for shared customization directories (`skills`, `commands`, `agents`, `rules`, `plugins`, `prompts`, `memories`) and **always** call `crate::git::unlink_shared(&dir)` before `trash::delete` / `remove_dir_all` in `account_remove` so canonical `~/.claude` and `~/.codex` directories are never traversed. Under `KELPIE_E2E` without `KELPIE_AGENT_CONFIG_HOME`, skip linking to real user `$HOME`.
3. **Codex Hardlink Constraint**: Never hardlink `auth.json` (`openai/codex` `storage_file_windows.rs:53-58` rejects `nNumberOfLinks > 1`). Keep `<account_dir>/auth.json` as an independent regular file.
4. **Preserve `transcript_move` Source Backup While Eliminating Double-Counting**: Existing tests (`accounts.rs:840,849`) require `transcript_move` to leave the source transcript intact on the old account. Eliminate double-counting (`F-04`) by:
   - Keying `UsageLedger` (`crates/kelpied/src/usage_ledger.rs`) by logical transcript identity (`{agent}:{conversation_id}`) with migration from raw-path keys so byte offsets carry over seamlessly after an account switch.
   - Deduplicating multi-home transcript scans in `agent_history.rs` / `usage_report.rs` by `(Agent, transcript_identity)` keeping the longest/newest copy.
5. **Preserve `Cargo.lock` and `app/pnpm-lock.yaml`**: Zero new external dependencies.

---

## Phases

### Phase 1 — Daemon Core Remediation (`crates/kelpied`)
- [x] **F-01 / F-08 (`session_rpc.rs`)**: Extend `Daemon::set_env_restart` to support `"omp"` (`OMP_PROFILE`), `"agy"` and `"devin"` (`KELPIE_ACCOUNT`), and optional `KELPIE_ACCOUNT` tag on `"claude"` / `"codex"` sessions; allow updating `KELPIE_ACCOUNT` via `session.update` when reloading swap chat/terminal sessions.
- [x] **Scenario 2D-2 (`session_rpc.rs`)**: Guard `CODEX_HOME` switches in `Daemon::set_env_restart` with `agents::codex_thread_saved_in_env(id, &spec.env)` so switching to an account folder without the thread's rollout starts cleanly without breaking fork restarts.
- [x] **F-18 / Scenario 3E-3F (`daemon.rs`)**: Fix `side_question_env` to cover `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OMP_PROFILE`, `KELPIE_ACCOUNT`, and when `kind == parent_spec.kind` enforce the parent's exact account (stripping UI `params.env` keys when parent is on Default).
- [x] **F-06 / Scenario 3A-3B (`sub_rpc.rs`)**: Propagate parent account env (`ACCOUNT_ENV_KEYS`) in `child_params` and `prepare_session_run` when `child_kind == caller.kind`, and inherit active launch-catalogue account env (`self.mobile.catalogue_agent`) when `child_kind != caller.kind`.
- [x] **F-07 (`agent_limits.rs`, `session_rpc.rs`)**: Key `AgentLimits` by `(agent, account_key)` and evaluate `agent_limited_until(agent)` against the launch catalogue's current account for `agent` (defaulting to `"default"`), so one rate-limited account never blocks Roster / Task Board dispatches on other accounts.
- [x] **F-04 / F-10 (`usage_ledger.rs`, `usage_rpc.rs`, `chat.rs`)**:
  - Enable `UsageAgent::Omp` (`OMP_PROFILE` / `~/.omp/agent/sessions`, including `cwd`-based transcript discovery for terminal OMP sessions without hooks).
  - Key `UsageLedger` files by logical transcript key (with legacy path migration) and track per-account spend (`accounts` summary alongside `agents`).
  - Auto-sync learned chat conversation IDs (`Claude` `system/init`, `Codex` `thread`, `Acp` `session`) to `spec.agent_session_id` when unset.

### Phase 2 — Shared-State Profile Vault, `agy 1.6.1` & History/Cost Dedupe (`app/src-tauri`)
- [x] **F-03 / F-12 (`accounts.rs`)**:
  - Auto-link shared customization folders (`skills`, `commands`, `agents`, `rules`, `plugins` for Claude; `skills`, `memories`, `rules`, `prompts` for Codex) via `kelpie_proto::materialize::link_dir`, and unlink via `crate::git::unlink_shared` before `account_remove`.
  - Sync `settings.json`, `CLAUDE.md`, `keybindings.json`, and selectively merge `mcpServers` + `projects[*].mcpServers` + `hasCompletedOnboarding` from `~/.claude.json` into `<account_dir>/.claude.json` (preserving `oauthAccount`).
  - Sync Codex `config.toml` (`cli_auth_credentials_store = "file"`), `AGENTS.md`, and `hooks.json`.
  - Expose `account_sync` (pre-launch / manual sync) and `account_sync_system_default` (safe `.oauth_refresh.lock` backup + splice to `~/.claude` or `~/.codex` for external terminal sync).
  - Upgrade `transcript_move` to also sync Codex `session_index.jsonl` metadata, support attached folders, and allow same-origin compacted transcripts.
  - Ensure isolated file-backed Codex login (`cli_auth_credentials_store = "file"`) and non-revoking snapshot/restore `account_prepare_sign_in` / `account_finish_sign_in` for `agy` and `devin`.
- [x] **`agy 1.6.1` Hardening (`account_swap.rs`)**:
  - Handle `go-keyring-base64:` prefix encoding/decoding on macOS.
  - Sync/clear both `~/.gemini/antigravity-cli/antigravity-oauth-token` and `~/.gemini/jetski-standalone-oauth-token` split-token mirrors.
  - Trigger background `agy server restart` (`CREATE_NO_WINDOW`, `AGY_CLI_DISABLE_AUTO_UPDATE=true`) when activating a new global `agy` slot with no busy active turn.
- [x] **F-04 / F-11 (`session_usage.rs`, `agent_history.rs`, `usage_report.rs`)**:
  - Honor `home` for `Agent::Omp` in `session_usage.rs`.
  - Deduplicate multi-home transcripts by `(Agent, transcript_identity)` (keeping longest/newest) in `agent_history.rs` (shared by `usage_report.rs`).

### Phase 3 — Zero-Touch Multi-Account Quota Engine (`app/src-tauri/src/usage*`)
- [x] **F-05 (`usage/agy.rs`)**: Replace `with_borrowed_live` Tier-2 probe with an isolated temp-home probe (`<temp>/kelpie-agy-probe-<uuid>`, `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`, `agy --no-server usage --json`, `AccessOnly` stripped `refresh_token` for the live owner, token harvest with email check for parked slots) — zero OS Keyring mutation.
- [x] **F-13 / F-14 (`usage/claude.rs`, `usage.rs`)**: Add `.oauth_refresh.lock` cross-process file lock, atomic JSON field merge (never dropping rotated refresh tokens in RAM), and macOS Keychain write-back (`security add-generic-password -U`) with canonicalized path hashing.
- [x] **F-19 (`usage.rs`)**: Add `usage_fetch_accounts` batch parallel Tauri command (`std::thread::scope`) to fetch all accounts concurrently.

### Phase 4 — Seamless 1-Click Switch Across Terminal, Chat, Shell & Launchers (`app/src/lib/`, `app/src/chat/`)
- [x] **F-02 (`accounts.ts`, `mode-switch.ts`)**: Preserve explicit Default vs non-default account across `switchToTerminal`, `replaceChat`, `reloadChatSession`, `resumeChat`, and `restartInBypass` via `preservedSessionEnv(s)`.
- [x] **F-01 / F-08 / F-12 (`claude-adapter.ts`, `mode-switch.ts`, `accounts.ts`, `agent-actions.ts`)**:
  - Pass `--allow-account-switch` when `resumeId` is present in `claudeArgs`.
  - Enable 1-click `switchSessionAccount` in **Chat View** and **Terminal View** for `claude`, `codex`, `omp`, `agy`, `devin` (including fresh sessions without `agent_session_id`), skipping `confirmDialog` unless actively `working`/`busy`, sending polite `Ctrl+C` flush before terminal stop, and always recovering via `resumeSession` on error.
  - Fix `reloadAgentSession` to sync `KELPIE_ACCOUNT` on swap agents when accounts are configured.
- [x] **F-09 / F-15 / F-16 / F-17 (`store/layout.ts`, `store/layout-family.ts`, `store/floating.ts`, `app.tsx`, `runs.ts`, `runs-page.tsx`, `git-panel.tsx`, `quota-cache.ts`, `accounts.ts`)**:
  - Inject active account env vars into local Shell panes & Floating terminals (`shellSyncAccounts ?? true`).
  - Route `profileLaunch`, `newChat`, `buildLaunchCatalogue` (reactive to quota ranking changes), `runs`, and `git-panel` AI actions through `resolveAccountForLaunch`.
  - Extend out-of-band login email-change detection to `claude` and `codex`.
  - Mark `expired` accounts in `quota-cache.ts` on auth errors so `Auto-pick best` and `LimitBanner` skip them; add background multi-account quota refresh and opt-in `autoSwitchOnLimit` (5-min cooldown).

### Phase 5 — Cockpit UI & i18n (`app/src/components/`, `app/src/locales/vi/`)
- [x] Add clickable **Account Pill** (`Account · XX%`) to `PaneView` header (Terminal & Chat) with ranked 1-click account switcher dropdown.
- [x] Upgrade `UsageMeters` (`CardAccounts` side-by-side `5h`/`Week` pace bars + `+N` pool chip badge + system default sync) and `AccountSettings` (*Set as system default*, *Use active accounts in shell terminals*, *Auto-switch on usage limit*).
- [x] Add all new i18n keys to `app/src/locales/vi/settings.json` and verify `pnpm i18n:check`.

### Phase 6 — Docs & End-to-End Multi-Session Verification
- [x] Update `docs/user-guide.md` and `docs/user-guide.vi.md` per `docs/writing-style.md`.
- [x] Pass `cargo test -p kelpie-proto -p kelpied -p kelpie`, `pnpm typecheck`, `pnpm test`, `pnpm i18n:check`, `pnpm build`, and live isolated `kelpied` multi-session integration verification.
