//! Claude Code's plan limits as its own status line sees them. Claude Code gives a status line command the
//! session's JSON on stdin, and with a claude.ai subscription that JSON carries `rate_limits` (`five_hour`,
//! `seven_day`, behind a gateway `spend_limit`: each `used_percentage` 0–100 and `resets_at` in Unix seconds).
//! The status line Kelpie gives the sessions it starts (`kelpied hook claude-status`) keeps the last of them
//! here, one small file per Claude config home (account), and the desktop's usage meter reads it. No token is
//! read for it: the numbers are the ones Claude Code itself received with its last answer.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// The windows Kelpie keeps, as Claude Code names them, and their length in minutes (0: the gateway's period).
pub const WINDOWS: [(&str, u64); 3] = [("five_hour", 300), ("seven_day", 10080), ("spend_limit", 0)];

/// A record no older than this is not written again when nothing changed: the "updated" time stays honest without
/// a write on every status line update.
const REWRITE_AFTER_MS: u64 = 60_000;

/// Where the last limits of the Claude config home `config_dir` are kept.
pub fn file_for(data_dir: &Path, config_dir: &Path) -> PathBuf {
    data_dir.join("claude-limits").join(format!("{}.json", account_key(config_dir)))
}

/// A stable name for a config home: FNV-1a of its path with one separator style (and one case on Windows), so the
/// hook (which sees `CLAUDE_CONFIG_DIR`) and the app (which knows the account's folder) agree.
pub fn account_key(config_dir: &Path) -> String {
    let mut p = config_dir.to_string_lossy().replace('\\', "/");
    while p.len() > 1 && p.ends_with('/') {
        p.pop();
    }
    if cfg!(windows) {
        p = p.to_lowercase();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in p.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The limits in a status line input, reduced to what Kelpie shows; None when it has none (an API key, a session
/// before its first answer).
pub fn from_status(input: &Value) -> Option<Value> {
    let rl = input.get("rate_limits")?.as_object()?;
    let mut out = serde_json::Map::new();
    for (key, _) in WINDOWS {
        let w = &rl.get(key).cloned().unwrap_or(Value::Null);
        let Some(used) = w["used_percentage"].as_f64().filter(|u| u.is_finite()) else { continue };
        let mut kept = json!({ "used_percentage": used });
        if let Some(at) = w["resets_at"].as_f64().filter(|s| *s > 0.0) {
            kept["resets_at"] = json!(at as u64);
        }
        if key == "spend_limit" {
            if let Some(period) = w["period"].as_str() {
                kept["period"] = json!(period);
            }
        }
        out.insert(key.to_string(), kept);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// The kept record: `limits` as [`from_status`] made them, and when (ms since the epoch).
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub limits: Value,
    pub at: u64,
}

pub fn read(path: &Path) -> Option<Record> {
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(Record { limits: v.get("limits")?.clone(), at: v["at"].as_u64()? })
}

/// Keeps the limits of a status line input. Writes only when they changed or the record is a minute old; returns
/// whether it wrote.
pub fn record(path: &Path, input: &Value, now_ms: u64) -> std::io::Result<bool> {
    let Some(limits) = from_status(input) else { return Ok(false) };
    if read(path).is_some_and(|r| r.limits == limits && now_ms.saturating_sub(r.at) < REWRITE_AFTER_MS) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::durable::write(path, json!({ "limits": limits, "at": now_ms }).to_string().as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The documented status line input (code.claude.com/docs/en/statusline), trimmed to the fields that matter.
    fn input() -> Value {
        json!({
            "session_id": "abc",
            "model": {"display_name": "Opus"},
            "rate_limits": {
                "five_hour": {"used_percentage": 23.5, "resets_at": 1738425600},
                "seven_day": {"used_percentage": 41.2, "resets_at": 1738857600},
                "spend_limit": {"used_percentage": 62.8, "resets_at": 1740787200, "used_usd": 314.12, "limit_usd": 500, "period": "monthly"}
            }
        })
    }

    #[test]
    fn keeps_only_the_windows() {
        let l = from_status(&input()).unwrap();
        assert_eq!(l["five_hour"], json!({"used_percentage": 23.5, "resets_at": 1738425600u64}));
        assert_eq!(l["seven_day"]["used_percentage"], 41.2);
        assert_eq!(l["spend_limit"], json!({"used_percentage": 62.8, "resets_at": 1740787200u64, "period": "monthly"}), "no dollar figures kept");
        // No subscription, or before the first answer: nothing.
        assert_eq!(from_status(&json!({"model": {}})), None);
        assert_eq!(from_status(&json!({"rate_limits": {}})), None);
        // A window may be absent on its own, and a missing reset is no reset.
        let only = from_status(&json!({"rate_limits": {"seven_day": {"used_percentage": 5}, "five_hour": null}})).unwrap();
        assert_eq!(only, json!({"seven_day": {"used_percentage": 5.0}}));
    }

    #[test]
    fn writes_when_changed_or_a_minute_old() {
        let dir = std::env::temp_dir().join(format!("kelpie-claude-limits-{}", std::process::id()));
        let path = file_for(&dir, Path::new("C:/Users/x/.claude"));
        assert!(record(&path, &input(), 1_000).unwrap());
        assert!(!record(&path, &input(), 30_000).unwrap(), "same numbers within the minute: no write");
        assert_eq!(read(&path).unwrap().at, 1_000);
        assert!(record(&path, &input(), 70_000).unwrap(), "a minute later the time is renewed");
        let mut more = input();
        more["rate_limits"]["five_hour"]["used_percentage"] = json!(30);
        assert!(record(&path, &more, 71_000).unwrap());
        assert_eq!(read(&path).unwrap(), Record { limits: from_status(&more).unwrap(), at: 71_000 });
        assert!(!record(&path, &json!({}), 200_000).unwrap(), "an input without limits keeps the last ones");
        assert_eq!(read(&path).unwrap().at, 71_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_key_per_folder_whatever_the_separators() {
        let a = account_key(Path::new("C:\\Users\\x\\.claude\\"));
        let b = account_key(Path::new("C:/Users/x/.claude"));
        assert_eq!(a, b);
        assert_ne!(a, account_key(Path::new("C:/Users/x/AppData/Local/Kelpie/accounts/claude/work")));
        assert_eq!(a.len(), 16);
    }
}
