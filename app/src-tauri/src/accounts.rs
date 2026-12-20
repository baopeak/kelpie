//! Several Claude Code / Codex sign-ins side by side. Each extra account is its own config
//! home (`CLAUDE_CONFIG_DIR` / `CODEX_HOME`) under `<data>/accounts/<agent>/<id>`; sessions
//! started on an account get that variable, so credentials, settings and transcripts never
//! mix and switching the active account is only a pointer change in the UI. Credentials are
//! read here only to say whether an account is signed in and as whom — never returned.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;

use crate::fs_ops::{err, home, CmdResult};

/// Marks a folder Kelpie created, so removal never touches anything else.
const MARKER: &str = ".kelpie-account";

fn valid_agent(agent: &str) -> CmdResult<()> {
    if matches!(agent, "claude" | "codex" | "omp" | "devin") {
        return Ok(());
    }
    if agent == "agy" {
        // Linux Secret Service attributes of keyring-rs differ from go-keyring's (unverified): not offered.
        return if cfg!(target_os = "linux") { Err("accounts are not supported for agy on Linux".into()) } else { Ok(()) };
    }
    Err(format!("accounts are not supported for {agent}"))
}

/// Agents whose sign-in is swapped in the one machine-wide store, rather than carried per process.
pub(crate) fn is_swap_agent(agent: &str) -> bool {
    matches!(agent, "agy" | "devin")
}

/// OMP profile names double as folder names under `~/.omp/profiles`.
fn valid_omp_name(id: &str) -> CmdResult<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-');
    if !ok {
        return Err("invalid profile name".into());
    }
    // Windows reserved names cannot be folders.
    let stem = id.split('.').next().unwrap_or_default().to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.starts_with("COM") || stem.starts_with("LPT")) && stem[3..].chars().all(|c| c.is_ascii_digit()) && !stem[3..].is_empty() {
        return Err("invalid profile name".into());
    }
    Ok(())
}

fn valid_id(id: &str) -> CmdResult<()> {
    if !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Ok(())
    } else {
        Err("invalid account id".into())
    }
}

fn account_dir(agent: &str, id: &str) -> PathBuf {
    let dir = kelpie_proto::data_dir().join("accounts").join(agent).join(id);
    // One separator style: the data dir may come with forward slashes (KELPIE_DATA_DIR).
    if cfg!(windows) { PathBuf::from(dir.to_string_lossy().replace('/', "\\")) } else { dir }
}

/// The agent's own default home, used by the "Default" account.
fn default_home(agent: &str) -> PathBuf {
    match agent {
        "claude" => std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".claude")),
        "codex" => std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex")),
        // OMP's default profile keeps its agent dir directly under ~/.omp.
        "omp" => home().join(".omp"),
        _ => PathBuf::new(),
    }
}

/// An omp account's profile dir (`~/.omp/profiles/<name>`); its agent dir is `<dir>/agent`.
fn omp_profile_dir(id: &str) -> PathBuf {
    home().join(".omp").join("profiles").join(id)
}

/// Makes `CODEX_HOME/config.toml` keep the login in `auth.json` (not the OS keyring), so the
/// usage meter and the status check can read it, keeping every other setting, comment and table
/// (the same writer that edits the file's MCP servers).
fn codex_file_store(config: &str) -> CmdResult<String> {
    crate::agent_config::toml_set_top_level(config, "cli_auth_credentials_store", "file").map_err(|e| format!("Codex config.toml: {e}"))
}

/// Cross-process directory lock compatible with Claude Code's `proper-lockfile` (`.oauth_refresh.lock`,
/// stale after 60 s). Prevents Kelpie and a running CLI from rotating a single-use refresh token or
/// splicing credentials at the same instant.
pub(crate) struct FileRefreshLock {
    lock_dir: PathBuf,
    owned: bool,
}

