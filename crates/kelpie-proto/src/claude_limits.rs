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

/// A record no older than this is not written again when a new answer brought the same numbers: the "updated" time
/// stays honest without a write on every answer.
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

/// Two reset times this close (seconds) name the same window.
const SAME_WINDOW_S: u64 = 120;

/// Usage of a running window only grows, so a slightly lower number is an older answer that arrived late. A drop of
/// at least this many points in a session's own new answer is real (the provider reset the window early).
const REAL_DROP: f64 = 10.0;

/// Sessions remembered per account, the latest ones.
const SEEN_MAX: usize = 64;

/// The answer a session's numbers come from: a status line is redrawn many times with the same one.
fn answer_of(input: &Value, limits: &Value) -> String {
    format!("{}|{limits}", input["cost"]["total_api_duration_ms"])
}

/// `new` over `kept`, window by window, without going back to an older answer. `own_answer`: the session is known to
/// have had an answer since its last report; without it any lower number is taken for an old one.
fn newer(kept: &Value, new: &Value, own_answer: bool, now_ms: u64) -> Value {
    let mut out = new.clone();
    for (key, _) in WINDOWS {
        let (k, n) = (&kept[key], &new[key]);
        let Some(k_used) = k["used_percentage"].as_f64() else { continue };
        let k_reset = k["resets_at"].as_u64();
        if k_reset.is_some_and(|at| at * 1000 <= now_ms) {
            continue;
        }
        let Some(n_used) = n["used_percentage"].as_f64() else {
            if !own_answer {
                out[key] = k.clone();
            }
            continue;
        };
        let stale = match (k_reset, n["resets_at"].as_u64()) {
            (Some(a), Some(b)) if b + SAME_WINDOW_S < a => !own_answer || b * 1000 <= now_ms,
            (Some(a), Some(b)) if a + SAME_WINDOW_S < b => false,
            _ => n_used < k_used && (!own_answer || k_used - n_used < REAL_DROP),
        };
        if stale {
            out[key] = k.clone();
        }
    }
    out
}

/// Keeps the limits of a status line input; returns whether it wrote. All sessions of an account share the record, and
/// each knows only the limits of its own last answer, however long ago: a session that merely redraws its status line
/// changes neither the numbers nor their time.
pub fn record(path: &Path, input: &Value, now_ms: u64) -> std::io::Result<bool> {
    let Some(limits) = from_status(input) else { return Ok(false) };
    let session = input["session_id"].as_str().unwrap_or_default();
    let answer = answer_of(input, &limits);
    let old: Value = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null);
    let mut seen = old["seen"].as_object().cloned().unwrap_or_default();
    let before = seen.get(session).map(|s| s["answer"].as_str() == Some(answer.as_str()));
    if before == Some(true) {
        return Ok(false);
    }
    let kept_at = old["at"].as_u64().unwrap_or(0);
    let merged = newer(&old["limits"], &limits, before == Some(false), now_ms);
    let changed = merged != old["limits"];
    if before == Some(false) && !changed && now_ms.saturating_sub(kept_at) < REWRITE_AFTER_MS {
        return Ok(false);
    }
    // A session seen for the first time may be an old one: its numbers renew the time only when they are news.
    let at = if changed || before == Some(false) { now_ms } else { kept_at };
    seen.insert(session.to_string(), json!({ "answer": answer, "at": now_ms }));
    while seen.len() > SEEN_MAX {
        let Some(oldest) = seen.iter().min_by_key(|(_, s)| s["at"].as_u64().unwrap_or(0)).map(|(k, _)| k.clone()) else { break };
        seen.remove(&oldest);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    crate::durable::write(path, json!({ "limits": merged, "at": at, "seen": seen }).to_string().as_bytes())?;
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
    fn writes_when_an_answer_changed_them_or_a_minute_passed() {
        let dir = std::env::temp_dir().join(format!("kelpie-claude-limits-{}", std::process::id()));
        let path = file_for(&dir, Path::new("C:/Users/x/.claude"));
        assert!(record(&path, &input(), 1_000).unwrap());
        assert!(!record(&path, &input(), 30_000).unwrap(), "same numbers within the minute: no write");
        assert_eq!(read(&path).unwrap().at, 1_000);
        assert!(!record(&path, &input(), 70_000).unwrap(), "a redraw without a new answer does not renew the time");
        assert_eq!(read(&path).unwrap().at, 1_000);
        let mut more = input();
        more["cost"]["total_api_duration_ms"] = json!(900);
        assert!(record(&path, &more, 70_500).unwrap(), "a new answer with the same numbers renews it");
        assert_eq!(read(&path).unwrap().at, 70_500);
        more["rate_limits"]["five_hour"]["used_percentage"] = json!(30);
        assert!(record(&path, &more, 71_000).unwrap());
        assert_eq!(read(&path).unwrap(), Record { limits: from_status(&more).unwrap(), at: 71_000 });
        assert!(!record(&path, &json!({}), 200_000).unwrap(), "an input without limits keeps the last ones");
        assert_eq!(read(&path).unwrap().at, 71_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn report(session: &str, api_ms: u64, five: (f64, u64), week: (f64, u64)) -> Value {
        json!({
            "session_id": session,
            "cost": {"total_api_duration_ms": api_ms},
            "rate_limits": {
                "five_hour": {"used_percentage": five.0, "resets_at": five.1},
                "seven_day": {"used_percentage": week.0, "resets_at": week.1},
            }
        })
    }

    #[test]
    fn an_idle_session_never_puts_its_old_numbers_back() {
        let dir = std::env::temp_dir().join(format!("kelpie-claude-limits-idle-{}", std::process::id()));
        let path = file_for(&dir, Path::new("C:/Users/x/.claude"));
        let used = || {
            let l = read(&path).unwrap().limits;
            (l["five_hour"]["used_percentage"].as_f64().unwrap(), l["seven_day"]["used_percentage"].as_f64().unwrap())
        };
        let idle = report("idle", 10, (15.0, 20_000), (90.0, 90_000));
        record(&path, &idle, 1_000).unwrap();
        record(&path, &report("busy", 10, (61.0, 20_000), (96.0, 90_000)), 2_000).unwrap();
        assert_eq!(used(), (61.0, 96.0));
        // The idle one redraws, minutes later too: neither the numbers nor the time move.
        assert!(!record(&path, &idle, 3_000).unwrap());
        assert!(!record(&path, &idle, 600_000).unwrap());
        // One never seen (or forgotten) with old numbers is noted and changes nothing else.
        record(&path, &report("old", 10, (57.0, 20_000), (95.0, 90_000)), 601_000).unwrap();
        assert_eq!((used(), read(&path).unwrap().at), ((61.0, 96.0), 2_000));
        // An answer that arrives a little late does not count down.
        record(&path, &report("idle", 20, (60.0, 20_000), (96.0, 90_000)), 700_000).unwrap();
        assert_eq!(used(), (61.0, 96.0));
        // The window starts again: the new one wins, and an old session cannot bring the last one back.
        record(&path, &report("busy", 20, (2.0, 38_000), (97.0, 90_000)), 800_000).unwrap();
        record(&path, &report("late", 5, (61.0, 20_000), (96.0, 90_000)), 801_000).unwrap();
        assert_eq!(used(), (2.0, 97.0));
        // The provider resets the week early: a session's own new answer says so.
        record(&path, &report("busy", 30, (3.0, 38_000), (0.0, 90_000)), 900_000).unwrap();
        record(&path, &report("idle", 20, (60.0, 20_000), (96.0, 90_000)), 901_000).unwrap();
        assert_eq!(used(), (3.0, 0.0));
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
