//! The command gate's hooks for agents whose hooks cannot be given for one run: Gemini (`~/.gemini/settings.json`, or
//! `$GEMINI_CLI_HOME/.gemini`) and Devin (its user `config.json`). Claude gets its own per run (`--settings`), and Codex its
//! own per run too (`-c hooks.*`, see `agents::codex_gate_args`), so neither has a file of the person's rewritten.
//!
//! The entries run `kelpied hook <cli>-gate` before the shell tool and `kelpied hook <cli>-gate-end` after it. Outside a Kelpie
//! session (no `KELPIE_SESSION_ID`) they print nothing and return at once, so the agent run on its own is unchanged.
//!
//! An entry is Kelpie's when its command runs a `kelpied` with `hook <cli>-gate`. Writing one:
//! - updates Kelpie's entry where it is (its place in the list never moves), or adds it at the end;
//! - leaves every other key and hook of the file as it was (the file's keys come back in alphabetical order);
//! - keeps a copy of the file as it was the first time (`<file>.kelpie-backup`);
//! - writes nothing when the file cannot be read as JSON (comments, a byte-order mark), and says so in the log.
//!
//! The daemon's path in the entries is the installed `kelpied` (the folder a runtime slot's `source.txt` names), which stays
//! the same across updates, so the file is written once. Only the real daemon writes them: a development build or a test
//! daemon (`KELPIE_DATA_DIR`) leaves the person's files alone unless `KELPIE_GATE_HOOK_FILES=1`. The entries are taken out with
//! the gate off (`KELPIE_COMMAND_GATE=0`) and when Kelpie is uninstalled (`kelpied gate-hooks off`).

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Agents whose files Kelpie writes the gate's entries into.
pub const FILE_AGENTS: [&str; 3] = ["gemini", "devin", "agy"];

/// Where an agent keeps the hooks, the events for before and after a tool, and its shell tool's matcher and timeout.
struct Target {
    file: PathBuf,
    before: &'static str,
    after: &'static str,
    matcher: &'static str,
    /// Seconds, or milliseconds for Gemini.
    timeout: u64,
}

/// `env` is the session's own variables, read before the daemon's (a session on another Gemini home).
fn target(cli: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<Target> {
    let home = || dirs::home_dir();
    Some(match cli {
        "gemini" => Target {
            file: env("GEMINI_CLI_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(home)?.join(".gemini").join("settings.json"),
            before: "BeforeTool",
            after: "AfterTool",
            matcher: "run_shell_command",
            timeout: 120_000,
        },
        "devin" => Target {
            file: if cfg!(windows) { PathBuf::from(env("APPDATA")?).join("devin").join("config.json") } else { home()?.join(".config").join("devin").join("config.json") },
            before: "PreToolUse",
            after: "PostToolUse",
            matcher: "^exec$",
            timeout: 120,
        },
        "agy" => Target {
            file: env("GEMINI_CLI_HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(home)?.join(".gemini").join("config").join("hooks.json"),
            before: "PreToolUse",
            after: "PostToolUse",
            matcher: "^run_command$",
            timeout: 120,
        },
        _ => return None,
    })
}

/// Whether a hook command is Kelpie's gate hook for `cli` (whatever the daemon's path was).
fn is_ours(command: &str, cli: &str) -> bool {
    command.contains("kelpied") && command.contains(&format!("hook {cli}-gate"))
}

/// A command line that runs `exe` with `args` in a POSIX shell (`sh -c`): the path in single quotes.
pub fn posix_command(exe: &str, args: &str) -> String {
    format!("'{}' {args}", exe.replace('\'', "'\\''"))
}

/// The shell a Windows agent runs its hooks with.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WinShell {
    PowerShell,
    Bash,
}

/// The Windows 8.3 short path for `p` (`C:\Users\John Doe\...` → `C:\Users\JOHNDO~1\...`): ASCII, without spaces, so it can
/// go bare in a command line. None when the file is missing, the volume has short names off, or the platform has none.
#[cfg(windows)]
fn short_path(p: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), len) };
    if written == 0 || written >= len {
        return None;
    }
    String::from_utf16(&buf[..written as usize]).ok()
}