impl FileRefreshLock {
    pub(crate) fn acquire(config_dir: &Path, wait: std::time::Duration) -> Self {
        let _ = std::fs::create_dir_all(config_dir);
        let lock_dir = config_dir.join(".oauth_refresh.lock");
        let deadline = std::time::Instant::now() + wait;
        loop {
            match std::fs::create_dir(&lock_dir) {
                Ok(()) => return Self { lock_dir, owned: true },
                Err(_) => {
                    // Break stale lock older than 60 s (matches Claude Code's 60_000 ms stale threshold).
                    let stale = std::fs::metadata(&lock_dir)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(60));
                    if stale {
                        let _ = std::fs::remove_dir_all(&lock_dir);
                        continue;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Self { lock_dir, owned: false };
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }
        }
    }
}

impl Drop for FileRefreshLock {
    fn drop(&mut self) {
        if self.owned {
            let _ = std::fs::remove_dir(&self.lock_dir);
        }
    }
}

fn allow_shared_links() -> bool {
    std::env::var_os("KELPIE_E2E").is_none() || std::env::var_os("KELPIE_AGENT_CONFIG_HOME").filter(|v| !v.is_empty()).is_some()
}

/// Links shared customization folders (skills, commands, agents, rules, plugins, memories, prompts)
/// from `src` into `dst` via NTFS directory junctions (Windows, no admin needed) or symlinks (Unix).
fn link_shared_folders(src: &Path, dst: &Path, names: &[&str]) {
    if !allow_shared_links() || src == dst {
        return;
    }
    for name in names {
        let from = src.join(name);
        let to = dst.join(name);
        if from.is_dir() && std::fs::symlink_metadata(&to).is_err() {
            let _ = kelpie_proto::materialize::link_dir(&from, &to);
        }
    }
}

/// Finds the `.claude.json` companion of a Claude config dir `src`: `<src>/.claude.json` when present,
/// else `~/.claude.json` when `src` is the default `~/.claude` home.
fn claude_companion_json(src: &Path) -> Option<PathBuf> {
    let inside = src.join(".claude.json");
    if inside.is_file() {
        return Some(inside);
    }
    if src.file_name().and_then(|n| n.to_str()) == Some(".claude") {
        if let Some(parent) = src.parent() {
            let outer = parent.join(".claude.json");
            if outer.is_file() {
                return Some(outer);
            }
        }
    }
    None
}

/// Selectively merges shared non-secret Claude configuration (`mcpServers`, per-project MCP lists,
/// `hasCompletedOnboarding`, `theme`) from `src_json` into `<dst>/.claude.json` without ever copying
/// `oauthAccount`, `userID` or credentials. Returns true when `<dst>/.claude.json` was updated.
fn sync_claude_companion_json(src: &Path, dst: &Path) -> CmdResult<bool> {
    let Some(src_file) = claude_companion_json(src) else { return Ok(false) };
    let Some(src_val) = read_json(&src_file) else { return Ok(false) };
    let Some(src_obj) = src_val.as_object() else { return Ok(false) };
    let dst_file = dst.join(".claude.json");
    let mut dst_obj = read_json(&dst_file).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let before = serde_json::to_vec(&dst_obj).unwrap_or_default();

    for key in ["mcpServers", "hasCompletedOnboarding", "theme", "preferredNotifChannel", "editorMode"] {
        if let Some(val) = src_obj.get(key) {
            dst_obj.insert(key.to_string(), val.clone());
        }
    }
    if let Some(src_projects) = src_obj.get("projects").and_then(Value::as_object) {
        let dst_projects = dst_obj
            .entry("projects")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(dst_map) = dst_projects.as_object_mut() {
            for (proj_path, proj_cfg) in src_projects {
                let Some(p_obj) = proj_cfg.as_object() else { continue };
                let entry = dst_map
                    .entry(proj_path.clone())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if let Some(e_obj) = entry.as_object_mut() {
                    for p_key in ["mcpServers", "enabledMcpjsonServers", "disabledMcpjsonServers", "hasTrustDialogAccepted"] {
                        if let Some(v) = p_obj.get(p_key) {
                            e_obj.insert(p_key.to_string(), v.clone());
                        }
                    }
                }
            }
        }
    }
    // Never leak identity keys even if dst_obj was empty: only dst's own prior oauthAccount/userID stay.
    let after = serde_json::to_vec(&dst_obj).unwrap_or_default();
    if after == before {
        return Ok(false);
    }
    let pretty = serde_json::to_vec_pretty(&Value::Object(dst_obj)).map_err(err)?;
    kelpie_proto::durable::write(&dst_file, &pretty).map_err(err)?;
    Ok(true)
}

/// Fills an account home from the agent's default home `src`: settings, instructions, MCP servers,
/// and linked shared customization folders (skills, commands, agents, rules, plugins, memories);
/// never logins or history.
pub(crate) fn seed_account(agent: &str, dir: &Path, src: &Path) -> CmdResult<()> {
    match agent {
        "claude" => {
            for name in ["settings.json", "CLAUDE.md", "keybindings.json"] {
                let (from, to) = (src.join(name), dir.join(name));
                if from.is_file() && !to.exists() {
                    std::fs::copy(&from, &to).map_err(err)?;
                }
            }
            let _ = sync_claude_companion_json(src, dir);
            link_shared_folders(src, dir, &["skills", "commands", "agents", "rules", "plugins"]);
        }
        _ => {
            let to = dir.join("config.toml");
            let base = std::fs::read_to_string(if to.exists() { to.clone() } else { src.join("config.toml") }).unwrap_or_default();
            kelpie_proto::durable::write(&to, codex_file_store(&base)?.as_bytes()).map_err(err)?;
            for name in ["AGENTS.md", "hooks.json"] {
                let (from, dst_file) = (src.join(name), dir.join(name));
                if from.is_file() && !dst_file.exists() {
                    let _ = std::fs::copy(&from, &dst_file);
                }
            }
            link_shared_folders(src, dir, &["skills", "memories", "rules", "prompts"]);
        }
    }
    Ok(())
}

/// Creates (or re-seeds) an account home. Settings come from the default account so the
/// agent behaves the same; logins and history do not.
fn create_blocking(agent: &str, id: &str) -> CmdResult<String> {
    valid_agent(agent)?;
    if is_swap_agent(agent) && id == "default" {
        return Err("invalid account id".into());
    }
    if agent == "omp" {
        valid_omp_name(id)?;
        let dir = omp_profile_dir(id);
        std::fs::create_dir_all(dir.join("agent")).map_err(err)?;
        kelpie_proto::durable::write(&dir.join(MARKER), format!("{agent}\n").as_bytes()).map_err(err)?;
        // Shared instructions carry over; auth and settings do not (they live in agent.db).
        let (from, to) = (home().join(".omp").join("agent").join("AGENTS.md"), dir.join("agent").join("AGENTS.md"));
        if from.is_file() && !to.exists() {
            let _ = std::fs::copy(&from, &to);
        }
        return Ok(dir.to_string_lossy().into_owned());
    }
    valid_id(id)?;
    let dir = account_dir(agent, id);
    std::fs::create_dir_all(&dir).map_err(err)?;
    kelpie_proto::durable::write(&dir.join(MARKER), format!("{agent}\n").as_bytes()).map_err(err)?;
    if is_swap_agent(agent) {
        // agy / devin accounts hold only their `account.json` metadata: the sign-in lives in
        // the OS credential store's slot for this account.
        return Ok(dir.to_string_lossy().into_owned());
    }
    seed_account(agent, &dir, &default_home(agent))?;
    Ok(dir.to_string_lossy().into_owned())
}

/// `account_attach`: an existing claude/codex config folder or omp profile name, listed as an
/// account without Kelpie creating or seeding anything (and therefore never trashed by it).
fn attach_blocking(agent: &str, target: &str) -> CmdResult<String> {
    valid_agent(agent)?;
    if is_swap_agent(agent) {
        return Err(format!("{agent} accounts cannot be attached: the sign-in is machine-wide"));
    }
    if agent == "omp" {
        valid_omp_name(target)?;
        return Ok(omp_profile_dir(target).to_string_lossy().into_owned());
    }
    let dir = std::fs::canonicalize(target).map_err(|_| format!("{target} is not a folder"))?;
    if !dir.is_dir() {
        return Err(format!("{target} is not a folder"));
    }
    Ok(dir.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn account_attach(agent: String, target: String) -> CmdResult<String> {
    crate::fs_ops::blocking(move || attach_blocking(&agent, &target)).await
}

#[tauri::command]
pub async fn account_create(agent: String, id: String) -> CmdResult<String> {
    crate::fs_ops::blocking(move || create_blocking(&agent, &id)).await
}

/// Moves a Kelpie-created account home to the trash (logins and history with it). agy/devin:
/// the credential-store slot goes with it; removing the account that owns the live sign-in
/// first switches to the default when it has one, else the sign-in is left ownerless in place.
#[tauri::command]
pub async fn account_remove(agent: String, id: String) -> CmdResult<()> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if agent == "omp" {
            valid_omp_name(&id)?;
        } else {
            valid_id(&id)?;
        }
        let dir = if agent == "omp" { omp_profile_dir(&id) } else { account_dir(&agent, &id) };
        // `.erka-account`: created before the rename (the data migration renames it, but a
        // folder it could not reach still counts).
        if dir.exists() && !dir.join(MARKER).is_file() && !dir.join(".erka-account").is_file() {
            return Err("not a Kelpie account folder".into());
        }
        if is_swap_agent(&agent) {
            let live = crate::account_swap::live_store(&agent);
            let slots = crate::account_swap::slot_store();
            let config = (agent == "devin").then(crate::account_swap::devin_config_path);
            crate::account_swap::remove_live_owner_with(&accounts_root(), &agent, &id, config.as_deref(), live.as_ref(), slots.as_ref())?;
        }
        if !dir.exists() {
            return Ok(());
        }
        // Unlink shared junctions / symlinks BEFORE trashing or deleting the account folder, so
        // canonical `~/.claude/{skills,plugins,...}` and `~/.codex/{skills,...}` are never traversed!
        let _ = crate::git::unlink_shared(&dir);
        trash::delete(&dir).or_else(|_| std::fs::remove_dir_all(&dir)).map_err(err)
    })
    .await
}

pub(crate) fn accounts_root() -> PathBuf {
    kelpie_proto::data_dir().join("accounts")
}

#[derive(Serialize, Default, Debug, PartialEq)]
pub struct AccountStatus {
    signed_in: bool,
    email: Option<String>,
    /// Subscription or auth kind ("max", "pro", "plus", "api key"…).
    plan: Option<String>,
    /// The config home in use (for display).
    home: String,
    /// Swap agents: this account is the one signed in machine-wide right now.
    #[serde(default)]
    live: bool,
    /// The agent keeps its sign-in in a form Kelpie cannot inspect (OMP's agent.db): the
    /// signed_in flag is only "files of a sign-in exist".
    #[serde(default)]
    unknown: bool,
}

