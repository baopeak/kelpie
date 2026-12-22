//! Devin CLI (`devin`) per-session conversation discovery, crash isolation and stale-lock cleanup.
//!
//! Why Devin needs dedicated handling:
//! 1. By default `devin` runs in `daemon` process-model mode where every TUI pane connects to a
//!    single shared background daemon process; if that daemon crashes, every open Devin pane dies
//!    at once and none has a 1-to-1 OS PID. Kelpie launches `devin` with `--process-model in-process`
//!    (unless the user explicitly passed `--process-model`) so each pane is isolated and owns its
//!    own PID.
//! 2. Each active `in-process` Devin session writes `<devin_cli_dir>/session_locks/<slug>.lock`
//!    (e.g. `super-button.lock`) containing `<pid>\n`. Matching a Kelpie session's live (or crashed)
//!    process tree PIDs against `session_locks/*.lock` gives the exact `agent_session_id` even when
//!    multiple Devin sessions run concurrently in the same directory and even if `devin` crashes
//!    before firing a `PreToolUse` hook.
//! 3. When `devin` crashes (`thoát ngang`), `<slug>.lock` remains on disk with the dead PID.
//!    Cleaning `<slug>.lock` when its PID is dead (or reused by a non-Devin process) ensures
//!    `devin --process-model in-process --resume <slug>` never fails to re-acquire its lock.

use std::collections::{BTreeMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use kelpie_proto::command::NoWindow as _;

pub fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Locates Devin CLI's state directory (`session_locks/`, `sessions.db`).
/// Respects `KELPIE_DEVIN_CLI_DIR` in the session or daemon environment for isolated tests.
pub fn cli_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(d) = env.get("KELPIE_DEVIN_CLI_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(d));
    }
    if let Some(d) = std::env::var_os("KELPIE_DEVIN_CLI_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(d));
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = env.get("APPDATA").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(dirs::config_dir) {
            return Some(appdata.join("devin").join("cli"));
        }
        None
    }
    #[cfg(not(windows))]
    {
        let mut candidates = Vec::new();
        if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()).map(PathBuf::from)) {
            candidates.push(xdg.join("devin").join("cli"));
        }
        if let Some(home) = env.get("HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(dirs::home_dir) {
            candidates.push(home.join(".local").join("share").join("devin").join("cli"));
            candidates.push(home.join("Library").join("Application Support").join("devin").join("cli"));
            candidates.push(home.join(".config").join("devin").join("cli"));
        }
        if let Some(data_local) = dirs::data_local_dir() {
            candidates.push(data_local.join("devin").join("cli"));
        }
        for c in &candidates {
            if c.join("session_locks").is_dir() || c.join("sessions.db").is_file() {
                return Some(c.clone());
            }
        }
        candidates.into_iter().next()
    }
}

/// True when `<cli_dir>/session_locks/<session_id>.lock` currently exists and records one of `pids`.
pub fn lock_matches_pids(cli_dir: &Path, session_id: &str, pids: &[u32]) -> bool {
    if !valid_session_id(session_id) || pids.is_empty() {
        return false;
    }
    let path = cli_dir.join("session_locks").join(format!("{session_id}.lock"));
    read_lock_pid(&path).is_some_and(|pid| pids.contains(&pid))
}

fn read_lock_pid(path: &Path) -> Option<u32> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 64];
    let n = f.read(&mut buf).ok()?;
    std::str::from_utf8(&buf[..n]).ok()?.trim().parse::<u32>().ok().filter(|p| *p > 0)
}

/// Finds the exact Devin `session_id` (e.g. `super-button`) whose `.lock` file records one of
/// `pids`, skipping any `excluded_ids` already owned by sibling Kelpie sessions.
pub fn session_id_for_pids(cli_dir: &Path, pids: &[u32], excluded_ids: &HashSet<String>) -> Option<String> {
    if pids.is_empty() {
        return None;
    }
    let entries = std::fs::read_dir(cli_dir.join("session_locks")).ok()?;
    let mut best: Option<(SystemTime, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Some(slug) = path.file_stem().and_then(|s| s.to_str()).filter(|s| valid_session_id(s)) else {
            continue;
        };
        if excluded_ids.contains(slug) {
            continue;
        }
        let Some(lock_pid) = read_lock_pid(&path) else {
            continue;
        };
        if !pids.contains(&lock_pid) {
            continue;
        }
        let mtime = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(prev_t, _)| mtime >= *prev_t) {
            best = Some((mtime, slug.to_string()));
        }
    }
    best.map(|(_, slug)| slug)
}