#[cfg(not(windows))]
fn short_path(_: &str) -> Option<String> {
    None
}

/// A command line that runs `exe` with `args` on Windows. Gemini and Codex run hooks through PowerShell (`-Command`, Codex
/// sometimes through `cmd` first), Devin through Git Bash (PowerShell when Git Bash is missing). A bare path with forward
/// slashes runs in all three: PowerShell and `cmd` take `/` in a path, and bash takes neither `\` (an escape) nor quoting
/// for a path without spaces or symbols. A path that is not safe for that (spaces, a non-ASCII name) is first tried as its
/// Windows 8.3 short path, which is plain ASCII. When even that fails (short names off, or the file missing), the command
/// is the shell's quoted form: PowerShell's `.` call (not `&`, which `cmd` would take as the end of a command when Codex is
/// started through a batch file), or bash's single quotes.
pub fn windows_command(exe: &str, args: &str, shell: WinShell) -> String {
    let safe = |p: &str| p.chars().all(|c| c.is_ascii_alphanumeric() || "/\\:._-".contains(c));
    let mut path = exe.to_string();
    if !safe(&path) {
        if let Some(short) = short_path(&path) {
            if safe(&short) {
                path = short;
            }
        }
    }
    let path = path.replace('\\', "/");
    if safe(&path) {
        format!("{path} {args}")
    } else {
        match shell {
            WinShell::PowerShell => format!(". \"{}\" {args}", path.replace('/', "\\")),
            WinShell::Bash => posix_command(&path, args),
        }
    }
}

/// A command line that runs `exe` with `args` for Devin on Windows, whose hooks Git Bash runs there.
pub fn devin_windows_command(exe: &str, args: &str) -> String {
    windows_command(exe, args, WinShell::Bash)
}

/// A command line that runs `exe` with `args` through `cmd` on Windows, which is how Antigravity runs hooks there
/// (measured: the hook's parent is `cmd.exe`). `cmd` knows no call operator, so a path with spaces is double-quoted.
pub fn cmd_windows_command(exe: &str, args: &str) -> String {
    let exe = exe.replace('/', "\\");
    if exe.chars().all(|c| c.is_ascii_alphanumeric() || "\\:._-".contains(c)) {
        format!("{exe} {args}")
    } else {
        format!("\"{exe}\" {args}")
    }
}

/// The command for `cli` on this platform.
fn command_for(cli: &str, exe: &str, args: &str, windows: bool) -> String {
    if !windows {
        posix_command(exe, args)
    } else if cli == "devin" {
        devin_windows_command(exe, args)
    } else if cli == "agy" {
        cmd_windows_command(exe, args)
    } else {
        windows_command(exe, args, WinShell::PowerShell)
    }
}

/// `doc` with Kelpie's gate entries for `cli` (`exe`: the daemon's path) put in, or taken out when `exe` is none. Kelpie's group
/// keeps its place in the list; only a group that is all Kelpie's is taken out. Returns whether anything changed.
fn apply(doc: &mut Value, t: &Target, cli: &str, exe: Option<&str>, windows: bool) -> bool {
    let before = doc.clone();
    let Some(root) = doc.as_object_mut() else { return false };
    if exe.is_none() && !root.contains_key("hooks") {
        return false;
    }
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else { return false };
    for (event, suffix) in [(t.before, "gate"), (t.after, "gate-end")] {
        if exe.is_none() && !hooks.contains_key(event) {
            continue;
        }
        let list = hooks.entry(event).or_insert_with(|| json!([]));
        let Some(groups) = list.as_array_mut() else { continue };
        let ours = |g: &Value| g["hooks"].as_array().is_some_and(|hs| !hs.is_empty() && hs.iter().all(|h| h["command"].as_str().is_some_and(|c| is_ours(c, cli))));
        match exe {
            Some(exe) => {
                let entry = json!({ "matcher": t.matcher, "hooks": [{ "type": "command", "command": command_for(cli, exe, &format!("hook {cli}-{suffix}"), windows), "timeout": if suffix == "gate" { t.timeout } else { t.timeout / 12 } }] });
                match groups.iter().position(ours) {
                    Some(i) => groups[i] = entry,
                    None => groups.push(entry),
                }
                // A second group of Kelpie's (an older write) goes.
                let mut seen = false;
                groups.retain(|g| !ours(g) || !std::mem::replace(&mut seen, true));
            }
            None => groups.retain(|g| !ours(g)),
        }
        if groups.is_empty() {
            hooks.remove(event);
        }
    }
    if hooks.is_empty() {
        root.remove("hooks");
    }
    *doc != before
}

