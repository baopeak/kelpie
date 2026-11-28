//! The command gate's hooks for agents whose hooks cannot be given for one run: Codex (`$CODEX_HOME/hooks.json`), Gemini
//! (`~/.gemini/settings.json`) and Devin (its user `config.json`). Claude gets its own per run (`--settings`).
//!
//! The entries run `kelpied hook <cli>-gate` before the shell tool and `kelpied hook <cli>-gate-end` after it. Outside a Kelpie
//! session (no `KELPIE_SESSION_ID`) they print nothing and return at once, so the agent run on its own is unchanged.
//!
//! An entry is Kelpie's when its command runs a `kelpied` with `hook <cli>-gate`. Writing one:
//! - adds Kelpie's entries, or replaces them when the daemon's path changed;
//! - leaves every other key and hook of the file as it was;
//! - keeps a copy of the file as it was the first time (`<file>.kelpie-backup`);
//! - writes nothing when the file cannot be read as JSON.
//!
//! With the gate off (`KELPIE_COMMAND_GATE=0`) Kelpie's entries are taken out again. Codex runs a hook a person added only once
//! it is trusted in its `/hooks` view: until then the gate is not asked for Codex's commands.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Where an agent keeps the hooks, the events for before and after a tool, and its shell tool's matcher and timeout.
struct Target {
    file: PathBuf,
    before: &'static str,
    after: &'static str,
    matcher: &'static str,
    /// Seconds, or milliseconds for Gemini.
    timeout: u64,
}

fn home() -> Option<PathBuf> {
    dirs::home_dir()
}

fn target(cli: &str) -> Option<Target> {
    Some(match cli {
        "codex" => Target {
            file: std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".codex")))?.join("hooks.json"),
            before: "PreToolUse",
            after: "PostToolUse",
            matcher: "^Bash$",
            timeout: 120,
        },
        "gemini" => Target { file: home()?.join(".gemini").join("settings.json"), before: "BeforeTool", after: "AfterTool", matcher: "run_shell_command", timeout: 120_000 },
        "devin" => Target {
            file: if cfg!(windows) { PathBuf::from(std::env::var_os("APPDATA")?).join("devin").join("config.json") } else { home()?.join(".config").join("devin").join("config.json") },
            before: "PreToolUse",
            after: "PostToolUse",
            matcher: "^exec$",
            timeout: 120,
        },
        _ => return None,
    })
}

/// Whether a hook command is Kelpie's gate hook for `cli` (whatever the daemon's path was).
fn is_ours(command: &str, cli: &str) -> bool {
    command.contains("kelpied") && command.contains(&format!("hook {cli}-gate"))
}

/// `doc` with Kelpie's gate entries for `cli` (`exe`: the daemon's path) put in, or taken out when `exe` is none. Returns
/// whether anything changed.
fn apply(doc: &mut Value, t: &Target, cli: &str, exe: Option<&str>) -> bool {
    let before = doc.clone();
    if !doc.is_object() {
        return false;
    }
    let hooks = doc.as_object_mut().unwrap().entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        return false;
    }
    for (event, suffix) in [(t.before, "gate"), (t.after, "gate-end")] {
        let list = hooks.as_object_mut().unwrap().entry(event).or_insert_with(|| json!([]));
        let Some(groups) = list.as_array_mut() else { continue };
        // Out with Kelpie's own (a group whose every hook is Kelpie's), in with the current one.
        groups.retain(|g| !g["hooks"].as_array().is_some_and(|hs| !hs.is_empty() && hs.iter().all(|h| h["command"].as_str().is_some_and(|c| is_ours(c, cli)))));
        if let Some(exe) = exe {
            groups.push(json!({ "matcher": t.matcher, "hooks": [{ "type": "command", "command": format!("\"{exe}\" hook {cli}-{suffix}"), "timeout": if suffix == "gate" { t.timeout } else { t.timeout / 12 } }] }));
        }
        if groups.is_empty() {
            hooks.as_object_mut().unwrap().remove(event);
        }
    }
    if hooks.as_object().is_some_and(|h| h.is_empty()) {
        doc.as_object_mut().unwrap().remove("hooks");
    }
    *doc != before
}

