//! Claude Code subscription quota: hybrid status-line + direct Anthropic OAuth usage API.
//!
//! 1. Fast path (zero API calls): if Kelpie's status line (`kelpie_proto::claude_limits`) recorded
//!    fresh, non-expired windows for this config home within the last few minutes (and this is not
//!    a manual refresh), return those immediately.
//! 2. Direct OAuth path: reads the account's OAuth token from `<config_dir>/.credentials.json`
//!    (or macOS Keychain) and queries `https://api.anthropic.com/api/oauth/usage`, so secondary
//!    accounts and freshly reset windows load live quota even before a session has run in Kelpie.
//!    If the access token has expired and a refresh token is stored in `.credentials.json`, Kelpie
//!    refreshes it under a per-directory lock (re-reading the file first to avoid racing a running
//!    `claude` process) and writes the updated credentials atomically.
//! 3. Rate-limit protection: caches per config home (3 min auto / 30 s manual), honours HTTP 429
//!    `Retry-After` backoff, and falls back to non-expired status-line data on transient errors.
//!
//! Tokens never leave this module: they are never logged or returned to the webview.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kelpie_proto::claude_limits;
use serde_json::{json, Value};

use super::{capitalized, env_dir, home, num, read_json_file, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN, USER_AGENT};

pub fn default_dir() -> PathBuf {
    env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home().join(".claude"))
}

/// Not reported yet (no session and no OAuth credentials): quiet in the app.
#[allow(dead_code)]
pub const NONE_YET: &str = "no limits reported yet: they come with the next Claude Code session started in Kelpie";

/// Claude Code's public OAuth client ID (PKCE / refresh flow).
const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CLAUDE_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";

/// Status-line data fresher than this skips the HTTP call on background polls.
const STATUS_LINE_FRESH_MS: u64 = 3 * 60_000;
const AUTO_CACHE_TTL: Duration = Duration::from_secs(3 * 60);
const MANUAL_CACHE_TTL: Duration = Duration::from_secs(30);
const DEFAULT_429_BACKOFF: Duration = Duration::from_secs(120);
const MIN_429_BACKOFF: Duration = Duration::from_secs(60);
const MAX_429_BACKOFF: Duration = Duration::from_secs(600);

#[derive(Default, Clone)]
struct AccountCache {
    last_ok: Option<(Instant, ProviderUsage)>,
    backoff_until: Option<Instant>,
}

static CACHE: Mutex<Option<HashMap<String, AccountCache>>> = Mutex::new(None);

fn dir_lock(key: &str) -> parking_lot::MutexGuard<'static, ()> {
    static LOCKS: parking_lot::Mutex<Option<HashMap<String, &'static parking_lot::Mutex<()>>>> = parking_lot::Mutex::new(None);
    let lock = {
        let mut map = LOCKS.lock();
        *map.get_or_insert_with(HashMap::new).entry(key.to_string()).or_insert_with(|| Box::leak(Box::new(parking_lot::Mutex::new(()))))
    };
    lock.lock()
}

pub fn usage(agent: &ureq::Agent, data_dir: &Path, config_dir: &Path, now_ms: u64, manual: bool) -> ProviderUsage {
    ProviderUsage { subscription: profile(config_dir).and_then(|p| subscription_of(&p)), ..read_usage(agent, data_dir, config_dir, now_ms, manual) }
}