/// `doc` with Kelpie's entry for Antigravity put in, or taken out when `exe` is none. Antigravity's `hooks.json` is a map of
/// named entries, not one `hooks` object: Kelpie owns exactly the entry named `kelpie-gate`, replaced wholesale on each write,
/// and every other entry is the person's. Returns whether anything changed.
fn apply_named(doc: &mut Value, t: &Target, cli: &str, exe: Option<&str>, windows: bool) -> bool {
    let before = doc.clone();
    let Some(root) = doc.as_object_mut() else { return false };
    match exe {
        Some(exe) => {
            let entry = |suffix: &str, timeout: u64| {
                json!([{ "matcher": t.matcher, "hooks": [{ "type": "command", "command": command_for(cli, exe, &format!("hook {cli}-{suffix}"), windows), "timeout": timeout }] }])
            };
            let mut owned = serde_json::Map::new();
            owned.insert(t.before.into(), entry("gate", t.timeout));
            owned.insert(t.after.into(), entry("gate-end", t.timeout / 12));
            root.insert("kelpie-gate".into(), Value::Object(owned));
        }
        None => {
            root.remove("kelpie-gate");
        }
    }
    *doc != before
}

/// Puts Kelpie's gate entries for `cli` into `file` (or takes them out), as [`apply`] does. A file that does not exist is
/// made only to add entries.
fn update(file: &Path, t: &Target, cli: &str, exe: Option<&str>, windows: bool) -> std::io::Result<bool> {
    edit(file, exe.is_some(), |doc| if cli == "agy" { apply_named(doc, t, cli, exe, windows) } else { apply(doc, t, cli, exe, windows) })
}

/// Changes an agent's own JSON file with `change` (which says whether it did), keeping a copy of it as it was the first time. A file
/// that does not exist is made only when `create`; one that is not plain JSON is left alone.
fn edit(file: &Path, create: bool, change: impl FnOnce(&mut Value) -> bool) -> std::io::Result<bool> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if text.is_none() && !create {
        return Ok(false);
    }
    let mut doc = match text.as_deref().map(str::trim) {
        None | Some("") => json!({}),
        Some(t) => match serde_json::from_str::<Value>(t) {
            Ok(v) => v,
            Err(e) => {
                tracing::info!(file = %file.display(), "Kelpie's entry not written: not plain JSON ({e})");
                return Ok(false);
            }
        },
    };
    if !change(&mut doc) {
        return Ok(false);
    }
    if let Some(text) = &text {
        let backup = file.with_extension(format!("{}.kelpie-backup", file.extension().and_then(|e| e.to_str()).unwrap_or("json")));
        if !backup.exists() {
            kelpie_proto::durable::write(&backup, text.as_bytes())?;
        }
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    kelpie_proto::durable::write(file, serde_json::to_string_pretty(&doc)?.as_bytes())?;
    Ok(true)
}

/// The name of Kelpie's own entry in Antigravity's `hooks.json` that reports which conversation a window shows.
const AGY_SESSION: &str = "kelpie-session";

