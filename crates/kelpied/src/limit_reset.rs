//! When a subscription's usage limit lifts, read from the words the agent prints when it stops on one,
//! plus fallback probes against the agent's local rollout/usage output when its stop message names no clock time.
//!
//! - Claude Code: "You've hit your 5-hour limit · resets 3:20am (Asia/Ho_Chi_Minh)" or "… · resets Nov 26, 12pm (…)"
//! - Codex CLI: "You've hit your usage limit… Try again at Dec 22, 2026 3:20 PM." or "… 2026-12-22 15:20:00 UTC"
//! - Antigravity (`agy`): "You have exhausted your quota on this model." (time read from `agy usage --json` or meter)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use regex::Regex;

/// A reset further away than this is not a usage window (the same bound as the timers').
const MAX_AHEAD: Duration = Duration::days(8);

/// "(resets [at] | try again at) [Mon DD[, YYYY][,| at]] H[:MM[:SS]][am|pm]".
fn clock_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:resets(?:\s+at)?|try\s+again\s+at)\s+(?:(?P<mon>[a-z]{3,9})\.?\s+(?P<day>\d{1,2})(?:(?:,\s*|\s+)(?P<year>20\d{2}))?(?:,\s*|\s+at\s+|\s+))?(?P<h>\d{1,2})(?::(?P<m>\d{2})(?::(?P<s>\d{2}))?)?\s*(?P<ap>am|pm)?(?:[^a-z0-9:]|$)",
        )
        .expect("reset clock pattern")
    })
}

/// "(resets [at] | try again at) YYYY-MM-DD[T ]HH:MM[:SS] [am|pm] [UTC|Z]".
fn iso_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:resets(?:\s+at)?|try\s+again\s+at)\s+(?P<y>20\d{2})-(?P<mo>\d{2})-(?P<d>\d{2})[T\s]+(?P<h>\d{1,2}):(?P<m>\d{2})(?::(?P<s>\d{2}))?\s*(?P<ap>am|pm)?\s*(?P<utc>utc|z)?(?:[^a-z0-9:]|$)",
        )
        .expect("reset iso pattern")
    })
}

/// "(resets | try again) in [Xh] [Ym]" (relative window duration printed at the moment a turn stops).
fn duration_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:resets|try\s+again)\s+in\s+(?:(?P<h>\d{1,3})\s*h(?:ours?|rs?)?(?:\s+|,\s*|$))?(?:(?P<m>\d{1,3})\s*m(?:in(?:ute)?s?)?)?(?:[^a-z0-9]|$)",
        )
        .expect("reset duration pattern")
    })
}

fn month(name: &str) -> Option<u32> {
    const NAMES: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let lower = name.to_ascii_lowercase();
    let i = NAMES.iter().position(|m| lower.starts_with(m))?;
    // "Nov" and "November" are a month; "Novel" is not.
    let full = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"][i];
    (lower.len() == 3 || full == lower || (lower == "sept")).then_some(i as u32 + 1)
}

/// A wall-clock time as "15:40" in local time, for skip reasons ("limited until 15:40").
pub fn clock_hhmm(ms: u64) -> String {
    match Local.timestamp_millis_opt(ms as i64).single() {
        Some(t) => t.format("%H:%M").to_string(),
        None => "??:??".into(),
    }
}

/// The reset time `text` names, as wall-clock ms, read in local time.
pub fn reset_at_ms(text: &str) -> Option<u64> {
    reset_at(text, Local::now()).map(|t| t.timestamp_millis()).and_then(|ms| u64::try_from(ms).ok())
}

fn parse_hour(hour: u32, has_minutes: bool, ap: Option<&str>) -> Option<u32> {
    match ap.map(str::to_ascii_lowercase).as_deref() {
        Some(ap @ ("am" | "pm")) => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            Some((hour % 12) + if ap == "pm" { 12 } else { 0 })
        }
        // A 24-hour clock needs its minutes: a bare "resets 3" says nothing sure.
        None if has_minutes => Some(hour),
        _ => None,
    }
}

