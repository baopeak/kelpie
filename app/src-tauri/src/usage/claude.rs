//! Claude Code: the limits its status line last received in a session Kelpie started (`kelpie_proto::claude_limits`,
//! kept by `kelpied hook claude-status`), per config home. Nothing is asked of Anthropic and no token is read: the
//! numbers exist only once a session has had an answer, and they are shown with the time they were reported. The plan
//! comes from the profile Claude Code keeps (`.claude.json`), not from the credentials.

use std::path::{Path, PathBuf};

use kelpie_proto::claude_limits;
use serde_json::Value;

use super::{capitalized, env_dir, home, read_json_file, window_label, ProviderUsage, UsageWindow};

pub fn default_dir() -> PathBuf {
    env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home().join(".claude"))
}

/// Not reported yet (no session since the update, an API-key login): quiet in the app.
pub const NONE_YET: &str = "no limits reported yet: they come with the next Claude Code session started in Kelpie";

pub fn usage(data_dir: &Path, config_dir: &Path, now_ms: u64) -> ProviderUsage {
    let plan = plan(config_dir);
    let Some(record) = claude_limits::read(&claude_limits::file_for(data_dir, config_dir)) else {
        return ProviderUsage { plan, ..ProviderUsage::failed(NONE_YET) };
    };
    let windows = windows(&record.limits, now_ms);
    if windows.is_empty() {
        return ProviderUsage { plan, updated_at: Some(record.at), ..ProviderUsage::failed("no limits reported since the last reset") };
    }
    ProviderUsage { windows, plan, updated_at: Some(record.at), error: None }
}

/// The kept windows that have not reset since (a reset one says nothing about now; Claude Code drops it as well).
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

/// "Max 5x", "Pro", "Team": the plan Claude Code's profile names. `.claude.json` sits in the config home when
/// `CLAUDE_CONFIG_DIR` is set, else in the home folder.
fn plan(config_dir: &Path) -> Option<String> {
    let profile = read_json_file(&config_dir.join(".claude.json")).or_else(|| (config_dir == home().join(".claude")).then(|| read_json_file(&home().join(".claude.json"))).flatten())?;
    plan_of(&profile["oauthAccount"])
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
        // Past the five hours' reset only the week is left.
        assert_eq!(windows(&limits, 2_000_000).iter().map(|w| w.label.as_str()).collect::<Vec<_>>(), ["week", "month"]);
        assert!(windows(&limits, 9_000_000).is_empty());
    }

    #[test]
    fn reads_the_record_the_status_line_kept() {
        let dir = std::env::temp_dir().join(format!("kelpie-claude-usage-{}", std::process::id()));
        let config = dir.join("account");
        std::fs::create_dir_all(&config).unwrap();
        let none = usage(&dir, &config, 0);
        assert_eq!(none.error.as_deref(), Some(NONE_YET));
        assert!(none.error.unwrap().starts_with("no "), "quiet in the app");
        let input = json!({"rate_limits": {"five_hour": {"used_percentage": 12, "resets_at": 4_000_000_000u64}}});
        claude_limits::record(&claude_limits::file_for(&dir, &config), &input, 5_000).unwrap();
        std::fs::write(config.join(".claude.json"), r#"{"oauthAccount":{"organizationType":"claude_max","organizationRateLimitTier":"default_claude_max_20x"}}"#).unwrap();
        let u = usage(&dir, &config, 6_000);
        assert_eq!((u.windows.len(), u.windows[0].used_percent, u.updated_at, u.plan.as_deref()), (1, 12.0, Some(5_000), Some("Max 20x")));
        assert!(u.error.is_none());
        // Another account has its own record.
        assert_eq!(usage(&dir, &dir.join("other"), 6_000).error.as_deref(), Some(NONE_YET));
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