/// Antigravity's entries beside the gate's, in (`exe`) or out: the hooks that name the conversation (its message command needs the
/// id, `mail_channel`), and Kelpie's MCP server, with which it can write to other sessions. Antigravity has no way to add a server
/// for one run. The server gets the session's variables from Antigravity; outside Kelpie it offers no tools.
fn update_agy(hooks_file: &Path, exe: Option<&str>, windows: bool) -> std::io::Result<bool> {
    let hooks = edit(hooks_file, exe.is_some(), |doc| {
        let Some(root) = doc.as_object_mut() else { return false };
        let Some(exe) = exe else { return root.remove(AGY_SESSION).is_some() };
        let entry = json!([{ "type": "command", "command": command_for("agy", exe, "hook agy-session", windows), "timeout": 10 }]);
        let owned = json!({ "SessionStart": entry, "Stop": entry });
        root.insert(AGY_SESSION.into(), owned.clone()) != Some(owned)
    })?;
    let server = edit(&hooks_file.with_file_name("mcp_config.json"), exe.is_some(), |doc| {
        let Some(root) = doc.as_object_mut() else { return false };
        let ours = |v: &Value| v["command"].as_str().is_some_and(|c| c.contains("kelpied"));
        // A server of the person's own that happens to have the name stays.
        if root.get("mcpServers").and_then(|s| s.get("kelpie")).is_some_and(|v| !ours(v)) {
            return false;
        }
        let Some(exe) = exe else {
            return root.get_mut("mcpServers").and_then(Value::as_object_mut).is_some_and(|s| s.remove("kelpie").is_some());
        };
        let Some(servers) = root.entry("mcpServers").or_insert_with(|| json!({})).as_object_mut() else { return false };
        // Turned off by the person in Antigravity: it stays off.
        let mut entry = json!({ "command": exe, "args": ["mcp"] });
        if let Some(off) = servers.get("kelpie").and_then(|v| v.get("disabled")) {
            entry["disabled"] = off.clone();
        }
        servers.insert("kelpie".into(), entry.clone()) != Some(entry)
    })?;
    Ok(hooks || server)
}

/// The `kelpied` the agents' hooks run: the installed one, which keeps its path across updates (the daemon runs from a copy in
/// `<data>/daemon/a|b` that alternates), else `hook_exe` (a development build, or a platform with no copy).
pub fn stable_exe(hook_exe: &Path) -> PathBuf {
    let installed = hook_exe
        .parent()
        .and_then(|d| std::fs::read_to_string(d.join(crate::peer_identity::SLOT_SOURCE)).ok())
        .map(|src| PathBuf::from(src.trim()))
        .filter(|src| !src.as_os_str().is_empty())
        .and_then(|src| hook_exe.file_name().map(|name| src.join(name)))
        .filter(|exe| exe.is_file());
    installed.unwrap_or_else(|| hook_exe.to_path_buf())
}

/// Whether this daemon may write the person's agent files: the real one, not a development build or a test daemon.
fn writes_files() -> bool {
    std::env::var("KELPIE_GATE_HOOK_FILES").is_ok_and(|v| v == "1") || (!cfg!(debug_assertions) && std::env::var_os("KELPIE_DATA_DIR").is_none())
}

/// Before a local session of `kind` starts: its agent's gate hooks are in place (or out, with the gate off). `env` is the
/// session's own variables; `tools`: new sessions get Kelpie's tools. Failures are logged and never stop the session.
pub fn ensure(kind: &str, hook_exe: &Path, env: &dyn Fn(&str) -> Option<String>, tools: bool) {
    if cfg!(test) || !writes_files() || !hook_exe.exists() {
        return;
    }
    let env = |k: &str| env(k).or_else(|| std::env::var(k).ok());
    let Some(t) = target(kind, &env) else { return };
    let enabled = crate::gate::enabled();
    let exe = stable_exe(hook_exe).to_string_lossy().into_owned();
    match update(&t.file, &t, kind, enabled.then_some(exe.as_str()), cfg!(windows)) {
        Ok(true) => tracing::info!(file = %t.file.display(), agent = kind, on = enabled, "command gate hooks updated"),
        Ok(false) => {}
        Err(e) => tracing::warn!(file = %t.file.display(), "command gate hooks not written: {e}"),
    }
    if kind == "agy" {
        match update_agy(&t.file, tools.then_some(exe.as_str()), cfg!(windows)) {
            Ok(true) => tracing::info!(file = %t.file.display(), on = tools, "Antigravity's session entries updated"),
            Ok(false) => {}
            Err(e) => tracing::warn!(file = %t.file.display(), "Antigravity's session entries not written: {e}"),
        }
    }
}

