//! The status line of the Claude Code sessions Kelpie starts (`kelpied hook claude-status`, set in their `--settings`).
//! It keeps the plan limits Claude Code passes it (`rate_limits`, see `kelpie_proto::claude_limits`) for the usage
//! meter, then shows the person's own status line: the `statusLine` command of their settings (local, project, then
//! user, as Claude Code picks it) runs with the same input through the shell Claude Code would use, and its output is
//! printed as it is. Without one nothing is printed. The person's settings files are only read.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Marks Kelpie's own status line command: a person's status line that is Kelpie's is not run again.
pub const SUBCOMMAND: &str = "hook claude-status";

/// The person's status line gets this long; Claude Code cancels a slow one too when the next update comes.
const CHAINED_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs as the status line; returns the exit code to end with.
pub fn run() -> i32 {
    let mut raw = Vec::new();
    let _ = std::io::stdin().take(1 << 20).read_to_end(&mut raw);
    let input: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let config_dir = config_dir();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let _ = kelpie_proto::claude_limits::record(&kelpie_proto::claude_limits::file_for(&kelpie_proto::data_dir(), &config_dir), &input, now_ms);
    let Some(command) = user_status_line(&input, &config_dir) else { return 0 };
    match run_chained(&shell_argv(&command, git_bash().as_deref()), &raw, CHAINED_TIMEOUT) {
        Some((code, out)) => {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(&out);
            let _ = stdout.flush();
            code
        }
        None => 1,
    }
}

/// Claude Code's config home for this session: `CLAUDE_CONFIG_DIR` (an account), else `~/.claude`.
pub fn config_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".claude"))
}

/// The settings files that may hold the person's status line, the one Claude Code prefers first.
fn settings_files(input: &Value, config_dir: &Path) -> Vec<PathBuf> {
    let project = ["/workspace/project_dir", "/workspace/current_dir", "/cwd"]
        .iter()
        .find_map(|p| input.pointer(p).and_then(Value::as_str).filter(|s| !s.is_empty()).map(PathBuf::from))
        .or_else(|| std::env::current_dir().ok());
    let mut files = Vec::new();
    if let Some(p) = project {
        files.push(p.join(".claude").join("settings.local.json"));
        files.push(p.join(".claude").join("settings.json"));
    }
    files.push(config_dir.join("settings.json"));
    files
}

/// The person's own status line command, if their settings have one (and it is not Kelpie's).
pub fn user_status_line(input: &Value, config_dir: &Path) -> Option<String> {
    pick_status_line(settings_files(input, config_dir).iter().map(|f| std::fs::read(f).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())))
}

/// The first `statusLine` among settings, most preferred first. A file that names one decides, even when it is not a
/// command Kelpie can run.
fn pick_status_line(settings: impl IntoIterator<Item = Option<Value>>) -> Option<String> {
    for s in settings.into_iter().flatten() {
        let Some(line) = s.get("statusLine").filter(|l| !l.is_null()) else { continue };
        let command = line["command"].as_str().map(str::trim).filter(|c| !c.is_empty() && line["type"].as_str().unwrap_or("command") == "command")?;
        return (!command.contains(SUBCOMMAND)).then(|| command.to_string());
    }
    None
}