fn read_usage(agent: &ureq::Agent, data_dir: &Path, config_dir: &Path, now_ms: u64, manual: bool) -> ProviderUsage {
    let key = claude_limits::account_key(config_dir);
    let status_usage = status_line_usage(data_dir, config_dir, now_ms);
    let plan = plan(config_dir).or_else(|| status_usage.as_ref().and_then(|u| u.plan.clone()));

    // 1. Fresh status-line numbers win on automatic polls (zero network, zero rate-limit pressure).
    if !manual {
        if let Some(ref su) = status_usage {
            if !su.windows.is_empty() && su.updated_at.is_some_and(|at| now_ms.saturating_sub(at) < STATUS_LINE_FRESH_MS) {
                return su.clone();
            }
        }
    }

    // 2. Check per-account HTTP cache and 429 backoff.
    let cached = {
        let map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        map.as_ref().and_then(|m| m.get(&key)).cloned().unwrap_or_default()
    };
    let ttl = if manual { MANUAL_CACHE_TTL } else { AUTO_CACHE_TTL };
    if let Some((at, ref u)) = cached.last_ok {
        if at.elapsed() < ttl {
            return pick_fresher(u.clone(), status_usage);
        }
    }
    if cached.backoff_until.is_some_and(|until| Instant::now() < until) {
        if let Some(su) = status_usage.filter(|u| !u.windows.is_empty()) {
            return su;
        }
        if let Some((_, u)) = cached.last_ok {
            return u;
        }
        return ProviderUsage { plan, ..ProviderUsage::failed("usage endpoint rate limited") };
    }

    // 3. Direct OAuth usage fetch (for any signed-in account, active or inactive).
    let Some(creds) = read_oauth(config_dir) else {
        // Not OAuth signed in (e.g. API key or signed out): fall back to status line if present.
        if let Some(su) = status_usage {
            return su;
        }
        return ProviderUsage { plan, ..ProviderUsage::failed(NOT_SIGNED_IN) };
    };
    let plan = plan.or(creds.plan.clone());

    let mut token = creds.access_token.clone();
    let mut tried_refresh = false;
    // Proactive refresh if the access token is already expired and we have a refresh token (file or macOS Keychain).
    if (token.is_empty() || creds.expires_at_ms.is_some_and(|exp| exp <= now_ms + 60_000)) && creds.refresh_token.is_some() {
        tried_refresh = true;
        if let Ok(fresh) = refresh_claude_token(agent, config_dir, &key, now_ms) {
            token = fresh;
        }
    }
    if token.is_empty() {
        if let Some(su) = status_usage.filter(|u| !u.windows.is_empty()) {
            return su;
        }
        return ProviderUsage { plan, ..ProviderUsage::failed("sign-in expired: run the agent once to refresh it") };
    }

    match fetch_oauth_usage(agent, &token) {
        Ok(body) => {
            let u = finalize_oauth_usage(&body, plan, now_ms);
            store_ok(&key, u.clone());
            u
        }
        Err(FetchErr::Unauthorized) if !tried_refresh && creds.refresh_token.is_some() => {
            match refresh_claude_token(agent, config_dir, &key, now_ms) {
                Ok(fresh) => match fetch_oauth_usage(agent, &fresh) {
                    Ok(body) => {
                        let u = finalize_oauth_usage(&body, plan, now_ms);
                        store_ok(&key, u.clone());
                        u
                    }
                    Err(e) => handle_fetch_err(&key, e, plan, status_usage, cached.last_ok),
                },
                Err(_) => handle_fetch_err(&key, FetchErr::Unauthorized, plan, status_usage, cached.last_ok),
            }
        }
        Err(e) => handle_fetch_err(&key, e, plan, status_usage, cached.last_ok),
    }
}

fn finalize_oauth_usage(body: &Value, plan: Option<String>, now_ms: u64) -> ProviderUsage {
    let windows = parse_oauth_windows(body, now_ms);
    if windows.is_empty() {
        return ProviderUsage { plan, updated_at: Some(now_ms), ..ProviderUsage::failed("no limits in Claude's answer") };
    }
    ProviderUsage { updated_at: Some(now_ms), ..ProviderUsage::of(windows, plan) }
}

fn pick_fresher(api: ProviderUsage, status: Option<ProviderUsage>) -> ProviderUsage {
    if let Some(su) = status.filter(|u| !u.windows.is_empty()) {
        if su.updated_at.unwrap_or(0) > api.updated_at.unwrap_or(0) {
            return su;
        }
    }
    api
}

