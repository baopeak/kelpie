//! GitHub Copilot: the monthly premium-request and chat quotas GitHub reports for the account
//! (`api.github.com/copilot_internal/user`, the endpoint Copilot's editors read; not a documented API), with the Copilot
//! CLI's own sign-in, found where the CLI looks for it: `COPILOT_GITHUB_TOKEN`, then the OS credential store (service
//! `copilot-cli`; read on Windows only: elsewhere reading another program's keychain entry would ask the person for
//! their password), then the plain-text `config.json` the CLI keeps when there is no credential store. Only read.

use std::path::PathBuf;

use serde_json::Value;

use super::{capitalized, env_dir, home, num, read_json, read_json_file, reset_ms, window_label, ProviderUsage, UsageWindow, NOT_SIGNED_IN, USER_AGENT};

fn token() -> Option<String> {
    std::env::var("COPILOT_GITHUB_TOKEN").ok().filter(|t| looks_like_token(t)).or_else(credential_store).or_else(|| {
        let dir: PathBuf = env_dir("COPILOT_HOME").unwrap_or_else(|| home().join(".copilot"));
        read_json_file(&dir.join("config.json")).and_then(|c| token_in(&c))
    })
}

/// The kinds of token the Copilot CLI accepts (OAuth, GitHub App, fine-grained); a classic PAT (`ghp_`) it refuses.
fn looks_like_token(t: &str) -> bool {
    ["gho_", "ghu_", "github_pat_"].iter().any(|p| t.starts_with(p)) && t.len() < 512 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A token kept in the CLI's `config.json`: under a key that names tokens (`copilot_tokens`, `token`...), the last
/// signed-in user's first.
fn token_in(config: &Value) -> Option<String> {
    fn walk(v: &Value, under_token_key: bool, out: &mut Vec<String>) {
        match v {
            Value::String(s) if under_token_key && looks_like_token(s) => out.push(s.clone()),
            Value::Object(o) => o.iter().for_each(|(k, x)| walk(x, under_token_key || k.to_ascii_lowercase().contains("token"), out)),
            Value::Array(a) => a.iter().for_each(|x| walk(x, under_token_key, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(config, false, &mut found);
    found.into_iter().next()
}

/// Windows Credential Manager: the credentials whose target names `copilot-cli` (Node keychain modules name it
/// `copilot-cli/<account>` or `<account>.copilot-cli`). Only their secret is looked at.
#[cfg(windows)]
fn credential_store() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Security::Credentials::{CredEnumerateW, CredFree, CREDENTIALW, CRED_ENUMERATE_FLAGS};
    let mut count = 0u32;
    let mut creds: *mut *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: on success Windows hands back `count` credential pointers, freed below; each target name is NUL-terminated.
    unsafe {
        CredEnumerateW(PCWSTR::null(), Some(CRED_ENUMERATE_FLAGS(0)), &mut count, &mut creds).ok()?;
        let mut found = None;
        for i in 0..count as usize {
            let c = &**creds.add(i);
            let named = !c.TargetName.is_null() && c.TargetName.to_string().is_ok_and(|t| t.to_ascii_lowercase().contains("copilot-cli"));
            if !named || c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                continue;
            }
            let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            if let Some(t) = decode_secret(blob).filter(|t| looks_like_token(t)) {
                found = Some(t);
                break;
            }
        }
        CredFree(creds as *const std::ffi::c_void);
        found
    }
}

#[cfg(not(windows))]
fn credential_store() -> Option<String> {
    None
}

/// A stored secret as UTF-8 (Node keychain modules) or UTF-16 (Windows' own tools).
#[cfg_attr(not(windows), allow(dead_code))]
fn decode_secret(blob: &[u8]) -> Option<String> {
    if let Ok(s) = std::str::from_utf8(blob) {
        if !s.contains('\0') {
            return Some(s.trim().to_string());
        }
    }
    (blob.len() % 2 == 0).then(|| String::from_utf16_lossy(&blob.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).trim_end_matches('\0').trim().to_string())
}

pub fn usage(agent: &ureq::Agent) -> ProviderUsage {
    let Some(token) = token() else { return ProviderUsage::failed(NOT_SIGNED_IN) };
    let resp = agent
        .get("https://api.github.com/copilot_internal/user")
        .header("Authorization", &format!("token {token}"))
        .header("Accept", "application/json")
        .header("X-GitHub-Api-Version", "2025-04-01")
        .header("User-Agent", USER_AGENT)
        .call();
    match read_json(resp) {
        Ok(body) => report(&body),
        Err(e) => ProviderUsage::failed(e),
    }
}

/// `quota_snapshots`: `premium_interactions` (the plan's monthly premium requests; the agent's chip) and `chat`, each
/// with `percent_remaining` 0–100 (or `remaining` of `entitlement`); `unlimited` ones and empty placeholders are
/// skipped. Free plans: `monthly_quotas` with `limited_user_quotas` left. They reset at `quota_reset_date`.
fn report(body: &Value) -> ProviderUsage {
    let plan = body["copilot_plan"].as_str().filter(|p| !p.is_empty()).map(capitalized);
    if body["access_type_sku"] == "subscription_ended" {
        return ProviderUsage { plan, ..ProviderUsage::failed("no Copilot subscription (it has ended)") };
    }
    let resets_at = reset_ms(&body["quota_reset_date"]).or_else(|| body["quota_reset_date"].as_str().and_then(|d| super::parse_iso_ms(&format!("{d}T00:00:00Z"))));
    let label = window_label(43_200);
    let mut windows = Vec::new();
    for (key, model) in [("premium_interactions", None), ("chat", Some("Chat")), ("completions", Some("Completions"))] {
        let s = &body["quota_snapshots"][key];
        if s.is_null() || s["unlimited"] == true {
            continue;
        }
        let (entitlement, remaining) = (num(&s["entitlement"]), num(&s["remaining"]));
        if entitlement == Some(0.0) && remaining == Some(0.0) {
            continue;
        }
        let used = num(&s["percent_remaining"]).map(|p| 100.0 - p).or_else(|| Some(100.0 - remaining? / entitlement.filter(|e| *e > 0.0)? * 100.0));
        if let Some(used) = used {
            windows.push(UsageWindow::new(label.clone(), used, resets_at, model.map(str::to_string)));
        }
    }
    if windows.is_empty() {
        for (key, model) in [("completions", None), ("chat", Some("Chat"))] {
            let (Some(total), Some(left)) = (num(&body["monthly_quotas"][key]).filter(|t| *t > 0.0), num(&body["limited_user_quotas"][key])) else { continue };
            windows.push(UsageWindow::new(label.clone(), 100.0 - left / total * 100.0, resets_at, model.map(str::to_string)));
        }
    }
    if windows.is_empty() {
        return ProviderUsage { plan, ..ProviderUsage::failed("no limits on this Copilot plan") };
    }
    ProviderUsage::of(windows, plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_monthly_quotas() {
        // CodexBar's recorded shape (Tests/CodexBarTests/CopilotUsageModelsTests.swift).
        let body = json!({"copilot_plan": "free", "assigned_date": "2025-01-01", "quota_reset_date": "2025-02-01",
            "quota_snapshots": {
                "premium_interactions": {"entitlement": 500, "remaining": 450, "percent_remaining": 90, "quota_id": "premium_interactions"},
                "chat": {"entitlement": 300, "remaining": 150, "percent_remaining": 50, "quota_id": "chat"}}});
        let r = report(&body);
        assert_eq!(r.plan.as_deref(), Some("Free"));
        let got: Vec<(&str, i64, Option<&str>)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent.round() as i64, w.model.as_deref())).collect();
        assert_eq!(got, [("month", 10, None), ("month", 50, Some("Chat"))]);
        assert_eq!(r.windows[0].resets_at, super::super::parse_iso_ms("2025-02-01T00:00:00Z"));
    }

    #[test]
    fn skips_unlimited_and_placeholder_quotas() {
        let body = json!({"copilot_plan": "business", "quota_snapshots": {
            "premium_interactions": {"entitlement": "1000", "remaining": "250"},
            "chat": {"unlimited": true, "entitlement": 0, "remaining": 0},
            "completions": {"entitlement": 0, "remaining": 0}}});
        let r = report(&body);
        assert_eq!(r.windows.iter().map(|w| (w.used_percent.round() as i64, w.model.as_deref())).collect::<Vec<_>>(), [(75, None)]);
        let unlimited = report(&json!({"copilot_plan": "pro", "quota_snapshots": {"chat": {"unlimited": true}}}));
        assert!(unlimited.error.unwrap().starts_with("no "), "quiet");
        let ended = report(&json!({"access_type_sku": "subscription_ended"}));
        assert!(ended.error.unwrap().starts_with("no "));
    }

    #[test]
    fn reads_a_free_plans_older_fields() {
        let r = report(&json!({"monthly_quotas": {"chat": 50, "completions": 2000}, "limited_user_quotas": {"chat": 40, "completions": 500}}));
        assert_eq!(r.windows.iter().map(|w| (w.used_percent.round() as i64, w.model.as_deref())).collect::<Vec<_>>(), [(75, None), (20, Some("Chat"))]);
    }

    #[test]
    fn finds_a_token_only_where_one_belongs() {
        assert!(looks_like_token("gho_abc123"));
        assert!(!looks_like_token("ghp_abc123"), "classic PATs are refused by the CLI");
        let config = json!({"lastLoggedInUser": {"host": "https://github.com", "login": "gho_not_a_token_field"}, "copilot_tokens": {"https://github.com:me": "gho_xyz"}});
        assert_eq!(token_in(&config).as_deref(), Some("gho_xyz"));
        assert_eq!(token_in(&json!({"firstLaunchAt": "x"})), None);
        assert_eq!(decode_secret(b"gho_xyz").as_deref(), Some("gho_xyz"));
        let wide: Vec<u8> = "gho_xyz".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_secret(&wide).as_deref(), Some("gho_xyz"));
    }
}
