//! Swap-based account switching for agents that keep one machine-wide sign-in: Antigravity
//! (`agy`) in the OS credential store, Devin in `credentials.toml` (+ `devin.org_id` in
//! `config.json`). The sign-in of every account but the live one sits in a slot of the OS
//! credential store; switching captures the live credential into the owner's slot, writes the
//! target's in place and verifies the bytes. Credential bytes are never logged, returned or
//! part of an error. Nothing here ever kills a process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use sha2::Digest as _;

use crate::fs_ops::{err, CmdResult};

// ---------- stores ----------

/// The one machine-wide sign-in of an agent.
pub(crate) trait LiveStore: Send {
    fn read(&self) -> CmdResult<Option<Vec<u8>>>;
    fn write(&self, data: &[u8]) -> CmdResult<()>;
    fn clear(&self) -> CmdResult<()>;
}

/// The inactive sign-ins, one slot per account.
pub(crate) trait SlotStore: Send {
    fn get(&self, agent: &str, id: &str) -> CmdResult<Option<Vec<u8>>>;
    fn set(&self, agent: &str, id: &str, data: &[u8]) -> CmdResult<()>;
    fn delete(&self, agent: &str, id: &str) -> CmdResult<()>;
}

/// A live sign-in kept in a file (Devin's `credentials.toml`; both agents under the e2e hook).
pub(crate) struct FileLiveStore {
    path: PathBuf,
}

impl FileLiveStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl LiveStore for FileLiveStore {
    fn read(&self) -> CmdResult<Option<Vec<u8>>> {
        match std::fs::read(&self.path) {
            Ok(b) if !b.is_empty() => Ok(Some(b)),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(err(e)),
        }
    }

    fn write(&self, data: &[u8]) -> CmdResult<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        kelpie_proto::durable::write(&self.path, data).map_err(err)
    }

    fn clear(&self) -> CmdResult<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(e)),
        }
    }
}

/// agy's sign-in: the OS credential entry shared by the CLI, the app and the IDE.
/// Current agy (>= 1.5.x) stores its unified sign-in under `gemini:antigravity-unified`; older
/// releases used `gemini:antigravity`. We read unified first with legacy fallback, write unified
/// (mirroring legacy only when already present), and clear both so `agy login` never sees a stale
/// session and asks for manual logout.
struct AgyLiveStore;

fn agy_entry(account: &str) -> Result<keyring::Entry, keyring::Error> {
    #[cfg(target_os = "windows")]
    {
        let target = format!("gemini:{account}");
        keyring::Entry::new_with_target(&target, "gemini", account)
    }
    #[cfg(target_os = "macos")]
    {
        keyring::Entry::new("gemini", account)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = account;
        Err(keyring::Error::NoEntry)
    }
}

const AGY_UNIFIED_KEY: &str = "antigravity-unified";
const AGY_LEGACY_KEY: &str = "antigravity";
const GO_KEYRING_B64_PREFIX: &str = "go-keyring-base64:";

/// Unwraps `go-keyring-base64:<b64>` payloads written by `go-keyring` on macOS so JSON readers
/// (`parse_token`, `live_identity_ex`) always see raw JSON bytes, while preserving non-prefixed bytes as-is.
pub(crate) fn unwrap_go_keyring_bytes(raw: &[u8]) -> Vec<u8> {
    if let Ok(text) = std::str::from_utf8(raw) {
        let trimmed = text.trim();
        if let Some(b64) = trimmed.strip_prefix(GO_KEYRING_B64_PREFIX) {
            if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) {
                if !decoded.is_empty() {
                    return decoded;
                }
            }
        }
    }
    raw.to_vec()
}

/// Both file-fallback / split-token mirrors used by `agy` (>= 1.5.x / 1.6.x):
/// 1) `~/.gemini/antigravity-cli/antigravity-oauth-token`
/// 2) `~/.gemini/jetski-standalone-oauth-token` (Windows CredMan 2560-byte split-token heal file)
fn agy_mirror_files() -> [PathBuf; 2] {
    let gemini = crate::fs_ops::home().join(".gemini");
    [
        gemini.join("antigravity-cli").join("antigravity-oauth-token"),
        gemini.join("jetski-standalone-oauth-token"),
    ]
}

impl LiveStore for AgyLiveStore {
    fn read(&self) -> CmdResult<Option<Vec<u8>>> {
        for key in [AGY_UNIFIED_KEY, AGY_LEGACY_KEY] {
            let entry = agy_entry(key).map_err(|e| format!("the OS credential store is not reachable: {e}"))?;
            match entry.get_secret() {
                Ok(b) if !b.is_empty() => return Ok(Some(unwrap_go_keyring_bytes(&b))),
                Ok(_) | Err(keyring::Error::NoEntry) => continue,
                Err(e) => return Err(format!("could not read the Antigravity sign-in: {e}")),
            }
        }
        // Headless / fallback file mirrors used by agy when keyring is empty or split.
        for mirror in agy_mirror_files() {
            if mirror.is_file() {
                if let Ok(b) = std::fs::read(&mirror) {
                    if !b.is_empty() {
                        return Ok(Some(unwrap_go_keyring_bytes(&b)));
                    }
                }
            }
        }
        Ok(None)
    }

    fn write(&self, data: &[u8]) -> CmdResult<()> {
        let clean = unwrap_go_keyring_bytes(data);
        let unified = agy_entry(AGY_UNIFIED_KEY).map_err(|e| format!("the OS credential store is not reachable: {e}"))?;
        // On macOS, `go-keyring` expects `go-keyring-base64:` when existing secrets use it or when payload contains newlines/non-ASCII.
        #[cfg(target_os = "macos")]
        let keyring_payload: Vec<u8> = {
            let wrapped = format!("{GO_KEYRING_B64_PREFIX}{}", base64::engine::general_purpose::STANDARD.encode(&clean));
            wrapped.into_bytes()
        };
        #[cfg(not(target_os = "macos"))]
        let keyring_payload: Vec<u8> = clean.clone();

        unified.set_secret(&keyring_payload).map_err(|e| format!("could not write the Antigravity sign-in: {e}"))?;
        // Keep legacy entry in sync only if it already exists on this machine.
        if let Ok(legacy) = agy_entry(AGY_LEGACY_KEY) {
            if matches!(legacy.get_secret(), Ok(b) if !b.is_empty()) {
                let _ = legacy.set_secret(&keyring_payload);
            }
        }
        // Update any existing mirror/split-token files so `agy`'s `healSplitKeyringToken` never resurrects a stale account!
        for mirror in agy_mirror_files() {
            if mirror.is_file() {
                let _ = kelpie_proto::durable::write(&mirror, &clean);
            }
        }
        Ok(())
    }

    fn clear(&self) -> CmdResult<()> {
        for key in [AGY_UNIFIED_KEY, AGY_LEGACY_KEY] {
            let entry = agy_entry(key).map_err(|e| format!("the OS credential store is not reachable: {e}"))?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(format!("could not clear the Antigravity sign-in: {e}")),
            }
        }
        for mirror in agy_mirror_files() {
            if mirror.is_file() {
                let _ = std::fs::remove_file(mirror);
            }
        }
        Ok(())
    }
}

/// Slots in the OS credential store, namespaced by the data dir so an isolated test daemon's
/// accounts never collide with the user's.
pub(crate) struct KeyringSlots;

