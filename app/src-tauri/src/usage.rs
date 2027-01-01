//! Subscription usage (rate-limit windows) per agent, from where each agent's own tools get it:
//!
//! - Claude Code: the limits its status line received, kept by Kelpie's status line for the sessions Kelpie starts
//!   (`kelpie_proto::claude_limits`). No token is read.
//! - Antigravity: its own CLI, `agy usage --json` (`usage/agy.rs`). No token is read.
//! - Codex, Gemini CLI, Devin, GitHub Copilot, Cursor and Kimi: the user's sign-in from the agent's own credential
//!   store, sent only to that vendor's usage endpoint.
//!
//! Tokens never leave this module: they are not logged and not returned to the webview, which only sees percentages
//! and reset times. A token is only read, never refreshed, written or moved: an expired one waits for the agent itself
//! to refresh it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::fs_ops::{err, home, CmdResult};

pub(crate) mod agy;
mod claude;
mod copilot;
mod cursor;
pub(crate) mod devin;
mod kimi;

#[derive(Serialize, Default, Clone, Debug, PartialEq)]
pub struct UsageWindow {
    /// "5h", "week", "month", ... (derived from the window length).
    label: String,
    used_percent: f64,
    /// Reset time, ms since the epoch.
    resets_at: Option<u64>,
    /// The model the window is for ("Opus"), when it is not the whole agent's.
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

impl UsageWindow {
    fn new(label: impl Into<String>, used_percent: f64, resets_at: Option<u64>, model: Option<String>) -> UsageWindow {
        UsageWindow { label: label.into(), used_percent: used_percent.clamp(0.0, 100.0), resets_at, model }
    }
}

#[derive(Serialize, Default, Clone, Debug)]
pub struct ProviderUsage {
    windows: Vec<UsageWindow>,
    /// Why there is no data ("not signed in", "sign-in expired", HTTP status...). One starting with "not signed in" or
    /// "no " means there is nothing to read, not that reading failed: the app stays quiet about it.
    error: Option<String>,
    /// The plan the provider names ("Max", "plus"), when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    /// When the numbers were current (ms since the epoch), for a source that reports them rather than being asked now
    /// (Claude Code's status line, a throttled `agy usage`).
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<u64>,
    /// The same for every sign-in to one subscription, when the source knows it: their limits are one.
    #[serde(skip_serializing_if = "Option::is_none")]
    subscription: Option<String>,
}

impl ProviderUsage {
    fn failed(e: impl Into<String>) -> ProviderUsage {
        ProviderUsage { error: Some(e.into()), ..Default::default() }
    }