enum FetchErr {
    Unauthorized,
    RateLimited(Duration),
    Other(String),
}

fn handle_fetch_err(
    key: &str,
    err: FetchErr,
    plan: Option<String>,
    status_usage: Option<ProviderUsage>,
    last_ok: Option<(Instant, ProviderUsage)>,
) -> ProviderUsage {
    let msg = match err {
        FetchErr::Unauthorized => "sign-in expired: run the agent once to refresh it".to_string(),
        FetchErr::RateLimited(backoff) => {
            let mut map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.get_or_insert_with(HashMap::new).entry(key.to_string()).or_default();
            entry.backoff_until = Some(Instant::now() + backoff);
            "usage endpoint rate limited".to_string()
        }
        FetchErr::Other(m) => m,
    };
    if let Some(su) = status_usage.filter(|u| !u.windows.is_empty()) {
        return su;
    }
    if let Some((_, prev)) = last_ok {
        return prev;
    }
    ProviderUsage { plan, ..ProviderUsage::failed(msg) }
}

fn store_ok(key: &str, usage: ProviderUsage) {
    let mut map = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let entry = map.get_or_insert_with(HashMap::new).entry(key.to_string()).or_default();
    entry.last_ok = Some((Instant::now(), usage));
    entry.backoff_until = None;
}

fn fetch_oauth_usage(agent: &ureq::Agent, token: &str) -> Result<Value, FetchErr> {
    let resp = agent
        .get(CLAUDE_USAGE_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .call();
    let mut resp = resp.map_err(|e| FetchErr::Other(format!("network error: {}", e.to_string().chars().take(120).collect::<String>())))?;
    match resp.status().as_u16() {
        200 => {}
        401 | 403 => return Err(FetchErr::Unauthorized),
        429 => {
            let retry = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|s| Duration::from_secs(s).clamp(MIN_429_BACKOFF, MAX_429_BACKOFF))
                .unwrap_or(DEFAULT_429_BACKOFF);
            return Err(FetchErr::RateLimited(retry));
        }
        s => return Err(FetchErr::Other(format!("HTTP {s}"))),
    }
    let text = resp.body_mut().read_to_string().map_err(|_| FetchErr::Other("unreadable response".into()))?;
    serde_json::from_str(&text).map_err(|_| FetchErr::Other("unexpected response".into()))
}

struct ClaudeOauth {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<u64>,
    plan: Option<String>,
}