/// The display options of the person's user-level status line that Kelpie's keeps (`padding`, `refreshInterval`,
/// `hideVimModeIndicator`): Kelpie's replaces theirs for the session, so it carries them.
pub fn user_display_options(config_dir: &Path) -> serde_json::Map<String, Value> {
    let settings: Option<Value> = std::fs::read(config_dir.join("settings.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let line = settings.as_ref().and_then(|s| s.get("statusLine")).and_then(Value::as_object);
    ["padding", "refreshInterval", "hideVimModeIndicator"].iter().filter_map(|k| line.and_then(|l| l.get(*k)).filter(|v| v.is_number() || v.is_boolean()).map(|v| (k.to_string(), v.clone()))).collect()
}

/// How Claude Code runs a status line: on Windows through Git Bash when it is installed, else PowerShell; elsewhere `sh`.
pub fn shell_argv(command: &str, git_bash: Option<&Path>) -> Vec<String> {
    if cfg!(windows) {
        match git_bash {
            Some(bash) => vec![bash.to_string_lossy().into_owned(), "-c".into(), command.into()],
            None => vec!["powershell".into(), "-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), command.into()],
        }
    } else {
        vec!["/bin/sh".into(), "-c".into(), command.into()]
    }
}

/// Git Bash, found as Claude Code finds it: `CLAUDE_CODE_GIT_BASH_PATH`, else beside `git` on PATH, else the usual
/// install folder. None off Windows.
fn git_bash() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    if let Some(p) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let from_git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).find(|d| d.join("git.exe").is_file()).and_then(|d| {
        // `<Git>\cmd\git.exe` or `<Git>\mingw64\bin\git.exe` → `<Git>\bin\bash.exe`.
        d.ancestors().skip(1).take(2).map(|root| root.join("bin").join("bash.exe")).find(|b| b.is_file())
    });
    from_git.or_else(|| {
        ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .flat_map(|base| [PathBuf::from(&base).join("Git").join("bin").join("bash.exe"), PathBuf::from(&base).join("Programs").join("Git").join("bin").join("bash.exe")])
            .find(|b| b.is_file())
    })
}

/// Runs `argv` with `input` on stdin; its exit code and what it printed, or None when it could not start. Past
/// `timeout` it is stopped. Its error output goes where Kelpie's goes (Claude Code's debug log).
pub fn run_chained(argv: &[String], input: &[u8], timeout: Duration) -> Option<(i32, Vec<u8>)> {
    let (program, args) = argv.split_first()?;
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use kelpie_proto::command::CREATE_NO_WINDOW;
        // No console window of its own: its output comes back through the pipe.
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // Its own process group, so a hung one is stopped with what it started (`sh -c` runs the command as a child).
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                #[cfg(unix)]
                // SAFETY: a signal to the process group this child leads (`process_group(0)` above).
                unsafe {
                    libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    // Stopped: nothing it printed is used, and a process it started may still hold the pipes open, so the threads are left to end
    // on their own rather than waited for.
    let Some(status) = status else { return Some((1, Vec::new())) };
    let _ = writer.join();
    let out = reader.join().unwrap_or_default();
    Some((status.code().unwrap_or(1), out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_preferred_settings_file_decides() {
        let line = |c: &str| Some(json!({"statusLine": {"type": "command", "command": c}}));
        assert_eq!(pick_status_line([None, line("node ~/project.mjs"), line("node ~/user.mjs")]), Some("node ~/project.mjs".into()));
        assert_eq!(pick_status_line([Some(json!({"model": "x"})), None, line("node ~/user.mjs")]), Some("node ~/user.mjs".into()));
        assert_eq!(pick_status_line([None, None, None]), None);
        // Kelpie's own, written to a settings file by hand, is not run again.
        assert_eq!(pick_status_line([line("\"C:/k/kelpied.exe\" hook claude-status")]), None);
        // An empty command in the preferred file means none, not the next file's.
        assert_eq!(pick_status_line([line("  "), line("node ~/user.mjs")]), None);
    }

    #[test]
    fn finds_the_project_settings_from_the_input() {
        let dir = std::env::temp_dir().join(format!("kelpie-statusline-{}", std::process::id()));
        let project = dir.join("project");
        let home = dir.join("home");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("settings.json"), r#"{"statusLine":{"type":"command","command":"echo user","padding":2,"refreshInterval":5}}"#).unwrap();
        let input = json!({"workspace": {"project_dir": project.to_string_lossy()}});
        assert_eq!(user_status_line(&input, &home).as_deref(), Some("echo user"));
        std::fs::write(project.join(".claude").join("settings.json"), r#"{"statusLine":{"type":"command","command":"echo project"}}"#).unwrap();
        assert_eq!(user_status_line(&input, &home).as_deref(), Some("echo project"));
        let opts = user_display_options(&home);
        assert_eq!(serde_json::Value::Object(opts), json!({"padding": 2, "refreshInterval": 5}));
        assert!(user_display_options(&project).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runs_through_the_shell_claude_code_uses() {
        if cfg!(windows) {
            assert_eq!(shell_argv("node ~/s.mjs", Some(Path::new("C:/Git/bin/bash.exe"))), ["C:/Git/bin/bash.exe", "-c", "node ~/s.mjs"]);
            assert_eq!(shell_argv("node ~/s.mjs", None)[0], "powershell");
        } else {
            assert_eq!(shell_argv("node ~/s.mjs", None), ["/bin/sh", "-c", "node ~/s.mjs"]);
        }
    }

    /// The chained status line gets the same input on stdin and its output comes back unchanged.
    #[test]
    fn chains_the_persons_status_line() {
        let input = br#"{"model":{"display_name":"Opus"}}"#;
        let echo: Vec<String> = if cfg!(windows) { vec!["findstr".into(), "^".into()] } else { vec!["/bin/sh".into(), "-c".into(), "cat".into()] };
        let (code, out) = run_chained(&echo, input, Duration::from_secs(10)).unwrap();
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8_lossy(&out).trim(), String::from_utf8_lossy(input));
        // Through the shell itself, as `run` does.
        let (code, out) = run_chained(&shell_argv("echo user-line", git_bash().as_deref()), input, Duration::from_secs(20)).unwrap();
        assert_eq!((code, String::from_utf8_lossy(&out).trim().to_string()), (0, "user-line".to_string()));
        // A failing one ends with its code, as Claude Code would see it.
        let fail: Vec<String> = if cfg!(windows) { vec!["cmd".into(), "/c".into(), "exit 3".into()] } else { vec!["/bin/sh".into(), "-c".into(), "exit 3".into()] };
        assert_eq!(run_chained(&fail, b"", Duration::from_secs(10)).unwrap().0, 3);
        assert!(run_chained(&["kelpie-no-such-program".to_string()], b"", Duration::from_secs(1)).is_none());
    }

    #[test]
    fn stops_a_status_line_that_hangs() {
        let slow: Vec<String> = if cfg!(windows) { vec!["ping".into(), "-n".into(), "30".into(), "127.0.0.1".into()] } else { vec!["/bin/sh".into(), "-c".into(), "sleep 30".into()] };
        let start = Instant::now();
        assert_eq!(run_chained(&slow, b"", Duration::from_millis(300)).unwrap(), (1, Vec::new()));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