/// Puts Kelpie's gate entries for `cli` into `file` (or takes them out), as [`apply`] does. A file that does not exist is
/// made only to add entries.
fn update(file: &Path, t: &Target, cli: &str, exe: Option<&str>) -> std::io::Result<bool> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if text.is_none() && exe.is_none() {
        return Ok(false);
    }
    let mut doc = match text.as_deref().map(str::trim) {
        None | Some("") => json!({}),
        Some(t) => match serde_json::from_str::<Value>(t) {
            Ok(v) => v,
            // Not JSON Kelpie can read (comments, a typo): left as it is.
            Err(_) => return Ok(false),
        },
    };
    if !apply(&mut doc, t, cli, exe) {
        return Ok(false);
    }
    if let Some(text) = &text {
        let backup = file.with_extension(format!("{}.kelpie-backup", file.extension().and_then(|e| e.to_str()).unwrap_or("json")));
        if !backup.exists() {
            std::fs::write(&backup, text)?;
        }
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    kelpie_proto::durable::write(file, serde_json::to_string_pretty(&doc)?.as_bytes())?;
    Ok(true)
}

/// Before a local session of `kind` starts: its agent's gate hooks are in place (or out, with the gate off). Failures are logged
/// and never stop the session.
pub fn ensure(kind: &str, hook_exe: &Path) {
    if cfg!(test) || !hook_exe.exists() {
        return;
    }
    let Some(t) = target(kind) else { return };
    let enabled = std::env::var("KELPIE_COMMAND_GATE").map_or(true, |v| v != "0");
    let exe = hook_exe.to_string_lossy().replace('\\', "/");
    match update(&t.file, &t, kind, enabled.then_some(exe.as_str())) {
        Ok(true) => tracing::info!(file = %t.file.display(), agent = kind, on = enabled, "command gate hooks updated"),
        Ok(false) => {}
        Err(e) => tracing::warn!(file = %t.file.display(), "command gate hooks not written: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(file: PathBuf) -> Target {
        Target { file, before: "PreToolUse", after: "PostToolUse", matcher: "^exec$", timeout: 120 }
    }

    #[test]
    fn kelpie_adds_its_entries_beside_the_persons_and_takes_only_its_own_out() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        let theirs = r#"{"model":"x","hooks":{"PreToolUse":[{"matcher":"^exec$","hooks":[{"type":"command","command":"./mine.sh"}]}],"Stop":[{"hooks":[{"type":"command","command":"say done"}]}]}}"#;
        std::fs::write(&file, theirs).unwrap();
        let target = t(file.clone());
        assert!(update(&file, &target, "devin", Some("C:/k/a/kelpied.exe")).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["model"], "x");
        assert_eq!(doc["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        let pre = doc["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["hooks"][0]["command"], "./mine.sh");
        assert_eq!(pre[1]["hooks"][0]["command"], "\"C:/k/a/kelpied.exe\" hook devin-gate");
        assert_eq!(doc["hooks"]["PostToolUse"][0]["hooks"][0]["command"], "\"C:/k/a/kelpied.exe\" hook devin-gate-end");
        assert_eq!(std::fs::read_to_string(dir.join("config.json.kelpie-backup")).unwrap(), theirs, "the file as it was, kept");
        // Again: nothing to do. A new daemon path replaces Kelpie's entry, never adds a second.
        assert!(!update(&file, &target, "devin", Some("C:/k/a/kelpied.exe")).unwrap());
        assert!(update(&file, &target, "devin", Some("C:/k/b/kelpied.exe")).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        // Off: only Kelpie's entries go; the person's file is as it was.
        assert!(update(&file, &target, "devin", None).unwrap());
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc, serde_json::from_str::<Value>(theirs).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_kelpie_cannot_read_is_left_alone_and_none_is_made_to_take_entries_out() {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(&file, "{ // a comment\n}").unwrap();
        assert!(!update(&file, &t(file.clone()), "gemini", Some("k")).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ // a comment\n}");
        let none = dir.join("absent.json");
        assert!(!update(&none, &t(none.clone()), "gemini", None).unwrap());
        assert!(!none.exists());
        assert!(update(&none, &t(none.clone()), "gemini", Some("k")).unwrap(), "made to add entries");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_agent_has_its_file_and_events() {
        let g = target("gemini").unwrap();
        assert_eq!((g.before, g.after, g.matcher, g.timeout), ("BeforeTool", "AfterTool", "run_shell_command", 120_000));
        assert!(g.file.ends_with(".gemini/settings.json") || g.file.ends_with(".gemini\\settings.json"));
        assert_eq!(target("codex").unwrap().file.file_name().unwrap(), "hooks.json");
        assert_eq!(target("devin").unwrap().matcher, "^exec$");
        assert!(target("aider").is_none());
    }
}