fn parse_oauth_json(v: &Value) -> Option<ClaudeOauth> {
    let oauth = v.get("claudeAiOauth")?;
    let access_token = oauth["accessToken"].as_str().unwrap_or_default().to_string();
    let refresh_token = oauth["refreshToken"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    if access_token.is_empty() && refresh_token.is_none() {
        return None;
    }
    let expires_at_ms = num(&oauth["expiresAt"]).map(|n| if n > 1e12 { n as u64 } else { (n * 1000.0) as u64 });
    let plan = oauth["subscriptionType"].as_str().filter(|s| !s.is_empty()).map(capitalized);
    Some(ClaudeOauth { access_token, refresh_token, expires_at_ms, plan })
}

fn read_oauth(config_dir: &Path) -> Option<ClaudeOauth> {
    if let Some(v) = read_json_file(&config_dir.join(".credentials.json")) {
        if let Some(parsed) = parse_oauth_json(&v) {
            return Some(parsed);
        }
    }
    let v = crate::accounts::claude_keychain_json(config_dir)?;
    parse_oauth_json(&v)
}

/// Safely refreshes a file-backed Claude OAuth token under a per-directory mutex. Re-reads
/// `.credentials.json` under the lock so a concurrent refresh by a running `claude` CLI is reused
/// instead of racing refresh-token rotation.
fn refresh_claude_token(agent: &ureq::Agent, config_dir: &Path, key: &str, now_ms: u64) -> Result<String, String> {
    let _guard = dir_lock(key);
    let _fs_lock = crate::accounts::FileRefreshLock::acquire(config_dir, Duration::from_secs(3));
    let path = config_dir.join(".credentials.json");
    let (mut doc, file_backed) = if let Some(v) = read_json_file(&path) {
        (v, true)
    } else if let Some(v) = crate::accounts::claude_keychain_json(config_dir) {
        (v, false)
    } else {
        return Err("credentials unreadable".to_string());
    };
    let oauth = doc.get("claudeAiOauth").ok_or_else(|| "no oauth section".to_string())?;
    // If another process already refreshed it while we waited for the lock, use the fresh token.
    if let Some(exp) = num(&oauth["expiresAt"]).map(|n| if n > 1e12 { n as u64 } else { (n * 1000.0) as u64 }) {
        if exp > now_ms + 120_000 {
            if let Some(tok) = oauth["accessToken"].as_str().filter(|t| !t.is_empty()) {
                return Ok(tok.to_string());
            }
        }
    }
    let refresh_token = oauth["refreshToken"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "no refresh token".to_string())?
        .to_string();

    let payload = json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": CLAUDE_OAUTH_CLIENT_ID,
    });
    let mut resp = agent
        .post(CLAUDE_TOKEN_URL)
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
    let expires_in = body["expires_in"].as_u64().unwrap_or(28800);
    let new_expires_at = now_ms + expires_in * 1000;

    // Re-read under `.oauth_refresh.lock` and merge atomically so rotated single-use refresh tokens are never dropped!
    if file_backed {
        if let Some(latest) = read_json_file(&path) {
            doc = latest;
        }
    } else if let Some(latest) = crate::accounts::claude_keychain_json(config_dir) {
        doc = latest;
    }
    if let Some(obj) = doc.get_mut("claudeAiOauth").and_then(Value::as_object_mut) {
        obj.insert("accessToken".into(), Value::String(new_access.clone()));
        obj.insert("expiresAt".into(), json!(new_expires_at));
        if let Some(rt) = new_refresh {
            obj.insert("refreshToken".into(), Value::String(rt));
        }
        if file_backed {
            if let Ok(bytes) = serde_json::to_vec_pretty(&doc) {
                let _ = kelpie_proto::durable::write(&path, &bytes);
            }
        } else {
            let _ = crate::accounts::write_claude_keychain_json(config_dir, &doc);
        }
    }
    Ok(new_access)
}

/// Parses Anthropic's `/api/oauth/usage` response into Kelpie usage windows (5h, weekly, per-model
/// weekly limits, and extra usage / spend limit when enabled).
fn parse_oauth_windows(body: &Value, now_ms: u64) -> Vec<UsageWindow> {
    let mut out = Vec::new();
    let specs: [(&str, u64, Option<&str>); 5] = [
        ("five_hour", 300, None),
        ("seven_day", 10080, None),
        ("seven_day_opus", 10080, Some("Opus")),
        ("seven_day_sonnet", 10080, Some("Sonnet")),
        ("seven_day_oauth_apps", 10080, Some("OAuth apps")),
    ];
    for (key, minutes, model) in specs {
        let w = &body[key];
        let Some(used) = num(&w["utilization"]).or_else(|| num(&w["used_percentage"])) else { continue };
        let resets_at = reset_ms(&w["resets_at"]);
        if resets_at.is_some_and(|at| at <= now_ms) {
            continue;
        }
        out.push(UsageWindow::new(window_label(minutes), used, resets_at, model.map(str::to_string)));
    }
    let extra = &body["extra_usage"];
    if extra["is_enabled"] == true {
        let used = num(&extra["utilization"]).or_else(|| {
            let u = num(&extra["used_credits"])?;
            let l = num(&extra["monthly_limit"]).filter(|x| *x > 0.0)?;
            Some(u / l * 100.0)
        });
        if let Some(u) = used {
            out.push(UsageWindow::new("month", u, reset_ms(&extra["resets_at"]), Some("Extra usage".into())));
        }
    }
    out
}