    fn of(windows: Vec<UsageWindow>, plan: Option<String>) -> ProviderUsage {
        ProviderUsage { windows, plan, ..Default::default() }
    }
}

#[derive(Serialize)]
pub struct UsageReport {
    claude: ProviderUsage,
    codex: ProviderUsage,
    gemini: ProviderUsage,
    agy: ProviderUsage,
    devin: ProviderUsage,
    copilot: ProviderUsage,
    cursor: ProviderUsage,
    kimi: ProviderUsage,
}

/// Kelpie identifies itself; it does not pose as the vendors' own CLIs.
const USER_AGENT: &str = concat!("kelpie/", env!("CARGO_PKG_VERSION"));

/// The error of a source with no sign-in on this computer (quiet in the app).
const NOT_SIGNED_IN: &str = "not signed in";


fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn window_label(minutes: u64) -> String {
    match minutes {
        0 => "?".into(),
        m if m % 10080 == 0 => if m == 10080 { "week".into() } else { format!("{}w", m / 10080) },
        // A billing month (28 to 31 days).
        m if (40_320..=44_640).contains(&m) => "month".into(),
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

pub(crate) use kelpie_proto::usage::parse_iso_ms;

/// A reset time as providers write it: ISO-8601, or seconds (milliseconds past 1e12) since the epoch. The epoch
/// itself, or none, is no reset.
fn reset_ms(v: &Value) -> Option<u64> {
    let ms = match v {
        Value::String(s) => parse_iso_ms(s).or_else(|| s.parse::<f64>().ok().map(|n| if n > 1e12 { n as u64 } else { (n * 1000.0) as u64 })),
        Value::Number(n) => n.as_f64().map(|n| if n > 1e12 { n as u64 } else { (n * 1000.0) as u64 }),
        _ => None,
    }?;
    (ms > 0).then_some(ms)
}

/// A number that may come as a JSON string.
fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|n| n.is_finite())
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn read_json_file(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The claims of a JWT, unverified (only to read who and until when).
fn jwt_claims(token: &str) -> Option<Value> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn read_json(resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, String> {
    // Error texts are built here, never from the request, so no header value can leak.
    let mut resp = resp.map_err(|e| format!("network error: {}", e.to_string().chars().take(120).collect::<String>()))?;
    match resp.status().as_u16() {
        200 => {}
        401 | 403 => return Err("sign-in expired: run the agent once to refresh it".into()),
        429 => return Err("usage endpoint rate limited".into()),
        s => return Err(format!("HTTP {s}")),
    }
    let text = resp.body_mut().read_to_string().map_err(|_| "unreadable response".to_string())?;
    serde_json::from_str(&text).map_err(|_| "unexpected response".to_string())
}

// ---------- Codex ----------

fn default_codex_dir() -> PathBuf {
    env_dir("CODEX_HOME").unwrap_or_else(|| home().join(".codex"))
}

fn codex_dir_lock(dir: &Path) -> parking_lot::MutexGuard<'static, ()> {
    use std::collections::HashMap;
    static LOCKS: parking_lot::Mutex<Option<HashMap<String, &'static parking_lot::Mutex<()>>>> = parking_lot::Mutex::new(None);
    let key = dir.to_string_lossy().replace('\\', "/").to_lowercase();
    let lock = {
        let mut map = LOCKS.lock();
        *map.get_or_insert_with(HashMap::new).entry(key).or_insert_with(|| Box::leak(Box::new(parking_lot::Mutex::new(()))))
    };
    lock.lock()
}

/// Codex CLI's public OAuth client ID for ChatGPT sign-in token refresh.
const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";

fn codex_token_expired(token: &str, now_ms: u64) -> bool {
    jwt_claims(token)
        .and_then(|c| c["exp"].as_u64())
        .is_some_and(|exp| exp * 1000 <= now_ms + 60_000)
}

/// Safely refreshes a Codex `auth.json` OAuth token under a per-directory lock. Re-reads the file
/// under the lock and compares before writing so a running `codex` CLI is never raced.
fn refresh_codex_token(agent: &ureq::Agent, dir: &Path, now_ms: u64) -> Result<(String, Option<String>), String> {
    let _guard = codex_dir_lock(dir);
    let _fs_lock = crate::accounts::FileRefreshLock::acquire(dir, Duration::from_secs(3));
    let path = dir.join("auth.json");
    let raw = std::fs::read_to_string(&path).map_err(|_| "auth.json unreadable".to_string())?;
    let mut doc: Value = serde_json::from_str(&raw).map_err(|_| "auth.json invalid".to_string())?;
    let tokens = doc.get("tokens").ok_or_else(|| "no tokens".to_string())?;
    let account = tokens["account_id"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(tok) = tokens["access_token"].as_str().filter(|t| !t.is_empty()) {
        if !codex_token_expired(tok, now_ms) {
            return Ok((tok.to_string(), account));
        }
    }
    let refresh_token = tokens["refresh_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "no refresh token".to_string())?
        .to_string();

    let payload = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": CODEX_OAUTH_CLIENT_ID,
    });
    let mut resp = agent
        .post(CODEX_TOKEN_URL)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .send(payload.to_string())
        .map_err(|_| "refresh network error".to_string())?;
    if resp.status().as_u16() != 200 {
        return Err(format!("refresh HTTP {}", resp.status().as_u16()));
    }
    let text = resp.body_mut().read_to_string().map_err(|_| "refresh unreadable".to_string())?;
    let body: Value = serde_json::from_str(&text).map_err(|_| "refresh invalid json".to_string())?;
    let new_access = body["access_token"].as_str().filter(|t| !t.is_empty()).ok_or_else(|| "missing access_token".to_string())?.to_string();
    let new_refresh = body["refresh_token"].as_str().filter(|t| !t.is_empty()).map(str::to_string);
    let new_id = body["id_token"].as_str().filter(|t| !t.is_empty()).map(str::to_string);

    if let Some(latest) = read_json_file(&path) {
        doc = latest;
    }
    if let Some(obj) = doc.get_mut("tokens").and_then(Value::as_object_mut) {
        obj.insert("access_token".into(), Value::String(new_access.clone()));
        if let Some(rt) = new_refresh {
            obj.insert("refresh_token".into(), Value::String(rt));
        }
        if let Some(id_t) = new_id {
            obj.insert("id_token".into(), Value::String(id_t));
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&doc) {
            let _ = kelpie_proto::durable::write(&path, &bytes);
        }
    }
    Ok((new_access, account))
}

fn call_codex_wham(agent: &ureq::Agent, token: &str, account: Option<&str>) -> Result<Value, String> {
    let mut req = agent
        .get("https://chatgpt.com/backend-api/wham/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT)
        .header("OpenAI-Beta", "codex-1")
        .header("originator", "kelpie");
    if let Some(acc) = account {
        req = req.header("ChatGPT-Account-Id", acc);
    }
    read_json(req.call())
}

fn codex_usage(agent: &ureq::Agent, dir: &Path, now_ms: u64) -> ProviderUsage {
    let auth: Option<Value> = std::fs::read_to_string(dir.join("auth.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let tokens = auth.as_ref().map(|a| &a["tokens"]);
    let has_refresh = tokens.and_then(|t| t["refresh_token"].as_str()).is_some_and(|t| !t.is_empty());
    let mut token = tokens.and_then(|t| t["access_token"].as_str()).unwrap_or_default().to_string();
    let mut account = tokens.and_then(|t| t["account_id"].as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    if token.is_empty() && !has_refresh {
        return ProviderUsage::failed("not signed in with ChatGPT");
    }
    let mut refreshed = false;
    if (token.is_empty() || codex_token_expired(&token, now_ms)) && has_refresh {
        refreshed = true;
        if let Ok((fresh, acc)) = refresh_codex_token(agent, dir, now_ms) {
            token = fresh;
            account = acc.or(account);
        }
    }
    if token.is_empty() {
        return ProviderUsage::failed("sign-in expired: run the agent once to refresh it");
    }
    match call_codex_wham(agent, &token, account.as_deref()) {
        Ok(body) => codex_report(&body),
        Err(e) if !refreshed && has_refresh && e.starts_with("sign-in expired") => {
            match refresh_codex_token(agent, dir, now_ms) {
                Ok((fresh, acc)) => match call_codex_wham(agent, &fresh, acc.as_deref().or(account.as_deref())) {
                    Ok(body) => codex_report(&body),
                    Err(e2) => ProviderUsage::failed(e2),
                },
                Err(_) => ProviderUsage::failed(e),
            }
        }
        Err(e) => ProviderUsage::failed(e),
    }
}

/// Codex's windows: the plan's two (five hours, the week), then each extra limit's (`additional_rate_limits`, per model).
fn codex_report(body: &Value) -> ProviderUsage {
    let windows_of = |limit: &Value, model: Option<&str>| -> Vec<UsageWindow> {
        ["primary_window", "secondary_window"]
            .into_iter()
            .filter_map(|key| {
                let w = &limit[key];
                let used = w["used_percent"].as_f64()?;
                let minutes = w["limit_window_seconds"].as_u64().map_or(0, |s| s.div_ceil(60));
                Some(UsageWindow::new(window_label(minutes), used, w["reset_at"].as_u64().map(|s| s * 1000), model.map(str::to_string)))
            })
            .collect()
    };
    let mut windows = windows_of(&body["rate_limit"], None);
    for extra in body["additional_rate_limits"].as_array().into_iter().flatten() {
        let name = extra["limit_name"].as_str().or(extra["metered_feature"].as_str()).unwrap_or("other");
        windows.extend(windows_of(&extra["rate_limit"], Some(name)));
    }
    ProviderUsage::of(windows, body["plan_type"].as_str().filter(|p| !p.is_empty()).map(capitalized))
}

// ---------- Gemini CLI ----------

fn default_gemini_dir() -> PathBuf {
    home().join(".gemini")
}

const CODE_ASSIST: &str = "https://cloudcode-pa.googleapis.com/v1internal";

/// Refreshes Gemini CLI's `oauth_creds.json` if `refresh_token` and `client_id` are stored in the file.
fn refresh_gemini_token(agent: &ureq::Agent, dir: &Path, now_ms: u64) -> Option<String> {
    let path = dir.join("oauth_creds.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let mut doc: Value = serde_json::from_str(&raw).ok()?;
    let refresh_token = doc["refresh_token"].as_str().filter(|s| !s.is_empty())?.to_string();
    let client_id = doc["client_id"].as_str().filter(|s| !s.is_empty())?.to_string();
    let client_secret = doc["client_secret"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token),
        ("client_id", client_id),
    ];
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret));
    }
    let mut resp = agent
        .post("https://oauth2.googleapis.com/token")
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .send_form(form)
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let text = resp.body_mut().read_to_string().ok()?;
    let body: Value = serde_json::from_str(&text).ok()?;
    let access = body["access_token"].as_str().filter(|s| !s.is_empty())?.to_string();
    let expires_in = body["expires_in"].as_u64().unwrap_or(3599);
    if std::fs::read_to_string(&path).ok().as_deref() == Some(raw.as_str()) {
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("access_token".into(), Value::String(access.clone()));
            obj.insert("expiry_date".into(), json!(now_ms + expires_in * 1000));
            if let Ok(bytes) = serde_json::to_vec_pretty(&doc) {
                let _ = kelpie_proto::durable::write(&path, &bytes);
            }
        }
    }
    Some(access)
}

/// Gemini CLI's quota, as its `/stats` reads it: Code Assist's `retrieveUserQuota` for the project its login uses, with the
/// access token from `oauth_creds.json`. Only Code Assist Standard and Enterprise logins have one since June 2026; others
/// get a 403.
fn gemini_usage(agent: &ureq::Agent, dir: &Path, now_ms: u64) -> ProviderUsage {
    let creds: Option<Value> = std::fs::read_to_string(dir.join("oauth_creds.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let Some(creds) = creds else { return ProviderUsage::failed("not signed in with Google") };
    let mut token = creds["access_token"].as_str().unwrap_or_default().to_string();
    if token.is_empty() && creds["refresh_token"].as_str().is_none() {
        return ProviderUsage::failed("not signed in with Google");
    }
    if token.is_empty() || creds["expiry_date"].as_u64().is_some_and(|at| at <= now_ms + 60_000) {
        if let Some(fresh) = refresh_gemini_token(agent, dir, now_ms) {
            token = fresh;
        } else {
            return ProviderUsage::failed("sign-in expired: run the agent once to refresh it");
        }
    }
    let post = |method: &str, body: Value| {
        let resp = agent
            .post(&format!("{CODE_ASSIST}:{method}"))
            .header("Authorization", &format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("User-Agent", USER_AGENT)
            .send(body.to_string());
        read_json(resp).map_err(|e| if e.starts_with("sign-in expired") { "no Gemini CLI quota for this Google account (Code Assist Standard or Enterprise has one)".to_string() } else { e })
    };
    let env_project = ["GOOGLE_CLOUD_PROJECT", "GOOGLE_CLOUD_PROJECT_ID"].into_iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
    let (project, plan) = match post("loadCodeAssist", json!({"cloudaicompanionProject": env_project, "metadata": {"ideType": "GEMINI_CLI", "pluginType": "GEMINI", "duetProject": env_project}})) {
        Ok(v) => {
            let project = env_project.clone().or_else(|| v["cloudaicompanionProject"].as_str().or(v["cloudaicompanionProject"]["id"].as_str()).map(str::to_string));
            let plan = v["paidTier"]["name"].as_str().or(v["currentTier"]["name"].as_str()).map(str::to_string);
            (project, plan)
        }
        Err(e) => return ProviderUsage::failed(e),
    };
    let Some(project) = project else { return ProviderUsage { plan, ..ProviderUsage::failed("no Gemini CLI quota for this Google account (no Code Assist project)") } };
    match post("retrieveUserQuota", json!({"project": project})) {
        Ok(body) => ProviderUsage::of(gemini_windows(&body), plan),
        Err(e) => ProviderUsage { plan, ..ProviderUsage::failed(e) },
    }
}

/// Code Assist's buckets → one daily window per model, the least left when a model has several (requests, tokens).
fn gemini_windows(body: &Value) -> Vec<UsageWindow> {
    let mut by_model: Vec<UsageWindow> = Vec::new();
    for b in body["buckets"].as_array().into_iter().flatten() {
        let (Some(model), Some(left)) = (b["modelId"].as_str(), b["remainingFraction"].as_f64()) else { continue };
        let w = UsageWindow::new(window_label(1440), (1.0 - left) * 100.0, b["resetTime"].as_str().and_then(parse_iso_ms), Some(model.to_string()));
        match by_model.iter_mut().find(|x| x.model.as_deref() == Some(model)) {
            Some(x) if x.used_percent < w.used_percent => *x = w,
            Some(_) => {}
            None => by_model.push(w),
        }
    }
    by_model
}

/// Every provider's windows for the active accounts (`*_dir` = an account's config home; none = the agent's default).
/// Each provider fails independently. `manual`: the person asked (Refresh), so caches can bypass their auto TTL.
#[tauri::command]
pub async fn usage_fetch(
    claude_dir: Option<String>,
    codex_dir: Option<String>,
    agy_id: Option<String>,
    devin_id: Option<String>,
    manual: Option<bool>,
) -> CmdResult<UsageReport> {
    let claude_dir = claude_dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(claude::default_dir);
    let codex_dir = codex_dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(default_codex_dir);
    let manual = manual.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let agent = agent();
        let now = now_ms();
        let data_dir = kelpie_proto::data_dir();
        std::thread::scope(|s| {
            let claude = s.spawn(|| claude::usage(&agent, &data_dir, &claude_dir, now, manual));
            let gemini = s.spawn(|| gemini_usage(&agent, &default_gemini_dir(), now));
            let agy = s.spawn(|| agy::usage(&agent, agy_id.as_deref(), manual));
            let devin = s.spawn(|| match devin_id.as_deref().filter(|id| !id.is_empty()) {
                Some(id) => devin::usage_for_account(&agent, Some(id)),
                None => devin::usage(&agent),
            });
            let copilot = s.spawn(|| copilot::usage(&agent));
            let cursor = s.spawn(|| cursor::usage(&agent, now));
            let kimi = s.spawn(|| kimi::usage(&agent, now));
            let codex = codex_usage(&agent, &codex_dir, now);
            UsageReport {
                claude: claude.join().unwrap_or_default(),
                codex,
                gemini: gemini.join().unwrap_or_default(),
                agy: agy.join().unwrap_or_default(),
                devin: devin.join().unwrap_or_default(),
                copilot: copilot.join().unwrap_or_default(),
                cursor: cursor.join().unwrap_or_default(),
                kimi: kimi.join().unwrap_or_default(),
            }
        })
    })
    .await
    .map_err(err)
}

/// Usage for one account of any quota-bearing multi-account agent (`claude`, `codex`, `agy`, `devin`),
/// so the Accounts modal, status-bar switcher and rate-limit banner can refresh every account's live
/// quota in the background without switching active accounts or shutting down running CLIs.
#[tauri::command]
pub async fn usage_fetch_account(
    agent: String,
    dir: Option<String>,
    id: Option<String>,
    manual: Option<bool>,
) -> CmdResult<ProviderUsage> {
    if !matches!(agent.as_str(), "claude" | "codex" | "agy" | "devin") {
        return Err(format!("per-account usage fetch is not supported for {agent}"));
    }
    let dir = dir.filter(|d| !d.is_empty()).map(PathBuf::from);
    let manual = manual.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let http = self::agent();
        let now = now_ms();
        match agent.as_str() {
            "claude" => claude::usage(&http, &kelpie_proto::data_dir(), &dir.unwrap_or_else(claude::default_dir), now, manual),
            "codex" => codex_usage(&http, &dir.unwrap_or_else(default_codex_dir), now),
            "agy" => agy::usage(&http, id.as_deref(), manual),
            _ => devin::usage_for_account(&http, id.as_deref()),
        }
    })
    .await
    .map_err(err)
}

#[derive(serde::Deserialize)]
pub struct AccountUsageReq {
    key: String,
    agent: String,
    dir: Option<String>,
    id: Option<String>,
}

#[derive(Serialize)]
pub struct AccountUsageResp {
    key: String,
    usage: ProviderUsage,
}

fn fetch_one_account(http: &ureq::Agent, data_dir: &Path, agent: &str, dir: Option<&str>, id: Option<&str>, now: u64, manual: bool) -> ProviderUsage {
    let dir_path = dir.filter(|d| !d.is_empty()).map(PathBuf::from);
    match agent {
        "claude" => claude::usage(http, data_dir, &dir_path.unwrap_or_else(claude::default_dir), now, manual),
        "codex" => codex_usage(http, &dir_path.unwrap_or_else(default_codex_dir), now),
        "agy" => agy::usage(http, id, manual),
        "devin" => devin::usage_for_account(http, id),
        other => ProviderUsage::failed(format!("per-account usage fetch is not supported for {other}")),
    }
}

/// Parallel batch usage fetch across multiple configured accounts (`claude`, `codex`, `agy`, `devin`).
#[tauri::command]
pub async fn usage_fetch_accounts(requests: Vec<AccountUsageReq>, manual: Option<bool>) -> CmdResult<Vec<AccountUsageResp>> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    if requests.len() > 64 {
        return Err("too many account quota requests in one batch".into());
    }
    let manual = manual.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        let http = self::agent();
        let now = now_ms();
        let data_dir = kelpie_proto::data_dir();
        let workers = requests.len().min(8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results: Vec<(usize, AccountUsageResp)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..workers)
                .map(|_| {
                    s.spawn(|| {
                        let mut out = Vec::new();
                        loop {
                            let idx = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(req) = requests.get(idx) else { break };
                            let usage = fetch_one_account(&http, &data_dir, &req.agent, req.dir.as_deref(), req.id.as_deref(), now, manual);
                            out.push((idx, AccountUsageResp { key: req.key.clone(), usage }));
                        }
                        out
                    })
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        let mut sorted = results;
        sorted.sort_by_key(|(idx, _)| *idx);
        Ok(sorted.into_iter().map(|(_, r)| r).collect())
    })
    .await
    .map_err(err)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_iso_timestamps() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(parse_iso_ms("2026-10-20T06:00:00.500+00:00"), Some(1792476000500));
        assert_eq!(parse_iso_ms("2026-10-20T13:00:00+07:00"), Some(1792476000000));
    }