/// The reset time `text` names, after `now` and no more than eight days ahead, in `now`'s zone.
pub fn reset_at<Tz: TimeZone>(text: &str, now: DateTime<Tz>) -> Option<DateTime<Tz>> {
    let zone = now.timezone();
    if let Some(caps) = iso_pattern().captures_iter(text).last() {
        let y: i32 = caps["y"].parse().ok()?;
        let mo: u32 = caps["mo"].parse().ok()?;
        let d: u32 = caps["d"].parse().ok()?;
        let h = parse_hour(caps["h"].parse().ok()?, true, caps.name("ap").map(|m| m.as_str()))?;
        let m: u32 = caps["m"].parse().ok()?;
        let s: u32 = caps.name("s").map_or(Some(0), |x| x.as_str().parse().ok())?;
        let ndt = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, m, s)?;
        let at = if caps.name("utc").is_some() {
            Utc.from_utc_datetime(&ndt).with_timezone(&zone)
        } else {
            zone.from_local_datetime(&ndt).single()?
        };
        if at > now && at <= now.clone() + MAX_AHEAD {
            return Some(at);
        }
        return None;
    }

    if let Some(caps) = clock_pattern().captures_iter(text).last() {
        let hour = parse_hour(caps["h"].parse().ok()?, caps.name("m").is_some(), caps.name("ap").map(|m| m.as_str()))?;
        let minute: u32 = caps.name("m").map_or(Some(0), |m| m.as_str().parse().ok())?;
        let second: u32 = caps.name("s").map_or(Some(0), |s| s.as_str().parse().ok())?;
        let time = NaiveTime::from_hms_opt(hour, minute, second)?;
        let local_now = now.naive_local();
        let at: NaiveDateTime = match (caps.name("mon"), caps.name("day")) {
            (Some(mon), Some(day)) => {
                let (mon, day) = (month(mon.as_str())?, day.as_str().parse::<u32>().ok()?);
                if let Some(year) = caps.name("year") {
                    let y: i32 = year.as_str().parse().ok()?;
                    NaiveDate::from_ymd_opt(y, mon, day)?.and_time(time)
                } else {
                    let this_year = NaiveDate::from_ymd_opt(local_now.year(), mon, day)?.and_time(time);
                    if this_year < local_now - Duration::days(1) {
                        NaiveDate::from_ymd_opt(local_now.year() + 1, mon, day)?.and_time(time)
                    } else {
                        this_year
                    }
                }
            }
            (None, None) => {
                // A time alone: the next time the clock shows it. One that passed within the hour is a reset that is (or was
                // just) due, read late or rounded down ("resets 3:20am" at 3:20:31): tomorrow's would wait a day for nothing.
                let today = local_now.date().and_time(time);
                if today > local_now {
                    today
                } else if local_now - today < Duration::hours(1) {
                    return None;
                } else {
                    today + Duration::days(1)
                }
            }
            _ => return None,
        };
        let at = zone.from_local_datetime(&at).single()?;
        return (at > now && at <= now.clone() + MAX_AHEAD).then_some(at);
    }

    if let Some(caps) = duration_pattern().captures_iter(text).last() {
        let h: i64 = caps.name("h").map_or(Some(0), |x| x.as_str().parse().ok())?;
        let m: i64 = caps.name("m").map_or(Some(0), |x| x.as_str().parse().ok())?;
        let total_mins = h * 60 + m;
        if total_mins > 0 {
            let at = now.clone() + Duration::minutes(total_mins);
            if at <= now + MAX_AHEAD {
                return Some(at);
            }
        }
    }
    None
}

/// Whether an agent's error/assistant message reports a subscription usage or model-quota window stop
/// (excluding permanent billing/prepaid stops that cannot recover by waiting for a window reset).
pub fn is_usage_limit_text(kind: &str, text: &str) -> bool {
    let lower = text.to_lowercase().replace('’', "'");
    // Permanent billing/wallet depletion never lifts on a window timer.
    if lower.contains("prepaid balance is insufficient")
        || lower.contains("workspace is out of credits")
        || lower.contains("hit your spend cap")
        || lower.contains("paused usage on your account")
        || lower.contains("usage frozen by an administrator")
    {
        return false;
    }
    match kind {
        "codex" => {
            lower.contains("you've hit your usage limit")
                || lower.contains("you hit your usage limit")
                || lower.contains("usage_limit_reached")
                || lower.contains("workspace_owner_usage_limit_reached")
                || lower.contains("workspace_member_usage_limit_reached")
        }
        "agy" => {
            lower.contains("you have exhausted your quota on this model")
                || lower.contains("quota_exhausted")
                || (lower.contains("resource_exhausted") && lower.contains("quota"))
        }
        "claude" => {
            (lower.contains("you've hit your ") && lower.contains(" limit"))
                || lower.contains("claude usage limit reached")
        }
        "devin" => lower.contains("reached your") && lower.contains("usage limit"),
        _ => {
            lower.contains("you've hit your usage limit")
                || lower.contains("you have exhausted your quota on this model")
                || (lower.contains("you've hit your ") && lower.contains(" limit") && lower.contains("resets"))
        }
    }
}