/// Limits recorded by Kelpie's status-line hook (`kelpied hook claude-status`), if any.
fn status_line_usage(data_dir: &Path, config_dir: &Path, now_ms: u64) -> Option<ProviderUsage> {
    let plan = plan(config_dir);
    let record = claude_limits::read(&claude_limits::file_for(data_dir, config_dir))?;
    let windows = windows(&record.limits, now_ms);
    if windows.is_empty() {
        return None;
    }
    Some(ProviderUsage { updated_at: Some(record.at), ..ProviderUsage::of(windows, plan) })
}

/// The kept status-line windows that have not reset since.
fn windows(limits: &Value, now_ms: u64) -> Vec<UsageWindow> {
    claude_limits::WINDOWS
        .iter()
        .filter_map(|(key, minutes)| {
            let w = &limits[*key];
            let used = w["used_percentage"].as_f64()?;
            let resets_at = w["resets_at"].as_u64().map(|s| s * 1000);
            if resets_at.is_some_and(|at| at <= now_ms) {
                return None;
            }
            Some(if *key == "spend_limit" {
                let label = match w["period"].as_str() {
                    Some("daily") => "1d",
                    Some("weekly") => "week",
                    _ => "month",
                };
                UsageWindow::new(label, used, resets_at, Some("Spend limit".into()))
            } else {
                UsageWindow::new(window_label(*minutes), used, resets_at, None)
            })
        })
        .collect()
}

/// Who is signed in, as Claude Code keeps it. `.claude.json` sits in the config home when `CLAUDE_CONFIG_DIR` is set,
/// else in the home folder.
fn profile(config_dir: &Path) -> Option<Value> {
    let profile = read_json_file(&config_dir.join(".claude.json")).or_else(|| (config_dir == home().join(".claude")).then(|| read_json_file(&home().join(".claude.json"))).flatten())?;
    Some(profile["oauthAccount"].clone())
}

/// "Max 5x", "Pro", "Team": the plan Claude Code's profile names.
fn plan(config_dir: &Path) -> Option<String> {
    plan_of(&profile(config_dir)?)
}

/// One name for every sign-in to the same subscription (a person in an organization), without saying who it is.
fn subscription_of(account: &Value) -> Option<String> {
    let id = |key: &str| account[key].as_str().filter(|s| !s.is_empty());
    let (person, organization) = (id("accountUuid")?, id("organizationUuid")?);
    Some(claude_limits::account_key(Path::new(&format!("{person}|{organization}"))))
}

