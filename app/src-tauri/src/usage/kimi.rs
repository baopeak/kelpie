//! Kimi: the Kimi Code plan's limits (`api.kimi.com/coding/v1/usages`, the endpoint the Kimi CLI's `/usage` reads; not a
//! documented API), with the Kimi CLI's own login: `credentials/kimi-code.json` in its home (`KIMI_CODE_HOME`, else
//! `~/.kimi-code`, else `~/.kimi`). Only read: Kimi replaces its refresh token on each refresh, so refreshing it here
//! would sign the CLI out. Its access token lasts minutes; past that the meter waits for the CLI to renew it.

use std::path::PathBuf;

use serde_json::Value;

use super::{env_dir, home, num, read_json, read_json_file, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN, USER_AGENT};

fn credential_files() -> Vec<PathBuf> {
    let file = |dir: PathBuf| dir.join("credentials").join("kimi-code.json");
    env_dir("KIMI_CODE_HOME").into_iter().chain([home().join(".kimi-code"), home().join(".kimi")]).map(file).collect()
}

/// The access token while it is valid for another minute (`expires_at`, seconds, a number or a string).
fn token(creds: &Value, now_ms: u64) -> Result<String, &'static str> {
    let token = creds["access_token"].as_str().filter(|t| !t.is_empty()).ok_or(NOT_SIGNED_IN)?;
    if num(&creds["expires_at"]).is_some_and(|s| (s * 1000.0) as u64 <= now_ms + 60_000) {
        return Err("sign-in expired: run the agent once to refresh it");
    }
    Ok(token.to_string())
}

pub fn usage(agent: &ureq::Agent, now_ms: u64) -> ProviderUsage {
    let Some(creds) = credential_files().iter().find_map(|f| read_json_file(f)) else { return ProviderUsage::failed(NOT_SIGNED_IN) };
    let token = match token(&creds, now_ms) {
        Ok(t) => t,
        Err(e) => return ProviderUsage::failed(e),
    };
    let resp = agent
        .get("https://api.kimi.com/coding/v1/usages")
        .header("Authorization", &format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .call();
    match read_json(resp) {
        Ok(body) => report(&body),
        Err(e) => ProviderUsage::failed(e),
    }
}

/// A count-based limit (`used` of `limit`, numbers or strings) as a share.
fn counted(d: &Value) -> Option<f64> {
    let limit = num(&d["limit"]).filter(|l| *l > 0.0)?;
    let used = num(&d["used"]).or_else(|| Some(limit - num(&d["remaining"])?))?;
    Some(used / limit * 100.0)
}

fn reset_of(d: &Value) -> Option<u64> {
    ["reset_time", "resetTime", "reset_at"].iter().find_map(|k| reset_ms(&d[*k]))
}

/// Newer answers: `usages.limit_5h` / `limit_7d` / `limit_month_total` with `used_ratio` 0–1. Older ones: the week in
/// `usage` (`used` of `limit`) and shorter windows in `limits[]` (`window.duration` × `timeUnit`, `detail`).
fn report(body: &Value) -> ProviderUsage {
    let plan = body.pointer("/user/membership/level").and_then(Value::as_str).filter(|p| !p.is_empty()).map(|p| p.trim_start_matches("LEVEL_").to_string());
    let mut windows = Vec::new();
    for (key, minutes) in [("limit_5h", 300), ("limit_7d", 10080), ("limit_month_total", 43_200)] {
        let w = &body["usages"][key];
        if let Some(r) = num(&w["used_ratio"]) {
            windows.push(UsageWindow::new(window_label(minutes), r * 100.0, reset_of(w), None));
        }
    }
    if windows.is_empty() {
        for l in body["limits"].as_array().into_iter().flatten() {
            let unit = match l["window"]["timeUnit"].as_str() {
                Some("TIME_UNIT_MINUTE") => 1,
                Some("TIME_UNIT_HOUR") => 60,
                Some("TIME_UNIT_DAY") => 1440,
                _ => continue,
            };
            let (Some(duration), Some(share)) = (num(&l["window"]["duration"]), counted(&l["detail"])) else { continue };
            windows.push(UsageWindow::new(window_label(duration as u64 * unit), share, reset_of(&l["detail"]), None));
        }
        if let Some(share) = counted(&body["usage"]) {
            windows.push(UsageWindow::new(window_label(10080), share, reset_of(&body["usage"]), None));
        }
    }
    if windows.is_empty() {
        return ProviderUsage { plan, ..ProviderUsage::failed("no limits in Kimi's answer") };
    }
    ProviderUsage::of(windows, plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_ratio_pools() {
        // CodexBar's recorded shape (Tests/CodexBarTests/KimiRatioPoolTests.swift).
        let body = json!({"usages": {
            "limit_5h": {"used_ratio": 0.625, "reset_time": "2026-09-14T05:00:00Z"},
            "limit_7d": {"used_ratio": 0.125, "reset_time": "2026-09-20T00:00:00Z"},
            "limit_month_total": {"used_ratio": 0.0056, "reset_time": "2026-10-17T00:00:00Z"},
            "limit_month_code": {"used_ratio": 0, "reset_time": "2026-10-17T00:00:00Z"}},
            "user": {"membership": {"level": "LEVEL_PRO"}}});
        let r = report(&body);
        assert_eq!(r.plan.as_deref(), Some("PRO"));
        let got: Vec<(&str, f64)> = r.windows.iter().map(|w| (w.label.as_str(), (w.used_percent * 100.0).round() / 100.0)).collect();
        assert_eq!(got, [("5h", 62.5), ("week", 12.5), ("month", 0.56)]);
        assert_eq!(r.windows[1].resets_at, super::super::parse_iso_ms("2026-09-20T00:00:00Z"));
    }

    #[test]
    fn reads_the_older_counts() {
        let body = json!({"usage": {"limit": "2048", "used": "512", "remaining": "1536", "resetTime": "2026-01-09T15:23:13.716839300Z"},
            "limits": [{"window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"}, "detail": {"limit": "200", "used": "150", "remaining": "50", "resetTime": "2026-01-05T10:00:00Z"}}]});
        let r = report(&body);
        let got: Vec<(&str, f64)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent)).collect();
        assert_eq!(got, [("5h", 75.0), ("week", 25.0)]);
        assert!(r.windows[1].resets_at.is_some());
        assert!(report(&json!({})).error.unwrap().starts_with("no "));
    }

    #[test]
    fn waits_for_the_cli_to_renew_its_token() {
        let creds = json!({"access_token": "a", "refresh_token": "r", "expires_at": 1000});
        assert_eq!(token(&creds, 900_000_000), Err("sign-in expired: run the agent once to refresh it"));
        assert_eq!(token(&json!({"access_token": "a", "expires_at": "2000000000"}), 0), Ok("a".to_string()));
        assert_eq!(token(&json!({}), 0), Err(NOT_SIGNED_IN));
    }
}