/// Claims of a JWT, without verifying it (only to show which account this is).
fn jwt_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// macOS keeps Claude Code's login in the keychain instead of the credentials file: service
/// `Claude Code-credentials`, or with a custom `CLAUDE_CONFIG_DIR` that name plus `-` and the
/// first 8 hex digits of the SHA-256 of the directory path.
#[cfg(target_os = "macos")]
fn claude_keychain_service_for(path_str: &str) -> String {
    use sha2::Digest as _;
    let default_str = home().join(".claude").to_string_lossy().into_owned();
    if path_str == default_str {
        "Claude Code-credentials".to_string()
    } else {
        let hash = sha2::Sha256::digest(path_str.as_bytes());
        let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
        format!("Claude Code-credentials-{hex}")
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn claude_keychain_json(dir: &Path) -> Option<Value> {
    let raw = dir.to_string_lossy().into_owned();
    let canon = std::fs::canonicalize(dir).ok().map(|p| p.to_string_lossy().into_owned());
    let mut candidates = vec![claude_keychain_service_for(&raw)];
    if let Some(c) = canon.filter(|c| c != &raw) {
        candidates.insert(0, claude_keychain_service_for(&c));
    }
    for service in candidates {
        let Ok(out) = std::process::Command::new("security").args(["find-generic-password", "-s", &service, "-w"]).output() else {
            continue;
        };
        if out.status.success() {
            if let Ok(v) = serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()) {
                return Some(v);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn write_claude_keychain_json(dir: &Path, payload: &Value) -> bool {
    let path_str = std::fs::canonicalize(dir)
        .unwrap_or_else(|_| dir.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let service = claude_keychain_service_for(&path_str);
    let account = std::env::var("USER").unwrap_or_else(|_| "claude".into());
    let Ok(secret) = serde_json::to_string(payload) else { return false };
    std::process::Command::new("security")
        .args(["add-generic-password", "-U", "-s", &service, "-a", &account, "-w", &secret])
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn claude_keychain_json(_dir: &Path) -> Option<Value> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn write_claude_keychain_json(_dir: &Path, _payload: &Value) -> bool {
    false
}

fn claude_status(dir: &Path) -> AccountStatus {
    let creds = read_json(&dir.join(".credentials.json")).or_else(|| claude_keychain_json(dir));
    let oauth = creds.as_ref().map(|c| &c["claudeAiOauth"]);
    let signed_in = oauth.and_then(|o| o["accessToken"].as_str()).is_some_and(|t| !t.is_empty())
        || oauth.and_then(|o| o["refreshToken"].as_str()).is_some_and(|t| !t.is_empty());
    // `.claude.json` sits in the config dir when CLAUDE_CONFIG_DIR is set, else in the home.
    let profile = read_json(&dir.join(".claude.json")).or_else(|| (dir == default_home("claude")).then(|| read_json(&home().join(".claude.json"))).flatten());
    let email = profile.as_ref().and_then(|p| p["oauthAccount"]["emailAddress"].as_str()).map(str::to_string);
    let plan = oauth.and_then(|o| o["subscriptionType"].as_str()).map(str::to_string);
    AccountStatus { signed_in, email: email.filter(|_| signed_in), plan, home: dir.to_string_lossy().into_owned(), ..Default::default() }
}

fn codex_status(dir: &Path) -> AccountStatus {
    let auth = read_json(&dir.join("auth.json"));
    let tokens = auth.as_ref().map(|a| &a["tokens"]);
    let oauth = tokens.and_then(|t| t["access_token"].as_str()).is_some_and(|t| !t.is_empty());
    let api_key = auth.as_ref().and_then(|a| a["OPENAI_API_KEY"].as_str()).is_some_and(|k| !k.is_empty());
    let claims = tokens.and_then(|t| t["id_token"].as_str()).and_then(jwt_claims);
    let email = claims.as_ref().and_then(|c| c["email"].as_str()).map(str::to_string);
    let plan = claims
        .as_ref()
        .and_then(|c| c["https://api.openai.com/auth"]["chatgpt_plan_type"].as_str())
        .map(str::to_string)
        .or_else(|| (api_key && !oauth).then(|| "api key".to_string()));
    AccountStatus { signed_in: oauth || api_key, email, plan, home: dir.to_string_lossy().into_owned(), ..Default::default() }
}

fn omp_status(dir: &Path) -> AccountStatus {
    // OMP keeps auth inside agent.db (possibly sealed): Kelpie cannot say as whom, only that
    // a sign-in's files exist.
    let signed_in = dir.join("agent").join("agent.db").is_file();
    AccountStatus { signed_in, unknown: true, home: dir.to_string_lossy().into_owned(), ..Default::default() }
}

/// agy/devin: the sign-in is the live one when this account owns it, else the account's slot.
/// `id`: the account id ("default" for the agent's own sign-in), derived from the folder name.
fn swap_status(agent: &str, id: &str) -> AccountStatus {
    use crate::account_swap::{live_store, read_meta, read_owner, slot_store, Owner};
    let root = accounts_root();
    // A state file that cannot be read means nothing is reported as live: assuming an owner
    // here could capture into the wrong slot later.
    let owner = read_owner(&root, agent).unwrap_or(Owner::Nobody);
    let mine = match (&owner, id) {
        (Owner::Default, "default") => true,
        (Owner::Account(o), _) if o == id => true,
        _ => false,
    };
    let live = live_store(agent);
    let slots = slot_store();
    let bytes = if mine { live.read().unwrap_or(None) } else { slots.get(agent, id).unwrap_or(None) };
    let present = bytes.is_some();
    let owner = if id == "default" { Owner::Default } else { Owner::Account(id.to_string()) };
    let meta = read_meta(&root, agent, &owner);
    let mut email = meta["email"].as_str().map(str::to_string);
    let mut plan = meta["plan"].as_str().map(str::to_string);
    // Read non-secret identity (email/plan) from the account's credential bytes (live or inactive
    // slot for agy; live only for devin since devin calls the CLI). Record `last_known_email`
    // only when the slot had none or matches the observed email (never clobber on conflict).
    if let Some(bytes) = bytes.as_deref() {
        if mine || agent == "agy" {
            let (e, p) = crate::account_swap::live_identity_ex(agent, bytes, mine);
            if e.is_some() || p.is_some() {
                let recorded = crate::account_swap::known_email_of(&meta);
                let email_conflict = match (e.as_deref(), recorded.as_deref()) {
                    (Some(le), Some(re)) => !le.trim().eq_ignore_ascii_case(re.trim()),
                    _ => false,
                };
                if !email_conflict {
                    email = e.or(email);
                    plan = p.or(plan);
                    let (ec, pc) = (email.clone(), plan.clone());
                    let _ = crate::account_swap::write_meta(&root, agent, &owner, |m| {
                        if let Some(e) = ec {
                            m.insert("email".into(), serde_json::Value::String(e.clone()));
                            m.insert("last_known_email".into(), serde_json::Value::String(e));
                        }
                        if let Some(p) = pc {
                            m.insert("plan".into(), serde_json::Value::String(p));
                        }
                    });
                }
            }
        }
    }
    AccountStatus { signed_in: present, email: email.filter(|_| present), plan, home: String::new(), live: mine, ..Default::default() }
}

/// Whether the account (`dir` = its home; none = the agent's default) is signed in.
#[tauri::command]
pub async fn account_status(agent: String, dir: Option<String>) -> CmdResult<AccountStatus> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if is_swap_agent(&agent) {
            let id = dir
                .as_deref()
                .filter(|d| !d.is_empty())
                .and_then(|d| Path::new(d).file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "default".into());
            return Ok(swap_status(&agent, &id));
        }
        let dir = dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| default_home(&agent));
        Ok(match agent.as_str() {
            "claude" => claude_status(&dir),
            "omp" => omp_status(&dir),
            _ => codex_status(&dir),
        })
    })
    .await
}

/// The account the machine-wide sign-in currently belongs to ("default" or an id), for the UI.
#[tauri::command]
pub async fn account_live(agent: String) -> CmdResult<Option<String>> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts are not machine-wide"));
        }
        Ok(Some(match crate::account_swap::read_owner(&accounts_root(), &agent)? {
            crate::account_swap::Owner::Default => "default".into(),
            crate::account_swap::Owner::Account(id) => id,
            crate::account_swap::Owner::Nobody => return Ok(None),
        }))
    })
    .await
}

/// Puts the machine-wide sign-in of a swap agent onto an account (`id`: none = the default).
#[tauri::command]
pub async fn account_activate(agent: String, id: Option<String>) -> CmdResult<crate::account_swap::ActivateReport> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts do not need switching: their sign-in is per session"));
        }
        let live = crate::account_swap::live_store(&agent);
        let slots = crate::account_swap::slot_store();
        let config = (agent == "devin").then(crate::account_swap::devin_config_path);
        let rep = crate::account_swap::activate_with(&accounts_root(), &agent, id.as_deref(), config.as_deref(), live.as_ref(), slots.as_ref())?;
        if agent == "agy" {
            crate::usage::agy::invalidate(id.as_deref());
        }
        Ok(rep)
    })
    .await
}