fn looks_like_quoted_code_or_diff(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if t.starts_with("//")
        || t.starts_with('#')
        || t.starts_with('+')
        || t.starts_with('-')
        || t.starts_with('|')
        || t.starts_with("diff ")
        || t.starts_with("@@")
    {
        return true;
    }
    // Line-numbered grep / compiler / rust / python output (`123: ...`, `123| ...`, `path/file.rs:42: ...`) or string literals.
    let after_digits = t.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_digits.len() < t.len() && (after_digits.starts_with(':') || after_digits.starts_with('|')) {
        return true;
    }
    if let Some((prefix, rest)) = t.split_once(':') {
        if !prefix.is_empty()
            && !prefix.contains(' ')
            && !prefix.eq_ignore_ascii_case("error")
            && !prefix.eq_ignore_ascii_case("warning")
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    t.contains("\"You've hit your")
        || t.contains("'You've hit your")
        || t.contains("\"You have exhausted your quota")
        || t.contains("'You have exhausted your quota")
        || t.contains("`You have exhausted your quota")
        || t.contains("`You've hit your")
}

/// Inspects the bottom lines of a quiet terminal screen for a genuine usage-limit stop of `kind`.
/// Returns `Some(reset_at_ms)` when the turn stopped on a usage limit (`Some(Some(ms))` when the screen
/// also names the reset time, `Some(None)` when the time must come from the usage probe / meter).
pub fn detect_screen_limit(kind: &str, screen_tail: &str) -> Option<Option<u64>> {
    detect_screen_limit_at(kind, screen_tail, Local::now().fixed_offset())
}

fn detect_screen_limit_at(kind: &str, screen_tail: &str, now: DateTime<chrono::FixedOffset>) -> Option<Option<u64>> {
    if matches!(kind, "shell" | "custom" | "") {
        return None;
    }
    let clean_lines: Vec<&str> = screen_tail
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !looks_like_quoted_code_or_diff(l))
        .collect();
    if clean_lines.is_empty() {
        return None;
    }
    // Join consecutive lines so a wrapped message ("You've hit your usage limit...\nTry again at Dec 22, 2026 3:20 PM.") reads whole.
    let window = clean_lines[clean_lines.len().saturating_sub(12)..].join(" ");
    if !is_usage_limit_text(kind, &window) {
        return None;
    }
    Some(reset_at(&window, now).and_then(|dt| u64::try_from(dt.timestamp_millis()).ok()))
}

/// Best-effort local probe for the exact reset timestamp (wall-clock ms) when `kind` stopped on a usage limit
/// without printing a clock time on screen (works even when Kelpie's desktop window is closed).
pub fn probe_external_reset_ms(kind: &str, env: &BTreeMap<String, String>, model: Option<&str>, now_ms: u64) -> Option<u64> {
    if std::env::var_os("KELPIE_E2E").is_some() {
        return None;
    }
    match kind {
        "codex" => probe_codex_rollout_reset_ms(env, now_ms),
        "agy" => probe_agy_cli_reset_ms(model, now_ms),
        _ => None,
    }
}

