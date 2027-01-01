//! Antigravity (`agy`) per-account subscription quota.
//!
//! Two-tier loader so EVERY configured Antigravity account (active or inactive slot) gets live
//! quota without logging out, without closing running `agy` / Antigravity processes, and without
//! console-window flashes on Windows:
//!
//! 1. **Direct Cloud Code Assist API (fast path)**: reads the account's own stored OAuth token
//!    (live store if it owns the live sign-in, else its keyring slot; unwrapping macOS
//!    `go-keyring-base64:`) and queries `loadCodeAssist` + `retrieveUserQuotaSummary` (with
//!    `fetchAvailableModels` fallback). Zero subprocesses, zero keyring mutations.
//! 2. **Isolated `agy --no-server usage --json` fallback (zero-touch)**: when the slot's access
//!    token has expired (or the direct API declines it), runs `agy --no-server usage --json` in a
//!    temporary isolated home directory with `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true` and
//!    `AGY_CLI_DISABLE_AUTO_UPDATE=true`. Never borrows or mutates the machine-wide OS Keyring!
//!    For the active live account, strips `refresh_token` (`AccessOnly`) so the probe never races
//!    a running session's refresh token; for inactive slots, harvests any refreshed token back into
//!    the slot after verifying email identity.
//!
//! Cached per account id (never a single global cache across accounts).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{home, now_ms, num, parse_iso_ms, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN};

/// The quiet error when agy says nothing Kelpie understands (the app then shows its own measure).
pub const NO_QUOTA: &str = "no quota in Antigravity's answer";
const AUTO_TTL: Duration = Duration::from_secs(5 * 60);
const MANUAL_TTL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(30);

const CLOUD_CODE_ENDPOINTS: &[&str] = &[
    "https://daily-cloudcode-pa.googleapis.com/v1internal",
    "https://cloudcode-pa.googleapis.com/v1internal",
];
const AGY_USER_AGENT: &str = "antigravity/cli";

static CACHE: Mutex<Option<HashMap<String, (Instant, ProviderUsage)>>> = Mutex::new(None);

/// Invalidates cached quota for one Antigravity account (`None` / `"default"` = default) or all.
pub fn invalidate(account_id: Option<&str>) {
    let mut map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = map.as_mut() else { return };
    match account_id.filter(|s| !s.is_empty()) {
        Some(id) => {
            m.remove(id);
        }
        None => m.clear(),
    }
}

fn cache_key(account_id: Option<&str>) -> String {
    account_id.filter(|s| !s.is_empty()).unwrap_or("default").to_string()
}

