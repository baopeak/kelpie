//! Devin: its quota page's numbers (`/api/<org>/billing/quota/usage` on the Devin web app), with the Devin CLI's own
//! sign-in: the API token in `credentials.toml` and the organization in its `config.json`. Both files are only read.
//! The endpoint is the web app's own (not a documented API), as CodexBar uses it; checked with a CLI token on
//! 2026-12-05.

use std::path::PathBuf;

use serde_json::Value;

use super::{env_dir, home, num, read_json, read_json_file, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN, USER_AGENT};

/// Where the Devin CLI keeps its sign-in: `%APPDATA%\devin` on Windows, `$XDG_DATA_HOME/devin` (else
/// `~/.local/share/devin`) elsewhere.
pub(crate) fn credentials_file() -> PathBuf {
    if cfg!(windows) {
        env_dir("APPDATA").unwrap_or_default().join("devin").join("credentials.toml")
    } else {
        env_dir("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local").join("share")).join("devin").join("credentials.toml")
    }
}

/// Its user settings, which name the organization (`devin.org_id`); as `gate_hooks` finds them.
pub(crate) fn config_file() -> PathBuf {
    if cfg!(windows) {
        env_dir("APPDATA").unwrap_or_default().join("devin").join("config.json")
    } else {
        home().join(".config").join("devin").join("config.json")
    }
}

struct Login {
    token: String,
    host: String,
    org: String,
}

fn login(credentials: &str, config: &Value) -> Option<Login> {
    let doc: toml_edit::DocumentMut = credentials.parse().ok()?;
    let token = ["windsurf_api_key", "api_key", "token"].iter().find_map(|k| doc.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()))?.to_string();
    // The token goes only to a Devin host.
    let host = doc.get("devin_webapp_host").and_then(|v| v.as_str()).filter(|h| (*h == "devin.ai" || h.ends_with(".devin.ai")) && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).unwrap_or("app.devin.ai").to_string();
    let org = config["devin"]["org_id"].as_str().filter(|o| !o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))?.to_string();
    Some(Login { token, host, org })
}

pub fn usage(agent: &ureq::Agent) -> ProviderUsage {
    let Ok(credentials) = std::fs::read_to_string(credentials_file()) else { return ProviderUsage::failed(NOT_SIGNED_IN) };
    let config = read_json_file(&config_file()).unwrap_or(Value::Null);
    usage_from_parts(agent, &credentials, &config)
}

/// Usage for any managed Devin account (`id`: None / "default" = default account, else slot id),
/// reading its stored credential slot + `account.json` `org_id` without switching or closing Devin.
pub fn usage_for_account(agent: &ureq::Agent, id: Option<&str>) -> ProviderUsage {
    let root = crate::accounts::accounts_root();
    let live = crate::account_swap::live_store("devin");
    let slots = crate::account_swap::slot_store();
    let (bytes, is_live) = match crate::account_swap::read_account_bytes(&root, "devin", id, live.as_ref(), slots.as_ref()) {
        Ok(v) => v,
        Err(_) => return ProviderUsage::failed(NOT_SIGNED_IN),
    };
    let Some(bytes) = bytes else {
        return ProviderUsage::failed(NOT_SIGNED_IN);
    };
    let Ok(credentials) = String::from_utf8(bytes) else {
        return ProviderUsage::failed(NOT_SIGNED_IN);
    };
    let owner = match id.filter(|s| !s.is_empty() && *s != "default") {
        Some(s) => crate::account_swap::Owner::Account(s.to_string()),
        None => crate::account_swap::Owner::Default,
    };
    let config = if is_live {
        read_json_file(&crate::account_swap::devin_config_path()).unwrap_or(Value::Null)
    } else {
        let meta = crate::account_swap::read_meta(&root, "devin", &owner);
        if let Some(org) = meta["org_id"].as_str().filter(|s| !s.is_empty()) {
            serde_json::json!({ "devin": { "org_id": org } })
        } else {
            // Fall back to live config only if no per-account org_id was captured yet.
            read_json_file(&crate::account_swap::devin_config_path()).unwrap_or(Value::Null)
        }
    };
    usage_from_parts(agent, &credentials, &config)
}