fn probe_codex_rollout_reset_ms(env: &BTreeMap<String, String>, now_ms: u64) -> Option<u64> {
    let home = env
        .get("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()).map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))?;
    let sessions = home.join("sessions");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut stack = vec![sessions];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p);
            } else if p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                if let Ok(mtime) = e.metadata().and_then(|m| m.modified()) {
                    if best.as_ref().is_none_or(|(prev, _)| mtime > *prev) {
                        best = Some((mtime, p));
                    }
                }
            }
        }
    }
    let (_, path) = best?;
    // Read the last 128 KB of the newest rollout for the latest `rate_limits` snapshot.
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(128 * 1024);
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = String::new();
    let _ = f.take(128 * 1024).read_to_string(&mut buf);
    for line in buf.lines().rev() {
        if !line.contains("rate_limits") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let Some(rl) = v.pointer("/payload/rate_limits").or_else(|| v.get("rate_limits")) else { continue };
        let mut full_resets = Vec::new();
        for key in ["primary", "secondary"] {
            let w = &rl[key];
            let used = w["used_percent"].as_f64().or_else(|| w["usedPercent"].as_f64()).unwrap_or(0.0);
            let reset = w["resets_at"]
                .as_u64()
                .or_else(|| w["resetsAt"].as_u64())
                .map(|t| if t > 1_000_000_000_000 { t } else { t * 1000 });
            if used >= 99.9 {
                if let Some(r) = reset.filter(|r| *r > now_ms) {
                    full_resets.push(r);
                }
            }
        }
        if let Some(max_reset) = full_resets.into_iter().max() {
            return Some(max_reset);
        }
    }
    None
}