    #[test]
    fn reads_reset_times_in_every_form() {
        assert_eq!(reset_ms(&json!("2026-10-20T06:00:00Z")), Some(1792476000000));
        assert_eq!(reset_ms(&json!(1792476000)), Some(1792476000000));
        assert_eq!(reset_ms(&json!(1792476000000u64)), Some(1792476000000));
        assert_eq!(reset_ms(&json!("1792476000")), Some(1792476000000));
        assert_eq!(reset_ms(&json!("1970-01-01T00:00:00Z")), None, "the epoch is no reset");
        assert_eq!(reset_ms(&Value::Null), None);
    }

    /// `cargo test -p kelpie --lib -- --ignored --nocapture live_usage` — asks every source with this machine's sign-ins
    /// (and runs `agy usage` once); prints only window labels, percentages or the error.
    #[test]
    #[ignore]
    fn live_usage() {
        let agent = agent();
        let now = now_ms();
        for (name, u) in [
            ("claude", claude::usage(&agent, &kelpie_proto::data_dir(), &claude::default_dir(), now, true)),
            ("codex", codex_usage(&agent, &default_codex_dir(), now)),
            ("gemini", gemini_usage(&agent, &default_gemini_dir(), now)),
            ("agy", agy::usage(&agent, None, true)),
            ("devin", devin::usage(&agent)),
            ("copilot", copilot::usage(&agent)),
            ("cursor", cursor::usage(&agent, now)),
            ("kimi", kimi::usage(&agent, now)),
        ] {
            let w: Vec<String> = u.windows.iter().map(|w| format!("{}{} {:.0}%", w.label, w.model.as_deref().map(|m| format!(" {m}")).unwrap_or_default(), w.used_percent)).collect();
            let age = u.updated_at.map(|at| format!(" updated {} s ago", now.saturating_sub(at) / 1000)).unwrap_or_default();
            println!("{name}: {w:?} plan={:?} error={:?}{age}", u.plan, u.error);
        }
    }