/// Takes Kelpie's entries out of every agent's file (`kelpied gate-hooks off`, run when Kelpie is uninstalled). Returns the
/// files changed.
pub fn remove_all() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    FILE_AGENTS
        .iter()
        .filter_map(|cli| target(cli, &env).map(|t| (cli, t)))
        .filter(|(cli, t)| {
            let gate = update(&t.file, t, cli, None, cfg!(windows)).unwrap_or(false);
            let session = **cli == "agy" && update_agy(&t.file, None, cfg!(windows)).unwrap_or(false);
            gate || session
        })
        .map(|(_, t)| t.file)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(file: PathBuf) -> Target {
        Target { file, before: "PreToolUse", after: "PostToolUse", matcher: "^exec$", timeout: 120 }
    }

    #[test]
    fn antigravity_gets_the_tools_and_the_persons_servers_and_hooks_stay() {
        let dir = std::env::temp_dir().join(format!("kelpie-agy-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (hooks, mcp) = (dir.join("hooks.json"), dir.join("mcp_config.json"));
        let read = |f: &Path| serde_json::from_str::<Value>(&std::fs::read_to_string(f).unwrap()).unwrap();
        std::fs::write(&mcp, r#"{"mcpServers":{"theirs":{"serverUrl":"https://x"}}}"#).unwrap();
        std::fs::write(&hooks, r#"{"mine":{"Stop":[]}}"#).unwrap();
        assert!(!update_agy(&hooks, None, true).unwrap(), "nothing of ours to take out");
        assert!(update_agy(&hooks, Some("C:/k/kelpied.exe"), true).unwrap());
        assert_eq!(read(&mcp)["mcpServers"]["kelpie"], json!({"command": "C:/k/kelpied.exe", "args": ["mcp"]}));
        assert!(read(&hooks)[AGY_SESSION]["SessionStart"][0]["command"].as_str().unwrap().ends_with("hook agy-session"));
        assert!(!update_agy(&hooks, Some("C:/k/kelpied.exe"), true).unwrap(), "written once");
        // Turned off in Antigravity: stays off.
        let mut doc = read(&mcp);
        doc["mcpServers"]["kelpie"]["disabled"] = json!(true);
        std::fs::write(&mcp, doc.to_string()).unwrap();
        update_agy(&hooks, Some("D:/new/kelpied.exe"), true).unwrap();
        assert_eq!(read(&mcp)["mcpServers"]["kelpie"]["disabled"], true);
        assert!(update_agy(&hooks, None, true).unwrap());
        assert_eq!(read(&mcp), json!({"mcpServers": {"theirs": {"serverUrl": "https://x"}}}));
        assert_eq!(read(&hooks), json!({"mine": {"Stop": []}}));
        // A server of the person's own under that name is theirs.
        std::fs::write(&mcp, r#"{"mcpServers":{"kelpie":{"command":"other"}}}"#).unwrap();
        update_agy(&hooks, Some("C:/k/kelpied.exe"), true).unwrap();
        assert_eq!(read(&mcp)["mcpServers"]["kelpie"]["command"], "other");
        let _ = std::fs::remove_dir_all(dir);
    }

    fn pre_commands(file: &Path) -> Vec<String> {
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        doc["hooks"]["PreToolUse"].as_array().unwrap().iter().map(|g| g["hooks"][0]["command"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn kelpie_adds_its_entries_beside_the_persons_keeps_their_place_and_takes_only_its_own_out() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        let theirs = r#"{"model":"x","hooks":{"PreToolUse":[{"matcher":"^exec$","hooks":[{"type":"command","command":"./mine.sh"}]}],"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;
        std::fs::write(&file, theirs).unwrap();
        let target = t(file.clone());
        assert!(update(&file, &target, "devin", Some("C:/k/a/kelpied.exe"), true).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["model"], "x");
        assert_eq!(doc["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        let ours = command_for("devin", "C:/k/a/kelpied.exe", "hook devin-gate", true);
        assert_eq!(pre_commands(&file), vec!["./mine.sh".to_string(), ours]);
        assert_eq!(doc["hooks"]["PostToolUse"][0]["hooks"][0]["command"], command_for("devin", "C:/k/a/kelpied.exe", "hook devin-gate-end", true));
        assert_eq!(std::fs::read_to_string(dir.join("config.json.kelpie-backup")).unwrap(), theirs, "the file as it was, kept");
        // Again: nothing to do.
        assert!(!update(&file, &target, "devin", Some("C:/k/a/kelpied.exe"), true).unwrap());
        // The person adds a hook after Kelpie's; a new daemon path changes Kelpie's where it is, and the person's stays second.
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        doc["hooks"]["PreToolUse"].as_array_mut().unwrap().push(json!({"matcher": "^exec$", "hooks": [{"type": "command", "command": "./later.sh"}]}));
        std::fs::write(&file, doc.to_string()).unwrap();
        assert!(update(&file, &target, "devin", Some("C:/k/b/kelpied.exe"), true).unwrap());
        assert_eq!(pre_commands(&file), vec!["./mine.sh".to_string(), command_for("devin", "C:/k/b/kelpied.exe", "hook devin-gate", true), "./later.sh".to_string()]);
        // Off: only Kelpie's entries go.
        assert!(update(&file, &target, "devin", None, true).unwrap());
        assert_eq!(pre_commands(&file), vec!["./mine.sh".to_string(), "./later.sh".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_kelpie_cannot_read_is_left_alone_and_none_is_made_to_take_entries_out() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, "{ // a comment\n}").unwrap();
        assert!(!update(&file, &t(file.clone()), "gemini", Some("k"), true).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ // a comment\n}");
        let none = dir.join("absent.json");
        assert!(!update(&none, &t(none.clone()), "gemini", None, true).unwrap());
        assert!(!none.exists());
        assert!(update(&none, &t(none.clone()), "gemini", Some("k"), true).unwrap(), "made to add entries");
        // A file with no hooks at all is not touched to take entries out.
        let plain = dir.join("plain.json");
        std::fs::write(&plain, r#"{"b":1,"a":2}"#).unwrap();
        assert!(!update(&plain, &t(plain.clone()), "gemini", None, true).unwrap());
        assert_eq!(std::fs::read_to_string(&plain).unwrap(), r#"{"b":1,"a":2}"#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_agent_has_its_file_and_events() {
        let none = |_: &str| None;
        let g = target("gemini", &none).unwrap();
        assert_eq!((g.before, g.after, g.matcher, g.timeout), ("BeforeTool", "AfterTool", "run_shell_command", 120_000));
        assert!(g.file.ends_with(".gemini/settings.json") || g.file.ends_with(".gemini\\settings.json"));
        let other = |k: &str| (k == "GEMINI_CLI_HOME").then(|| "/elsewhere".to_string());
        assert!(target("gemini", &other).unwrap().file.starts_with("/elsewhere"), "the session's Gemini home");
        assert!(target("codex", &none).is_none(), "Codex is given its hooks per run");
        assert!(target("aider", &none).is_none());
    }

    #[test]
    fn devin_hooks_on_windows_use_forward_slashes_for_git_bash() {
        assert_eq!(devin_windows_command("C:\\Users\\X\\AppData\\Local\\Kelpie\\kelpied.exe", "hook devin-gate"), "C:/Users/X/AppData/Local/Kelpie/kelpied.exe hook devin-gate");
        assert_eq!(devin_windows_command("C:\\Program Files\\Kelpie\\kelpied.exe", "hook devin-gate"), "'C:/Program Files/Kelpie/kelpied.exe' hook devin-gate");
        assert_eq!(command_for("gemini", "C:\\k\\kelpied.exe", "hook gemini-gate", true), "C:/k/kelpied.exe hook gemini-gate");

        let mut doc = json!({"hooks":{"PreToolUse":[{"matcher":"^exec$","hooks":[{"type":"command","command":"C:\\k\\kelpied.exe hook devin-gate","timeout":120}]}],"PostToolUse":[]}});
        let target = t(PathBuf::new());
        assert!(apply(&mut doc, &target, "devin", Some("C:\\k\\kelpied.exe"), true));
        let pre = doc["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 1);
        assert_eq!(pre[0]["hooks"][0]["command"], "C:/k/kelpied.exe hook devin-gate");
    }

    #[test]
    fn hook_commands_run_in_each_shell() {
        let bare = "C:/Users/me/AppData/Local/Kelpie/kelpied.exe hook gemini-gate";
        assert_eq!(windows_command("C:/Users/me/AppData/Local/Kelpie/kelpied.exe", "hook gemini-gate", WinShell::PowerShell), bare);
        assert_eq!(windows_command("C:\\Users\\me\\AppData\\Local\\Kelpie\\kelpied.exe", "hook gemini-gate", WinShell::PowerShell), bare, "backslashes become forward slashes");
        assert_eq!(windows_command("C:\\Users\\me\\AppData\\Local\\Kelpie\\kelpied.exe", "hook gemini-gate", WinShell::Bash), bare);
        // A path that cannot be made safe (here the file is missing, so there is no short path) is quoted for the shell.
        assert_eq!(windows_command("C:\\Program Files\\Kelpie\\kelpied.exe", "hook x", WinShell::PowerShell), ". \"C:\\Program Files\\Kelpie\\kelpied.exe\" hook x");
        assert_eq!(windows_command("C:\\Program Files\\Kelpie\\kelpied.exe", "hook x", WinShell::Bash), "'C:/Program Files/Kelpie/kelpied.exe' hook x");
        assert_eq!(posix_command("/opt/it's/kelpied", "hook x"), "'/opt/it'\\''s/kelpied' hook x");
        assert_eq!(cmd_windows_command("C:\\k\\kelpied.exe", "hook agy-gate"), "C:\\k\\kelpied.exe hook agy-gate");
        assert_eq!(cmd_windows_command("C:\\Program Files\\Kelpie\\kelpied.exe", "hook agy-gate"), "\"C:\\Program Files\\Kelpie\\kelpied.exe\" hook agy-gate");
    }

    #[test]
    fn antigravity_has_its_own_named_entry_replaced_wholesale() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hooks.json");
        let theirs = r#"{"my-linter":{"PostToolUse":[{"matcher":"run_command","hooks":[{"type":"command","command":"./lint.sh"}]}]},"kelpie-gate":{"enabled":false,"PreToolUse":"the person's own edit goes with the next write"}}"#;
        std::fs::write(&file, theirs).unwrap();
        let target = Target { matcher: "^run_command$", ..t(file.clone()) };
        assert!(update(&file, &target, "agy", Some("C:\\Program Files\\Kelpie\\kelpied.exe"), true).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["my-linter"]["PostToolUse"][0]["hooks"][0]["command"], "./lint.sh", "every other entry untouched");
        let owned = &doc["kelpie-gate"];
        assert_eq!(owned["PreToolUse"][0]["matcher"], "^run_command$");
        assert_eq!(owned["PreToolUse"][0]["hooks"][0]["command"], "\"C:\\Program Files\\Kelpie\\kelpied.exe\" hook agy-gate");
        assert_eq!(owned["PreToolUse"][0]["hooks"][0]["timeout"], 120);
        assert_eq!(owned["PostToolUse"][0]["hooks"][0]["command"], "\"C:\\Program Files\\Kelpie\\kelpied.exe\" hook agy-gate-end");
        assert_eq!(owned["PostToolUse"][0]["hooks"][0]["timeout"], 10);
        assert!(owned.get("enabled").is_none(), "the entry is Kelpie's wholesale");
        assert_eq!(std::fs::read_to_string(dir.join("hooks.json.kelpie-backup")).unwrap(), theirs, "the file as it was, kept");
        // Again: nothing to do.
        assert!(!update(&file, &target, "agy", Some("C:\\Program Files\\Kelpie\\kelpied.exe"), true).unwrap());
        // Off: only the named entry goes.
        assert!(update(&file, &target, "agy", None, true).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(doc.get("kelpie-gate").is_none());
        assert!(doc.get("my-linter").is_some());
        // Off again: nothing to do.
        assert!(!update(&file, &target, "agy", None, true).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Git Bash, without trusting a `bash` on PATH (it may be WSL's System32\bash.exe).
    #[cfg(windows)]
    fn find_git_bash() -> Option<PathBuf> {
        let program_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
        let candidate = PathBuf::from(program_files).join("Git").join("bin").join("bash.exe");
        if candidate.exists() {
            return Some(candidate);
        }
        let out = std::process::Command::new("git").arg("--exec-path").output().ok()?;
        if !out.status.success() {
            return None;
        }
        let exec_path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string());
        let candidate = exec_path.join("..").join("..").join("..").join("bin").join("bash.exe");
        if candidate.exists() {
            return Some(candidate);
        }
        None
    }

    #[test]
    fn an_entry_written_with_the_old_backslash_command_is_replaced_not_duplicated() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        // As a daemon before this fix wrote it: a bare path with backslashes, which bash cannot run.
        let old = r#"{"hooks":{"PreToolUse":[{"matcher":"^exec$","hooks":[{"type":"command","command":"C:\\Users\\me\\kelpied.exe hook devin-gate","timeout":120}]}]}}"#;
        std::fs::write(&file, old).unwrap();
        let target = t(file.clone());
        assert!(update(&file, &target, "devin", Some("C:/k/a/kelpied.exe"), true).unwrap());
        let commands = pre_commands(&file);
        assert_eq!(commands, vec![command_for("devin", "C:/k/a/kelpied.exe", "hook devin-gate", true)], "one entry, the new command");
        assert!(!commands[0].contains('\\'), "no bare backslashes: {}", commands[0]);
        assert!(!update(&file, &target, "devin", Some("C:/k/a/kelpied.exe"), true).unwrap(), "then nothing to do");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The forms really run: PowerShell (`-Command`, as Gemini and Codex call it) and `cmd /C` on Windows, Git Bash when it is
    /// installed (as Devin calls it), `sh -c` elsewhere.
    #[test]
    fn hook_commands_run_for_real() {
        let dir = std::env::temp_dir().join(format!("kelpie gate ả {}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        {
            let src = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("where.exe");
            let git_bash = find_git_bash();
            if git_bash.is_none() {
                eprintln!("Git Bash not found; skipping the Devin hook form check");
            }
            for exe in [src.clone(), dir.join("where.exe")] {
                if exe != src {
                    std::fs::copy(&src, &exe).unwrap();
                }
                let line = windows_command(&exe.to_string_lossy(), "where", WinShell::PowerShell);
                let ps = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &line]).output().unwrap();
                assert!(ps.status.success(), "PowerShell ran {line}: {}", String::from_utf8_lossy(&ps.stderr));
                if !line.starts_with('.') {
                    let cmd = std::process::Command::new("cmd").args(["/C", &line]).output().unwrap();
                    assert!(cmd.status.success(), "cmd ran {line}");
                }
                if let Some(bash) = &git_bash {
                    let devin_line = devin_windows_command(&exe.to_string_lossy(), "where");
                    let out = std::process::Command::new(bash).args(["-c", &devin_line]).output().unwrap();
                    assert!(out.status.success(), "Git Bash ran {devin_line}: {}", String::from_utf8_lossy(&out.stderr));
                }
                // agy hands the line to cmd as it is written, so it goes onto cmd's tail verbatim (raw_arg);
                // argv quoting would add a pair of quotes cmd then mangles.
                use std::os::windows::process::CommandExt;
                let cmd_line = cmd_windows_command(&exe.to_string_lossy(), "where");
                let cmd = std::process::Command::new("cmd").arg("/C").raw_arg(&cmd_line).output().unwrap();
                assert!(cmd.status.success(), "cmd ran {cmd_line}: {}", String::from_utf8_lossy(&cmd.stderr));
            }
        }
        #[cfg(unix)]
        {
            let exe = dir.join("it's true");
            std::os::unix::fs::symlink("/bin/echo", &exe).unwrap();
            let line = posix_command(&exe.to_string_lossy(), "hook x");
            let out = std::process::Command::new("sh").args(["-c", &line]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hook x");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
