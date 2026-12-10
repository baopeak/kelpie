//! Antigravity: its own CLI says the account's quota, `agy usage --json` (the same as `/usage` in a session). Kelpie
//! reads no Antigravity token. Checked on agy 1.5.24: the command asks Code Assist `loadCodeAssist` and
//! `fetchAvailableModels` and nothing else (no model request, no conversation, 0 tokens in its answer); it starts agy's
//! own update check at most every 15 minutes as any agy start does. On Windows that check starts `agy --bg-updater`
//! detached, which runs `agy --version` in a console of its own: with Windows Terminal as the default terminal that is a
//! window flashing open and shut, whatever window flags Kelpie passes (and `AGY_CLI_DISABLE_AUTO_UPDATE` does not stop
//! it, agy 1.5.24). So on Windows Kelpie asks only while agy's last update check is under 15 minutes old (agy then
//! skips it): the numbers follow while the person uses agy, which is when they change. Kelpie only reads that file's
//! time, never writes it, so agy's own updates are untouched. Its log goes to a temporary file that is removed, so no
//! file is left behind. It runs at most every 15 minutes, or on Refresh (the app keeps 30 s between those), with a
//! time limit, no shell and no window.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use super::{home, now_ms, num, reset_ms, window_label, ProviderUsage, UsageWindow};

/// The quiet error when agy says nothing Kelpie understands (the app then shows its own measure).
pub const NO_QUOTA: &str = "no quota in Antigravity's answer";
const EVERY: Duration = Duration::from_secs(15 * 60);
const MANUAL_EVERY: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(30);

static LAST: Mutex<Option<(Instant, ProviderUsage)>> = Mutex::new(None);

pub fn usage(manual: bool) -> ProviderUsage {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, u)) = last.as_ref() {
        if at.elapsed() < if manual { MANUAL_EVERY } else { EVERY } {
            return u.clone();
        }
    }
    let Some(exe) = find_agy() else { return ProviderUsage::failed("no Antigravity CLI (agy) found") };
    if cfg!(windows) && !update_check_recent(&home(), SystemTime::now()) {
        // Asking now would start agy's update check and flash its console: keep what was last said.
        return last.as_ref().map(|(_, u)| u.clone()).unwrap_or_else(|| ProviderUsage::failed(WAITS_FOR_AGY));
    }
    let u = match run(&exe) {
        Some(out) => ProviderUsage { updated_at: Some(now_ms()), ..report(&out) },
        None => ProviderUsage::failed("agy usage did not answer"),
    };
    *last = Some((Instant::now(), u.clone()));
    u
}

/// The quiet error before agy has been used lately (Windows): the chip then shows Kelpie's own measure.
pub const WAITS_FOR_AGY: &str = "Antigravity's quota is read while agy is in use";
/// How long agy skips its update check after one (its `auto_updater`, "less than 15 minutes ago"), with a margin.
const UPDATE_FAST_PATH: Duration = Duration::from_secs(14 * 60);

/// True while agy's last update check (`~/.gemini/antigravity-cli/last_check.timestamp`, by its time) is recent
/// enough that `agy usage` skips the next one.
fn update_check_recent(home: &std::path::Path, now: SystemTime) -> bool {
    let stamp = home.join(".gemini").join("antigravity-cli").join("last_check.timestamp");
    std::fs::metadata(stamp).and_then(|m| m.modified()).ok().and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age < UPDATE_FAST_PATH)
}

/// agy on PATH, else where its installer puts it (a desktop app may not see the shell's PATH).
fn find_agy() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["agy.exe"] } else { &["agy"] };
    let on_path = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).find_map(|d| names.iter().map(|n| d.join(n)).find(|f| f.is_file())));
    on_path.or_else(|| {
        let mut known = Vec::new();
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                known.push(PathBuf::from(local).join("agy").join("bin").join("agy.exe"));
            }
        } else {
            known.extend([home().join(".local/bin/agy"), home().join(".agy/bin/agy"), PathBuf::from("/opt/homebrew/bin/agy"), PathBuf::from("/usr/local/bin/agy")]);
        }
        known.into_iter().find(|f| f.is_file())
    })
}

