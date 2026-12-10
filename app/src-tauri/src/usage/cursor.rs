//! Cursor: the plan's use in the current billing cycle (`cursor.com/api/usage-summary`, the dashboard's own endpoint;
//! not a documented API), with the Cursor CLI's sign-in: the `accessToken` that `cursor-agent login` keeps in
//! `auth.json` when it stores its login in a file (`~/.config/cursor` or `$XDG_CONFIG_HOME/cursor`, `~/.cursor`). A
//! login kept in the macOS keychain is not read (that would ask for the person's password). Only read; an expired token
//! waits for the CLI to renew it.

use std::path::PathBuf;

use serde_json::Value;

use super::{capitalized, env_dir, home, jwt_claims, num, read_json, read_json_file, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN, USER_AGENT};

fn auth_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(x) = env_dir("XDG_CONFIG_HOME").filter(|p| p.is_absolute()) {
        files.push(x.join("cursor").join("auth.json"));
    }
    files.push(home().join(".config").join("cursor").join("auth.json"));
    files.push(home().join(".cursor").join("auth.json"));
    if let Some(appdata) = env_dir("APPDATA").filter(|_| cfg!(windows)) {
        files.push(appdata.join("Cursor").join("auth.json"));
    }
    files
}

struct Login {
    token: String,
    user: String,
}

/// The token and its user (the last `|` part of `sub`), when it is still valid for a minute.
fn login(auth: &Value, now_ms: u64) -> Result<Login, &'static str> {
    let token = auth["accessToken"].as_str().filter(|t| !t.is_empty()).ok_or(NOT_SIGNED_IN)?;
    let claims = jwt_claims(token).ok_or(NOT_SIGNED_IN)?;
    if claims["exp"].as_u64().is_some_and(|exp| exp * 1000 <= now_ms + 60_000) {
        return Err("sign-in expired: run the agent once to refresh it");
    }
    let user = claims["sub"].as_str().and_then(|s| s.rsplit('|').next()).filter(|u| !u.is_empty() && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))).ok_or(NOT_SIGNED_IN)?;
    Ok(Login { token: token.to_string(), user: user.to_string() })
}

pub fn usage(agent: &ureq::Agent, now_ms: u64) -> ProviderUsage {
    let Some(auth) = auth_files().iter().find_map(|f| read_json_file(f)) else { return ProviderUsage::failed(NOT_SIGNED_IN) };
    let l = match login(&auth, now_ms) {
        Ok(l) => l,
        Err(e) => return ProviderUsage::failed(e),
    };
    let resp = agent
        .get("https://cursor.com/api/usage-summary")
        .header("Cookie", &format!("WorkosCursorSessionToken={}%3A%3A{}", l.user, l.token))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
        .call();
    match read_json(resp) {
        Ok(body) => report(&body),
        Err(e) => ProviderUsage::failed(e),
    }
}

/// `individualUsage.plan`: `totalPercentUsed` (else the average of `autoPercentUsed` and `apiPercentUsed`, else
/// `used`/`limit`), already in percent, for the billing cycle `billingCycleStart`..`billingCycleEnd`; then Auto and API
/// on their own. A plan without a limit has no window.
fn report(body: &Value) -> ProviderUsage {
    let plan = body["membershipType"].as_str().filter(|p| !p.is_empty()).map(capitalized);
    if body["isUnlimited"] == true {
        return ProviderUsage { plan, ..ProviderUsage::failed("no limit on this Cursor plan") };
    }
    let (start, end) = (reset_ms(&body["billingCycleStart"]), reset_ms(&body["billingCycleEnd"]));
    let label = match (start, end) {
        (Some(s), Some(e)) if e > s => window_label((e - s) / 60_000 / 1440 * 1440),
        _ => window_label(43_200),
    };
    let p = &body["individualUsage"]["plan"];
    let (auto, api) = (num(&p["autoPercentUsed"]), num(&p["apiPercentUsed"]));
    let total = num(&p["totalPercentUsed"])
        .or(match (auto, api) {
            (Some(a), Some(b)) => Some((a + b) / 2.0),
            (a, b) => b.or(a),
        })
        .or_else(|| Some(num(&p["used"])? / num(&p["limit"]).filter(|l| *l > 0.0)? * 100.0));
    let mut windows: Vec<UsageWindow> = total.into_iter().map(|t| UsageWindow::new(label.clone(), t, end, None)).collect();
    for (share, model) in [(auto, "Auto"), (api, "API")] {
        if let (Some(s), false) = (share, windows.is_empty()) {
            windows.push(UsageWindow::new(label.clone(), s, end, Some(model.to_string())));
        }
    }
    if windows.is_empty() {
        return ProviderUsage { plan, ..ProviderUsage::failed("no limits in Cursor's answer") };
    }
    ProviderUsage::of(windows, plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_billing_cycle() {
        // The shape CodexBar parses (CursorStatusProbe+UsageSummary.swift); amounts in cents, shares in percent.
        let body = json!({"billingCycleStart": "2026-11-20T00:00:00Z", "billingCycleEnd": "2026-12-20T00:00:00Z", "membershipType": "pro", "isUnlimited": false,
            "individualUsage": {"plan": {"enabled": true, "used": 1200, "limit": 2000, "remaining": 800, "autoPercentUsed": 30.0, "apiPercentUsed": 70.0, "totalPercentUsed": 60.0},
                                "onDemand": {"enabled": false}}});
        let r = report(&body);
        assert_eq!(r.plan.as_deref(), Some("Pro"));
        let got: Vec<(&str, f64, Option<&str>)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent, w.model.as_deref())).collect();
        assert_eq!(got, [("month", 60.0, None), ("month", 30.0, Some("Auto")), ("month", 70.0, Some("API"))]);
        assert_eq!(r.windows[0].resets_at, super::super::parse_iso_ms("2026-12-20T00:00:00Z"));
        // Small shares stay small: 0.36 is 0.36 %.
        let small = report(&json!({"individualUsage": {"plan": {"totalPercentUsed": 0.36}}}));
        assert_eq!(small.windows[0].used_percent, 0.36);
        // Only used and limit.
        let counted = report(&json!({"individualUsage": {"plan": {"used": 500, "limit": 2000}}}));
        assert_eq!(counted.windows[0].used_percent, 25.0);
        assert!(report(&json!({"isUnlimited": true})).error.unwrap().starts_with("no "));
        assert!(report(&json!({})).error.unwrap().starts_with("no "));
    }

    #[test]
    fn uses_a_token_only_while_it_is_valid() {
        // {"sub":"auth0|user_1","exp":1800000000}
        let token = "e30.eyJzdWIiOiJhdXRoMHx1c2VyXzEiLCJleHAiOjE4MDAwMDAwMDB9.sig";
        let auth = json!({"accessToken": token, "refreshToken": "r"});
        let l = login(&auth, 1_700_000_000_000).ok().unwrap();
        assert_eq!(l.user, "user_1");
        assert_eq!(login(&auth, 1_800_000_000_000).err(), Some("sign-in expired: run the agent once to refresh it"));
        assert_eq!(login(&json!({}), 0).err(), Some(NOT_SIGNED_IN));
    }
}
