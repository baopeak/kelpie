//! Subscription usage (rate-limit windows) for Claude, Codex and Gemini CLI, read the way their
//! own CLIs and Orca do: the user's OAuth token from the agent's credential store, sent only to
//! the agent vendor's usage endpoint. Tokens never leave this module: they are not logged and not
//! returned to the webview, which only sees percentages and reset times. A token is only read,
//! never refreshed or written: an expired one waits for the agent itself to refresh it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::fs_ops::{err, CmdResult};

#[derive(Serialize, Default)]
pub struct UsageWindow {
    /// "5h", "week", ... (derived from the window length).
    label: String,
    used_percent: f64,
    /// Reset time, ms since the epoch.
    resets_at: Option<u64>,
    /// The model the window is for ("Opus"), when it is not the whole agent's.
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
}

#[derive(Serialize, Default)]
pub struct ProviderUsage {
    windows: Vec<UsageWindow>,
    /// Why there is no data ("not signed in", "sign-in expired", HTTP status...).
    error: Option<String>,
    /// The plan the provider names ("Max", "plus"), when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
}

impl ProviderUsage {
    fn failed(e: impl Into<String>) -> ProviderUsage {
        ProviderUsage { error: Some(e.into()), ..Default::default() }
    }
}

#[derive(Serialize)]
pub struct UsageReport {
    claude: ProviderUsage,
    codex: ProviderUsage,
    gemini: ProviderUsage,
}

/// Kelpie identifies itself; it does not pose as the vendors' own CLIs.
const USER_AGENT: &str = concat!("kelpie/", env!("CARGO_PKG_VERSION"));

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn window_label(minutes: u64) -> String {
    match minutes {
        0 => "?".into(),
        m if m % 10080 == 0 => if m == 10080 { "week".into() } else { format!("{}w", m / 10080) },
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

pub(crate) use kelpie_proto::usage::parse_iso_ms;

// ---------- Claude ----------

fn default_claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".claude"))
}

fn default_codex_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex"))
}