/// Fetches quota for any Antigravity account (`account_id`: None / "default" = default, else id).
/// When `account_id` is None for the status-bar poll, callers can pass the active owner id so the
/// cache is strictly scoped to that account.
pub fn usage(agent: &ureq::Agent, account_id: Option<&str>, manual: bool) -> ProviderUsage {
    let root = crate::accounts::accounts_root();
    let resolved_id: String = match account_id.filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => match crate::account_swap::read_owner(&root, "agy").ok() {
            Some(crate::account_swap::Owner::Account(id)) => id,
            _ => "default".to_string(),
        },
    };
    let key = cache_key(Some(&resolved_id));
    let ttl = if manual { MANUAL_TTL } else { AUTO_TTL };

    {
        let map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, u)) = map.as_ref().and_then(|m| m.get(&key)) {
            if at.elapsed() < ttl {
                return u.clone();
            }
        }
    }

    let live = crate::account_swap::live_store("agy");
    let slots = crate::account_swap::slot_store();
    let (raw_bytes, is_live_owner) = match crate::account_swap::read_account_bytes(&root, "agy", Some(&key), live.as_ref(), slots.as_ref()) {
        Ok((Some(b), mine)) => (b, mine),
        Ok((None, _)) => return ProviderUsage::failed(NOT_SIGNED_IN),
        Err(e) => return ProviderUsage::failed(e),
    };
    let bytes = crate::account_swap::unwrap_go_keyring_bytes(&raw_bytes);

    let now = now_ms();
    let mut plan: Option<String> = None;

    // Tier 1: Direct Cloud Code Assist API using this account's own access token (no CLI spawn,
    // no keyring mutation, works in parallel for every stored account).
    if let Some(tok) = parse_token(&bytes) {
        let valid = tok.expiry_ms.is_none_or(|exp| exp > now + 60_000);
        if valid {
            if let Ok((windows, detected_plan)) = fetch_direct(agent, &tok.access_token) {
                plan = detected_plan;
                if let Some(ref p) = plan {
                    let owner = if key == "default" {
                        crate::account_swap::Owner::Default
                    } else {
                        crate::account_swap::Owner::Account(key.clone())
                    };
                    let _ = crate::account_swap::write_meta(&root, "agy", &owner, |m| {
                        m.insert("plan".into(), Value::String(p.clone()));
                    });
                }
                if !windows.is_empty() {
                    let u = ProviderUsage { updated_at: Some(now), ..ProviderUsage::of(windows, plan) };
                    store_cache(&key, u.clone());
                    return u;
                }
            }
        }
    }

    // Tier 2: Zero-touch isolated temp-home `agy --no-server usage --json` fallback.
    // Never touches or mutates the machine-wide OS Keyring (`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`).
    let Some(exe) = find_agy() else {
        return ProviderUsage { plan, ..ProviderUsage::failed("no Antigravity CLI (agy) found") };
    };
    let cli_out = run_isolated_probe(&exe, &root, &key, &bytes, is_live_owner, slots.as_ref());
    let u = match cli_out {
        Some(out) => {
            let mut rep = report(&out);
            rep.updated_at = Some(now_ms());
            if rep.plan.is_none() {
                rep.plan = plan;
            }
            rep
        }
        None => ProviderUsage { plan, ..ProviderUsage::failed("agy usage did not answer") },
    };
    if !u.windows.is_empty() {
        store_cache(&key, u.clone());
    }
    u
}

fn store_cache(key: &str, u: ProviderUsage) {
    let mut map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    map.get_or_insert_with(HashMap::new).insert(key.to_string(), (Instant::now(), u));
}

struct ParsedToken {
    access_token: String,
    expiry_ms: Option<u64>,
}

/// Extracts `access_token` and `expiry` from `agy`'s keyring JSON (supports macOS
/// `go-keyring-base64:` wrapping, nested `{"token":{"access_token":...}}` and flat shapes).
fn parse_token(bytes: &[u8]) -> Option<ParsedToken> {
    let unwrapped = crate::account_swap::unwrap_go_keyring_bytes(bytes);
    let v: Value = serde_json::from_slice(&unwrapped).ok()?;
    let tok_obj = v.get("token").filter(|t| t.is_object()).unwrap_or(&v);
    let access_token = tok_obj["access_token"].as_str().filter(|s| !s.is_empty())?.to_string();
    let expiry_ms = tok_obj["expiry"]
        .as_str()
        .and_then(parse_iso_ms)
        .or_else(|| reset_ms(&tok_obj["expiry_date"]))
        .or_else(|| reset_ms(&tok_obj["expires_at"]));
    Some(ParsedToken { access_token, expiry_ms })
}

/// Strips `refresh_token` from a live account's JSON payload so an isolated probe subprocess can
/// never rotate or consume the refresh token held in RAM by a running `agy` session.
fn strip_refresh_token(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut v) = serde_json::from_slice::<Value>(bytes) else {
        return bytes.to_vec();
    };
    if let Some(obj) = v.as_object_mut() {
        obj.remove("refresh_token");
        if let Some(tok) = obj.get_mut("token").and_then(Value::as_object_mut) {
            tok.remove("refresh_token");
        }
    }
    serde_json::to_vec(&v).unwrap_or_else(|_| bytes.to_vec())
}