/// Like [`account_activate`], but leaves the live store empty so the agent's own login starts
/// fresh on the target account (saving the previous live owner to restore on cancel/non-activate).
#[tauri::command]
pub async fn account_prepare_sign_in(agent: String, id: Option<String>) -> CmdResult<()> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts do not need switching: their sign-in is per session"));
        }
        let live = crate::account_swap::live_store(&agent);
        let slots = crate::account_swap::slot_store();
        let config = (agent == "devin").then(crate::account_swap::devin_config_path);
        crate::account_swap::prepare_sign_in_with(&accounts_root(), &agent, id.as_deref(), config.as_deref(), live.as_ref(), slots.as_ref())
    })
    .await
}

/// Captures a newly finished swap-agent sign-in into `id`'s slot and restores the previous active
/// account when `activate` is false (so adding a secondary account never logs out the current one).
#[tauri::command]
pub async fn account_complete_sign_in(agent: String, id: Option<String>, activate: bool) -> CmdResult<bool> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts do not need switching: their sign-in is per session"));
        }
        let live = crate::account_swap::live_store(&agent);
        let slots = crate::account_swap::slot_store();
        let config = (agent == "devin").then(crate::account_swap::devin_config_path);
        let captured = crate::account_swap::complete_sign_in_with(&accounts_root(), &agent, id.as_deref(), activate, config.as_deref(), live.as_ref(), slots.as_ref())?;
        if captured && agent == "agy" {
            crate::usage::agy::invalidate(id.as_deref());
        }
        Ok(captured)
    })
    .await
}

/// Restores the previous live owner if a swap-agent sign-in was cancelled before finishing.
#[tauri::command]
pub async fn account_cancel_sign_in(agent: String, id: Option<String>) -> CmdResult<Option<String>> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts do not need switching: their sign-in is per session"));
        }
        let live = crate::account_swap::live_store(&agent);
        let slots = crate::account_swap::slot_store();
        let config = (agent == "devin").then(crate::account_swap::devin_config_path);
        crate::account_swap::cancel_sign_in_with(&accounts_root(), &agent, id.as_deref(), config.as_deref(), live.as_ref(), slots.as_ref())
    })
    .await
}

/// Checks whether a swap agent's machine-wide sign-in changed outside Kelpie.
#[tauri::command]
pub async fn account_detect_cli_change(agent: String, known_ids: Vec<String>) -> CmdResult<crate::account_swap::CliChangeReport> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts are not machine-wide"));
        }
        let live = crate::account_swap::live_store(&agent);
        crate::account_swap::detect_cli_change_with(&accounts_root(), &agent, &known_ids, live.as_ref())
    })
    .await
}

/// Adopts an out-of-band CLI sign-in for a swap agent (`mode`: "match" | "new" | "update").
#[tauri::command]
pub async fn account_adopt_live(agent: String, mode: String, target_id: Option<String>) -> CmdResult<()> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !is_swap_agent(&agent) {
            return Err(format!("{agent} accounts are not machine-wide"));
        }
        if let Some(id) = target_id.as_deref().filter(|s| !s.is_empty() && *s != "default") {
            valid_id(id)?;
        }
        let live = crate::account_swap::live_store(&agent);
        let slots = crate::account_swap::slot_store();
        let config = (agent == "devin").then(crate::account_swap::devin_config_path);
        crate::account_swap::adopt_live_with(&accounts_root(), &agent, &mode, target_id.as_deref(), config.as_deref(), live.as_ref(), slots.as_ref())
    })
    .await
}

/// Lists valid OMP profile directories found under `<root>` (`~/.omp/profiles`), sorted.
fn discover_omp_profiles_in(root: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|name| valid_omp_name(name).is_ok())
        .collect();
    names.sort();
    names
}

#[tauri::command]
pub async fn account_discover_omp_profiles() -> CmdResult<Vec<String>> {
    crate::fs_ops::blocking(|| Ok(discover_omp_profiles_in(&home().join(".omp").join("profiles")))).await
}

/// Copies MCP servers, settings, instructions and shared folder links from `src` (the Default home)
/// into `dst` (a per-session account home), overwriting existing config files without ever touching
/// logins or conversation history.
fn copy_config_from(agent: &str, src: &Path, dst: &Path) -> CmdResult<u32> {
    if !matches!(agent, "claude" | "codex") {
        return Err(format!("copying config is only supported for Claude Code and Codex, not {agent}"));
    }
    if src == dst {
        return Err("cannot copy settings onto the default account itself".into());
    }
    if !dst.is_dir() {
        return Err("account folder does not exist".into());
    }
    let mut copied = 0u32;
    match agent {
        "claude" => {
            for name in ["settings.json", "CLAUDE.md", "keybindings.json"] {
                let from = src.join(name);
                if from.is_file() {
                    kelpie_proto::durable::copy(&from, &dst.join(name)).map_err(err)?;
                    copied += 1;
                }
            }
            if sync_claude_companion_json(src, dst)? {
                copied += 1;
            }
            link_shared_folders(src, dst, &["skills", "commands", "agents", "rules", "plugins"]);
        }
        "codex" => {
            let from = src.join("config.toml");
            if from.is_file() {
                let base = std::fs::read_to_string(&from).map_err(err)?;
                kelpie_proto::durable::write(&dst.join("config.toml"), codex_file_store(&base)?.as_bytes()).map_err(err)?;
                copied += 1;
            }
            for name in ["AGENTS.md", "hooks.json"] {
                let extra = src.join(name);
                if extra.is_file() {
                    kelpie_proto::durable::copy(&extra, &dst.join(name)).map_err(err)?;
                    copied += 1;
                }
            }
            link_shared_folders(src, dst, &["skills", "memories", "rules", "prompts"]);
        }
        _ => {}
    }
    Ok(copied)
}

/// Copies MCP/settings files and links shared customization folders from the Default home into a per-session account folder.
#[tauri::command]
pub async fn account_copy_config(agent: String, dir: String) -> CmdResult<u32> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        let dst = PathBuf::from(&dir);
        copy_config_from(&agent, &default_home(&agent), &dst)
    })
    .await
}

/// Lightweight pre-launch sync of shared MCP servers, instructions and skill/plugin directory links
/// from the Default home into a managed account home (`claude` / `codex`). Quiet no-op for Default or swap agents.
#[tauri::command]
pub async fn account_sync(agent: String, dir: Option<String>) -> CmdResult<u32> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        if !matches!(agent.as_str(), "claude" | "codex") {
            return Ok(0);
        }
        let Some(d) = dir.filter(|s| !s.is_empty()).map(PathBuf::from) else { return Ok(0) };
        let def = default_home(&agent);
        if d == def || !d.is_dir() {
            return Ok(0);
        }
        copy_config_from(&agent, &def, &d)
    })
    .await
}