fn sha8(text: &str) -> String {
    let hash = sha2::Sha256::digest(text.as_bytes());
    hash.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

fn slot_name(agent: &str, id: &str) -> String {
    format!("kelpie-account:{}:{agent}/{id}", sha8(&kelpie_proto::data_dir().to_string_lossy()))
}

fn slot_entry(agent: &str, id: &str) -> CmdResult<keyring::Entry> {
    let name = slot_name(agent, id);
    #[cfg(target_os = "windows")]
    {
        keyring::Entry::new_with_target(&name, "Kelpie accounts", &name).map_err(|e| format!("the OS credential store is not reachable: {e}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        keyring::Entry::new("Kelpie accounts", &name).map_err(|e| format!("the OS credential store is not reachable: {e}"))
    }
}

impl SlotStore for KeyringSlots {
    fn get(&self, agent: &str, id: &str) -> CmdResult<Option<Vec<u8>>> {
        match slot_entry(agent, id)?.get_secret() {
            Ok(b) if !b.is_empty() => Ok(Some(b)),
            Ok(_) => Ok(None),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("could not read the account's stored sign-in: {e}")),
        }
    }

    fn set(&self, agent: &str, id: &str, data: &[u8]) -> CmdResult<()> {
        slot_entry(agent, id)?.set_secret(data).map_err(|e| format!("could not store the sign-in: {e}"))
    }

    fn delete(&self, agent: &str, id: &str) -> CmdResult<()> {
        match slot_entry(agent, id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("could not remove the stored sign-in: {e}")),
        }
    }
}

// ---------- the e2e hook ----------

/// With `KELPIE_E2E` and `KELPIE_ACCOUNTS_LIVE_DIR` set, both live stores are plain files under
/// that directory, so a real-app check can never reach the machine's real sign-ins.
pub(crate) fn live_hook_dir() -> Option<PathBuf> {
    std::env::var_os("KELPIE_E2E")
        .and(std::env::var_os("KELPIE_ACCOUNTS_LIVE_DIR"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn devin_credentials_path() -> PathBuf {
    if let Some(dir) = live_hook_dir() {
        return dir.join("devin").join("credentials.toml");
    }
    crate::usage::devin::credentials_file()
}

pub(crate) fn devin_config_path() -> PathBuf {
    if let Some(dir) = live_hook_dir() {
        return dir.join("devin").join("config.json");
    }
    crate::usage::devin::config_file()
}

pub(crate) fn live_store(agent: &str) -> Box<dyn LiveStore> {
    if agent == "devin" {
        return Box::new(FileLiveStore::new(devin_credentials_path()));
    }
    if let Some(dir) = live_hook_dir() {
        return Box::new(FileLiveStore::new(dir.join("agy").join("token")));
    }
    Box::new(AgyLiveStore)
}

pub(crate) fn slot_store() -> Box<dyn SlotStore> {
    Box::new(KeyringSlots)
}

// ---------- ownership ----------

/// Which account the machine-wide sign-in belongs to. A missing `live.json` means Kelpie never
/// switched this agent: the sign-in that is there is the default account's.
#[derive(PartialEq, Debug, Clone)]
pub(crate) enum Owner {
    Default,
    Account(String),
    /// An account was removed while it owned the live sign-in: what is there belongs to nobody.
    Nobody,
}

impl Owner {
    fn slot_id(&self) -> String {
        match self {
            Owner::Default => "default".to_string(),
            Owner::Account(id) => id.clone(),
            Owner::Nobody => String::new(),
        }
    }
}

fn owner_file(root: &Path, agent: &str) -> PathBuf {
    root.join(agent).join("live.json")
}

fn parse_owner_value(v: Option<&Value>) -> Option<Owner> {
    match v {
        Some(Value::String(s)) if s == "default" => Some(Owner::Default),
        Some(Value::String(s)) if !s.is_empty() => Some(Owner::Account(s.clone())),
        Some(Value::Null) => Some(Owner::Nobody),
        _ => None,
    }
}

fn owner_to_value(owner: &Owner) -> Value {
    match owner {
        Owner::Default => Value::String("default".into()),
        Owner::Account(id) => Value::String(id.clone()),
        Owner::Nobody => Value::Null,
    }
}

pub(crate) fn read_owner(root: &Path, agent: &str) -> CmdResult<Owner> {
    let text = match std::fs::read_to_string(owner_file(root, agent)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Owner::Default),
        Err(e) => return Err(format!("could not read the account state: {e}")),
    };
    let parsed = serde_json::from_str::<Value>(&text).ok();
    parse_owner_value(parsed.as_ref().and_then(|v| v.get("owner")))
        .ok_or_else(|| "the account state is not readable, so nothing was switched".into())
}

fn read_previous_owner(root: &Path, agent: &str) -> Option<Owner> {
    let text = std::fs::read_to_string(owner_file(root, agent)).ok()?;
    let parsed = serde_json::from_str::<Value>(&text).ok()?;
    parse_owner_value(parsed.get("previous_owner"))
}

fn write_owner(root: &Path, agent: &str, owner: &Owner) -> CmdResult<()> {
    write_owner_state(root, agent, owner, None)
}

fn write_owner_state(root: &Path, agent: &str, owner: &Owner, previous: Option<&Owner>) -> CmdResult<()> {
    let file = owner_file(root, agent);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    let mut obj = serde_json::Map::new();
    obj.insert("owner".into(), owner_to_value(owner));
    if let Some(prev) = previous {
        obj.insert("previous_owner".into(), owner_to_value(prev));
    }
    kelpie_proto::durable::write(&file, serde_json::to_string(&Value::Object(obj)).unwrap_or_default().as_bytes()).map_err(err)
}

/// Per-owner metadata (`email`, `plan`, `org_id` — never a secret), kept in the account's folder.
pub(crate) fn meta_path(root: &Path, agent: &str, owner: &Owner) -> PathBuf {
    root.join(agent).join(owner.slot_id()).join("account.json")
}

pub(crate) fn read_meta(root: &Path, agent: &str, owner: &Owner) -> Value {
    std::fs::read_to_string(meta_path(root, agent, owner))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

pub(crate) fn write_meta(root: &Path, agent: &str, owner: &Owner, patch: impl FnOnce(&mut serde_json::Map<String, Value>)) -> CmdResult<()> {
    if matches!(owner, Owner::Nobody) {
        return Ok(());
    }
    let file = meta_path(root, agent, owner);
    let mut obj = read_meta(root, agent, owner).as_object().cloned().unwrap_or_default();
    patch(&mut obj);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(err)?;
    }
    kelpie_proto::durable::write(&file, serde_json::to_string(&Value::Object(obj)).unwrap_or_default().as_bytes()).map_err(err)
}

// ---------- the switch ----------

pub(crate) fn lock_for(agent: &str) -> parking_lot::MutexGuard<'static, ()> {
    static LOCKS: Mutex<Option<HashMap<String, &'static Mutex<()>>>> = Mutex::new(None);
    let lock = {
        let mut locks = LOCKS.lock();
        *locks.get_or_insert_with(HashMap::new).entry(agent.to_string()).or_insert_with(|| Box::leak(Box::new(Mutex::new(()))))
    };
    lock.lock()
}

// Informational count of running agy / Antigravity processes. Switching and sign-in are never
// hard-blocked by this: the UI uses it only to note that already-running sessions keep their
// in-memory token until restarted.
#[cfg(test)]
thread_local! {
    static AGY_RUNNING_OVERRIDE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn agy_running_count() -> usize {
    #[cfg(test)]
    if let Some(v) = AGY_RUNNING_OVERRIDE.with(|c| c.get()) {
        return v;
    }
    use sysinfo::{ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    sys.processes()
        .values()
        .filter(|p| matches!(p.name().to_string_lossy().to_lowercase().as_str(), "agy" | "agy.exe" | "antigravity" | "antigravity.exe"))
        .count()
}

/// Result of activating a swap account.
#[derive(Serialize, Default, Debug, Clone, PartialEq)]
pub struct ActivateReport {
    pub switched: bool,
    pub running_processes: usize,
}

/// `devin.org_id` in a `config.json` text.
fn org_id_in(config: &Path) -> Option<String> {
    let text = std::fs::read_to_string(config).ok()?;
    serde_json::from_str::<Value>(&text).ok()?["devin"]["org_id"].as_str().filter(|o| !o.is_empty()).map(str::to_string)
}

fn jwt_email(token: &str) -> Option<String> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims["email"].as_str().filter(|e| !e.is_empty()).map(str::to_string)
}

fn same_email(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

pub(crate) fn known_email_of(meta: &Value) -> Option<String> {
    meta["last_known_email"]
        .as_str()
        .or_else(|| meta["email"].as_str())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_string)
}

/// Non-secret identity (`email`, `plan`) read in-memory from a credential blob.
/// Set `allow_live_cli` only when `bytes` came from the machine-wide live store (never for an
/// inactive slot, because the CLI status command inspects the live sign-in).
pub(crate) fn live_identity_ex(agent: &str, bytes: &[u8], allow_live_cli: bool) -> (Option<String>, Option<String>) {
    let clean = if agent == "agy" { unwrap_go_keyring_bytes(bytes) } else { bytes.to_vec() };
    let bytes = clean.as_slice();
    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
        let email = v["id_token_email"]
            .as_str()
            .or_else(|| v["email"].as_str())
            .or_else(|| v["account_email"].as_str())
            .or_else(|| v["account"]["email"].as_str())
            .or_else(|| v["user"]["email"].as_str())
            .or_else(|| v["token"]["email"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| v["id_token"].as_str().and_then(jwt_email))
            .or_else(|| v["token"]["id_token"].as_str().and_then(jwt_email))
            .or_else(|| v["tokens"]["id_token"].as_str().and_then(jwt_email));
        let plan = v["plan"]
            .as_str()
            .or_else(|| v["tier"].as_str())
            .or_else(|| v["subscription_tier"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if email.is_some() || plan.is_some() {
            return (email, plan);
        }
    }
    if allow_live_cli {
        if agent == "devin" {
            return devin_auth_status(bytes).unwrap_or((None, None));
        }
        if agent == "agy" {
            if let Some(email) = agy_auth_status(bytes) {
                return (Some(email), None);
            }
        }
    }
    (None, None)
}

/// Non-secret identity (`email`, `plan`) read in-memory from the live swap credential.
/// Never logs or returns raw credential bytes.
pub(crate) fn live_identity(agent: &str, bytes: &[u8]) -> (Option<String>, Option<String>) {
    live_identity_ex(agent, bytes, true)
}

fn record_identity(root: &Path, agent: &str, owner: &Owner, email: Option<&str>, plan: Option<&str>, devin_config: Option<&Path>) -> CmdResult<()> {
    let org = devin_config.and_then(org_id_in);
    if email.is_none() && plan.is_none() && org.is_none() {
        return Ok(());
    }
    write_meta(root, agent, owner, |m| {
        if let Some(e) = email {
            m.insert("email".into(), Value::String(e.to_string()));
            m.insert("last_known_email".into(), Value::String(e.to_string()));
        }
        if let Some(p) = plan {
            m.insert("plan".into(), Value::String(p.to_string()));
        }
        if let Some(o) = org {
            m.insert("org_id".into(), Value::String(o));
        }
    })
}

/// Reads the live sign-in into the owner's slot (a sign-in made outside Kelpie counts as the
/// owner's unless the email changed while the previous owner still has a stored backup).
/// Devin: the organization goes into the owner's metadata too. Returns the captured bytes for
/// a possible rollback.
fn capture(root: &Path, agent: &str, owner: &Owner, devin_config: Option<&Path>, live: &dyn LiveStore, slots: &dyn SlotStore) -> CmdResult<Option<Vec<u8>>> {
    let cur = live.read()?;
    if let Some(bytes) = cur.as_deref() {
        if !matches!(owner, Owner::Nobody) {
            let (live_email, live_plan) = live_identity(agent, bytes);
            let existing_backup = slots.get(agent, &owner.slot_id())?.is_some();
            let recorded_email = known_email_of(&read_meta(root, agent, owner));
            if existing_backup {
                if let (Some(live_e), Some(rec_e)) = (live_email.as_deref(), recorded_email.as_deref()) {
                    if !same_email(live_e, rec_e) {
                        return Err(format!(
                            "The live {agent} sign-in changed to {live_e} outside Kelpie (the current slot belongs to {rec_e}). Save it as a new account or update the slot in Accounts before switching."
                        ));
                    }
                }
            }
            slots.set(agent, &owner.slot_id(), bytes)?;
            record_identity(root, agent, owner, live_email.as_deref(), live_plan.as_deref(), devin_config)?;
        }
    }
    Ok(cur)
}

/// Writes the target metadata's `org_id` into the live `config.json`, keeping every other key,
/// comment and the order (the concrete-syntax-tree editor), and only when it changes.
fn devin_apply_org_id(root: &Path, agent: &str, owner: &Owner, config: &Path) -> CmdResult<()> {
    let Some(org) = read_meta(root, agent, owner)["org_id"].as_str().map(str::to_string) else { return Ok(()) };
    let text = std::fs::read_to_string(config).unwrap_or_default();
    let new = crate::agent_config::formats::json_set(&text, &["devin"], "org_id", &Value::String(org)).map_err(|e| format!("Devin config.json: {e}"))?;
    if new != text {
        if let Some(dir) = config.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        kelpie_proto::durable::write(config, new.as_bytes()).map_err(err)?;
    }
    Ok(())
}

fn sha256(data: &Option<Vec<u8>>) -> Option<String> {
    data.as_ref().map(|b| sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect())
}

/// `target`: the account id, `None` = the default sign-in. Steps: capture the live credential
/// into the owner's slot, write the target's (an empty slot leaves the agent signed out),
/// verify the bytes and roll back on a mismatch, then record the owner. `devin_config` is
/// `Some` for Devin (its `org_id` moves with the account). Never refuses solely because `agy` is
/// running: already-running processes hold their own token in memory and new sessions use the
/// switched slot immediately.
pub(crate) fn activate_with(root: &Path, agent: &str, target: Option<&str>, devin_config: Option<&Path>, live: &dyn LiveStore, slots: &dyn SlotStore) -> CmdResult<ActivateReport> {
    let _lock = lock_for(agent);
    let owner = read_owner(root, agent)?;
    let target_owner = target.filter(|s| !s.is_empty() && *s != "default").map(|id| Owner::Account(id.to_string())).unwrap_or(Owner::Default);
    let running_processes = if agent == "agy" { agy_running_count() } else { 0 };
    if owner == target_owner {
        return Ok(ActivateReport { switched: false, running_processes });
    }
    let captured = capture(root, agent, &owner, devin_config, live, slots)?;
    let incoming = slots.get(agent, &target_owner.slot_id())?;
    // What config.json was before the switch, so a failure can put it back too.
    let config_backup = devin_config.map(|c| (c.exists(), std::fs::read_to_string(c).ok()));
    match &incoming {
        Some(bytes) => live.write(bytes)?,
        None => live.clear()?,
    }
    // The live store is written: everything from here rolls back on failure, and the owner
    // is recorded only on full success.
    let finish = (|| -> CmdResult<()> {
        if let Some(config) = devin_config {
            devin_apply_org_id(root, agent, &target_owner, config)?;
        }
        if sha256(&live.read()?) != sha256(&incoming.as_ref().map(|b| if agent == "agy" { unwrap_go_keyring_bytes(b) } else { b.clone() })) {
            return Err("the sign-in did not change over cleanly, so it was left as it was".into());
        }
        write_owner(root, agent, &target_owner)
    })();
    if let Err(e) = finish {
        // Roll back: the machine keeps the sign-in and the config it had.
        match &captured {
            Some(bytes) => {
                let _ = live.write(bytes);
            }
            None => {
                let _ = live.clear();
            }
        }
        if let (Some(config), Some((existed, text))) = (devin_config, config_backup) {
            match (existed, text) {
                (true, Some(text)) => {
                    let _ = kelpie_proto::durable::write(config, text.as_bytes());
                }
                (false, _) => {
                    let _ = std::fs::remove_file(config);
                }
                (true, None) => {}
            }
        }
        return Err(e);
    }
    // When `agy 1.6+` switches global accounts and no interactive `agy` session is currently open,
    // ask any idle background `agy server` daemon to restart in the background so the next `agy`
    // launch does not attach to a server still holding the previous account's token in RAM.
    if agent == "agy" && running_processes == 0 && !cfg!(test) && live_hook_dir().is_none() {
        std::thread::spawn(restart_idle_agy_server);
    }
    Ok(ActivateReport { switched: true, running_processes })
}

fn restart_idle_agy_server() {
    let mut cmd = std::process::Command::new("agy");
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .args(["server", "restart"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Ok(mut child) = cmd.spawn() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Snapshots the current live sign-in safely into its owner's slot (preserving its refresh token:
/// never runs `agy logout` or `devin auth logout`), remembers `previous_owner` so cancelling or
/// non-activating sign-ins restore the previous account automatically, and clears ONLY the local
/// live entry so `agy login` / `devin auth login` starts fresh without requiring manual logout.
pub(crate) fn prepare_sign_in_with(root: &Path, agent: &str, target: Option<&str>, devin_config: Option<&Path>, live: &dyn LiveStore, slots: &dyn SlotStore) -> CmdResult<()> {
    let _lock = lock_for(agent);
    let owner = read_owner(root, agent)?;
    let target_owner = target.filter(|s| !s.is_empty() && *s != "default").map(|id| Owner::Account(id.to_string())).unwrap_or(Owner::Default);
    capture(root, agent, &owner, devin_config, live, slots)?;
    live.clear()?;
    let prev = if owner != target_owner && !matches!(owner, Owner::Nobody) {
        Some(&owner)
    } else {
        None
    };
    write_owner_state(root, agent, &target_owner, prev)
}

/// Finishes a sign-in started by [`prepare_sign_in_with`]: captures the newly authenticated live
/// credential into `target`'s slot and metadata, and when `activate` is false restores the
/// previous live owner automatically so adding an account never logs out or disrupts the active one.
/// Returns `Ok(true)` if a new sign-in was captured, `Ok(false)` if the live store is still empty.
pub(crate) fn complete_sign_in_with(
    root: &Path,
    agent: &str,
    target: Option<&str>,
    activate: bool,
    devin_config: Option<&Path>,
    live: &dyn LiveStore,
    slots: &dyn SlotStore,
) -> CmdResult<bool> {
    let _lock = lock_for(agent);
    let target_owner = target.filter(|s| !s.is_empty() && *s != "default").map(|id| Owner::Account(id.to_string())).unwrap_or(Owner::Default);
    let Some(bytes) = live.read()? else {
        return Ok(false);
    };
    let (live_email, live_plan) = live_identity(agent, &bytes);
    slots.set(agent, &target_owner.slot_id(), &bytes)?;
    record_identity(root, agent, &target_owner, live_email.as_deref(), live_plan.as_deref(), devin_config)?;
    let prev = read_previous_owner(root, agent);
    if !activate {
        if let Some(prev_owner) = prev.filter(|p| *p != target_owner && !matches!(p, Owner::Nobody)) {
            if let Some(prev_bytes) = slots.get(agent, &prev_owner.slot_id())? {
                live.write(&prev_bytes)?;
                if let Some(config) = devin_config {
                    let _ = devin_apply_org_id(root, agent, &prev_owner, config);
                }
                write_owner(root, agent, &prev_owner)?;
                return Ok(true);
            }
        }
    }
    write_owner(root, agent, &target_owner)?;
    Ok(true)
}

/// Cancels an unfinished sign-in prepared by [`prepare_sign_in_with`], restoring `previous_owner`
/// back into the live store so the user is never left signed out.
pub(crate) fn cancel_sign_in_with(
    root: &Path,
    agent: &str,
    target: Option<&str>,
    devin_config: Option<&Path>,
    live: &dyn LiveStore,
    slots: &dyn SlotStore,
) -> CmdResult<Option<String>> {
    let _lock = lock_for(agent);
    let target_owner = target.filter(|s| !s.is_empty() && *s != "default").map(|id| Owner::Account(id.to_string())).unwrap_or(Owner::Default);
    let current = read_owner(root, agent)?;
    let Some(prev_owner) = read_previous_owner(root, agent) else {
        return Ok(None);
    };
    if current != target_owner || matches!(prev_owner, Owner::Nobody) {
        return Ok(None);
    }
    // Only restore if the user did not finish signing in (live store is still empty).
    if live.read()?.is_some() {
        return Ok(None);
    }
    if let Some(prev_bytes) = slots.get(agent, &prev_owner.slot_id())? {
        live.write(&prev_bytes)?;
        if let Some(config) = devin_config {
            let _ = devin_apply_org_id(root, agent, &prev_owner, config);
        }
        write_owner(root, agent, &prev_owner)?;
        return Ok(Some(prev_owner.slot_id()));
    }
    Ok(None)
}

/// Reads the raw credential bytes for any swap account (`None` / `"default"` = default slot).
/// Returns `(bytes, is_live_owner)`. Never logs or returns bytes across IPC.
pub(crate) fn read_account_bytes(
    root: &Path,
    agent: &str,
    id: Option<&str>,
    live: &dyn LiveStore,
    slots: &dyn SlotStore,
) -> CmdResult<(Option<Vec<u8>>, bool)> {
    let target = id.filter(|s| !s.is_empty() && *s != "default").map(|s| Owner::Account(s.to_string())).unwrap_or(Owner::Default);
    let owner = read_owner(root, agent).unwrap_or(Owner::Nobody);
    if owner == target {
        return Ok((live.read()?, true));
    }
    Ok((slots.get(agent, &target.slot_id())?, false))
}

/// Temporarily places `target`'s credential in the live store while running `f`, captures any
/// refreshed bytes back into `target`'s slot ONLY when the identity still matches `target`, and
/// unconditionally restores the previous live store via an RAII guard.
#[allow(dead_code)]
pub(crate) fn with_borrowed_live<T, F>(
    root: &Path,
    agent: &str,
    id: Option<&str>,
    live: &dyn LiveStore,
    slots: &dyn SlotStore,
    f: F,
) -> CmdResult<T>
where
    F: FnOnce() -> T,
{
    let _lock = lock_for(agent);
    let target = id.filter(|s| !s.is_empty() && *s != "default").map(|s| Owner::Account(s.to_string())).unwrap_or(Owner::Default);
    let owner = read_owner(root, agent)?;
    if owner == target {
        let out = f();
        // Keep the live owner's backup slot up to date if the CLI refreshed the token.
        if let Ok(Some(fresh)) = live.read() {
            let (e, p) = live_identity(agent, &fresh);
            let _ = slots.set(agent, &target.slot_id(), &fresh);
            let _ = record_identity(root, agent, &target, e.as_deref(), p.as_deref(), None);
        }
        return Ok(out);
    }
    let Some(target_bytes) = slots.get(agent, &target.slot_id())? else {
        return Err("not signed in".into());
    };
    let prev_live = live.read()?;

    struct RestoreGuard<'a> {
        live: &'a dyn LiveStore,
        prev: Option<Vec<u8>>,
        restored: bool,
    }
    impl<'a> RestoreGuard<'a> {
        fn restore_now(&mut self) {
            if self.restored {
                return;
            }
            self.restored = true;
            match &self.prev {
                Some(b) => {
                    let _ = self.live.write(b);
                }
                None => {
                    let _ = self.live.clear();
                }
            }
        }
    }
    impl Drop for RestoreGuard<'_> {
        fn drop(&mut self) {
            self.restore_now();
        }
    }

    let mut guard = RestoreGuard { live, prev: prev_live, restored: false };
    live.write(&target_bytes)?;
    let out = f();
    // Save any freshly refreshed token from the live store back into the inactive account's slot
    // BEFORE restoring the previous live account — ONLY when identity does not conflict!
    if let Ok(Some(fresh)) = live.read() {
        let (e, p) = live_identity_ex(agent, &fresh, false);
        let expected = known_email_of(&read_meta(root, agent, &target)).or_else(|| live_identity_ex(agent, &target_bytes, false).0);
        let conflict = match (expected.as_deref(), e.as_deref()) {
            (Some(exp), Some(got)) => !same_email(exp, got),
            _ => false,
        };
        if !conflict {
            if fresh != target_bytes {
                let _ = slots.set(agent, &target.slot_id(), &fresh);
            }
            let _ = record_identity(root, agent, &target, e.as_deref(), p.as_deref(), None);
        }
    }
    guard.restore_now();
    Ok(out)
}

/// Removing the account that owns the live sign-in: switch to the default when it has a slot,
/// else the owner becomes nobody (the live sign-in is left in place). The account's slot is
/// deleted either way.
pub(crate) fn remove_live_owner_with(root: &Path, agent: &str, id: &str, devin_config: Option<&Path>, live: &dyn LiveStore, slots: &dyn SlotStore) -> CmdResult<()> {
    {
        let _lock = lock_for(agent);
        slots.delete(agent, id)?;
        if read_owner(root, agent)? != Owner::Account(id.to_string()) {
            return Ok(());
        }
        if slots.get(agent, "default")?.is_none() {
            return write_owner(root, agent, &Owner::Nobody);
        }
        // The owner is nobody before the default is activated: capture must not write the
        // live credential back into the slot just deleted.
        write_owner(root, agent, &Owner::Nobody)?;
    }
    activate_with(root, agent, None, devin_config, live, slots).map(|_| ())
}

// ---------- out-of-band CLI sign-in detection ----------

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CliChangeReport {
    /// "ok" | "matched_existing" | "new_email"
    pub status: String,
    pub live_email: Option<String>,
    pub live_plan: Option<String>,
    pub owner_id: Option<String>,
    pub owner_email: Option<String>,
    pub matched_id: Option<String>,
}

/// Checks whether the machine-wide sign-in for a swap agent changed outside Kelpie.
/// Records `last_known_email` the first time a live owner's email is observed.
pub(crate) fn detect_cli_change_with(root: &Path, agent: &str, known_ids: &[String], live: &dyn LiveStore) -> CmdResult<CliChangeReport> {
    let owner = read_owner(root, agent)?;
    let owner_id = match &owner {
        Owner::Default => Some("default".to_string()),
        Owner::Account(id) => Some(id.clone()),
        Owner::Nobody => None,
    };
    let owner_email = if matches!(owner, Owner::Nobody) { None } else { known_email_of(&read_meta(root, agent, &owner)) };
    let Some(bytes) = live.read()? else {
        return Ok(CliChangeReport { status: "ok".into(), live_email: None, live_plan: None, owner_id, owner_email, matched_id: None });
    };
    let (live_email, live_plan) = live_identity(agent, &bytes);
    let Some(live_e) = live_email.clone() else {
        return Ok(CliChangeReport { status: "ok".into(), live_email: None, live_plan, owner_id, owner_email, matched_id: None });
    };
    if !matches!(owner, Owner::Nobody) {
        if owner_email.is_none() {
            let _ = record_identity(root, agent, &owner, Some(&live_e), live_plan.as_deref(), None);
            return Ok(CliChangeReport { status: "ok".into(), live_email: Some(live_e.clone()), live_plan, owner_id, owner_email: Some(live_e), matched_id: None });
        }
        if owner_email.as_deref().is_some_and(|e| same_email(e, &live_e)) {
            if read_meta(root, agent, &owner)["last_known_email"].as_str().is_none() {
                let _ = record_identity(root, agent, &owner, Some(&live_e), live_plan.as_deref(), None);
            }
            return Ok(CliChangeReport { status: "ok".into(), live_email: Some(live_e), live_plan, owner_id, owner_email, matched_id: None });
        }
    }
    // Live email differs from the recorded owner (or owner is Nobody): check if it matches another managed slot.
    let mut candidates: Vec<Owner> = vec![Owner::Default];
    for id in known_ids {
        if !id.is_empty() && id != "default" {
            candidates.push(Owner::Account(id.clone()));
        }
    }
    for cand in candidates {
        if cand == owner {
            continue;
        }
        if known_email_of(&read_meta(root, agent, &cand)).as_deref().is_some_and(|e| same_email(e, &live_e)) {
            return Ok(CliChangeReport {
                status: "matched_existing".into(),
                live_email: Some(live_e),
                live_plan,
                owner_id,
                owner_email,
                matched_id: Some(cand.slot_id()),
            });
        }
    }
    Ok(CliChangeReport { status: "new_email".into(), live_email: Some(live_e), live_plan, owner_id, owner_email, matched_id: None })
}

/// Adopts a live swap credential changed outside Kelpie without overwriting the previous owner's slot
/// (for `"match"` / `"new"`), or intentionally overwrites the current owner's slot (`"update"`).
pub(crate) fn adopt_live_with(
    root: &Path,
    agent: &str,
    mode: &str,
    target_id: Option<&str>,
    devin_config: Option<&Path>,
    live: &dyn LiveStore,
    slots: &dyn SlotStore,
) -> CmdResult<()> {
    let _lock = lock_for(agent);
    let Some(bytes) = live.read()? else {
        return Err("No live sign-in found for this agent.".into());
    };
    let (live_email, live_plan) = live_identity(agent, &bytes);
    let target_owner = match mode {
        "match" => match target_id.filter(|s| !s.is_empty() && *s != "default") {
            Some(id) => Owner::Account(id.to_string()),
            None => Owner::Default,
        },
        "new" => {
            let id = target_id.filter(|s| !s.is_empty() && *s != "default").ok_or_else(|| "target account id is required".to_string())?;
            Owner::Account(id.to_string())
        }
        "update" => match read_owner(root, agent)? {
            Owner::Nobody => Owner::Default,
            o => o,
        },
        _ => return Err(format!("unknown adopt mode: {mode}")),
    };
    slots.set(agent, &target_owner.slot_id(), &bytes)?;
    record_identity(root, agent, &target_owner, live_email.as_deref(), live_plan.as_deref(), devin_config)?;
    write_owner(root, agent, &target_owner)
}

// ---------- devin auth status ----------

/// `Email:` / `Plan:` of `devin auth status --process-model in-process`, run at most once per
/// credential change (the settings page polls every few seconds). Never under the e2e hook:
/// the real CLI would read the real sign-in, not the fixture's.
pub(crate) fn devin_auth_status(credential: &[u8]) -> Option<(Option<String>, Option<String>)> {
    if live_hook_dir().is_some() {
        return None;
    }
    let hash = sha2::Sha256::digest(credential).iter().map(|x| format!("{x:02x}")).collect::<String>();
    static CACHE: Mutex<Option<(String, Option<(Option<String>, Option<String>)>)>> = Mutex::new(None);
    if let Some((h, cached)) = &*CACHE.lock() {
        if h == &hash {
            return cached.clone();
        }
    }
    let out = run_devin_status();
    let parsed = out.map(|text| parse_devin_status(&text));
    *CACHE.lock() = Some((hash, parsed.clone()));
    parsed
}

pub(crate) fn parse_devin_status(text: &str) -> (Option<String>, Option<String>) {
    let pick = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string));
    (pick("Email:"), pick("Plan:"))
}

/// Parses `"Signed in as user@example.com (Google OAuth)."` from `agy login --status`.
pub(crate) fn parse_agy_status(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Signed in as ") {
            let email = rest.split_whitespace().next().map(|s| s.trim_end_matches('.'))?;
            if email.contains('@') {
                return Some(email.to_string());
            }
        }
    }
    None
}

/// Cached email from `agy login --status` (run at most once per credential hash when the live
/// blob does not expose an email field directly). Skipped under the e2e hook or unit tests.
fn agy_auth_status(credential: &[u8]) -> Option<String> {
    if cfg!(test) || live_hook_dir().is_some() {
        return None;
    }
    let hash = sha2::Sha256::digest(credential).iter().map(|x| format!("{x:02x}")).collect::<String>();
    static CACHE: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);
    if let Some((h, cached)) = &*CACHE.lock() {
        if h == &hash {
            return cached.clone();
        }
    }
    let out = run_agy_status();
    let parsed = out.as_deref().and_then(parse_agy_status);
    *CACHE.lock() = Some((hash, parsed.clone()));
    parsed
}

fn run_agy_status() -> Option<String> {
    let mut cmd = std::process::Command::new("agy");
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .args(["login", "--status"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .stdin(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut buf = String::new();
                use std::io::Read as _;
                child.stdout.take()?.read_to_string(&mut buf).ok()?;
                return Some(buf);
            }
            Ok(Some(_)) => return None,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                return None;
            }
            Err(_) => return None,
        }
    }
}