fn plan_of(account: &Value) -> Option<String> {
    let kind = account["organizationType"].as_str().filter(|s| !s.is_empty())?;
    let name = capitalized(kind.strip_prefix("claude_").unwrap_or(kind));
    let tier = account["organizationRateLimitTier"].as_str().or(account["userRateLimitTier"].as_str()).unwrap_or("");
    let multiple = tier.rsplit('_').next().filter(|m| m.len() > 1 && m.ends_with('x') && m[..m.len() - 1].chars().all(|c| c.is_ascii_digit()));
    Some(match multiple {
        Some(m) => format!("{name} {m}"),
        None => name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn one_subscription_whatever_the_sign_in() {
        let of = |person: &str, organization: &str| subscription_of(&json!({"accountUuid": person, "organizationUuid": organization, "emailAddress": "a@example.test"}));
        assert_eq!(of("p1", "o1"), of("p1", "o1"));
        assert_ne!(of("p1", "o1"), of("p1", "o2"), "one person's two organizations have their own limits");
        assert_ne!(of("p1", "o1"), of("p2", "o1"));
        assert!(!of("p1", "o1").unwrap().contains("p1"));
        assert_eq!(of("p1", ""), None);
    }

    #[test]
    fn shows_the_reported_windows_until_they_reset() {
        let limits = json!({
            "five_hour": {"used_percentage": 23.5, "resets_at": 2_000},
            "seven_day": {"used_percentage": 41.2, "resets_at": 9_000},
            "spend_limit": {"used_percentage": 62.8, "resets_at": 9_000, "period": "monthly"}
        });
        let w = windows(&limits, 1_000_000);
        let got: Vec<(&str, f64, Option<&str>)> = w.iter().map(|w| (w.label.as_str(), w.used_percent, w.model.as_deref())).collect();
        assert_eq!(got, [("5h", 23.5, None), ("week", 41.2, None), ("month", 62.8, Some("Spend limit"))]);
        assert_eq!(w[0].resets_at, Some(2_000_000));
        assert_eq!(windows(&limits, 2_000_000).iter().map(|w| w.label.as_str()).collect::<Vec<_>>(), ["week", "month"]);
        assert!(windows(&limits, 9_000_000).is_empty());
    }

    #[test]
    fn parses_direct_oauth_usage_response_including_model_windows_and_extra_usage() {
        let body = json!({
            "five_hour": {"utilization": 18.5, "resets_at": "2026-12-20T12:00:00Z"},
            "seven_day": {"utilization": 42.0, "resets_at": "2026-12-25T00:00:00Z"},
            "seven_day_opus": {"utilization": 65.0, "resets_at": "2026-12-25T00:00:00Z"},
            "seven_day_sonnet": {"utilization": 12.0, "resets_at": "2026-12-25T00:00:00Z"},
            "extra_usage": {"is_enabled": true, "used_credits": 25.0, "monthly_limit": 100.0}
        });
        let now = super::super::parse_iso_ms("2026-12-16T00:00:00Z").unwrap();
        let w = parse_oauth_windows(&body, now);
        let got: Vec<(&str, i64, Option<&str>)> = w.iter().map(|x| (x.label.as_str(), x.used_percent.round() as i64, x.model.as_deref())).collect();
        assert_eq!(got, [
            ("5h", 19, None),
            ("week", 42, None),
            ("week", 65, Some("Opus")),
            ("week", 12, Some("Sonnet")),
            ("month", 25, Some("Extra usage")),
        ]);
    }

    #[test]
    fn reads_the_record_the_status_line_kept() {
        let dir = std::env::temp_dir().join(format!("kelpie-claude-usage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = dir.join("account");
        std::fs::create_dir_all(&config).unwrap();
        let http = super::super::agent();
        let none = usage(&http, &dir, &config, 0, false);
        assert_eq!(none.error.as_deref(), Some(NOT_SIGNED_IN));
        let input = json!({"rate_limits": {"five_hour": {"used_percentage": 12, "resets_at": 4_000_000_000u64}}});
        claude_limits::record(&claude_limits::file_for(&dir, &config), &input, 5_000).unwrap();
        std::fs::write(config.join(".claude.json"), r#"{"oauthAccount":{"organizationType":"claude_max","organizationRateLimitTier":"default_claude_max_20x"}}"#).unwrap();
        let u = usage(&http, &dir, &config, 6_000, false);
        assert_eq!((u.windows.len(), u.windows[0].used_percent, u.updated_at, u.plan.as_deref()), (1, 12.0, Some(5_000), Some("Max 20x")));
        assert!(u.error.is_none());
        // Another account has its own record.
        assert_eq!(usage(&http, &dir, &dir.join("other"), 6_000, false).error.as_deref(), Some(NOT_SIGNED_IN));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_the_plan() {
        assert_eq!(plan_of(&json!({"organizationType": "claude_max", "organizationRateLimitTier": "default_claude_max_5x"})).as_deref(), Some("Max 5x"));
        assert_eq!(plan_of(&json!({"organizationType": "claude_pro"})).as_deref(), Some("Pro"));
        assert_eq!(plan_of(&json!({"organizationType": "claude_team", "organizationRateLimitTier": "default_claude_team"})).as_deref(), Some("Team"));
        assert_eq!(plan_of(&json!({})), None);
    }
}