/// Synchronizes a managed `claude` or `codex` account's sign-in into the system-wide default home
/// (`~/.claude` + `~/.claude.json`, or `~/.codex/auth.json`) under `.oauth_refresh.lock`, so CLIs
/// launched outside Kelpie (Windows Terminal, VS Code, Cursor) use the same account immediately.
fn sync_system_default_blocking(agent: &str, src_dir: &Path, dst_default: &Path) -> CmdResult<Option<String>> {
    if !matches!(agent, "claude" | "codex") {
        return Err(format!("system default sync is only needed for Claude Code and Codex, not {agent}"));
    }
    if src_dir == dst_default {
        let st = if agent == "claude" { claude_status(dst_default) } else { codex_status(dst_default) };
        return Ok(st.email);
    }
    if !src_dir.is_dir() {
        return Err("account folder does not exist".into());
    }
    std::fs::create_dir_all(dst_default).map_err(err)?;
    let _src_lock = FileRefreshLock::acquire(src_dir, std::time::Duration::from_secs(3));
    let _dst_lock = FileRefreshLock::acquire(dst_default, std::time::Duration::from_secs(3));

    match agent {
        "claude" => {
            let st = claude_status(src_dir);
            if !st.signed_in {
                return Err("That account is not signed in yet.".into());
            }
            const ACCOUNT_CRED_KEYS: &[&str] = &[
                "claudeAiOauth",
                "organizationUuid",
                "trustedDeviceToken",
                "trustedDeviceEnrolledAfterRefusalAtMs",
                "enterpriseGateway",
                "designOauth",
                "cloudSessionsOauth",
            ];
            if let Some(src_creds) = read_json(&src_dir.join(".credentials.json")).or_else(|| claude_keychain_json(src_dir)) {
                if let Some(src_obj) = src_creds.as_object() {
                    let dst_cred_path = dst_default.join(".credentials.json");
                    let mut dst_obj = read_json(&dst_cred_path)
                        .or_else(|| claude_keychain_json(dst_default))
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    for k in ACCOUNT_CRED_KEYS {
                        dst_obj.remove(*k);
                        if let Some(v) = src_obj.get(*k) {
                            dst_obj.insert((*k).to_string(), v.clone());
                        }
                    }
                    let merged = Value::Object(dst_obj);
                    if cfg!(target_os = "macos") && !dst_cred_path.is_file() {
                        let _ = write_claude_keychain_json(dst_default, &merged);
                    } else {
                        let bytes = serde_json::to_vec_pretty(&merged).map_err(err)?;
                        kelpie_proto::durable::write(&dst_cred_path, &bytes).map_err(err)?;
                    }
                }
            }
            // Splice `oauthAccount` into the default `.claude.json` companion (`~/.claude.json`).
            if let Some(src_profile) = read_json(&src_dir.join(".claude.json")) {
                if let Some(oauth_acct) = src_profile.get("oauthAccount") {
                    let dst_profile_path = if dst_default.file_name().and_then(|n| n.to_str()) == Some(".claude") {
                        dst_default.parent().map(|p| p.join(".claude.json")).unwrap_or_else(|| dst_default.join(".claude.json"))
                    } else {
                        dst_default.join(".claude.json")
                    };
                    let mut prof_obj = read_json(&dst_profile_path).and_then(|v| v.as_object().cloned()).unwrap_or_default();
                    prof_obj.insert("oauthAccount".into(), oauth_acct.clone());
                    prof_obj.insert("hasCompletedOnboarding".into(), Value::Bool(true));
                    prof_obj.remove("profileFetchedAt");
                    let bytes = serde_json::to_vec_pretty(&Value::Object(prof_obj)).map_err(err)?;
                    kelpie_proto::durable::write(&dst_profile_path, &bytes).map_err(err)?;
                }
            }
            Ok(st.email)
        }
        _ => {
            let st = codex_status(src_dir);
            if !st.signed_in {
                return Err("That account is not signed in yet.".into());
            }
            let src_auth = src_dir.join("auth.json");
            let bytes = std::fs::read(&src_auth).map_err(|_| "Codex auth.json is missing for this account".to_string())?;
            // Independent regular file write (`nNumberOfLinks == 1`), never a hardlink!
            kelpie_proto::durable::write(&dst_default.join("auth.json"), &bytes).map_err(err)?;
            let cfg_path = dst_default.join("config.toml");
            let base = std::fs::read_to_string(&cfg_path).unwrap_or_default();
            if let Ok(updated) = codex_file_store(&base) {
                let _ = kelpie_proto::durable::write(&cfg_path, updated.as_bytes());
            }
            Ok(st.email)
        }
    }
}

#[tauri::command]
pub async fn account_sync_system_default(agent: String, dir: Option<String>) -> CmdResult<Option<String>> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        let def = default_home(&agent);
        let src = dir.filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| def.clone());
        sync_system_default_blocking(&agent, &src, &def)
    })
    .await
}

// ---------- switching a running session to another account ----------

/// What moving a session's conversation to another account's home takes, or why it cannot be done.
#[derive(Serialize, Default, Debug, PartialEq)]
pub struct TranscriptMove {
    /// Why the switch is refused; nothing was changed when this is set.
    refusal: Option<String>,
    /// Files copied (with `apply`), or that would be.
    files: u32,
    bytes: u64,
}

fn refused(why: impl Into<String>) -> CmdResult<TranscriptMove> {
    Ok(TranscriptMove { refusal: Some(why.into()), ..Default::default() })
}

/// A home Kelpie may switch to or from: the agent's own, one Kelpie created, or an existing
/// attached folder that already holds the agent's credentials/config files.
fn known_home(agent: &str, dir: &Path) -> bool {
    if dir == default_home(agent) || dir.join(MARKER).is_file() || dir.join(".erka-account").is_file() {
        return true;
    }
    match agent {
        "claude" => dir.join(".credentials.json").is_file() || dir.join(".claude.json").is_file(),
        "codex" => dir.join("auth.json").is_file() || dir.join("config.toml").is_file(),
        _ => false,
    }
}

/// True when `a` and `b` are JSONL transcripts whose first complete line carries the same non-empty
/// conversation/session id (allows switching back even after mid-file compaction changed bytes).
fn same_conversation_origin(a: &Path, b: &Path) -> bool {
    use std::io::{BufRead, BufReader};
    let first_id = |p: &Path| -> Option<String> {
        let f = std::fs::File::open(p).ok()?;
        let mut line = String::new();
        BufReader::new(f).read_line(&mut line).ok()?;
        let v: Value = serde_json::from_str(line.trim()).ok()?;
        v["sessionId"]
            .as_str()
            .or_else(|| v["payload"]["id"].as_str())
            .or_else(|| v["id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    match (first_id(a), first_id(b)) {
        (Some(ia), Some(ib)) => ia == ib,
        _ => false,
    }
}

/// Copies a matching Codex `session_index.jsonl` entry (if any) from `from` into `to` so the
/// resumed conversation keeps its thread title after switching accounts.
fn sync_codex_session_index(from: &Path, to: &Path, id: &str) {
    let src_idx = from.join("session_index.jsonl");
    let Ok(text) = std::fs::read_to_string(&src_idx) else { return };
    let matching: Vec<&str> = text
        .lines()
        .filter(|line| {
            serde_json::from_str::<Value>(line)
                .ok()
                .and_then(|v| v["id"].as_str().map(|s| s == id))
                .unwrap_or(false)
        })
        .collect();
    if matching.is_empty() {
        return;
    }
    let dst_idx = to.join("session_index.jsonl");
    let mut existing = std::fs::read_to_string(&dst_idx).unwrap_or_default();
    let already = existing.lines().any(|line| {
        serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|v| v["id"].as_str().map(|s| s == id))
            .unwrap_or(false)
    });
    if already {
        return;
    }
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    for line in matching {
        existing.push_str(line);
        existing.push('\n');
    }
    let _ = kelpie_proto::durable::write(&dst_idx, existing.as_bytes());
}

/// `a`'s bytes are the start of `b`'s (a conversation that went on after it was copied), or the same.
fn is_start_of(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let Some(len) = fa.metadata().ok().map(|m| m.len()) else { return false };
    if fb.metadata().ok().is_none_or(|m| m.len() < len) {
        return false;
    }
    let (mut fa, mut fb) = (fa.take(len), fb.take(len));
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let (Ok(n), Ok(m)) = (fa.read(&mut x), fb.read(&mut y)) else { return false };
        if n != m || x[..n] != y[..m] {
            return false;
        }
        if n == 0 {
            return true;
        }
    }
}

/// Same bytes, read in blocks (transcripts can be large).
fn same_content(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    if fa.metadata().ok().map(|m| m.len()) != fb.metadata().ok().map(|m| m.len()) {
        return false;
    }
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let (Ok(n), Ok(m)) = (fa.read(&mut x), fb.read(&mut y)) else { return false };
        if n != m || x[..n] != y[..m] {
            return false;
        }
        if n == 0 {
            return true;
        }
    }
}