/// Removes `<cli_dir>/session_locks/<session_id>.lock` if and only if its recorded PID is no longer
/// a running `devin` process (dead after a crash or reused by an unrelated process).
pub fn clean_stale_lock(cli_dir: &Path, session_id: &str) -> bool {
    if !valid_session_id(session_id) {
        return false;
    }
    let path = cli_dir.join("session_locks").join(format!("{session_id}.lock"));
    let Some(pid) = read_lock_pid(&path) else {
        return false;
    };
    if crate::procs::is_live_exe_stem(pid, "devin") {
        return false;
    }
    std::fs::remove_file(&path).is_ok()
}

/// True when `args` already explicitly passes `--process-model` or `--process-model=...`.
pub fn args_have_process_model(args: &[String]) -> bool {
    args.iter().any(|a| a == "--process-model" || a.starts_with("--process-model="))
}

/// Strips `-c` / `--continue` / `-r` / `--resume [<id>]` from `user_args` when Kelpie is passing an
/// explicit `Resume::Id` or `Resume::Latest` on restart, preventing conflicting flags on `devin`.
pub fn strip_conversation_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut skip_next_if_value = false;
    for a in args {
        if skip_next_if_value {
            skip_next_if_value = false;
            if !a.starts_with('-') {
                continue;
            }
        }
        if matches!(a.as_str(), "-c" | "--continue") || a.starts_with("--resume=") {
            continue;
        }
        if matches!(a.as_str(), "-r" | "--resume") {
            skip_next_if_value = true;
            continue;
        }
        out.push(a.clone());
    }
    out
}

fn norm_cwd(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !s.ends_with(":/") {
        s.pop();
    }
    if cfg!(windows) || cfg!(target_os = "macos") {
        s.make_ascii_lowercase();
    }
    s
}

/// Parses `devin list --format json` output and picks the most recently active unowned session in `cwd`.
pub fn parse_cli_list_for_cwd(json_bytes: &[u8], cwd: &str, excluded_ids: &HashSet<String>) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(json_bytes).ok()?;
    let items = v.as_array().or_else(|| v.get("sessions").and_then(|s| s.as_array()))?;
    let wanted = norm_cwd(cwd);
    let mut best: Option<(i64, String)> = None;
    for (idx, item) in items.iter().enumerate() {
        let Some(id) = item.get("id").or_else(|| item.get("short_id")).and_then(|s| s.as_str()).filter(|s| valid_session_id(s)) else {
            continue;
        };
        if excluded_ids.contains(id) {
            continue;
        }
        if let Some(wd) = item.get("working_directory").or_else(|| item.get("cwd")).and_then(|s| s.as_str()).filter(|s| !s.is_empty()) {
            if !wanted.is_empty() && norm_cwd(wd) != wanted {
                continue;
            }
        }
        let ts = item
            .get("last_activity_at")
            .or_else(|| item.get("updated_at"))
            .and_then(|t| t.as_i64().or_else(|| t.as_str().and_then(kelpie_proto::usage::parse_iso_ms).map(|m| m as i64)))
            // `devin list` already orders newest-first; preserve list order when timestamps tie or are absent.
            .unwrap_or_else(|| -(idx as i64));
        if best.as_ref().is_none_or(|(prev_ts, _)| ts > *prev_ts) {
            best = Some((ts, id.to_string()));
        }
    }
    best.map(|(_, id)| id)
}