fn fetch_direct(agent: &ureq::Agent, access_token: &str) -> Result<(Vec<UsageWindow>, Option<String>), String> {
    let mut last_err = "direct quota unavailable".to_string();
    for base in CLOUD_CODE_ENDPOINTS {
        let post = |method: &str, body: Value| -> Result<Value, String> {
            let mut resp = agent
                .post(&format!("{base}:{method}"))
                .header("Authorization", &format!("Bearer {access_token}"))
                .header("Content-Type", "application/json")
                .header("User-Agent", AGY_USER_AGENT)
                .send(body.to_string())
                .map_err(|e| e.to_string())?;
            if resp.status().as_u16() != 200 {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            let text = resp.body_mut().read_to_string().map_err(|_| "unreadable".to_string())?;
            serde_json::from_str(&text).map_err(|_| "invalid json".to_string())
        };

        let (project, plan) = match post(
            "loadCodeAssist",
            json!({ "metadata": { "ideType": "ANTIGRAVITY", "platform": std::env::consts::OS, "pluginType": "GEMINI" } }),
        ) {
            Ok(v) => {
                let proj = v["cloudaicompanionProject"]
                    .as_str()
                    .or_else(|| v["cloudaicompanionProject"]["id"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let plan = v["paidTier"]["name"]
                    .as_str()
                    .or_else(|| v["currentTier"]["name"].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                (proj, plan)
            }
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        let payload = match &project {
            Some(p) => json!({ "project": p }),
            None => json!({}),
        };

        // Try retrieveUserQuotaSummary first (matches `agy usage --json` groups + 5h/weekly buckets).
        if let Ok(summary) = post("retrieveUserQuotaSummary", payload.clone()) {
            let w = parse_groups(&summary["groups"]);
            if !w.is_empty() {
                return Ok((w, plan));
            }
        }

        // Fallback: fetchAvailableModels (carries per-model `quotaInfo.remainingFraction`).
        if let Ok(avail) = post("fetchAvailableModels", payload) {
            let w = parse_available_models(&avail);
            if !w.is_empty() {
                return Ok((w, plan));
            }
        }
    }
    Err(last_err)
}

/// Parses `groups[]` from either `retrieveUserQuotaSummary` (`displayName`, `remainingFraction`,
/// `resetTime`) or `agy usage --json` (`name`, `remaining_fraction`, `reset_time`).
fn parse_groups(groups: &Value) -> Vec<UsageWindow> {
    let mut windows = Vec::new();
    for g in groups.as_array().into_iter().flatten() {
        let model = g["displayName"]
            .as_str()
            .or_else(|| g["name"].as_str())
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        for b in g["buckets"].as_array().into_iter().flatten() {
            let left = num(&b["remainingFraction"]).or_else(|| num(&b["remaining_fraction"]));
            let mins = b["window"].as_str().and_then(minutes);
            let (Some(left), Some(mins)) = (left, mins) else { continue };
            let reset = reset_ms(&b["resetTime"]).or_else(|| reset_ms(&b["reset_time"]));
            let used = if left <= 0.0005 { 100.0 } else { (1.0 - left.clamp(0.0, 1.0)) * 100.0 };
            windows.push(UsageWindow::new(window_label(mins), used, reset, model.clone()));
        }
    }
    windows
}

/// Parses `fetchAvailableModels` response (`models` as object map or array with `quotaInfo`),
/// keeping the tightest remaining fraction per model family.
fn parse_available_models(body: &Value) -> Vec<UsageWindow> {
    let mut by_group: Vec<UsageWindow> = Vec::new();
    let mut push_model = |name: &str, quota: &Value| {
        let Some(left) = num(&quota["remainingFraction"]).or_else(|| num(&quota["remaining_fraction"])) else { return };
        let group = if name.to_ascii_lowercase().contains("gemini") {
            "Gemini Models"
        } else if name.to_ascii_lowercase().contains("claude") || name.to_ascii_lowercase().contains("gpt") {
            "Claude and GPT models"
        } else {
            name
        };
        let reset = reset_ms(&quota["resetTime"]).or_else(|| reset_ms(&quota["reset_time"]));
        let used = if left <= 0.0005 { 100.0 } else { (1.0 - left.clamp(0.0, 1.0)) * 100.0 };
        let w = UsageWindow::new("5h", used, reset, Some(group.to_string()));
        match by_group.iter_mut().find(|x| x.model.as_deref() == Some(group)) {
            Some(existing) if existing.used_percent < w.used_percent => *existing = w,
            Some(_) => {}
            None => by_group.push(w),
        }
    };
    if let Some(arr) = body["models"].as_array() {
        for m in arr {
            let name = m["displayName"].as_str().or_else(|| m["name"].as_str()).unwrap_or("");
            if !name.is_empty() {
                push_model(name, &m["quotaInfo"]);
            }
        }
    } else if let Some(obj) = body["models"].as_object() {
        for (k, m) in obj {
            let name = m["displayName"].as_str().unwrap_or(k);
            push_model(name, &m["quotaInfo"]);
        }
    }
    by_group
}

/// agy on PATH, else where its installer puts it (a desktop app may not see the shell's PATH).
fn find_agy() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["agy.exe"] } else { &["agy"] };
    let on_path = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).find_map(|d| names.iter().map(|n| d.join(n)).find(|f| f.is_file())));
    on_path.or_else(|| {
        let mut known = Vec::new();
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                known.push(PathBuf::from(local).join("agy").join("bin").join("agy.exe"));
            }
        } else {
            known.extend([home().join(".local/bin/agy"), home().join(".agy/bin/agy"), PathBuf::from("/opt/homebrew/bin/agy"), PathBuf::from("/usr/local/bin/agy")]);
        }
        known.into_iter().find(|f| f.is_file())
    })
}