/// Every regular file under `dir`, at most `limit` of them.
fn files_under(dir: &Path, depth: u8, out: &mut Vec<PathBuf>, limit: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if out.len() >= limit {
            return;
        }
        let Ok(t) = e.file_type() else { continue };
        if t.is_file() {
            out.push(e.path());
        } else if t.is_dir() && depth < 4 {
            files_under(&e.path(), depth + 1, out, limit);
        }
    }
}

/// Largest transcript set one switch copies.
const MAX_COPY_BYTES: u64 = 1 << 30;
const MAX_FILES: usize = 2000;

/// Copies a conversation's transcript from one account home into another, so the agent resumes it
/// there. Claude keeps `projects/<folder>/<id>.jsonl` (and its sub-agents in `<id>/`), Codex
/// `sessions/YYYY/MM/DD/rollout-…-<id>.jsonl`; both are found by the conversation id and copied to
/// the same place under the target home. A conversation that was never saved has nothing to copy
/// (the agent starts it under the same id). Refused: another agent, the same account, a home Kelpie
/// did not create, an account that is not signed in, a different (or newer) conversation already under
/// that id in the target, more than a gigabyte or 2000 files. An older copy of the same conversation (the
/// start of the file, left by an earlier switch) is replaced; with `apply` off nothing is written.
fn transcript_move(agent: &str, from: &Path, to: &Path, cwd: &str, id: &str, apply: bool) -> CmdResult<TranscriptMove> {
    valid_agent(agent)?;
    if !matches!(agent, "claude" | "codex") {
        return Err("only Claude Code and Codex conversations can move between accounts".into());
    }
    if !crate::agent_history::valid_id(id) {
        return refused("this session has no conversation to move yet");
    }
    if from == to {
        return refused("The session is already on that account.");
    }
    if !known_home(agent, from) || !known_home(agent, to) {
        return refused("Only the default account and accounts made in Kelpie can be switched between.");
    }
    let status = if agent == "claude" { claude_status(to) } else { codex_status(to) };
    if !status.signed_in {
        return refused("That account is not signed in. Sign in to it first (Settings → Accounts).");
    }
    let (kind, relative_root) = if agent == "claude" { (crate::agent_history::Agent::Claude, "projects") } else { (crate::agent_history::Agent::Codex, "sessions") };
    let Some(main) = crate::session_usage::resolve_in(kind, from, id, None, Some(cwd)) else {
        return Ok(TranscriptMove::default());
    };
    // The main file, and for Claude the folder named after the conversation (its sub-agents).
    let mut sources = vec![main.clone()];
    if agent == "claude" {
        files_under(&main.with_extension(""), 0, &mut sources, MAX_FILES + 1);
        if sources.len() > MAX_FILES {
            return refused("The conversation has too many files to copy safely.");
        }
    }
    let base = from.join(relative_root);
    // (from, to, size): a file the target has an older copy of is replaced by the longer one.
    let mut moves: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    for src in sources {
        let Ok(rel) = src.strip_prefix(&base) else { return refused("The conversation's file is not where the agent keeps its history.") };
        let dst = to.join(relative_root).join(rel);
        let len = std::fs::metadata(&src).map(|m| m.len()).map_err(err)?;
        if dst.exists() {
            if same_content(&src, &dst) {
                continue;
            }
            // The conversation went on after an earlier switch: the target's copy is its start (or shares the same JSONL conversation id and is older/shorter).
            if is_start_of(&dst, &src) {
                moves.push((src, dst, len));
                continue;
            }
            if is_start_of(&src, &dst) {
                return refused("That account has a newer copy of this conversation, so nothing was copied.");
            }
            let dst_len = std::fs::metadata(&dst).map(|m| m.len()).unwrap_or(0);
            if len >= dst_len && same_conversation_origin(&dst, &src) {
                moves.push((src, dst, len));
                continue;
            }
            return refused("That account already has a different conversation with the same id.");
        }
        moves.push((src, dst, len));
    }
    let bytes: u64 = moves.iter().map(|m| m.2).sum();
    if bytes > MAX_COPY_BYTES {
        return refused("The conversation is too large to copy (over 1 GB).");
    }
    if apply {
        for (src, dst, _) in &moves {
            if let Some(dir) = dst.parent() {
                std::fs::create_dir_all(dir).map_err(err)?;
            }
            // Through a temporary name, flushed to the disk: an interrupted copy never looks like a conversation.
            kelpie_proto::durable::copy(src, dst).map_err(err)?;
        }
        if agent == "codex" {
            sync_codex_session_index(from, to, id);
        }
    }
    Ok(TranscriptMove { refusal: None, files: moves.len() as u32, bytes })
}