/// Runs `agy usage --json` with its log in a temporary file, removed afterwards; its JSON answer, or None.
fn run(exe: &std::path::Path) -> Option<Value> {
    let log = std::env::temp_dir().join(format!("kelpie-agy-usage-{}-{}.log", std::process::id(), now_ms()));
    let mut cmd = Command::new(exe);
    cmd.arg("--log-file").arg(&log).args(["usage", "--json"]).current_dir(std::env::temp_dir()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = run_with_timeout(cmd, TIMEOUT);
    let _ = std::fs::remove_file(&log);
    serde_json::from_slice(&out?).ok()
}

fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    // Read on a thread of its own: a process agy leaves running (its updater) could hold the pipe open past its exit.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(1 << 20).read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return rx.recv_timeout(Duration::from_secs(5)).ok(),
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// agy's window names ("weekly", "5h", "daily") in minutes.
fn minutes(window: &str) -> Option<u64> {
    match window {
        "weekly" | "week" => return Some(10080),
        "daily" | "day" => return Some(1440),
        "monthly" | "month" => return Some(43_200),
        _ => {}
    }
    let unit = window.chars().last()?;
    let n: u64 = window[..window.len() - unit.len_utf8()].parse().ok()?;
    Some(n * match unit {
        'm' => 1,
        'h' => 60,
        'd' => 1440,
        'w' => 10080,
        _ => return None,
    })
}

/// `command.data.groups[]` (models that share limits) with their `buckets[]`: `remaining_fraction` 0–1, `window`,
/// `reset_time`. A group's name labels its windows.
fn report(v: &Value) -> ProviderUsage {
    let mut windows = Vec::new();
    for g in v.pointer("/command/data/groups").and_then(Value::as_array).into_iter().flatten() {
        let model = g["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string);
        for b in g["buckets"].as_array().into_iter().flatten() {
            let (Some(left), Some(mins)) = (num(&b["remaining_fraction"]), b["window"].as_str().and_then(minutes)) else { continue };
            windows.push(UsageWindow::new(window_label(mins), (1.0 - left.clamp(0.0, 1.0)) * 100.0, reset_ms(&b["reset_time"]), model.clone()));
        }
    }
    if windows.is_empty() {
        return ProviderUsage::failed(NO_QUOTA);
    }
    ProviderUsage::of(windows, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The shape `agy usage --json` printed on agy 1.5.24 (numbers and texts changed).
    fn answer() -> Value {
        json!({
            "conversation_id": "", "status": "SUCCESS", "response": "…", "duration_seconds": 0, "num_turns": 0,
            "usage": {"input_tokens": 0, "output_tokens": 0, "thinking_tokens": 0, "cache_read_tokens": 0, "total_tokens": 0},
            "command": {"name": "usage", "data": {"description": "…", "groups": [
                {"name": "Gemini Models", "description": "…", "buckets": [
                    {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.25, "reset_time": "2026-12-09T13:34:35Z"},
                    {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.8, "reset_time": "2026-12-05T03:11:53Z"}
                ]},
                {"name": "Claude and GPT models", "description": "…", "buckets": [
                    {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"}
                ]}
            ]}}
        })
    }

    #[test]
    fn reads_every_group_and_window() {
        let r = report(&answer());
        let got: Vec<(&str, i64, Option<&str>)> = r.windows.iter().map(|w| (w.label.as_str(), w.used_percent.round() as i64, w.model.as_deref())).collect();
        assert_eq!(got, [("week", 75, Some("Gemini Models")), ("5h", 20, Some("Gemini Models")), ("week", 0, Some("Claude and GPT models"))]);
        assert_eq!(r.windows[0].resets_at, super::super::parse_iso_ms("2026-12-09T13:34:35Z"));
        assert_eq!(r.windows[2].resets_at, None, "an unused window has no reset");
        assert!(r.error.is_none());
    }

    #[test]
    fn anything_else_is_quiet() {
        for v in [json!({}), json!({"status": "ERROR", "response": "You are not logged into Antigravity."}), json!({"command": {"data": {"groups": [{"buckets": [{"window": "fortnightly", "remaining_fraction": 0.5}]}]}}}), json!("text")] {
            assert_eq!(report(&v).error.as_deref(), Some(NO_QUOTA), "{v}");
        }
        assert!(NO_QUOTA.starts_with("no "));
    }

    #[test]
    fn names_windows() {
        assert_eq!(minutes("weekly"), Some(10080));
        assert_eq!(minutes("5h"), Some(300));
        assert_eq!(minutes("30m"), Some(30));
        assert_eq!(minutes("2w"), Some(20160));
        assert_eq!(minutes("h"), None);
        assert_eq!(minutes(""), None);
    }

    #[test]
    fn asks_only_while_agy_s_update_check_is_recent() {
        let home = std::env::temp_dir().join(format!("kelpie-agy-stamp-{}", std::process::id()));
        let dir = home.join(".gemini").join("antigravity-cli");
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        assert!(!update_check_recent(&home, now), "no stamp: agy would check for updates");
        std::fs::write(dir.join("last_check.timestamp"), "").unwrap();
        assert!(update_check_recent(&home, now + Duration::from_secs(60)));
        assert!(!update_check_recent(&home, now + Duration::from_secs(15 * 60)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_program_past_its_time_is_stopped() {
        let mut cmd = if cfg!(windows) { let mut c = Command::new("ping"); c.args(["-n", "30", "127.0.0.1"]); c } else { let mut c = Command::new("sleep"); c.arg("30"); c };
        cmd.stdout(Stdio::piped());
        let start = Instant::now();
        assert_eq!(run_with_timeout(cmd, Duration::from_millis(300)), None);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