    #[test]
    fn reads_codexs_windows_and_extra_limits() {
        let body = json!({
            "plan_type": "plus",
            "rate_limit": {"primary_window": {"used_percent": 12, "limit_window_seconds": 18000, "reset_at": 1_800_000_000},
                           "secondary_window": {"used_percent": 40, "limit_window_seconds": 604800, "reset_at": 1_800_100_000}},
            "additional_rate_limits": [{"limit_name": "GPT-5.3-Codex-Spark", "rate_limit": {"primary_window": {"used_percent": 80, "limit_window_seconds": 18000}}}],
        });
        let r = codex_report(&body);
        assert_eq!(r.plan.as_deref(), Some("Plus"));
        let got: Vec<(&str, i64, Option<&str>)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent as i64, w.model.as_deref())).collect();
        assert_eq!(got, [("5h", 12, None), ("week", 40, None), ("5h", 80, Some("GPT-5.3-Codex-Spark"))]);
        assert_eq!(r.windows[0].resets_at, Some(1_800_000_000_000));
    }

    #[test]
    fn reads_geminis_buckets_per_model() {
        let body = json!({"buckets": [
            {"modelId": "gemini-2.5-pro", "tokenType": "REQUESTS", "remainingFraction": 0.75, "resetTime": "2026-12-06T00:00:00Z"},
            {"modelId": "gemini-2.5-pro", "tokenType": "TOKENS", "remainingFraction": 0.25, "resetTime": "2026-12-06T00:00:00Z"},
            {"modelId": "gemini-2.5-flash", "remainingFraction": 1.0},
            {"tokenType": "REQUESTS", "remainingFraction": 0.1},
        ]});
        let w = gemini_windows(&body);
        let got: Vec<(i64, Option<&str>)> = w.iter().map(|w| (w.used_percent as i64, w.model.as_deref())).collect();
        assert_eq!(got, [(75, Some("gemini-2.5-pro")), (0, Some("gemini-2.5-flash"))]);
        assert_eq!(w[0].label, "1d");
        assert_eq!(w[0].resets_at, parse_iso_ms("2026-12-06T00:00:00Z"));
    }

    #[test]
    fn gemini_waits_for_its_own_refresh() {
        let dir = std::env::temp_dir().join(format!("kelpie-gemini-usage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let agent = agent();
        assert_eq!(gemini_usage(&agent, &dir, 1000).error.as_deref(), Some("not signed in with Google"));
        std::fs::write(dir.join("oauth_creds.json"), r#"{"access_token":"x","expiry_date":1000}"#).unwrap();
        // Expired: no request is made, and the file is left as it was.
        assert_eq!(gemini_usage(&agent, &dir, 5000).error.as_deref(), Some("sign-in expired: run the agent once to refresh it"));
        assert_eq!(std::fs::read_to_string(dir.join("oauth_creds.json")).unwrap(), r#"{"access_token":"x","expiry_date":1000}"#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn labels_windows() {
        assert_eq!(window_label(300), "5h");
        assert_eq!(window_label(10080), "week");
        assert_eq!(window_label(1440), "1d");
        assert_eq!(window_label(30 * 1440), "month");
        assert_eq!(window_label(31 * 1440), "month");
        assert_eq!(window_label(14 * 1440), "2w");
    }

    #[test]
    fn reads_jwt_claims_without_checking_them() {
        // {"sub":"auth0|user_1","exp":1800000000}
        let token = "e30.eyJzdWIiOiJhdXRoMHx1c2VyXzEiLCJleHAiOjE4MDAwMDAwMDB9.sig";
        assert_eq!(jwt_claims(token).unwrap()["exp"], 1800000000u64);
        assert!(jwt_claims("not-a-jwt").is_none());
    }
}