/// Fallback when a Devin session exited without a matching `.lock` file or hook report: queries
/// `devin list --format json --process-model in-process` in `cwd` and skips sessions owned by sibling panes.
pub fn discover_from_cli_list(cwd: &str, excluded_ids: &HashSet<String>) -> Option<String> {
    if std::env::var_os("KELPIE_E2E").is_some() {
        return None;
    }
    let exe = kelpie_proto::command::which("devin")?;
    let mut cmd = Command::new(exe);
    cmd.args(["list", "--format", "json", "--process-model", "in-process"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .no_window();
    if Path::new(cwd).is_dir() {
        cmd.current_dir(cwd);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.take(512 * 1024).read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let start = std::time::Instant::now();
    let out = loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break rx.recv_timeout(Duration::from_secs(2)).ok()?,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < Duration::from_secs(4) => std::thread::sleep(Duration::from_millis(40)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    parse_cli_list_for_cwd(&out, cwd, excluded_ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_each_concurrent_devin_pane_to_its_exact_lock_slug_and_cleans_crashed_locks() {
        let dir = std::env::temp_dir().join(format!("kelpie-devin-locks-{}", uuid::Uuid::new_v4()));
        let locks = dir.join("session_locks");
        std::fs::create_dir_all(&locks).unwrap();

        // Three concurrent Devin panes in the exact same project folder, each holding its own PID lock.
        std::fs::write(locks.join("sore-august.lock"), "999991\n").unwrap();
        std::fs::write(locks.join("super-button.lock"), "999992\n").unwrap();
        std::fs::write(locks.join("elderly-carpenter.lock"), "999993\n").unwrap();

        let none = HashSet::new();
        assert_eq!(session_id_for_pids(&dir, &[100, 999992], &none).as_deref(), Some("super-button"));
        assert_eq!(session_id_for_pids(&dir, &[999991], &none).as_deref(), Some("sore-august"));
        assert_eq!(session_id_for_pids(&dir, &[999993], &none).as_deref(), Some("elderly-carpenter"));
        assert!(lock_matches_pids(&dir, "super-button", &[999992]));
        assert!(!lock_matches_pids(&dir, "super-button", &[999991]));

        // Excluded IDs already claimed by sibling panes are skipped.
        let excluded: HashSet<String> = ["super-button".to_string()].into_iter().collect();
        assert_eq!(session_id_for_pids(&dir, &[999992], &excluded), None);

        // Stale crashed lock (dead PID 999992) is safely removed before `--resume super-button`.
        assert!(clean_stale_lock(&dir, "super-button"));
        assert!(!locks.join("super-button.lock").exists());

        // A lock held by a live non-devin PID (such as the current test runner process: PID reuse!) is ALSO cleaned.
        let reused_pid = std::process::id();
        std::fs::write(locks.join("reused-pid.lock"), format!("{reused_pid}\n")).unwrap();
        assert!(clean_stale_lock(&dir, "reused-pid"));
        assert!(!locks.join("reused-pid.lock").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_devin_cli_list_filtering_cwd_and_owned_siblings() {
        let raw = br#"[
            {"id": "elderly-carpenter", "working_directory": "D:\\Works\\ai-affiliate", "last_activity_at": "2026-12-22T08:00:00Z"},
            {"id": "super-button", "working_directory": "D:\\Works\\ai-affiliate", "last_activity_at": "2026-12-22T07:30:00Z"},
            {"id": "other-repo", "working_directory": "D:\\Works\\other", "last_activity_at": "2026-12-22T09:00:00Z"}
        ]"#;
        let owned: HashSet<String> = ["elderly-carpenter".to_string()].into_iter().collect();
        assert_eq!(
            parse_cli_list_for_cwd(raw, "d:/works/ai-affiliate/", &owned).as_deref(),
            if cfg!(windows) || cfg!(target_os = "macos") { Some("super-button") } else { None }
        );
        assert_eq!(
            parse_cli_list_for_cwd(raw, "D:\\Works\\ai-affiliate", &owned).as_deref(),
            Some("super-button")
        );
    }

    #[test]
    fn strips_conflicting_conversation_flags_on_resume() {
        let args: Vec<String> = ["--process-model", "in-process", "-c", "--resume", "old-slug", "--permission-mode", "bypass"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            strip_conversation_args(&args),
            vec!["--process-model", "in-process", "--permission-mode", "bypass"]
        );
    }
}