/// Runs `agy --no-server usage --json` in an isolated temporary home directory with
/// `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`, never touching the machine-wide OS Keyring.
fn run_isolated_probe(
    exe: &std::path::Path,
    accounts_root: &std::path::Path,
    slot_id: &str,
    token_bytes: &[u8],
    is_live_owner: bool,
    slots: &dyn crate::account_swap::SlotStore,
) -> Option<Value> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe_home = std::env::temp_dir().join(format!("kelpie-agy-probe-{}-{seq}", std::process::id()));

    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(probe_home.clone());

    let agy_dir = probe_home.join(".gemini").join("antigravity-cli");
    std::fs::create_dir_all(&agy_dir).ok()?;
    let tok_file = agy_dir.join("antigravity-oauth-token");
    let jetski_file = probe_home.join(".gemini").join("jetski-standalone-oauth-token");
    let seeded = if is_live_owner { strip_refresh_token(token_bytes) } else { token_bytes.to_vec() };
    std::fs::write(&tok_file, &seeded).ok()?;
    let _ = std::fs::write(&jetski_file, &seeded);

    let log = probe_home.join("agy-usage.log");
    let mut cmd = Command::new(exe);
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true")
        .env("HOME", &probe_home)
        .env("USERPROFILE", &probe_home)
        .args(["--no-server", "--log-file"])
        .arg(&log)
        .args(["usage", "--json"])
        .current_dir(&probe_home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = run_with_timeout(cmd, TIMEOUT)?;
    let parsed: Value = serde_json::from_slice(&out).ok()?;

    // Harvest any refreshed token back into an inactive slot ONLY if email identity matches (or slot had none yet).
    if !is_live_owner {
        if let Ok(fresh) = std::fs::read(&tok_file) {
            if !fresh.is_empty() && fresh != seeded && serde_json::from_slice::<Value>(&fresh).is_ok() {
                let owner = if slot_id == "default" {
                    crate::account_swap::Owner::Default
                } else {
                    crate::account_swap::Owner::Account(slot_id.to_string())
                };
                let meta = crate::account_swap::read_meta(accounts_root, "agy", &owner);
                let expected = crate::account_swap::known_email_of(&meta);
                let (fresh_email, fresh_plan) = crate::account_swap::live_identity_ex("agy", &fresh, false);
                let conflict = match (expected.as_deref(), fresh_email.as_deref()) {
                    (Some(exp), Some(got)) => !exp.trim().eq_ignore_ascii_case(got.trim()),
                    _ => false,
                };
                if !conflict {
                    let _ = slots.set("agy", slot_id, &fresh);
                    if fresh_email.is_some() || fresh_plan.is_some() {
                        let _ = crate::account_swap::write_meta(accounts_root, "agy", &owner, |m| {
                            if let Some(e) = fresh_email {
                                m.insert("email".into(), Value::String(e.clone()));
                                m.insert("last_known_email".into(), Value::String(e));
                            }
                            if let Some(p) = fresh_plan {
                                m.insert("plan".into(), Value::String(p));
                            }
                        });
                    }
                }
            }
        }
    }
    Some(parsed)
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    // Read on a thread of its own: a child process could hold the pipe open past its exit.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(1 << 20).read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return rx.recv_timeout(Duration::from_secs(5)).ok(),
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// agy's window names ("weekly", "5h", "daily") in minutes.
fn minutes(window: &str) -> Option<u64> {
    match window {
        "weekly" | "week" => return Some(10080),
        "daily" | "day" => return Some(1440),
        "monthly" | "month" => return Some(43_200),
        _ => {}
    }
    let unit = window.chars().last()?;
    let n: u64 = window[..window.len() - unit.len_utf8()].parse().ok()?;
    Some(n * match unit {
        'm' => 1,
        'h' => 60,
        'd' => 1440,
        'w' => 10080,
        _ => return None,
    })
}

/// `command.data.groups[]` (models that share limits) with their `buckets[]`: `remaining_fraction` 0–1, `window`,
/// `reset_time`. A group's name labels its windows.
fn report(v: &Value) -> ProviderUsage {
    let windows = v.pointer("/command/data/groups").map(parse_groups).unwrap_or_default();
    if windows.is_empty() {
        return ProviderUsage::failed(NO_QUOTA);
    }
    ProviderUsage::of(windows, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The shape `agy usage --json` printed on agy 1.5.24/1.5.31 (numbers and texts changed).
    fn answer() -> Value {
        json!({
            "conversation_id": "", "status": "SUCCESS", "response": "…", "duration_seconds": 0, "num_turns": 0,
            "usage": {"input_tokens": 0, "output_tokens": 0, "thinking_tokens": 0, "cache_read_tokens": 0, "total_tokens": 0},
            "command": {"name": "usage", "data": {"description": "…", "groups": [
                {"name": "Gemini Models", "description": "…", "buckets": [
                    {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.25, "reset_time": "2026-12-09T13:34:35Z"},
                    {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.8, "reset_time": "2026-12-05T03:11:53Z"}
                ]},
                {"name": "Claude and GPT models", "description": "…", "buckets": [
                    {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}
                ]}
            ]}}
        })
    }

    #[test]
    fn reads_every_group_and_window() {
        let r = report(&answer());
        let got: Vec<(&str, i64, Option<&str>)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent.round() as i64, w.model.as_deref())).collect();
        assert_eq!(got, [("week", 75, Some("Gemini Models")), ("5h", 20, Some("Gemini Models")), ("week", 0, Some("Claude and GPT models"))]);
        assert_eq!(r.windows[0].resets_at, super::super::parse_iso_ms("2026-12-09T13:34:35Z"));
        assert_eq!(r.windows[2].resets_at, None, "an unused window has no reset");
        assert!(r.error.is_none());
    }

    #[test]
    fn parses_direct_retrieve_user_quota_summary_and_available_models() {
        let summary = json!({
            "groups": [{
                "displayName": "Gemini Models",
                "buckets": [
                    {"window": "weekly", "remainingFraction": 0.6, "resetTime": "2026-12-23T00:00:00Z"},
                    {"window": "5h", "remainingFraction": 0.9, "resetTime": "2026-12-16T09:00:00Z"}
                ]
            }]
        });
        let w = parse_groups(&summary["groups"]);
        let got: Vec<(&str, i64, Option<&str>)> = w.iter().map(|x| (x.label.as_str(), x.used_percent.round() as i64, x.model.as_deref())).collect();
        assert_eq!(got, [("week", 40, Some("Gemini Models")), ("5h", 10, Some("Gemini Models"))]);

        let models = json!({
            "models": [
                {"displayName": "Gemini 4 Neon", "quotaInfo": {"remainingFraction": 0.85, "resetTime": "2026-12-16T09:00:00Z"}},
                {"displayName": "Gemini 4 Carbon", "quotaInfo": {"remainingFraction": 0.70, "resetTime": "2026-12-16T09:00:00Z"}},
                {"displayName": "Claude Opus 5.5", "quotaInfo": {"remainingFraction": 0.95}}
            ]
        });
        let mw = parse_available_models(&models);
        let mgot: Vec<(&str, i64, Option<&str>)> = mw.iter().map(|x| (x.label.as_str(), x.used_percent.round() as i64, x.model.as_deref())).collect();
        assert_eq!(mgot, [("5h", 30, Some("Gemini Models")), ("5h", 5, Some("Claude and GPT models"))]);

        // Near-zero remaining fractions (<= 0.0005) snap to 100% used so exhausted buckets schedule auto-continue.
        let exhausted = json!({
            "groups": [{
                "displayName": "Gemini Models",
                "buckets": [{"window": "5h", "remainingFraction": 0.0002, "resetTime": "2026-12-16T09:00:00Z"}]
            }]
        });
        let ew = parse_groups(&exhausted["groups"]);
        assert_eq!(ew[0].used_percent, 100.0);
    }

    #[test]
    fn parses_nested_and_flat_token_blobs() {
        let nested = br#"{"token":{"access_token":"ya29.abc","expiry":"2026-12-16T08:00:00Z"},"id_token_email":"u@example.com"}"#;
        let t1 = parse_token(nested).unwrap();
        assert_eq!(t1.access_token, "ya29.abc");
        assert_eq!(t1.expiry_ms, parse_iso_ms("2026-12-16T08:00:00Z"));
        let flat = br#"{"access_token":"ya29.flat","expiry_date":1800000000000}"#;
        let t2 = parse_token(flat).unwrap();
        assert_eq!(t2.access_token, "ya29.flat");
        assert_eq!(t2.expiry_ms, Some(1_800_000_000_000));
        // macOS `go-keyring-base64:` prefix + `strip_refresh_token` AccessOnly guard.
        use base64::Engine as _;
        let with_rt = br#"{"token":{"access_token":"ya29.mac","refresh_token":"1//secret","expiry_date":1800000000000}}"#;
        let wrapped = format!("go-keyring-base64:{}", base64::engine::general_purpose::STANDARD.encode(with_rt));
        let t3 = parse_token(wrapped.as_bytes()).unwrap();
        assert_eq!(t3.access_token, "ya29.mac");
        let stripped = String::from_utf8(strip_refresh_token(with_rt)).unwrap();
        assert!(!stripped.contains("1//secret"), "refresh_token must be stripped in AccessOnly mode");
        assert!(stripped.contains("ya29.mac"));
    }

    #[test]
    fn anything_else_is_quiet() {
        for v in [json!({}), json!({"status": "ERROR", "response": "You are not logged into Antigravity."}), json!({"command": {"data": {"groups": [{"buckets": [{"window": "fortnightly", "remaining_fraction": 0.5}]}]}}}), json!("text")] {
            assert_eq!(report(&v).error.as_deref(), Some(NO_QUOTA), "{v}");
        }
        assert!(NO_QUOTA.starts_with("no "));
    }

    #[test]
    fn names_windows() {
        assert_eq!(minutes("weekly"), Some(10080));
        assert_eq!(minutes("5h"), Some(300));
        assert_eq!(minutes("30m"), Some(30));
        assert_eq!(minutes("2w"), Some(20160));
        assert_eq!(minutes("h"), None);
        assert_eq!(minutes(""), None);
    }

    #[test]
    fn a_program_past_its_time_is_stopped() {
        let mut cmd = if cfg!(windows) { let mut c = Command::new("ping"); c.args(["-n", "30", "127.0.0.1"]); c } else { let mut c = Command::new("sleep"); c.arg("30"); c };
        cmd.stdout(Stdio::piped());
        let start = Instant::now();
        assert_eq!(run_with_timeout(cmd, Duration::from_millis(300)), None);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