fn usage_from_parts(agent: &ureq::Agent, credentials: &str, config: &Value) -> ProviderUsage {
    let Some(l) = login(credentials, config) else { return ProviderUsage::failed(NOT_SIGNED_IN) };
    let resp = agent
        .get(&format!("https://{}/api/{}/billing/quota/usage", l.host, l.org))
        .header("Authorization", &format!("Bearer {}", l.token))
        .header("x-cog-org-id", &l.org)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .call();
    match read_json(resp) {
        Ok(body) => report(&body),
        Err(e) => ProviderUsage::failed(e),
    }
}

/// A share as Devin writes it: a percent, or (CodexBar's reading of the same field) a fraction below 1.
fn percent(v: &Value) -> Option<f64> {
    num(v).map(|p| if p > 0.0 && p < 1.0 { p * 100.0 } else { p })
}

/// `daily_percentage` / `weekly_percentage` with their `*_reset_at`; the daily one only when Devin shows it.
fn report(body: &Value) -> ProviderUsage {
    if body["is_quota_plan"] == false || body["has_quota_allocation"] == false {
        return ProviderUsage::failed("no quota on this Devin plan");
    }
    let mut windows = Vec::new();
    if body["hide_daily_quota"] != true {
        if let Some(p) = percent(&body["daily_percentage"]) {
            windows.push(UsageWindow::new(window_label(1440), p, reset_ms(&body["daily_reset_at"]), None));
        }
    }
    if let Some(p) = percent(&body["weekly_percentage"]) {
        windows.push(UsageWindow::new(window_label(10080), p, reset_ms(&body["weekly_reset_at"]), None));
    }
    let plan = ["plan_name", "plan", "tier"].iter().find_map(|k| body[*k].as_str()).filter(|p| !p.is_empty()).map(str::to_string);
    if windows.is_empty() {
        return ProviderUsage { plan, ..ProviderUsage::failed("no quota in Devin's answer") };
    }
    ProviderUsage::of(windows, plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_daily_and_weekly_quota() {
        // The fields Devin answered with on 2026-12-05 (values changed).
        let body = json!({"is_quota_plan": true, "has_quota_allocation": true, "daily_percentage": 12.5, "weekly_percentage": 42,
            "daily_reset_at": "2026-12-05T00:00:00-08:00", "weekly_reset_at": "2026-12-07T00:00:00-08:00", "hide_daily_quota": false, "overage_balance": 0.0});
        let r = report(&body);
        let got: Vec<(&str, f64)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent)).collect();
        assert_eq!(got, [("1d", 12.5), ("week", 42.0)]);
        assert_eq!(r.windows[0].resets_at, super::super::parse_iso_ms("2026-12-05T08:00:00Z"));
        // Hidden daily quota: the week only. A fraction is read as CodexBar reads it.
        let hidden = report(&json!({"is_quota_plan": true, "hide_daily_quota": true, "daily_percentage": 5, "weekly_percentage": 0.12}));
        assert_eq!(hidden.windows.iter().map(|w| (w.label.as_str(), w.used_percent.round() as i64)).collect::<Vec<_>>(), [("week", 12)]);
        assert_eq!(report(&json!({"is_quota_plan": false})).error.as_deref(), Some("no quota on this Devin plan"));
        assert!(report(&json!({})).error.unwrap().starts_with("no "));
    }

    #[test]
    fn reads_the_clis_sign_in_and_sends_it_only_to_devin() {
        let creds = "windsurf_api_key = \"devin-abc\"\napi_server_url = \"https://server.codeium.com\"\ndevin_webapp_host = \"app.devin.ai\"\n";
        let config = json!({"devin": {"org_id": "org-1234"}});
        let l = login(creds, &config).unwrap();
        assert_eq!((l.token.as_str(), l.host.as_str(), l.org.as_str()), ("devin-abc", "app.devin.ai", "org-1234"));
        let elsewhere = login("windsurf_api_key = \"devin-abc\"\ndevin_webapp_host = \"evil.example\"\n", &config).unwrap();
        assert_eq!(elsewhere.host, "app.devin.ai");
        assert!(login(creds, &json!({})).is_none(), "no organization, no request");
        assert!(login(creds, &json!({"devin": {"org_id": "../x"}})).is_none());
        assert!(login("other = 1", &config).is_none());
    }
}