/// The access token, and the plan the login names (`subscriptionType`: "max", "pro").
fn claude_token(dir: &Path) -> Option<(String, Option<String>)> {
    let v: Value = std::fs::read_to_string(dir.join(".credentials.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .or_else(|| claude_keychain_json(dir))?;
    let o = &v["claudeAiOauth"];
    let token = o["accessToken"].as_str().filter(|t| !t.is_empty())?.to_string();
    Some((token, o["subscriptionType"].as_str().filter(|p| !p.is_empty()).map(capitalized)))
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// macOS keeps Claude Code's login in the keychain instead of the credentials file: service
/// `Claude Code-credentials`, or with a custom `CLAUDE_CONFIG_DIR` that name plus `-` and the
/// first 8 hex digits of the SHA-256 of the directory path.
#[cfg(target_os = "macos")]
pub(crate) fn claude_keychain_json(dir: &Path) -> Option<Value> {
    use sha2::Digest as _;
    let service = if dir == home().join(".claude") {
        "Claude Code-credentials".to_string()
    } else {
        let hash = sha2::Sha256::digest(dir.to_string_lossy().as_bytes());
        let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
        format!("Claude Code-credentials-{hex}")
    };
    let out = std::process::Command::new("security").args(["find-generic-password", "-s", &service, "-w"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).ok()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn claude_keychain_json(_dir: &Path) -> Option<Value> {
    None
}

fn claude_window(v: &Value, minutes: u64) -> Option<UsageWindow> {
    let used = v["utilization"].as_f64().or(v["used_percentage"].as_f64())?;
    let resets_at = match &v["resets_at"] {
        Value::String(s) => parse_iso_ms(s),
        Value::Number(n) => n.as_f64().map(|s| if s > 1e12 { s as u64 } else { (s * 1000.0) as u64 }),
        _ => None,
    };
    Some(UsageWindow { label: window_label(minutes), used_percent: used.clamp(0.0, 100.0), resets_at, model: None })
}

/// Claude's windows from its usage answer: five hours and the week for every model, then the week per model — the
/// newer `limits` list (`weekly_scoped`), else the older `seven_day_opus` / `seven_day_sonnet`.
fn claude_windows(body: &Value) -> Vec<UsageWindow> {
    let mut windows: Vec<UsageWindow> = [("five_hour", 300), ("seven_day", 10080)].into_iter().filter_map(|(key, minutes)| claude_window(&body[key], minutes)).collect();
    if windows.iter().all(|w| w.label != "week") {
        windows.extend(claude_window(&body["seven_day_oauth_apps"], 10080));
    }
    let scoped: Vec<UsageWindow> = body["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["group"] == "weekly" && l["kind"] == "weekly_scoped")
        .filter_map(|l| {
            let model = l["scope"]["model"]["display_name"].as_str().or(l["scope"]["model"]["id"].as_str())?.to_string();
            let used = l["percent"].as_f64().or(l["utilization"].as_f64())?;
            let resets_at = claude_window(&json!({"utilization": used, "resets_at": l["resets_at"].clone()}), 10080)?.resets_at;
            Some(UsageWindow { label: window_label(10080), used_percent: used.clamp(0.0, 100.0), resets_at, model: Some(model) })
        })
        .collect();
    if scoped.is_empty() {
        for (key, model) in [("seven_day_opus", "Opus"), ("seven_day_sonnet", "Sonnet")] {
            windows.extend(claude_window(&body[key], 10080).map(|w| UsageWindow { model: Some(model.into()), ..w }));
        }
    } else {
        windows.extend(scoped);
    }
    windows
}

fn claude_usage(agent: &ureq::Agent, dir: &Path) -> ProviderUsage {
    let Some((token, plan)) = claude_token(dir) else { return ProviderUsage::failed("not signed in") };
    let resp = agent
        .get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", USER_AGENT)
        .call();
    match read_json(resp) {
        Ok(body) => ProviderUsage { windows: claude_windows(&body), error: None, plan },
        Err(e) => ProviderUsage { plan, ..ProviderUsage::failed(e) },
    }
}

// ---------- Codex ----------

fn codex_usage(agent: &ureq::Agent, dir: &Path) -> ProviderUsage {
    let auth: Option<Value> = std::fs::read_to_string(dir.join("auth.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let tokens = auth.as_ref().map(|a| &a["tokens"]);
    let Some(token) = tokens.and_then(|t| t["access_token"].as_str()).filter(|t| !t.is_empty()) else {
        return ProviderUsage::failed("not signed in with ChatGPT");
    };
    let mut req = agent
        .get("https://chatgpt.com/backend-api/wham/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT)
        .header("OpenAI-Beta", "codex-1")
        .header("originator", "kelpie");
    if let Some(account) = tokens.and_then(|t| t["account_id"].as_str()) {
        req = req.header("ChatGPT-Account-Id", account);
    }
    match read_json(req.call()) {
        Ok(body) => codex_report(&body),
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
                Some(UsageWindow {
                    label: window_label(minutes),
                    used_percent: used.clamp(0.0, 100.0),
                    resets_at: w["reset_at"].as_u64().map(|s| s * 1000),
                    model: model.map(str::to_string),
                })
            })
            .collect()
    };
    let mut windows = windows_of(&body["rate_limit"], None);
    for extra in body["additional_rate_limits"].as_array().into_iter().flatten() {
        let name = extra["limit_name"].as_str().or(extra["metered_feature"].as_str()).unwrap_or("other");
        windows.extend(windows_of(&extra["rate_limit"], Some(name)));
    }
    ProviderUsage { windows, error: None, plan: body["plan_type"].as_str().filter(|p| !p.is_empty()).map(capitalized) }
}

// ---------- Gemini CLI ----------

fn default_gemini_dir() -> PathBuf {
    home().join(".gemini")
}

const CODE_ASSIST: &str = "https://cloudcode-pa.googleapis.com/v1internal";

/// Gemini CLI's quota, as its `/stats` reads it: Code Assist's `retrieveUserQuota` for the project its login uses, with the
/// access token from `oauth_creds.json`. Only Code Assist Standard and Enterprise logins have one since June 2026; others
/// get a 403. The token is not refreshed here: past its expiry it waits for Gemini CLI to refresh it.
fn gemini_usage(agent: &ureq::Agent, dir: &Path, now_ms: u64) -> ProviderUsage {
    let creds: Option<Value> = std::fs::read_to_string(dir.join("oauth_creds.json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let Some(creds) = creds else { return ProviderUsage::failed("not signed in with Google") };
    let Some(token) = creds["access_token"].as_str().filter(|t| !t.is_empty()) else { return ProviderUsage::failed("not signed in with Google") };
    if creds["expiry_date"].as_u64().is_some_and(|at| at <= now_ms + 60_000) {
        return ProviderUsage::failed("sign-in expired: run the agent once to refresh it");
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
        Ok(body) => ProviderUsage { windows: gemini_windows(&body), error: None, plan },
        Err(e) => ProviderUsage { plan, ..ProviderUsage::failed(e) },
    }
}

/// Code Assist's buckets → one daily window per model, the least left when a model has several (requests, tokens).
fn gemini_windows(body: &Value) -> Vec<UsageWindow> {
    let mut by_model: Vec<UsageWindow> = Vec::new();
    for b in body["buckets"].as_array().into_iter().flatten() {
        let (Some(model), Some(left)) = (b["modelId"].as_str(), b["remainingFraction"].as_f64()) else { continue };
        let w = UsageWindow {
            label: window_label(1440),
            used_percent: ((1.0 - left) * 100.0).clamp(0.0, 100.0),
            resets_at: b["resetTime"].as_str().and_then(parse_iso_ms),
            model: Some(model.to_string()),
        };
        match by_model.iter_mut().find(|x| x.model.as_deref() == Some(model)) {
            Some(x) if x.used_percent < w.used_percent => *x = w,
            Some(_) => {}
            None => by_model.push(w),
        }
    }
    by_model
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

/// Every provider's windows for the active accounts (`*_dir` = an account's config home; none =
/// the agent's default). Each provider fails independently.
#[tauri::command]
pub async fn usage_fetch(claude_dir: Option<String>, codex_dir: Option<String>) -> CmdResult<UsageReport> {
    let claude_dir = claude_dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(default_claude_dir);
    let codex_dir = codex_dir.filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(default_codex_dir);
    tauri::async_runtime::spawn_blocking(move || {
        let agent = agent();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let (claude, codex, gemini) = std::thread::scope(|s| {
            let c = s.spawn(|| claude_usage(&agent, &claude_dir));
            let g = s.spawn(|| gemini_usage(&agent, &default_gemini_dir(), now_ms));
            let x = codex_usage(&agent, &codex_dir);
            (c.join().unwrap_or_default(), x, g.join().unwrap_or_default())
        });
        UsageReport { claude, codex, gemini }
    })
    .await
    .map_err(err)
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

    /// `cargo test -p kelpie --lib -- --ignored --nocapture live_usage` — calls both endpoints
    /// with this machine's sign-in; prints only window labels, percentages or the error.
    #[test]
    #[ignore]
    fn live_usage() {
        let agent = agent();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        for (name, u) in [
            ("claude", claude_usage(&agent, &default_claude_dir())),
            ("codex", codex_usage(&agent, &default_codex_dir())),
            ("gemini", gemini_usage(&agent, &default_gemini_dir(), now_ms)),
        ] {
            let w: Vec<String> = u.windows.iter().map(|w| format!("{}{} {:.0}%", w.label, w.model.as_deref().map(|m| format!(" {m}")).unwrap_or_default(), w.used_percent)).collect();
            println!("{name}: {w:?} error={:?}", u.error);
        }
    }

    #[test]
    fn reads_claudes_windows_per_model() {
        let body = json!({
            "five_hour": {"utilization": 33.0, "resets_at": "2026-12-05T10:00:00Z"},
            "seven_day": {"utilization": 69.4, "resets_at": "2026-12-09T08:00:00Z"},
            "seven_day_opus": {"utilization": 90.0, "resets_at": null},
            "seven_day_sonnet": null,
        });
        let w = claude_windows(&body);
        let got: Vec<(&str, i64, Option<&str>)> = w.iter().map(|w| (w.label.as_str(), w.used_percent.round() as i64, w.model.as_deref())).collect();
        assert_eq!(got, [("5h", 33, None), ("week", 69, None), ("week", 90, Some("Opus"))]);
        // The newer list wins over the older keys.
        let newer = json!({"seven_day": {"utilization": 10.0}, "seven_day_opus": {"utilization": 90.0}, "limits": [
            {"kind": "weekly_scoped", "group": "weekly", "percent": 42.0, "resets_at": "2026-12-09T08:00:00Z", "scope": {"model": {"id": "claude-fable", "display_name": "Fable"}}},
            {"kind": "session", "group": "five_hour", "percent": 1.0},
        ]});
        let w = claude_windows(&newer);
        assert_eq!(w.iter().map(|w| w.model.as_deref()).collect::<Vec<_>>(), [None, Some("Fable")]);
        assert_eq!(w[1].resets_at, parse_iso_ms("2026-12-09T08:00:00Z"));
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
    }
}