fn find_agy_exe() -> Option<PathBuf> {
    if let Some(p) = kelpie_proto::command::which("agy") {
        return Some(p);
    }
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let p = Path::new(&local).join("agy").join("bin").join("agy.exe");
            if p.is_file() {
                return Some(p);
            }
        }
    } else if let Some(home) = dirs::home_dir() {
        for cand in [home.join(".local/bin/agy"), home.join(".agy/bin/agy"), PathBuf::from("/opt/homebrew/bin/agy"), PathBuf::from("/usr/local/bin/agy")] {
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn parse_agy_usage_reset_ms(v: &serde_json::Value, model: Option<&str>, now_ms: u64) -> Option<u64> {
    let groups = v.pointer("/command/data/groups").or_else(|| v.get("groups"))?.as_array()?;
    let model_lower = model.unwrap_or("").to_ascii_lowercase();
    let wants_gemini = model_lower.contains("gemini") || model_lower.contains("neon") || model_lower.contains("carbon") || model_lower.contains("helium") || model_lower.contains("hydrogen");
    let wants_claude_gpt = model_lower.contains("claude") || model_lower.contains("gpt") || model_lower.contains("sonnet") || model_lower.contains("opus");

    let mut matched_group_resets = Vec::new();
    let mut any_group_resets = Vec::new();

    for g in groups {
        let gname = g["displayName"].as_str().or_else(|| g["name"].as_str()).unwrap_or("").to_ascii_lowercase();
        let mut group_full = Vec::new();
        for b in g["buckets"].as_array().into_iter().flatten() {
            let rem = b["remainingFraction"].as_f64().or_else(|| b["remaining_fraction"].as_f64());
            let reset_str = b["resetTime"].as_str().or_else(|| b["reset_time"].as_str());
            if let (Some(rem), Some(rs)) = (rem, reset_str) {
                if rem <= 0.0005 {
                    if let Some(ms) = kelpie_proto::usage::parse_iso_ms(rs).filter(|ms| *ms > now_ms) {
                        group_full.push(ms);
                    }
                }
            }
        }
        if let Some(group_lift) = group_full.into_iter().max() {
            let group_matches = (wants_gemini && gname.contains("gemini"))
                || (wants_claude_gpt && (gname.contains("claude") || gname.contains("gpt")))
                || (!model_lower.is_empty() && gname.contains(&model_lower));
            if group_matches {
                matched_group_resets.push(group_lift);
            }
            any_group_resets.push(group_lift);
        }
    }
    if let Some(ms) = matched_group_resets.into_iter().max() {
        return Some(ms);
    }
    any_group_resets.into_iter().min()
}

fn probe_agy_cli_reset_ms(model: Option<&str>, now_ms: u64) -> Option<u64> {
    use kelpie_proto::command::NoWindow as _;
    use std::io::Read as _;
    use std::process::{Command, Stdio};

    let exe = find_agy_exe()?;
    let mut cmd = Command::new(exe);
    cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .no_window();
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(1 << 20).read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let start = std::time::Instant::now();
    let out = loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break rx.recv_timeout(std::time::Duration::from_secs(3)).ok()?,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(12) => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let v: serde_json::Value = serde_json::from_slice(&out).ok()?;
    parse_agy_usage_reset_ms(&v, model, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    /// Ho Chi Minh City time, 2026-11-24 10:00.
    fn now() -> DateTime<FixedOffset> {
        FixedOffset::east_opt(7 * 3600).unwrap().with_ymd_and_hms(2026, 11, 24, 10, 0, 0).unwrap()
    }

    fn at(text: &str) -> Option<String> {
        reset_at(text, now()).map(|t| t.format("%Y-%m-%d %H:%M").to_string())
    }

    #[test]
    fn reads_the_times_claude_prints() {
        assert_eq!(at("You've hit your 5-hour limit · resets 3:20pm (Asia/Ho_Chi_Minh)").as_deref(), Some("2026-11-24 15:20"));
        assert_eq!(at("You've hit your 5-hour limit · resets 3:20am (Asia/Ho_Chi_Minh)").as_deref(), Some("2026-11-25 03:20"), "past today: tomorrow");
        assert_eq!(at("You've hit your 5-hour limit · resets 7:40pm").as_deref(), Some("2026-11-24 19:40"));
        assert_eq!(at("You've hit your 5-hour limit · resets 6pm (Asia/Ho_Chi_Minh)").as_deref(), Some("2026-11-24 18:00"));
        assert_eq!(at("You've hit your session limit · resets 12am (Asia/Ho_Chi_Minh)").as_deref(), Some("2026-11-25 00:00"));
        assert_eq!(at("You've hit your session limit · resets 12pm").as_deref(), Some("2026-11-24 12:00"));
        assert_eq!(at("Limit reached · resets 15:30").as_deref(), Some("2026-11-24 15:30"), "a 24-hour clock");
        assert_eq!(at("Claude usage limit reached. Your limit resets at 4pm.").as_deref(), Some("2026-11-24 16:00"));
    }

    #[test]
    fn reads_a_date() {
        assert_eq!(at("You've hit your weekly limit · resets Nov 26, 12pm (Asia/Ho_Chi_Minh)").as_deref(), Some("2026-11-26 12:00"));
        assert_eq!(at("You've hit your weekly limit · resets Nov 26, 3:20am").as_deref(), Some("2026-11-26 03:20"));
        assert_eq!(at("You've hit your weekly limit · resets Dec 1 at 9am").as_deref(), Some("2026-12-01 09:00"));
        assert_eq!(at("You've hit your weekly limit · resets November 30, 9am").as_deref(), Some("2026-11-30 09:00"));
        // The turn of the year.
        let dec30 = FixedOffset::east_opt(0).unwrap().with_ymd_and_hms(2026, 12, 30, 10, 0, 0).unwrap();
        assert_eq!(reset_at("resets Jan 2, 9am", dec30).map(|t| t.format("%Y-%m-%d").to_string()).as_deref(), Some("2027-01-02"));
    }

    #[test]
    fn refuses_what_it_cannot_be_sure_of() {
        for text in [
            "You've hit your 5-hour limit",
            "resets soon",
            "resets 3",
            "resets 13pm",
            "resets 0am",
            "resets 3:75pm",
            "resets 25:00",
            "resets Novel 26, 12pm",
            "resets Feb 30, 12pm",
            // Long past, or too far ahead: not a usage window.
            "resets Nov 20, 12pm",
            "resets Dec 20, 12pm",
            "the 3pm build resets nothing",
        ] {
            assert_eq!(at(text), None, "{text}");
        }
    }

    #[test]
    fn a_time_just_past_is_not_taken_for_tomorrow() {
        let zone = FixedOffset::east_opt(7 * 3600).unwrap();
        let at = |h, m, s| zone.with_ymd_and_hms(2026, 11, 24, h, m, s).unwrap();
        assert_eq!(reset_at("resets 3:20am", at(3, 20, 31)), None, "the reset is due: rounded down to the minute");
        assert_eq!(reset_at("resets 3:20am", at(3, 25, 0)), None);
        assert_eq!(reset_at("resets 3:20am", at(3, 20, 0)), None, "now is not ahead");
        assert_eq!(reset_at("resets 3:20am", at(4, 21, 0)).map(|t| t.format("%d %H:%M").to_string()).as_deref(), Some("25 03:20"));
    }

    #[test]
    fn the_last_reset_named_wins() {
        assert_eq!(at("resets 1pm · resets 2pm").as_deref(), Some("2026-11-24 14:00"));
    }

    #[test]
    fn reads_codex_try_again_and_relative_windows() {
        assert_eq!(
            at("You've hit your usage limit. Upgrade to Pro (https://chatgpt.com/explore/pro), visit https://chatgpt.com/codex/settings/usage to purchase more credits, or try again at Nov 24, 2026 3:20 PM.").as_deref(),
            Some("2026-11-24 15:20")
        );
        assert_eq!(
            at("You've hit your usage limit for GPT-5.3-Codex-Spark. Try again at Nov 26 at 9:05 AM.").as_deref(),
            Some("2026-11-26 09:05")
        );
        assert_eq!(
            at("You've hit your usage limit. Try again at 3:20 PM.").as_deref(),
            Some("2026-11-24 15:20")
        );
        assert_eq!(
            at("Rate limit reached. Try again at 2026-11-24 10:30:00 UTC.").as_deref(),
            Some("2026-11-24 17:30")
        );
        assert_eq!(
            at("Usage limit reached · resets in 2h 15m").as_deref(),
            Some("2026-11-24 12:15")
        );
    }

    #[test]
    fn detects_real_screen_limits_without_false_positives() {
        // Real Codex and Antigravity stops match.
        let codex_screen = "› Continue implementing auth\n\n■ You've hit your usage limit. Try again at Nov 24, 2026 3:20 PM.\n";
        let expected_ms = u64::try_from(
            FixedOffset::east_opt(7 * 3600).unwrap().with_ymd_and_hms(2026, 11, 24, 15, 20, 0).unwrap().timestamp_millis()
        ).unwrap();
        assert_eq!(detect_screen_limit_at("codex", codex_screen, now()), Some(Some(expected_ms)));

        let agy_screen = "Error: You have exhausted your quota on this model.\n";
        assert_eq!(detect_screen_limit_at("agy", agy_screen, now()), Some(None));

        // Diffs, comments, grep output, quoted string literals, and permanent billing stops do NOT trigger.
        for benign in [
            "+ let msg = \"You've hit your usage limit\";",
            "- Error: You have exhausted your quota on this model.",
            "// You've hit your usage limit. Try again at 3:20 PM.",
            "crates/kelpied/src/limit_reset.rs:42: You have exhausted your quota on this model.",
            "Your organization's prepaid balance is insufficient to run this request.",
            "You hit your spend cap for this billing cycle.",
            "Your workspace is out of credits.",
        ] {
            assert_eq!(detect_screen_limit_at("codex", benign, now()), None, "must ignore: {benign}");
            assert_eq!(detect_screen_limit_at("agy", benign, now()), None, "must ignore: {benign}");
        }
    }

    #[test]
    fn parses_agy_usage_json_for_matching_model_group() {
        let now_ms = kelpie_proto::usage::parse_iso_ms("2026-11-24T10:00:00Z").unwrap();
        let gemini_reset = "2026-11-24T12:00:00Z";
        let claude_reset = "2026-11-28T00:00:00Z";
        let v = serde_json::json!({
            "command": {
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "window": "5h", "remaining_fraction": 0.0, "reset_time": gemini_reset },
                                { "window": "weekly", "remaining_fraction": 0.4, "reset_time": "2026-11-29T00:00:00Z" }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                { "window": "weekly", "remaining_fraction": 0.0001, "reset_time": claude_reset }
                            ]
                        }
                    ]
                }
            }
        });
        assert_eq!(
            parse_agy_usage_reset_ms(&v, Some("Gemini 2.5 Pro"), now_ms),
            kelpie_proto::usage::parse_iso_ms(gemini_reset)
        );
        assert_eq!(
            parse_agy_usage_reset_ms(&v, Some("Claude Sonnet 4.5"), now_ms),
            kelpie_proto::usage::parse_iso_ms(claude_reset)
        );
        // Unknown model falls back to earliest full group reset so a short 5h window isn't blocked by an unrelated weekly bucket.
        assert_eq!(
            parse_agy_usage_reset_ms(&v, None, now_ms),
            kelpie_proto::usage::parse_iso_ms(gemini_reset)
        );
    }
}