/// Checks (and with `apply`, does) the file side of switching a session to another account.
/// `from` / `to` are config homes (none = the agent's default).
#[tauri::command]
pub async fn account_transcript(agent: String, from: Option<String>, to: Option<String>, cwd: String, conversation: Option<String>, apply: bool) -> CmdResult<TranscriptMove> {
    crate::fs_ops::blocking(move || {
        valid_agent(&agent)?;
        let home_of = |d: Option<String>| d.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| default_home(&agent));
        transcript_move(&agent, &home_of(from), &home_of(to), &cwd, conversation.as_deref().unwrap_or(""), apply)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn codex_config_keeps_settings_and_stores_login_in_a_file() {
        assert_eq!(codex_file_store("").unwrap(), "cli_auth_credentials_store = \"file\"\n");
        let cfg = "model = \"gpt-5\"\ncli_auth_credentials_store = \"keyring\"\n[mcp_servers.x]\ncommand = \"y\"\n";
        let out = codex_file_store(cfg).unwrap();
        assert_eq!(out, "model = \"gpt-5\"\ncli_auth_credentials_store = \"file\"\n[mcp_servers.x]\ncommand = \"y\"\n");
        // A key of the same name inside a table is not the top-level one.
        let out = codex_file_store("[profiles.a]\ncli_auth_credentials_store = \"x\"\n").unwrap();
        assert!(out.starts_with("cli_auth_credentials_store = \"file\"\n[profiles.a]\ncli_auth_credentials_store = \"x\""));
    }

    #[test]
    fn reads_status_without_exposing_tokens() {
        let dir = std::env::temp_dir().join(format!("kelpie-acct-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!claude_status(&dir).signed_in);
        std::fs::write(dir.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"t","subscriptionType":"max"}}"#).unwrap();
        std::fs::write(dir.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"a@b.c"}}"#).unwrap();
        let s = claude_status(&dir);
        assert!(s.signed_in);
        assert_eq!(s.email.as_deref(), Some("a@b.c"));
        assert_eq!(s.plan.as_deref(), Some("max"));
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"email":"x@y.z","https://api.openai.com/auth":{"chatgpt_plan_type":"plus"}}"#);
        std::fs::write(dir.join("auth.json"), format!(r#"{{"tokens":{{"access_token":"t","id_token":"h.{claims}.s"}}}}"#)).unwrap();
        let s = codex_status(&dir);
        assert!(s.signed_in);
        assert_eq!((s.email.as_deref(), s.plan.as_deref()), (Some("x@y.z"), Some("plus")));
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("\"t\""));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A scratch pair of account homes (both Kelpie-made, so the default home is never touched).
    struct Homes {
        root: PathBuf,
        from: PathBuf,
        to: PathBuf,
        cwd: String,
    }

    impl Homes {
        fn new(agent: &str, signed_in: bool) -> Homes {
            let root = std::env::temp_dir().join(format!("kelpie-switch-{}-{}", std::process::id(), uuid_like()));
            let (from, to) = (root.join("from"), root.join("to"));
            for d in [&from, &to] {
                std::fs::create_dir_all(d).unwrap();
                std::fs::write(d.join(MARKER), format!("{agent}\n")).unwrap();
            }
            if signed_in {
                let (file, body) = if agent == "claude" { (".credentials.json", r#"{"claudeAiOauth":{"accessToken":"t"}}"#) } else { ("auth.json", r#"{"tokens":{"access_token":"t"}}"#) };
                std::fs::write(to.join(file), body).unwrap();
            }
            let cwd = root.join("work").to_string_lossy().into_owned();
            Homes { root, from, to, cwd }
        }

        fn claude_file(&self, home: &Path, id: &str, text: &str) -> PathBuf {
            let dir = home.join("projects").join("C--work-proj");
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join(format!("{id}.jsonl"));
            std::fs::write(&file, text).unwrap();
            file
        }

        fn run(&self, agent: &str, id: &str, apply: bool) -> TranscriptMove {
            transcript_move(agent, &self.from, &self.to, &self.cwd, id, apply).unwrap()
        }
    }

    impl Drop for Homes {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn uuid_like() -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        format!("{}-{}", N.fetch_add(1, Ordering::Relaxed), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())
    }

    /// The process-wide home variable is serialized while a test redirects it.
    static HOME_LOCK: Mutex<()> = Mutex::new(());

    const CLAUDE_ID: &str = "0b9f2c1e-5d4a-4c0e-9a36-7d1e8f2a3b4c";
    const CODEX_ID: &str = "019f0a3c-1b2d-7c4e-8a90-123456789abc";

    #[test]
    fn a_claude_conversation_moves_with_its_subagents_and_nothing_is_written_before_apply() {
        let h = Homes::new("claude", true);
        let main = h.claude_file(&h.from, CLAUDE_ID, "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n");
        let sub = main.with_extension("").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-a1.jsonl"), "{}\n").unwrap();
        // A neighbour of another conversation stays where it is.
        h.claude_file(&h.from, "11111111-2222-4333-8444-555555555555", "other");

        let plan = h.run("claude", CLAUDE_ID, false);
        assert_eq!((plan.refusal.clone(), plan.files), (None, 2));
        assert!(!h.to.join("projects").exists(), "a check writes nothing");

        let done = h.run("claude", CLAUDE_ID, true);
        assert_eq!((done.refusal, done.files), (None, 2));
        let moved = h.to.join("projects").join("C--work-proj").join(format!("{CLAUDE_ID}.jsonl"));
        assert_eq!(std::fs::read_to_string(&moved).unwrap(), "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n");
        assert!(moved.with_extension("").join("subagents").join("agent-a1.jsonl").is_file());
        assert!(!h.to.join("projects/C--work-proj/11111111-2222-4333-8444-555555555555.jsonl").exists());
        assert!(main.is_file(), "the original stays with the old account");
        assert!(!std::fs::read_dir(moved.parent().unwrap()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".part")));

        // Done again: the copy is already there, so nothing is copied or refused.
        let again = h.run("claude", CLAUDE_ID, true);
        assert_eq!((again.refusal, again.files), (None, 0));
    }

    #[test]
    fn switching_back_replaces_the_older_copy_and_alternating_works() {
        let h = Homes::new("claude", true);
        // The first account is signed in too, so the way back is open.
        std::fs::write(h.from.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"t"}}"#).unwrap();
        let a = h.claude_file(&h.from, CLAUDE_ID, "one\ntwo\n");
        let sub = a.with_extension("").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-1.jsonl"), "s1\n").unwrap();
        assert_eq!(h.run("claude", CLAUDE_ID, true).files, 2);
        // It goes on in the second account.
        let b = h.to.join("projects/C--work-proj").join(format!("{CLAUDE_ID}.jsonl"));
        std::fs::write(&b, "one\ntwo\nthree\n").unwrap();
        std::fs::write(b.with_extension("").join("subagents/agent-1.jsonl"), "s1\ns2\n").unwrap();
        // Back: the older copy is replaced, nothing else is touched.
        let back = transcript_move("claude", &h.to, &h.from, &h.cwd, CLAUDE_ID, true).unwrap();
        assert_eq!((back.refusal, back.files), (None, 2));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "one\ntwo\nthree\n");
        assert_eq!(std::fs::read_to_string(sub.join("agent-1.jsonl")).unwrap(), "s1\ns2\n");
        assert!(!std::fs::read_dir(a.parent().unwrap()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".part")));
        // And forth again with nothing new: nothing to do.
        let again = h.run("claude", CLAUDE_ID, true);
        assert_eq!((again.refusal, again.files), (None, 0));
        // The second account having gone further meanwhile is a newer copy: the way forth does not overwrite it.
        std::fs::write(&b, "one\ntwo\nthree\nfour\n").unwrap();
        let newer = h.run("claude", CLAUDE_ID, true);
        assert!(newer.refusal.is_some_and(|m| m.contains("newer copy")));
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "one\ntwo\nthree\nfour\n");
    }

    #[test]
    fn a_conversation_with_too_many_files_is_refused_not_copied_in_part() {
        let h = Homes::new("claude", true);
        let main = h.claude_file(&h.from, CLAUDE_ID, "x");
        let sub = main.with_extension("").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        for i in 0..=MAX_FILES {
            std::fs::write(sub.join(format!("a{i}.jsonl")), "").unwrap();
        }
        let r = h.run("claude", CLAUDE_ID, true);
        assert!(r.refusal.is_some_and(|m| m.contains("too many files")));
        assert!(!h.to.join("projects").exists());
    }

    #[test]
    fn a_different_conversation_under_the_same_id_is_never_overwritten() {
        let h = Homes::new("claude", true);
        h.claude_file(&h.from, CLAUDE_ID, "mine");
        let theirs = h.claude_file(&h.to, CLAUDE_ID, "theirs");
        let r = h.run("claude", CLAUDE_ID, true);
        assert!(r.refusal.as_deref().is_some_and(|m| m.contains("different conversation")), "{r:?}");
        assert_eq!(std::fs::read_to_string(theirs).unwrap(), "theirs");
    }

    #[test]
    fn a_conversation_that_was_never_saved_has_nothing_to_move() {
        let h = Homes::new("claude", true);
        assert_eq!(h.run("claude", CLAUDE_ID, true), TranscriptMove::default());
        assert!(!h.to.join("projects").exists());
    }

    #[test]
    fn switching_is_refused_without_a_sign_in_a_conversation_or_a_known_home() {
        let h = Homes::new("claude", false);
        h.claude_file(&h.from, CLAUDE_ID, "x");
        assert!(h.run("claude", CLAUDE_ID, true).refusal.is_some_and(|m| m.contains("not signed in")));
        assert!(!h.to.join("projects").exists());
        assert!(h.run("claude", "", true).refusal.is_some_and(|m| m.contains("no conversation")));
        assert!(h.run("claude", "../escape", true).refusal.is_some());
        // The same account.
        let same = transcript_move("claude", &h.from, &h.from, &h.cwd, CLAUDE_ID, true).unwrap();
        assert!(same.refusal.is_some_and(|m| m.contains("already")));
        // A folder Kelpie did not make.
        let stranger = h.root.join("stranger");
        std::fs::create_dir_all(&stranger).unwrap();
        let r = transcript_move("claude", &h.from, &stranger, &h.cwd, CLAUDE_ID, true).unwrap();
        assert!(r.refusal.is_some_and(|m| m.contains("accounts made in Kelpie")));
        assert!(!stranger.join("projects").exists());
        // Agents without accounts.
        assert!(transcript_move("omp", &h.from, &h.to, &h.cwd, CLAUDE_ID, true).is_err());
    }

    #[test]
    fn a_codex_rollout_keeps_its_date_folder() {
        let h = Homes::new("codex", true);
        let day = h.from.join("sessions/2026/10/24");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join(format!("rollout-2026-10-24T10-00-00-{CODEX_ID}.jsonl")), "{}\n").unwrap();
        // Another thread's rollout is not touched.
        std::fs::write(day.join("rollout-2026-10-24T11-00-00-019f0a3c-0000-7000-8000-000000000000.jsonl"), "{}\n").unwrap();
        let r = h.run("codex", CODEX_ID, true);
        assert_eq!((r.refusal, r.files), (None, 1));
        let moved = h.to.join("sessions/2026/10/24");
        let names: Vec<String> = std::fs::read_dir(&moved).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec![format!("rollout-2026-10-24T10-00-00-{CODEX_ID}.jsonl")]);
    }

    #[test]
    fn rejects_unsafe_ids() {
        assert!(valid_id("a-1_b").is_ok());
        for bad in ["", "..", "a/b", "a\\b", "a b"] {
            assert!(valid_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn omp_profile_names_follow_the_rules() {
        for good in ["work", "a", "9lives", "corp.dev", "my-team_2"] {
            assert!(valid_omp_name(good).is_ok(), "{good}");
        }
        for bad in ["", "Work", "-lead", ".hidden", "_x", "a b", "a/b", "con", "COM1", "lpt9.txt"] {
            assert!(valid_omp_name(bad).is_err(), "{bad}");
        }
        assert!(valid_omp_name(&"a".repeat(65)).is_err());
        // Reserved only with digits after the prefix: com1x and com are fine folder names.
        assert!(valid_omp_name("com1x").is_ok());
        assert!(valid_omp_name("com").is_ok());
    }

    #[test]
    fn omp_create_writes_into_a_profile_dir_and_refuses_bad_names() {
        // Redirect the home so the test never touches the real ~/.omp.
        let root = std::env::temp_dir().join(format!("kelpie-omp-create-home-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _home = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let prev = std::env::var_os(key);
        std::env::set_var(key, &root);
        let r = create_blocking("omp", "work");
        let r2 = create_blocking("omp", "Work");
        match prev {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
        let dir = r.unwrap();
        assert!(dir.replace('\\', "/").contains(".omp/profiles/work"), "{dir}");
        let d = PathBuf::from(&dir);
        assert!(d.join("agent").is_dir());
        assert!(d.join(MARKER).is_file());
        // No auth is seeded: agent.db must not exist.
        assert!(!d.join("agent").join("agent.db").exists());
        assert!(r2.is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn omp_attach_accepts_a_profile_name_without_creating_anything() {
        let root = std::env::temp_dir().join(format!("kelpie-omp-attach-home-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let _home = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let prev = std::env::var_os(key);
        std::env::set_var(key, &root);
        let r = attach_blocking("omp", "sideproj");
        match prev {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
        let dir = r.unwrap();
        assert!(dir.replace('\\', "/").ends_with(".omp/profiles/sideproj"), "{dir}");
        // Attach creates nothing, not even the profile dir.
        assert!(!root.join(".omp").exists());
        assert!(attach_blocking("omp", "Bad Name").is_err());
        assert!(attach_blocking("agy", "x").is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn discovers_valid_omp_profiles_and_skips_invalid_entries() {
        let root = std::env::temp_dir().join(format!("kelpie-omp-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::create_dir_all(root.join("alpha.dev")).unwrap();
        std::fs::create_dir_all(root.join("Bad Name")).unwrap();
        std::fs::write(root.join("plainfile"), "x").unwrap();
        assert_eq!(discover_omp_profiles_in(&root), vec!["alpha.dev".to_string(), "work".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_config_copies_settings_and_never_credentials() {
        let root = std::env::temp_dir().join(format!("kelpie-copy-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src_claude = root.join("src-claude");
        let dst_claude = root.join("dst-claude");
        std::fs::create_dir_all(&src_claude).unwrap();
        std::fs::create_dir_all(&dst_claude).unwrap();
        std::fs::write(src_claude.join("settings.json"), r#"{"mcpServers":{"a":{}}}"#).unwrap();
        std::fs::write(src_claude.join("CLAUDE.md"), "# rules\n").unwrap();
        std::fs::write(src_claude.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"secret"}}"#).unwrap();
        assert_eq!(copy_config_from("claude", &src_claude, &dst_claude).unwrap(), 2);
        assert_eq!(std::fs::read_to_string(dst_claude.join("settings.json")).unwrap(), r#"{"mcpServers":{"a":{}}}"#);
        assert_eq!(std::fs::read_to_string(dst_claude.join("CLAUDE.md")).unwrap(), "# rules\n");
        assert!(!dst_claude.join(".credentials.json").exists(), "never copy credentials");

        let src_codex = root.join("src-codex");
        let dst_codex = root.join("dst-codex");
        std::fs::create_dir_all(&src_codex).unwrap();
        std::fs::create_dir_all(&dst_codex).unwrap();
        std::fs::write(src_codex.join("config.toml"), "model = \"gpt-5\"\ncli_auth_credentials_store = \"keyring\"\n").unwrap();
        std::fs::write(src_codex.join("auth.json"), r#"{"tokens":{"access_token":"secret"}}"#).unwrap();
        assert_eq!(copy_config_from("codex", &src_codex, &dst_codex).unwrap(), 1);
        let out = std::fs::read_to_string(dst_codex.join("config.toml")).unwrap();
        assert!(out.contains("cli_auth_credentials_store = \"file\""), "{out}");
        assert!(out.contains("model = \"gpt-5\""), "{out}");
        assert!(!dst_codex.join("auth.json").exists(), "never copy auth.json");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn syncs_claude_companion_mcp_servers_without_leaking_oauth_identity() {
        let root = std::env::temp_dir().join(format!("kelpie-claude-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join(".claude");
        let dst = root.join("acct-b");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        // Global `~/.claude.json` sits outside `~/.claude/`!
        std::fs::write(
            root.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"default@a.test"},"userID":"u-def","hasCompletedOnboarding":true,"mcpServers":{"github":{"command":"gh-mcp"}},"projects":{"D:/p":{"mcpServers":{"db":{"command":"pg"}},"history":["secret"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            dst.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"second@b.test"},"userID":"u-b"}"#,
        )
        .unwrap();

        assert!(sync_claude_companion_json(&src, &dst).unwrap());
        let merged = read_json(&dst.join(".claude.json")).unwrap();
        assert_eq!(merged["oauthAccount"]["emailAddress"].as_str(), Some("second@b.test"), "must preserve target oauthAccount");
        assert_eq!(merged["userID"].as_str(), Some("u-b"), "must preserve target userID");
        assert_eq!(merged["mcpServers"]["github"]["command"].as_str(), Some("gh-mcp"));
        assert_eq!(merged["projects"]["D:/p"]["mcpServers"]["db"]["command"].as_str(), Some("pg"));
        assert!(merged["projects"]["D:/p"].get("history").is_none(), "never copy conversation history");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_system_default_splices_oauth_fields_and_preserves_machine_keys() {
        let root = std::env::temp_dir().join(format!("kelpie-sysdef-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let def_claude = root.join(".claude");
        let acct_claude = root.join("acct-work");
        std::fs::create_dir_all(&def_claude).unwrap();
        std::fs::create_dir_all(&acct_claude).unwrap();

        std::fs::write(
            def_claude.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"old"},"coworkRemoteDevice":"machine-123"}"#,
        )
        .unwrap();
        std::fs::write(
            acct_claude.join(".credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"work-tok","subscriptionType":"max"},"organizationUuid":"org-work"}"#,
        )
        .unwrap();
        std::fs::write(
            acct_claude.join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"work@corp.test"}}"#,
        )
        .unwrap();

        let email = sync_system_default_blocking("claude", &acct_claude, &def_claude).unwrap();
        assert_eq!(email.as_deref(), Some("work@corp.test"));
        let creds = read_json(&def_claude.join(".credentials.json")).unwrap();
        assert_eq!(creds["claudeAiOauth"]["accessToken"].as_str(), Some("work-tok"));
        assert_eq!(creds["organizationUuid"].as_str(), Some("org-work"));
        assert_eq!(creds["coworkRemoteDevice"].as_str(), Some("machine-123"), "machine keys stay intact");
        let outer = read_json(&root.join(".claude.json")).unwrap();
        assert_eq!(outer["oauthAccount"]["emailAddress"].as_str(), Some("work@corp.test"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