fn run_devin_status() -> Option<String> {
    let mut cmd = std::process::Command::new("devin");
    cmd.args(["auth", "status", "--process-model", "in-process"]);
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).stdin(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let mut buf = String::new();
                use std::io::Read as _;
                child.stdout.take()?.read_to_string(&mut buf).ok()?;
                return Some(buf);
            }
            Ok(Some(_)) => return None,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(100)),
            Ok(None) => {
                let _ = child.kill();
                return None;
            }
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// In-memory live and slot stores: a switch round trip without the OS credential store.
    #[derive(Default)]
    pub(crate) struct MemStore {
        pub live_data: Mutex<Option<Vec<u8>>>,
        pub slots: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl LiveStore for MemStore {
        fn read(&self) -> CmdResult<Option<Vec<u8>>> {
            Ok(self.live_data.lock().clone())
        }
        fn write(&self, data: &[u8]) -> CmdResult<()> {
            *self.live_data.lock() = Some(data.to_vec());
            Ok(())
        }
        fn clear(&self) -> CmdResult<()> {
            *self.live_data.lock() = None;
            Ok(())
        }
    }

    impl SlotStore for MemStore {
        fn get(&self, _agent: &str, id: &str) -> CmdResult<Option<Vec<u8>>> {
            Ok(self.slots.lock().get(id).cloned())
        }
        fn set(&self, _agent: &str, id: &str, data: &[u8]) -> CmdResult<()> {
            self.slots.lock().insert(id.to_string(), data.to_vec());
            Ok(())
        }
        fn delete(&self, _agent: &str, id: &str) -> CmdResult<()> {
            self.slots.lock().remove(id);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::MemStore;
    use super::*;

    /// Swap state in a temp root: owner files, slots and the live credential, all thrown away.
    struct Fixture {
        root: PathBuf,
        store: MemStore,
    }

    impl Fixture {
        fn new() -> Fixture {
            // A counter, not the clock: macOS clocks tick in microseconds, so parallel tests
            // could share a root (and its live.json).
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("kelpie-swap-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            AGY_RUNNING_OVERRIDE.with(|c| c.set(Some(0)));
            Fixture { root, store: MemStore::default() }
        }

        fn activate(&self, agent: &str, target: Option<&str>, devin_config: Option<&Path>) -> CmdResult<ActivateReport> {
            activate_with(&self.root, agent, target, devin_config, &self.store, &self.store)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn a_round_trip_restores_each_credential_byte_for_byte() {
        let f = Fixture::new();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("agy", Some("a"), None).unwrap();
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-A".to_vec()));
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("a".into()));
        // a refreshes (the bytes change), then b takes over: a's new bytes land in a's slot.
        *f.store.live_data.lock() = Some(b"cred-A2".to_vec());
        f.store.slots.lock().insert("b".into(), b"cred-B".to_vec());
        f.activate("agy", Some("b"), None).unwrap();
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-B".to_vec()));
        assert_eq!(f.store.slots.lock().get("a").cloned(), Some(b"cred-A2".to_vec()));
        // And back, byte for byte.
        f.activate("agy", Some("a"), None).unwrap();
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-A2".to_vec()));
        assert_eq!(f.store.slots.lock().get("b").cloned(), Some(b"cred-B".to_vec()));
    }

    #[test]
    fn a_sign_in_made_outside_kelpie_is_captured_for_the_owner() {
        let f = Fixture::new();
        // The live sign-in of the default account (never switched: owner file missing for this agent).
        *f.store.live_data.lock() = Some(b"cred-outside".to_vec());
        f.activate("devin", Some("a"), None).unwrap();
        assert_eq!(f.store.slots.lock().get("default").cloned(), Some(b"cred-outside".to_vec()));
        // Back to default: the outside sign-in is restored.
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("devin", Some("a"), None).unwrap();
        f.activate("devin", None, None).unwrap();
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-outside".to_vec()));
    }

    #[test]
    fn an_empty_target_slot_leaves_the_agent_signed_out() {
        let f = Fixture::new();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("agy", Some("a"), None).unwrap();
        f.activate("agy", Some("empty"), None).unwrap();
        assert_eq!(*f.store.live_data.lock(), None);
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("empty".into()));
    }

    #[test]
    fn switching_to_the_current_owner_writes_nothing() {
        let f = Fixture::new();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("agy", Some("a"), None).unwrap();
        let before = f.store.slots.lock().clone();
        f.activate("agy", Some("a"), None).unwrap();
        assert_eq!(f.store.slots.lock().clone(), before);
    }

    #[test]
    fn prepare_sign_in_leaves_the_live_store_empty_and_the_target_owner() {
        let f = Fixture::new();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("agy", Some("a"), None).unwrap();
        prepare_sign_in_with(&f.root, "agy", Some("a"), None, &f.store, &f.store).unwrap();
        assert_eq!(*f.store.live_data.lock(), None);
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("a".into()));
        // The previous sign-in survives in the slot, until the new login overwrites it.
        assert_eq!(f.store.slots.lock().get("a").cloned(), Some(b"cred-A".to_vec()));
    }

    #[test]
    fn removing_the_live_owner_switches_to_a_default_or_to_nobody() {
        let f = Fixture::new();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.activate("agy", Some("a"), None).unwrap();
        // No default slot: owner becomes nobody, the sign-in stays.
        remove_live_owner_with(&f.root, "agy", "a", None, &f.store, &f.store).unwrap();
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Nobody);
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-A".to_vec()));
        assert!(f.store.slots.lock().get("a").is_none(), "the slot is gone with the account");

        let g = Fixture::new();
        g.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        g.store.slots.lock().insert("default".into(), b"cred-D".to_vec());
        g.activate("agy", Some("a"), None).unwrap();
        remove_live_owner_with(&g.root, "agy", "a", None, &g.store, &g.store).unwrap();
        assert_eq!(read_owner(&g.root, "agy").unwrap(), Owner::Default);
        assert_eq!(*g.store.live_data.lock(), Some(b"cred-D".to_vec()));
        assert!(g.store.slots.lock().get("a").is_none(), "capture must not write back into the deleted slot");
    }

    #[test]
    fn devin_org_id_is_swapped_and_other_config_keys_survive() {
        let f = Fixture::new();
        let config = f.root.join("config.json");
        std::fs::write(&config, "{
  \"other\": true,
  \"devin\": {
    \"org_id\": \"org-a\"
  }
}
").unwrap();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        // A sign-in Kelpie never managed (owner file missing = the default account).
        *f.store.live_data.lock() = Some(b"seed".to_vec());
        f.activate("devin", Some("a"), Some(&config)).unwrap();
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-A".to_vec()));
        // …its credential went into the default slot, its org into the default's metadata.
        assert_eq!(f.store.slots.lock().get("default").cloned(), Some(b"seed".to_vec()));
        assert_eq!(read_meta(&f.root, "devin", &Owner::Default)["org_id"].as_str(), Some("org-a"));
        // a has no org of its own yet: the config is untouched.
        assert!(std::fs::read_to_string(&config).unwrap().contains("\"org_id\": \"org-a\""));
        // b has its own org: switching to it captures a's org and applies b's.
        write_meta(&f.root, "devin", &Owner::Account("b".into()), |m| {
            m.insert("org_id".into(), Value::String("org-b".into()));
        })
        .unwrap();
        f.store.slots.lock().insert("b".into(), b"cred-B".to_vec());
        f.activate("devin", Some("b"), Some(&config)).unwrap();
        let cfg = std::fs::read_to_string(&config).unwrap();
        assert!(cfg.contains("\"org_id\": \"org-b\""), "{cfg}");
        assert!(cfg.contains("\"other\": true"), "{cfg}");
        assert_eq!(read_meta(&f.root, "devin", &Owner::Account("a".into()))["org_id"].as_str(), Some("org-a"));
        // Back to a: b's org is captured, a's org is restored.
        f.activate("devin", Some("a"), Some(&config)).unwrap();
        let cfg = std::fs::read_to_string(&config).unwrap();
        assert!(cfg.contains("\"org_id\": \"org-a\""), "{cfg}");
        assert_eq!(read_meta(&f.root, "devin", &Owner::Account("b".into()))["org_id"].as_str(), Some("org-b"));
    }

    #[test]
    fn missing_owner_file_means_the_default_account() {
        let f = Fixture::new();
        assert_eq!(read_owner(&f.root, "fresh-agent").unwrap(), Owner::Default);
    }

    #[test]
    fn a_corrupt_owner_file_is_an_error_not_the_default() {
        let f = Fixture::new();
        let file = f.root.join("devin").join("live.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{not json").unwrap();
        assert!(read_owner(&f.root, "devin").is_err());
        std::fs::write(&file, "{\"owner\": 42}").unwrap();
        assert!(read_owner(&f.root, "devin").is_err());
        // A failed state read never lets a switch capture into the default slot.
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        *f.store.live_data.lock() = Some(b"live".to_vec());
        assert!(f.activate("devin", Some("a"), None).is_err());
        assert!(f.store.slots.lock().get("default").is_none(), "nothing captured into default");
        assert_eq!(*f.store.live_data.lock(), Some(b"live".to_vec()), "live untouched");
    }

    #[test]
    fn a_failing_org_id_step_rolls_back_the_credential_the_config_and_the_owner() {
        let f = Fixture::new();
        // config.json as a directory: the org_id write fails after the live store changed.
        let config = f.root.join("config.json");
        std::fs::create_dir_all(&config).unwrap();
        write_meta(&f.root, "devin", &Owner::Account("a".into()), |m| {
            m.insert("org_id".into(), Value::String("org-a".into()));
        })
        .unwrap();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        *f.store.live_data.lock() = Some(b"seed".to_vec());
        assert!(f.activate("devin", Some("a"), Some(&config)).is_err());
        assert_eq!(*f.store.live_data.lock(), Some(b"seed".to_vec()), "the old sign-in is back");
        assert_eq!(read_owner(&f.root, "devin").unwrap(), Owner::Default, "the owner never moved");
        assert!(config.is_dir(), "the config path itself was not written over");
    }

    #[test]
    fn a_failing_org_id_step_restores_the_config_text() {
        let f = Fixture::new();
        // The org write itself works, so force the failure later: an unparseable config makes
        // json_set fail before any write — the text must be exactly what it was.
        let config = f.root.join("config.json");
        std::fs::write(&config, "not json at all").unwrap();
        write_meta(&f.root, "devin", &Owner::Account("a".into()), |m| {
            m.insert("org_id".into(), Value::String("org-a".into()));
        })
        .unwrap();
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        *f.store.live_data.lock() = Some(b"seed".to_vec());
        assert!(f.activate("devin", Some("a"), Some(&config)).is_err());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "not json at all");
        assert_eq!(*f.store.live_data.lock(), Some(b"seed".to_vec()));
        assert_eq!(read_owner(&f.root, "devin").unwrap(), Owner::Default);
    }

    #[test]
    fn devin_status_output_parses_email_and_plan() {
        let (email, plan) = parse_devin_status("Signed in\nEmail: u@x.y\nPlan: Core\n");
        assert_eq!((email.as_deref(), plan.as_deref()), (Some("u@x.y"), Some("Core")));
        assert_eq!(parse_devin_status("not signed in"), (None, None));
    }

    #[test]
    fn out_of_band_cli_email_change_never_overwrites_previous_owners_slot() {
        let f = Fixture::new();
        let cred_a = br#"{"email":"alice@example.com","token":"secret-a"}"#.to_vec();
        let cred_b = br#"{"email":"bob@example.com","token":"secret-b"}"#.to_vec();
        let cred_c = br#"{"email":"carol@example.com","token":"secret-c"}"#.to_vec();
        f.store.slots.lock().insert("a".into(), cred_a.clone());
        f.store.slots.lock().insert("b".into(), cred_b.clone());
        write_meta(&f.root, "agy", &Owner::Account("a".into()), |m| {
            m.insert("email".into(), Value::String("alice@example.com".into()));
            m.insert("last_known_email".into(), Value::String("alice@example.com".into()));
        })
        .unwrap();
        write_meta(&f.root, "agy", &Owner::Account("b".into()), |m| {
            m.insert("email".into(), Value::String("bob@example.com".into()));
            m.insert("last_known_email".into(), Value::String("bob@example.com".into()));
        })
        .unwrap();
        // Activate a (alice is now live, and a's backup stays in slot "a").
        f.activate("agy", Some("a"), None).unwrap();
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("a".into()));

        // User signs into carol@example.com directly through CLI outside Kelpie.
        *f.store.live_data.lock() = Some(cred_c.clone());

        // Attempting to switch to b must REFUSE rather than overwriting Alice's slot with Carol's token!
        let err = f.activate("agy", Some("b"), None).unwrap_err();
        assert!(err.contains("carol@example.com"), "{err}");
        assert!(err.contains("alice@example.com"), "{err}");
        assert!(!err.contains("secret-c"), "never expose credential bytes");
        assert_eq!(f.store.slots.lock().get("a").cloned(), Some(cred_a.clone()), "Alice's backup slot untouched");
        assert_eq!(*f.store.live_data.lock(), Some(cred_c.clone()), "Carol's live sign-in untouched");

        // Detection flags Carol as a new_email.
        let det = detect_cli_change_with(&f.root, "agy", &["a".into(), "b".into()], &f.store).unwrap();
        assert_eq!(det.status, "new_email");
        assert_eq!(det.live_email.as_deref(), Some("carol@example.com"));
        assert_eq!(det.owner_email.as_deref(), Some("alice@example.com"));
        assert_eq!(det.matched_id, None);

        // Adopting Carol as a new account saves Carol into slot "c" and leaves Alice's slot intact.
        adopt_live_with(&f.root, "agy", "new", Some("c"), None, &f.store, &f.store).unwrap();
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("c".into()));
        assert_eq!(f.store.slots.lock().get("a").cloned(), Some(cred_a.clone()));
        assert_eq!(f.store.slots.lock().get("c").cloned(), Some(cred_c.clone()));
        assert_eq!(read_meta(&f.root, "agy", &Owner::Account("c".into()))["last_known_email"].as_str(), Some("carol@example.com"));

        // Now user signs back into bob@example.com in CLI: detection matches existing slot "b".
        *f.store.live_data.lock() = Some(cred_b.clone());
        let det_b = detect_cli_change_with(&f.root, "agy", &["a".into(), "b".into(), "c".into()], &f.store).unwrap();
        assert_eq!(det_b.status, "matched_existing");
        assert_eq!(det_b.matched_id.as_deref(), Some("b"));

        // Adopting with mode="match" aligns pointer to "b" without overwriting "c".
        adopt_live_with(&f.root, "agy", "match", Some("b"), None, &f.store, &f.store).unwrap();
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Account("b".into()));
        assert_eq!(f.store.slots.lock().get("c").cloned(), Some(cred_c));
    }

    #[test]
    fn agy_live_identity_reads_id_token_email_and_nested_token() {
        let blob = br#"{"token":{"access_token":"ya29.x","refresh_token":"1//r"},"auth_method":"consumer","id_token_email":"dev@google.com"}"#;
        let (email, _plan) = live_identity("agy", blob);
        assert_eq!(email.as_deref(), Some("dev@google.com"));
        assert_eq!(parse_agy_status("Signed in as alice@example.com (Google OAuth).\n").as_deref(), Some("alice@example.com"));
        assert_eq!(parse_agy_status("Not signed in."), None);
    }

    #[test]
    fn switching_agy_succeeds_while_agy_is_running_and_reports_count() {
        let f = Fixture::new();
        AGY_RUNNING_OVERRIDE.with(|c| c.set(Some(2)));
        f.store.slots.lock().insert("a".into(), b"cred-A".to_vec());
        f.store.slots.lock().insert("b".into(), b"cred-B".to_vec());
        let r = f.activate("agy", Some("a"), None).unwrap();
        assert!(r.switched);
        assert_eq!(r.running_processes, 2);
        let r2 = f.activate("agy", Some("b"), None).unwrap();
        assert!(r2.switched);
        assert_eq!(r2.running_processes, 2);
        assert_eq!(*f.store.live_data.lock(), Some(b"cred-B".to_vec()));
    }

    #[test]
    fn zero_logout_sign_in_restores_previous_owner_on_cancel_or_non_activate() {
        let f = Fixture::new();
        let cred_a = br#"{"id_token_email":"alice@example.com","token":{"access_token":"a"}}"#.to_vec();
        let cred_b = br#"{"id_token_email":"bob@example.com","token":{"access_token":"b"}}"#.to_vec();
        *f.store.live_data.lock() = Some(cred_a.clone());
        // Prepare sign-in for new slot "b" without losing "default" (Alice).
        prepare_sign_in_with(&f.root, "agy", Some("b"), None, &f.store, &f.store).unwrap();
        assert_eq!(*f.store.live_data.lock(), None);
        assert_eq!(f.store.slots.lock().get("default").cloned(), Some(cred_a.clone()));
        // Cancel before login finishes -> Alice is restored automatically!
        let restored = cancel_sign_in_with(&f.root, "agy", Some("b"), None, &f.store, &f.store).unwrap();
        assert_eq!(restored.as_deref(), Some("default"));
        assert_eq!(*f.store.live_data.lock(), Some(cred_a.clone()));
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Default);

        // Now complete sign-in for "b" with activate=false -> Bob is saved in slot "b", Alice is restored live!
        prepare_sign_in_with(&f.root, "agy", Some("b"), None, &f.store, &f.store).unwrap();
        *f.store.live_data.lock() = Some(cred_b.clone());
        assert!(complete_sign_in_with(&f.root, "agy", Some("b"), false, None, &f.store, &f.store).unwrap());
        assert_eq!(f.store.slots.lock().get("b").cloned(), Some(cred_b));
        assert_eq!(*f.store.live_data.lock(), Some(cred_a));
        assert_eq!(read_owner(&f.root, "agy").unwrap(), Owner::Default);
    }

    #[test]
    fn with_borrowed_live_updates_inactive_slot_and_restores_active_account() {
        let f = Fixture::new();
        let cred_a = br#"{"id_token_email":"alice@example.com","token":{"access_token":"a"}}"#.to_vec();
        let cred_b = br#"{"id_token_email":"bob@example.com","token":{"access_token":"b-old"}}"#.to_vec();
        let cred_b_fresh = br#"{"id_token_email":"bob@example.com","token":{"access_token":"b-new"}}"#.to_vec();
        *f.store.live_data.lock() = Some(cred_a.clone());
        f.store.slots.lock().insert("b".into(), cred_b);

        let seen = with_borrowed_live(&f.root, "agy", Some("b"), &f.store, &f.store, || {
            // Simulate agy usage refreshing the token in the live store.
            let was = f.store.live_data.lock().clone();
            *f.store.live_data.lock() = Some(cred_b_fresh.clone());
            was
        })
        .unwrap();
        assert!(seen.is_some());
        // Active live account (Alice) is restored byte-for-byte; inactive slot (Bob) got the refreshed token!
        assert_eq!(*f.store.live_data.lock(), Some(cred_a));
        assert_eq!(f.store.slots.lock().get("b").cloned(), Some(cred_b_fresh));
        assert_eq!(read_meta(&f.root, "agy", &Owner::Account("b".into()))["email"].as_str(), Some("bob@example.com"));
    }
}
