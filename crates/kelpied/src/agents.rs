//! Turns a session spec (kind + user args) into the argv actually spawned on the PTY.
//!
//! - Injects status hooks: Claude Code via `--settings <file>`, Codex via `-c notify=[...]`.
//! - Adds resume flags when an agent session id is known (restart / chat → terminal switch).
//! - Resolves executables the way the user's shell would: Windows PATH+PATHEXT with npm
//!   `.cmd` shims unwrapped to `node <script>`, Unix via a login shell (GUI apps on macOS do not
//!   inherit the shell PATH).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Fully resolved spawn description.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    pub argv: Vec<String>,
    /// First prompt to type once the program is ready (agents that take no prompt argument,
    /// startup commands of shells).
    pub typed_prompt: Option<TypedPrompt>,
    /// Extra environment of the process, set before the session's own `env` (`KELPIE_CLI` while sub-sessions are on).
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedPrompt {
    pub text: String,
    /// Deliver as a bracketed paste (agent TUIs: a multi-line prompt stays one message);
    /// otherwise as keystrokes (shells, where older line editors print the paste markers).
    pub paste: bool,
}

/// How an agent takes a first prompt at launch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PromptMode {
    /// Trailing positional argument.
    Argv,
    /// `<flag> <prompt>`, e.g. Gemini's `-i` (prompt, then stay interactive).
    Flag(&'static str),
    /// Typed into the TUI once it is ready.
    Typed,
}

/// A coding-agent CLI Kelpie knows how to start. Flags come from each CLI's documentation
/// (cross-checked with Orca's agent table).
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    /// Executable looked up on PATH.
    pub bin: &'static str,
    /// Arguments that start the interactive UI (e.g. `chat --tui`).
    pub launch: &'static [&'static str],
    /// Skip-every-permission-prompt flags (Settings → Agents → Permissions: Yolo).
    pub yolo: &'static [&'static str],
    /// Flags that make the agent read-only, for side questions (empty: it has no read-only mode Kelpie trusts).
    pub read_only: &'static [&'static str],
    /// Continue the most recent conversation in the folder (restart / hibernation resume).
    pub resume_latest: &'static [&'static str],
    pub prompt: PromptMode,
    /// Arguments that start it as an Agent Client Protocol agent over stdio (chat view), for
    /// plugin agents; the app knows the built-in ones (`app/src/lib/agents.ts`).
    pub acp: &'static [&'static str],
    /// The CLI can fork a conversation (Claude's `--fork-session`, Codex's `fork`).
    pub fork: bool,
}

const fn preset(id: &'static str, label: &'static str, bin: &'static str) -> Preset {
    Preset { id, label, bin, launch: &[], yolo: &[], read_only: &[], resume_latest: &[], prompt: PromptMode::Typed, acp: &[], fork: false }
}

pub const PRESETS: &[Preset] = &[
    Preset { yolo: &["--dangerously-skip-permissions"], read_only: &["--permission-mode", "plan"], resume_latest: &["--continue"], prompt: PromptMode::Argv, fork: true, ..preset("claude", "Claude Code", "claude") },
    Preset { yolo: &["--dangerously-bypass-approvals-and-sandbox"], read_only: &["--sandbox", "read-only", "--ask-for-approval", "never"], resume_latest: &["resume", "--last"], prompt: PromptMode::Argv, fork: true, ..preset("codex", "Codex", "codex") },
    Preset { yolo: &["--auto-approve"], resume_latest: &["--continue"], prompt: PromptMode::Argv, ..preset("omp", "OMP", "omp") },
    Preset { yolo: &["--yolo"], read_only: &["--approval-mode", "plan"], resume_latest: &["--resume", "latest"], prompt: PromptMode::Flag("-i"), ..preset("gemini", "Gemini", "gemini") },
    Preset { yolo: &["--yolo"], resume_latest: &["--continue"], prompt: PromptMode::Argv, ..preset("cursor", "Cursor CLI", "cursor-agent") },
    Preset { resume_latest: &["--continue"], prompt: PromptMode::Flag("--prompt"), ..preset("opencode", "OpenCode", "opencode") },
    Preset { yolo: &["--yolo"], resume_latest: &["--continue"], prompt: PromptMode::Flag("-i"), ..preset("copilot", "GitHub Copilot", "copilot") },
    Preset { yolo: &["--permission-mode", "bypassPermissions"], prompt: PromptMode::Argv, ..preset("grok", "Grok", "grok") },
    Preset { yolo: &["--approval-mode", "yolo"], resume_latest: &["--continue"], ..preset("qwen", "Qwen Code", "qwen") },
    Preset { yolo: &["--auto", "high"], prompt: PromptMode::Argv, ..preset("droid", "Droid", "droid") },
    Preset { yolo: &["--yes-always"], resume_latest: &["--restore-chat-history"], ..preset("aider", "Aider", "aider") },
    Preset { yolo: &["--dangerously-allow-all"], ..preset("amp", "Amp", "amp") },
    Preset { launch: &["session"], resume_latest: &["-r"], ..preset("goose", "Goose", "goose") },
    Preset { yolo: &["--yolo"], resume_latest: &["-C"], ..preset("kimi", "Kimi", "kimi") },
    Preset { yolo: &["--yolo"], resume_latest: &["-C"], ..preset("crush", "Crush", "crush") },
    Preset { yolo: &["--auto-approve", "true"], ..preset("cline", "Cline", "cline") },
    Preset { launch: &["chat", "--tui"], yolo: &["--trust-all-tools"], ..preset("kiro", "Kiro", "kiro-cli") },
    Preset { yolo: &["--allow", "*"], ..preset("continue", "Continue", "cn") },
    Preset { yolo: &["--permission-mode", "bypass"], resume_latest: &["--continue"], prompt: PromptMode::Argv, ..preset("devin", "Devin", "devin") },
    Preset { yolo: &["--dangerously-skip-permissions"], resume_latest: &["-c"], prompt: PromptMode::Flag("-i"), acp: &["acp"], ..preset("agy", "Antigravity", "agy") },
    preset("auggie", "Auggie", "auggie"),
    Preset { yolo: &["--dangerously-skip-permissions"], prompt: PromptMode::Argv, ..preset("codebuddy", "CodeBuddy", "codebuddy") },
    Preset { yolo: &["--agent", "auto-approve"], ..preset("vibe", "Mistral Vibe", "vibe") },
    Preset { resume_latest: &["--continue"], prompt: PromptMode::Argv, ..preset("pi", "Pi", "pi") },
];

pub fn preset_for(kind: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == kind).or_else(|| CUSTOM.read().iter().copied().find(|p| p.id == kind))
}

/// Agents added by plugins (`agent.set_custom`), kept with the built-in presets so launching,
/// resuming and the installed check treat them the same. Each set leaks a few small strings —
/// it happens when plugins change, not per session.
static CUSTOM: parking_lot::RwLock<Vec<&'static Preset>> = parking_lot::RwLock::new(Vec::new());

/// Held by a test that sets the plugin agents, which are one list for the whole process: tests that run at once would replace each other's.
#[cfg(test)]
pub(crate) static CUSTOM_IN_TEST: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// A plugin's agent, as the app sends it.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, PartialEq)]
pub struct AgentDef {
    pub id: String,
    pub label: String,
    pub bin: String,
    #[serde(default)]
    pub launch: Vec<String>,
    #[serde(default)]
    pub yolo: Vec<String>,
    #[serde(default)]
    pub resume_latest: Vec<String>,
    /// "argv" | "typed" | "flag:<flag>"
    #[serde(default)]
    pub prompt: String,
    /// Arguments that start it as an ACP agent (chat view); empty: terminal only.
    #[serde(default)]
    pub acp: Vec<String>,
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

fn leak_all(v: &[String]) -> &'static [&'static str] {
    Box::leak(v.iter().map(|s| leak(s)).collect::<Vec<_>>().into_boxed_slice())
}

/// Replaces the plugin agents. Ids must be new (not a built-in) and plain.
pub fn set_custom(defs: &[AgentDef]) -> Result<()> {
    let mut out = Vec::new();
    for d in defs {
        anyhow::ensure!(!d.id.is_empty() && d.id.len() <= 48 && d.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'), "invalid agent id {:?}", d.id);
        anyhow::ensure!(!PRESETS.iter().any(|p| p.id == d.id) && !matches!(d.id.as_str(), "shell" | "custom"), "agent id {} is taken", d.id);
        anyhow::ensure!(!d.bin.trim().is_empty() && !d.bin.starts_with('-'), "agent {} needs a program", d.id);
        let prompt = match d.prompt.as_str() {
            "argv" => PromptMode::Argv,
            p if p.starts_with("flag:") && p.len() > 5 => PromptMode::Flag(leak(&p[5..])),
            _ => PromptMode::Typed,
        };
        out.push(&*Box::leak(Box::new(Preset { id: leak(&d.id), label: leak(&d.label), bin: leak(&d.bin), launch: leak_all(&d.launch), yolo: leak_all(&d.yolo), read_only: &[], resume_latest: leak_all(&d.resume_latest), prompt, acp: leak_all(&d.acp), fork: false })));
    }
    *CUSTOM.write() = out;
    Ok(())
}

/// All presets, built-in then plugin ones.
pub fn all_presets() -> Vec<&'static Preset> {
    PRESETS.iter().chain(CUSTOM.read().iter().copied()).collect()
}

/// Which preset agents are installed (on PATH; through the login shell on Unix).
pub fn installed_presets() -> Vec<&'static str> {
    #[cfg(windows)]
    {
        all_presets().into_iter().filter(|p| which(p.bin).is_some()).map(|p| p.id).collect()
    }
    #[cfg(unix)]
    {
        let presets = all_presets();
        let bins: Vec<&str> = presets.iter().map(|p| p.bin).filter(|b| b.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))).collect();
        let script = format!("for b in {}; do command -v \"$b\" >/dev/null 2>&1 && echo \"$b\"; done", bins.join(" "));
        let found = std::process::Command::new(login_shell()).args(["-l", "-c", &script]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let found: Vec<&str> = found.lines().collect();
        presets.into_iter().filter(|p| found.contains(&p.bin)).map(|p| p.id).collect()
    }
}

static INSTALLED_CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<&'static str>)>> = std::sync::Mutex::new(None);
const INSTALLED_TTL: std::time::Duration = std::time::Duration::from_secs(60);

/// The installed list, cached for a minute: the scan probes every preset on the PATH (a login shell on unix), far
/// too expensive for a per-second tick. A caller that needs the truth this second uses `installed_presets`.
pub fn installed_presets_cached() -> Vec<&'static str> {
    let mut cache = INSTALLED_CACHE.lock().unwrap();
    if let Some((at, found)) = &*cache {
        if at.elapsed() < INSTALLED_TTL {
            return found.clone();
        }
    }
    #[cfg(test)]
    INSTALLED_SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let found = installed_presets();
    *cache = Some((std::time::Instant::now(), found.clone()));
    found
}

/// Empties or backdates the cache (tests of the refresh).
#[cfg(test)]
pub fn installed_cache_plant(at: Option<std::time::Instant>) {
    let mut cache = INSTALLED_CACHE.lock().unwrap();
    *cache = at.map(|when| (when, installed_presets()));
}

/// How many real scans the cache has run (the board's idle tick must never reach one).
#[cfg(test)]
pub static INSTALLED_SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Default interactive shell for plain terminal sessions.
#[cfg(windows)]
pub fn default_shell() -> Vec<String> {
    for candidate in ["pwsh.exe", "powershell.exe"] {
        if let Some(p) = which(candidate) {
            return vec![p.to_string_lossy().into_owned(), "-NoLogo".into()];
        }
    }
    vec![std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into())]
}

/// Default interactive shell for plain terminal sessions.
#[cfg(unix)]
pub fn default_shell() -> Vec<String> {
    vec![login_shell(), "-l".into()]
}

/// The user's login shell: `$SHELL`, else on Linux the account's shell from the user database
/// (a desktop session may start apps without `SHELL`), else the platform default.
#[cfg(unix)]
pub fn login_shell() -> String {
    let passwd = if cfg!(target_os = "macos") { None } else { passwd_shell() };
    pick_login_shell(std::env::var("SHELL").ok(), passwd, cfg!(target_os = "macos"))
}

#[cfg(unix)]
fn pick_login_shell(env: Option<String>, passwd: Option<String>, macos: bool) -> String {
    let usable = |s: &String| s.starts_with('/') && !s.ends_with("/nologin") && !s.ends_with("/false");
    env.filter(|s| !s.is_empty())
        .or_else(|| passwd.filter(usable))
        .unwrap_or_else(|| if macos { "/bin/zsh" } else { "/bin/sh" }.into())
}

/// The shell recorded for this user (`/etc/passwd`, LDAP… through NSS).
#[cfg(unix)]
fn passwd_shell() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: zeroed `passwd` is a valid out-parameter; `buf` outlives every pointer it receives,
    // and the shell string is copied out before `buf` is dropped.
    unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(libc::getuid(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) != 0 || result.is_null() || pwd.pw_shell.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr(pwd.pw_shell).to_str().ok().map(str::to_string)
    }
}

/// Whether Claude Code has saved conversation `id`: a `<id>.jsonl` under `projects/` of the
/// session's config home (`CLAUDE_CONFIG_DIR` from its environment, else the default).
pub fn claude_conversation_saved(id: &str, env: &std::collections::BTreeMap<String, String>) -> bool {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return false;
    }
    let home = env
        .get("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")));
    let Some(projects) = home.map(|h| h.join("projects")) else { return false };
    let file = format!("{id}.jsonl");
    std::fs::read_dir(projects).into_iter().flatten().filter_map(|e| e.ok()).any(|d| d.path().join(&file).is_file())
}

/// The command line of a Claude chat: `--resume` of a conversation never saved exits at once
/// ("No conversation found"), so a chat taking over a terminal that had no turn yet starts that
/// conversation under the same id (and drops `--allow-account-switch`, which only applies to `--resume`).
pub fn claude_chat_argv(mut argv: Vec<String>, env: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    if let Some(i) = argv.iter().position(|a| a == "--resume") {
        if argv.get(i + 1).is_some_and(|id| !claude_conversation_saved(id, env)) {
            argv[i] = "--session-id".into();
            argv.retain(|a| a != "--allow-account-switch");
        }
    }
    argv
}

/// Whether Codex saved thread `id` under the session's effective `CODEX_HOME`.
pub fn codex_thread_saved_in_env(id: &str, env: &std::collections::BTreeMap<String, String>) -> bool {
    let home = env
        .get("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CODEX_HOME").filter(|s| !s.is_empty()).map(PathBuf::from))
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
    home.is_some_and(|h| codex_thread_saved(id, &h))
}

/// Whether Codex saved thread `id` (so `codex resume <id>` finds it). Codex also runs unsaved
/// background threads of its own (suggestions, skill selection) that report through `notify`
/// too; their ids must not replace the conversation's. Rollouts live in
/// `sessions/YYYY/MM/DD/rollout-…-<id>.jsonl`, under the day the thread started: a UUIDv7 id
/// carries that time, so only the days around it are looked at.
pub fn codex_thread_saved(id: &str, codex_home: &std::path::Path) -> bool {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return false;
    }
    let sessions = codex_home.join("sessions");
    let suffix = format!("-{id}.jsonl");
    let has = |dir: PathBuf| {
        std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().ends_with(&suffix))
    };
    let hex: String = id.chars().filter(|c| *c != '-').collect();
    let Some(ms) = (hex.len() == 32 && hex.as_bytes()[12] == b'7').then(|| u64::from_str_radix(&hex[..12], 16).ok()).flatten() else {
        // Not time-ordered: look through every day.
        return walk_days(&sessions).into_iter().any(has);
    };
    // The folder uses the local date; a day either side of the UTC one covers every zone.
    let day = (ms / 86_400_000) as i64;
    (day - 1..=day + 1).any(|d| {
        let (y, m, dd) = civil_from_days(d);
        has(sessions.join(format!("{y:04}")).join(format!("{m:02}")).join(format!("{dd:02}")))
    })
}

fn walk_days(sessions: &std::path::Path) -> Vec<PathBuf> {
    let sub = |p: &std::path::Path| -> Vec<PathBuf> { std::fs::read_dir(p).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect() };
    sub(sessions).iter().flat_map(|y| sub(y)).flat_map(|m| sub(&m)).collect()
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// POSIX shell single quoting.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

const ROOT_BYPASS_NOTE: &str = "[kelpie] Logged in as root: Claude Code refuses to skip permission prompts as root, so it starts asking for them. To skip them, run it as a regular user (Kelpie: SSH hosts → Set up a regular user…).";

/// Claude's argv to start as root: without the flags that skip permission prompts (all refused
/// as root), and in the default permission mode unless it names another one, since a
/// `defaultMode: bypassPermissions` in its settings is refused as well.
fn claude_as_root(argv: &[String]) -> Vec<String> {
    let mut out = without_claude_bypass(argv);
    if !out.iter().any(|a| a == "--permission-mode" || a.starts_with("--permission-mode=")) {
        out.extend(["--permission-mode".to_string(), "default".to_string()]);
    }
    out
}

/// Claude's argv without the flags that skip permission prompts.
fn without_claude_bypass(argv: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(argv.len());
    let mut it = argv.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions" | "--permission-mode=bypassPermissions" => {}
            "--permission-mode" if it.peek().is_some_and(|v| *v == "bypassPermissions") => {
                it.next();
            }
            _ => out.push(a.clone()),
        }
    }
    out
}

/// A session on another machine: `ssh -t` running the program there in the remote folder,
/// through the user's login shell (so PATH has their tools), inside tmux when asked and
/// available (`tmux new-session -A` re-attaches when that session still runs). Agents get no
/// hook settings (hooks would call a local executable) and report status by output only.
pub fn build_remote_launch(kind: &str, user_args: &[String], resume: Resume, prompt: Option<&str>, remote: &crate::session::RemoteSpec, cwd: &str, session_id: &str) -> Result<Launch> {
    anyhow::ensure!(!remote.dest.is_empty() && !remote.dest.starts_with('-'), "invalid ssh destination");
    let startup = || prompt.filter(|t| !t.trim().is_empty()).map(|t| TypedPrompt { text: t.to_string(), paste: false });
    let mut typed_prompt = None;
    let quote = |argv: &[String]| argv.iter().map(|a| sh_quote(a)).collect::<Vec<_>>().join(" ");
    // A shell `if` that picks the command on the host, when only the host can tell.
    let mut choice: Option<String> = None;
    let program: Option<Vec<String>> = match kind {
        "shell" => (!user_args.is_empty()).then(|| user_args.to_vec()),
        "custom" => {
            anyhow::ensure!(!user_args.is_empty(), "custom session needs a command");
            Some(user_args.to_vec())
        }
        other => {
            let p = preset_for(other).ok_or_else(|| anyhow::anyhow!("unknown session kind {other}"))?;
            let mut rest: Vec<String> = user_args.to_vec();
            if let Some(text) = prompt.filter(|t| !t.trim().is_empty()) {
                let fits = text.len() <= 8000;
                match p.prompt {
                    // A prompt that looks like an option is typed, also where a flag would carry it.
                    PromptMode::Argv if fits && !text.starts_with('-') => rest.push(text.to_string()),
                    PromptMode::Flag(flag) if fits && !text.starts_with('-') => rest.extend([flag.to_string(), text.to_string()]),
                    _ => typed_prompt = Some(TypedPrompt { text: text.to_string(), paste: true }),
                }
            }
            let with = |r: &Resume, as_root: bool| -> Vec<String> {
                let base = std::iter::once(p.bin).chain(p.launch.iter().copied()).map(str::to_string);
                let argv: Vec<String> = base.chain(resume_args(other, r, Some(p))).chain(rest.iter().cloned()).collect();
                if as_root { claude_as_root(&argv) } else { argv }
            };
            // Claude's id is Kelpie's own (`--session-id`), so it may name a conversation that
            // was never saved (no message sent): resume it when the host has its transcript,
            // else start it under that id.
            let exec = |as_root: bool| match resume {
                Resume::Id(id) if other == "claude" && !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => format!(
                    r#"if ls "${{CLAUDE_CONFIG_DIR:-$HOME/.claude}}"/projects/*/{id}.jsonl >/dev/null 2>&1; then exec {}; else exec {}; fi"#,
                    quote(&with(&Resume::Id(id), as_root)),
                    quote(&with(&Resume::New(id), as_root))
                ),
                _ => format!("exec {}", quote(&with(&resume, as_root))),
            };
            // Claude refuses every bypass flag as root (unless the host sets IS_SANDBOX=1) and
            // exits at once, so as root it starts asking for permission instead, and says why.
            let full = with(&resume, false);
            choice = Some(if other == "claude" && without_claude_bypass(&full) != full {
                format!(
                    r#"if [ "$(id -u)" = 0 ] && [ "${{IS_SANDBOX:-}}" != 1 ]; then printf '%s\n' {} >&2; {}; else {}; fi"#,
                    sh_quote(ROOT_BYPASS_NOTE),
                    exec(true),
                    exec(false)
                )
            } else {
                exec(false)
            });
            Some(full)
        }
    };
    if matches!(kind, "shell" | "custom") {
        typed_prompt = startup();
    }
    let run = match &program {
        Some(argv) => quote(argv),
        None => r#""${SHELL:-/bin/sh}" -l"#.to_string(),
    };
    let dir = sh_quote(cwd);
    // sshd prints the login banner (MOTD) only when it runs no command, so a plain shell prints
    // it itself; `~/.hushlogin` silences it as it does for sshd. Agents start without it.
    let banner = (kind == "shell" && program.is_none()).then_some(r#"[ -e "$HOME/.hushlogin" ] || cat /run/motd.dynamic /etc/motd 2>/dev/null"#);
    let direct = match (banner, &choice) {
        (Some(b), _) => format!("cd {dir} && {{ {b}; exec {run}; }}"),
        (None, Some(c)) => format!("cd {dir} && {c}"),
        (None, None) => format!("cd {dir} && exec {run}"),
    };
    // tmux runs this only when it starts the session: re-attaching shows the screen as it was.
    let in_tmux = match (banner, &choice) {
        (Some(b), _) => format!("{b}; exec {run}"),
        (None, Some(c)) => c.clone(),
        (None, None) => run.clone(),
    };
    let body = if remote.tmux {
        let id: String = session_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect();
        // Sessions started before the rename to Kelpie run in `erka-<id>`: re-attach to that one
        // when it is still there instead of starting the agent a second time.
        let (name, legacy) = (format!("kelpie-{id}"), format!("erka-{id}"));
        // The session takes the mouse (`mouse on`, this session only): tmux keeps the window's terminal on its alternate screen,
        // where a wheel turn with the mouse off becomes ↑/↓ for the agent's input history. With it on, the wheel scrolls
        // tmux's history (copy mode) and a program that asks for the mouse still gets it.
        format!(
            "if command -v tmux >/dev/null 2>&1; then n={}; tmux has-session -t {} 2>/dev/null && n={}; exec tmux new-session -A -s \"$n\" -c {dir} {} \\; set-option mouse on; else {direct}; fi",
            sh_quote(&name),
            sh_quote(&format!("={legacy}")),
            sh_quote(&legacy),
            sh_quote(&in_tmux)
        )
    } else {
        direct
    };
    let mut argv = vec![system_ssh(), "-t".into()];
    if let Some(c) = remote.config.as_deref().filter(|c| !c.is_empty()) {
        argv.extend(["-F".to_string(), c.to_string()]);
    }
    if let Some(port) = remote.port {
        argv.extend(["-p".to_string(), port.to_string()]);
    }
    argv.extend(["-o", "ServerAliveInterval=30", "-o", "ServerAliveCountMax=4"].map(str::to_string));
    argv.extend([remote.dest.clone(), "--".into(), format!(r#"exec "${{SHELL:-/bin/sh}}" -lc {}"#, sh_quote(&body))]);
    Ok(Launch { argv: wrap_for_platform(argv)?, typed_prompt, env: Vec::new() })
}

/// Windows' own OpenSSH client when present (as the app uses): one from Git Bash earlier on PATH
/// cannot reach the Windows ssh-agent service, so agent forwarding would silently not work.
fn system_ssh() -> String {
    if cfg!(windows) {
        let p = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32").join("OpenSSH").join("ssh.exe");
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    "ssh".into()
}

/// What to resume when (re)starting an agent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Resume<'a> {
    None,
    /// The agent's own conversation id (from hooks / transcripts).
    Id(&'a str),
    /// A new conversation under an id Kelpie chose (Claude Code's `--session-id`), so it is
    /// known from the start — even if no hook ever reports it. Other agents start plainly.
    New(&'a str),
    /// The most recent conversation in the folder, for agents that report no id.
    Latest,
    /// A fork of conversation `from` (`claude --resume <from> --fork-session`, `codex fork <from>`):
    /// the copy continues under `new` when the agent names it itself (Claude's `--session-id`).
    Fork { from: &'a str, new: Option<&'a str> },
}

/// Builds the argv for `kind`. `user_args` are extra flags from the user/profile; `prompt` is
/// an optional first message (typed once the agent is ready when resuming or too long).
pub fn build_launch(kind: &str, user_args: &[String], resume: Resume, prompt: Option<&str>, hook_exe: &Path, data_dir: &Path, sub_tools: bool) -> Result<Launch> {
    build_launch_with(kind, user_args, resume, prompt, hook_exe, data_dir, sub_tools, wrap_for_platform)
}

/// [`build_launch`] with the final step (how the platform starts the program) given, so tests need no agent installed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_launch_with(
    kind: &str,
    user_args: &[String],
    resume: Resume,
    prompt: Option<&str>,
    hook_exe: &Path,
    data_dir: &Path,
    sub_tools: bool,
    wrap: fn(Vec<String>) -> Result<Vec<String>>,
) -> Result<Launch> {
    // Every session can run the sub-session CLI; Claude and Codex also get the tools (below).
    let env: Vec<(String, String)> = if sub_tools { vec![("KELPIE_CLI".into(), hook_exe.to_string_lossy().into_owned())] } else { Vec::new() };
    // Shells and plain commands take `prompt` as a startup command, typed as plain keys.
    let startup = || prompt.filter(|t| !t.trim().is_empty()).map(|t| TypedPrompt { text: t.to_string(), paste: false });
    let mut argv: Vec<String> = match kind {
        "shell" => return Ok(Launch { argv: if user_args.is_empty() { default_shell() } else { resolve(user_args)? }, typed_prompt: startup(), env }),
        "custom" => {
            anyhow::ensure!(!user_args.is_empty(), "custom session needs a command");
            return Ok(Launch { argv: wrap_for_platform(user_args.to_vec())?, typed_prompt: startup(), env });
        }
        "claude" => {
            let settings = write_claude_hook_settings(hook_exe, data_dir, sub_tools, full_bypass("claude", user_args))?;
            let mut argv = vec!["claude".to_string()];
            if sub_tools {
                // First: `--mcp-config` takes every argument up to the next flag, so the prompt must not follow it.
                let mcp = write_claude_mcp_config(hook_exe, data_dir)?;
                argv.extend(["--mcp-config".to_string(), mcp.to_string_lossy().into_owned()]);
            }
            argv.extend(["--settings".to_string(), settings.to_string_lossy().into_owned()]);
            argv
        }
        "codex" => {
            let exe = hook_exe.to_string_lossy().replace('\\', "/");
            let mut argv = vec!["codex".to_string(), "-c".into(), format!("notify=['{exe}','hook','codex']")];
            if crate::gate::enabled() {
                argv.extend(codex_gate_args(&crate::gate_hooks::stable_exe(hook_exe).to_string_lossy()));
            }
            if sub_tools {
                argv.extend(codex_mcp_args(&exe, !full_bypass("codex", user_args)));
            }
            argv
        }
        other => {
            let p = preset_for(other).ok_or_else(|| anyhow::anyhow!("unknown session kind {other}"))?;
            let mut base: Vec<String> = std::iter::once(p.bin).chain(p.launch.iter().copied()).map(str::to_string).collect();
            // Run Devin panes in `in-process` mode by default so a crash never takes down sibling
            // Devin panes and each pane owns a 1-to-1 PID lock in `session_locks/<slug>.lock`.
            if other == "devin" && !crate::devin::args_have_process_model(user_args) {
                base.extend(["--process-model".to_string(), "in-process".to_string()]);
            }
            base
        }
    };
    let preset = preset_for(kind);
    argv.extend(resume_args(kind, &resume, preset));
    if kind == "devin" && matches!(resume, Resume::Id(_) | Resume::Latest) {
        argv.extend(crate::devin::strip_conversation_args(user_args));
    } else {
        argv.extend(user_args.iter().cloned());
    }
    let mut typed_prompt = None;
    if let Some(text) = prompt.filter(|t| !t.trim().is_empty()) {
        // A long prompt (a hand-off transcript) is typed instead: Windows command lines stop at
        // 32 K characters, and batch-file launchers mangle newlines. A resumed conversation takes
        // the argument too (`claude --resume <id> "…"`, `codex resume <id> "…"` run it there), so
        // the agent submits it itself instead of racing a typed Enter against its start-up.
        let fits = text.len() <= 8000;
        match preset.map_or(PromptMode::Typed, |p| p.prompt) {
            // A prompt that looks like an option would be parsed as one, also after the prompt
            // flag (`gemini -i --yolo` turns on YOLO and leaves `-i` empty): such a prompt is typed.
            PromptMode::Argv if fits && !text.starts_with('-') => argv.push(text.to_string()),
            PromptMode::Flag(flag) if fits && !text.starts_with('-') => argv.extend([flag.to_string(), text.to_string()]),
            _ => typed_prompt = Some(TypedPrompt { text: text.to_string(), paste: true }),
        }
    }
    Ok(Launch { argv: wrap(argv)?, typed_prompt, env })
}

/// The arguments that pick the conversation: `codex resume <id>`, `--resume <id>`, Claude's
/// `--session-id <id>` for a new one, or the preset's "latest in this folder".
pub(crate) fn resume_args(kind: &str, resume: &Resume, preset: Option<&Preset>) -> Vec<String> {
    match *resume {
        Resume::Id(id) if kind == "codex" => vec!["resume".into(), id.into()],
        Resume::Id(id) => vec!["--resume".into(), id.into()],
        Resume::New(id) if kind == "claude" => vec!["--session-id".into(), id.into()],
        Resume::Latest => preset.map_or(&[][..], |p| p.resume_latest).iter().map(|a| a.to_string()).collect(),
        Resume::Fork { from, new } if kind == "claude" => {
            let mut v = vec!["--resume".into(), from.into(), "--fork-session".into()];
            if let Some(n) = new {
                v.extend(["--session-id".into(), n.into()]);
            }
            v
        }
        Resume::Fork { from, .. } if kind == "codex" => vec!["fork".into(), from.into()],
        Resume::Fork { .. } | Resume::New(_) | Resume::None => Vec::new(),
    }
}

/// The user's own Claude arguments already choose the conversation (`--resume`, `--continue`,
/// `--session-id`, `--fork-session`…): Kelpie then names none, as Claude rejects two choices.
pub fn claude_args_pick_conversation(args: &[String]) -> bool {
    args.iter().any(|a| {
        let flag = a.split('=').next().unwrap_or(a);
        matches!(flag, "--resume" | "-r" | "--continue" | "-c" | "--session-id" | "--fork-session" | "--from-pr")
    })
}

/// How long Claude's mail hook may wait (a week): an idle session is written to whenever something comes.
const CLAUDE_MAIL_TIMEOUT_S: u32 = 604_800;

/// Claude Code merges `--settings` hooks with the user's own settings, so we never touch
/// `~/.claude/settings.json`. One command handles every event (name comes in the payload).
///
/// `allow_kelpie_tools` also allows Kelpie's own MCP tools ([`kelpie_allow_rules`]; `bypass`: the session runs with permission checks
/// off): Kelpie asks the user about sub-sessions itself, so Claude must not ask a second time. Each is a file of its own, so a running
/// session never sees its rules change when the policy is switched.
fn write_claude_hook_settings(hook_exe: &Path, data_dir: &Path, allow_kelpie_tools: bool, bypass: bool) -> Result<PathBuf> {
    let exe = hook_exe.to_string_lossy().replace('\\', "/");
    let command = format!("\"{exe}\" hook claude");
    let entry = serde_json::json!([{ "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }]);
    // The command gate: a shell command waits here while the computer has no room for it (see `gate.rs`). Its own entry,
    // as it may take far longer than a status report; past its timeout the command runs as written.
    let gate = serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": format!("\"{exe}\" hook claude-gate"), "timeout": 120 }] });
    let mut hooks = serde_json::Map::new();
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "PermissionRequest",
        "Notification",
        "Stop",
        "StopFailure",
        "SubagentStart",
        "PostCompact",
    ] {
        hooks.insert(event.into(), entry.clone());
    }
    if let Some(pre) = hooks.get_mut("PreToolUse").and_then(|v| v.as_array_mut()) {
        pre.push(gate);
    }
    if allow_kelpie_tools {
        // Mail from other sessions, in the background (`asyncRewake`): the hook waits for it and wakes the session with it, so
        // nothing is typed into the prompt. Every start of a turn and its end has one wait anew; the daemon lets the older go.
        // In the sub-session variants only: nobody writes to a session while sub-sessions are off.
        let mail = serde_json::json!({ "hooks": [{ "type": "command", "command": format!("\"{exe}\" hook claude-mail"), "async": true, "asyncRewake": true, "timeout": CLAUDE_MAIL_TIMEOUT_S }] });
        for event in ["SessionStart", "UserPromptSubmit", "Stop", "StopFailure"] {
            if let Some(list) = hooks.get_mut(event).and_then(|v| v.as_array_mut()) {
                list.push(mail.clone());
            }
        }
    }
    let mut settings = serde_json::json!({ "hooks": hooks, "statusLine": claude_status_line(&exe) });
    let name = if allow_kelpie_tools {
        settings["permissions"] = serde_json::json!({ "allow": kelpie_allow_rules(bypass) });
        if bypass { "claude-hooks-sub-bypass.json" } else { "claude-hooks-sub.json" }
    } else {
        "claude-hooks.json"
    };
    write_if_changed(&data_dir.join(name), &serde_json::to_vec_pretty(&settings)?)
}

/// Kelpie's status line for the Claude sessions it starts (`claude_status`): it keeps the plan limits Claude Code passes a
/// status line, then prints the person's own status line, so theirs still shows. Theirs is replaced in the session only by
/// this one, which runs it; its display options (padding, refresh interval) are carried over from their user settings.
fn claude_status_line(exe: &str) -> serde_json::Value {
    let mut line = crate::claude_status::user_display_options(&crate::claude_status::config_dir());
    line.insert("type".into(), "command".into());
    line.insert("command".into(), format!("\"{exe}\" {}", crate::claude_status::SUBCOMMAND).into());
    serde_json::Value::Object(line)
}

/// Claude's permission rule that covers every tool of the `kelpie` MCP server.
const KELPIE_MCP_RULE: &str = "mcp__kelpie";

/// The agent `kind` started with `args` runs with permission checks off.
fn full_bypass(kind: &str, args: &[String]) -> bool {
    crate::subs::args_full_bypass(kind, preset_for(kind).map_or(&[][..], |p| p.yolo), args)
}

/// Claude's allow rules for Kelpie's tools. With permission checks off, the whole server. Otherwise each tool that only looks or
/// that Kelpie asks the user about itself (the sub-session tools), by name: acting on a web page, or running a script in one, asks in
/// Claude like any other action, and so do starting a program, acting on a window and closing one (`kelpie_window_launch`, `_act`, `_close`).
pub fn kelpie_allow_rules(bypass: bool) -> Vec<String> {
    if bypass {
        return vec![KELPIE_MCP_RULE.to_string()];
    }
    crate::mcp::TOOL_NAMES.into_iter().chain(crate::mcp::browser::read_names()).chain(crate::mcp::window::read_names()).map(|name| format!("{KELPIE_MCP_RULE}__{name}")).collect()
}

/// Antigravity's settings for one session (`--settings`, never saved by it): the person's own permission rules from `theirs` and,
/// on top, Kelpie's tools that need no second question ([`kelpie_allow_rules`] says which, for Claude). Every rule of theirs is
/// in the file, as Antigravity may take the key whole; a deny or ask rule of theirs wins over an allow. None when their settings
/// cannot be read as JSON: nothing is then passed.
pub(crate) fn write_agy_settings(theirs: &Path, data_dir: &Path) -> Option<PathBuf> {
    let mut permissions = match std::fs::read(theirs) {
        Ok(text) => serde_json::from_slice::<serde_json::Value>(&text).ok()?.get("permissions").cloned().unwrap_or_else(|| serde_json::json!({})),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(_) => return None,
    };
    let allow = permissions.as_object_mut()?.entry("allow").or_insert_with(|| serde_json::json!([])).as_array_mut()?;
    for rule in kelpie_allow_rules(false) {
        let rule = serde_json::json!(format!("mcp(kelpie/{})", rule.strip_prefix(KELPIE_MCP_RULE)?.trim_start_matches('_')));
        if !allow.contains(&rule) {
            allow.push(rule);
        }
    }
    write_if_changed(&data_dir.join("agy-settings.json"), &serde_json::to_vec_pretty(&serde_json::json!({ "permissions": permissions })).ok()?).ok()
}

/// Claude Code's MCP configuration with Kelpie's sub-session server. No `env` block: Claude passes its own environment
/// (`KELPIE_SESSION_ID`, `_TOKEN`, `_ENDPOINT`) to a stdio server, so the token is never written to disk.
fn write_claude_mcp_config(hook_exe: &Path, data_dir: &Path) -> Result<PathBuf> {
    let exe = hook_exe.to_string_lossy().replace('\\', "/");
    let config = serde_json::json!({ "mcpServers": { "kelpie": { "command": exe, "args": ["mcp"] } } });
    write_if_changed(&data_dir.join("claude-mcp.json"), &serde_json::to_vec_pretty(&config)?)
}

/// A TOML basic string.
fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The command gate's hooks for one Codex run (`-c hooks.*`, Codex's session-flags layer): before and after its shell tool.
/// Nothing of the person's `hooks.json` or `config.toml` is changed, so the places Codex keys its trust by never move. Codex
/// runs a hook only once it is trusted (its `/hooks` view): the person trusts Kelpie's once, and the trust holds while the
/// daemon's path does (`gate_hooks::stable_exe`, the installed one). On Windows Codex runs `commandWindows` with PowerShell.
/// The values hold none of `cmd`'s symbols (`& | < > ^`): a Codex that is a batch file is started through `cmd /c`.
fn codex_gate_args(exe: &str) -> Vec<String> {
    let group = |suffix: &str, timeout: u32| {
        let args = format!("hook codex-{suffix}");
        let (posix, windows) = (crate::gate_hooks::posix_command(exe, &args), crate::gate_hooks::windows_command(exe, &args, crate::gate_hooks::WinShell::PowerShell));
        format!("[{{matcher=\"Bash\",hooks=[{{type=\"command\",command={},commandWindows={},timeout={timeout}}}]}}]", toml_string(&posix), toml_string(&windows))
    };
    vec!["-c".into(), format!("hooks.PreToolUse={}", group("gate", 120)), "-c".into(), format!("hooks.PostToolUse={}", group("gate-end", 10))]
}

/// Codex's `-c` overrides for the `kelpie` MCP server. Codex gives a stdio server only a small environment, so the
/// session's variables are named (`env_vars`): by name, never by value; `KELPIE_ENDPOINT` so that a daemon with an endpoint of its own is the one reached. `kelpie_wait` may block for half an hour,
/// which Codex's default tool timeout (60 s) would cut. `ask_acting`: the browser tools that act on a page or run a script in one, and the
/// window tools that start a program, act on a window or close one, ask in Codex (per-tool `approval_mode`), as any other action does; the
/// rest Kelpie asks the user about itself, or they only look.
fn codex_mcp_args(exe: &str, ask_acting: bool) -> Vec<String> {
    let acting = crate::mcp::browser::acting_names().chain(crate::mcp::window::acting_names()).filter(|_| ask_acting).map(|name| format!("mcp_servers.kelpie.tools.{name}.approval_mode=\"prompt\""));
    [
        format!("mcp_servers.kelpie.command={}", toml_string(exe)),
        "mcp_servers.kelpie.args=[\"mcp\"]".to_string(),
        "mcp_servers.kelpie.env_vars=[\"KELPIE_SESSION_ID\",\"KELPIE_SESSION_TOKEN\",\"KELPIE_SESSION_ENDPOINT\",\"KELPIE_ENDPOINT\",\"KELPIE_DATA_DIR\",\"XDG_DATA_HOME\"]".to_string(),
        "mcp_servers.kelpie.tool_timeout_sec=1900".to_string(),
        // Kelpie asks the user itself (sub-session policy); Codex must not ask a second time.
        "mcp_servers.kelpie.default_tools_approval_mode=\"approve\"".to_string(),
    ]
    .into_iter()
    .chain(acting)
    .flat_map(|c| ["-c".to_string(), c])
    .collect()
}

/// A chat's command line with Kelpie's sub-session tools: Claude's stream-json process gets the MCP configuration and a settings
/// file that only allows Kelpie's tools (`kelpie_allow_rules`; not the terminal's hook settings, which would report a terminal's status
/// for a chat; and no `--allowedTools`, which would make the chat count as one that skips prompts); Codex's app-server gets the `-c`
/// overrides with every tool approved, since the chat view has no card for Codex's approval of an MCP tool. Any other command line
/// (the ACP agents, which the app configures itself) is returned as it was.
pub fn chat_with_sub_tools(mut argv: Vec<String>, hook_exe: &Path, data_dir: &Path) -> Result<Vec<String>> {
    let program = argv.first().map(|a| Path::new(a).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()).unwrap_or_default();
    let exe = hook_exe.to_string_lossy().replace('\\', "/");
    if program == "claude" && argv.iter().any(|a| a == "stream-json") {
        let mcp = write_claude_mcp_config(hook_exe, data_dir)?;
        let bypass = full_bypass("claude", &argv);
        let name = if bypass { "claude-chat-sub-bypass.json" } else { "claude-chat-sub.json" };
        let settings = write_if_changed(&data_dir.join(name), &serde_json::to_vec_pretty(&serde_json::json!({ "permissions": { "allow": kelpie_allow_rules(bypass) } }))?)?;
        let flags = ["--mcp-config".to_string(), mcp.to_string_lossy().into_owned(), "--settings".to_string(), settings.to_string_lossy().into_owned()];
        argv.splice(1..1, flags);
    } else if program == "codex" && argv.get(1).is_some_and(|a| a == "app-server") {
        argv.splice(2..2, codex_mcp_args(&exe, false));
    }
    Ok(argv)
}

/// Kelpie's MCP server as an ACP agent is told about one (`McpServer` of the stdio kind), for the daemon to add to the
/// `mcpServers` of the agent's `session/new`. The session's variables go in by value: an ACP agent's own environment is not
/// known to reach its MCP servers. `inherited` are the variables of the daemon's own environment that tell the tool where the
/// daemon is (`KELPIE_ENDPOINT`, `KELPIE_DATA_DIR`, `XDG_DATA_HOME`), as Codex's `env_vars` names them.
pub fn acp_mcp_server(exe: &Path, session_id: &str, token: &str, endpoint_key: &str, inherited: &[(String, String)]) -> serde_json::Value {
    let mut env = vec![
        ("KELPIE_SESSION_ID".to_string(), session_id.to_string()),
        (kelpie_proto::SESSION_TOKEN_ENV.to_string(), token.to_string()),
        (kelpie_proto::SESSION_ENDPOINT_ENV.to_string(), endpoint_key.to_string()),
    ];
    env.extend(inherited.iter().cloned());
    serde_json::json!({
        "name": "kelpie",
        "command": exe.to_string_lossy(),
        "args": ["mcp"],
        "env": env.into_iter().map(|(name, value)| serde_json::json!({"name": name, "value": value})).collect::<Vec<_>>(),
    })
}

/// The variables of this daemon's environment that [`acp_mcp_server`] hands on.
pub fn daemon_location_env() -> Vec<(String, String)> {
    ["KELPIE_ENDPOINT", "KELPIE_DATA_DIR", "XDG_DATA_HOME"].iter().filter_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()).map(|v| (k.to_string(), v))).collect()
}

/// Writes `body` unless the file already holds it (atomically: a reader never sees half of it).
fn write_if_changed(path: &Path, body: &[u8]) -> Result<PathBuf> {
    if std::fs::read(path).ok().as_deref() != Some(body) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::persist::write_atomic(path, body).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(path.to_path_buf())
}

/// Platform-correct argv for a non-PTY child (chat mode) or a PTY agent.
pub fn platform_argv(argv: Vec<String>) -> Result<Vec<String>> {
    wrap_for_platform(argv)
}

#[cfg(windows)]
fn wrap_for_platform(argv: Vec<String>) -> Result<Vec<String>> {
    resolve(&argv)
}

/// Runs the agent through the user's login shell so PATH (nvm, bun, homebrew…) matches what
/// they get in a terminal: GUI-launched apps on macOS and Linux do not inherit the shell's PATH.
/// `exec` keeps the agent as the PTY's direct child.
#[cfg(unix)]
fn wrap_for_platform(argv: Vec<String>) -> Result<Vec<String>> {
    let shell = login_shell();
    let joined = argv.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
    Ok(vec![shell, "-l".into(), "-c".into(), format!("exec {joined}")])
}

#[cfg(unix)]
fn shell_quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c)) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

/// Windows: resolve argv[0] through PATH/PATHEXT; unwrap npm cmd-shims to `node script.js`;
/// other batch files go through `cmd.exe /d /c`.
#[cfg(windows)]
fn resolve(argv: &[String]) -> Result<Vec<String>> {
    let program = &argv[0];
    let Some(path) = which(program) else {
        anyhow::bail!("`{program}` not found on PATH");
    };
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let rest = argv[1..].iter().cloned();
    if ext == "cmd" || ext == "bat" {
        if let Some((node, script)) = parse_npm_shim(&path) {
            return Ok([node, script].into_iter().chain(rest).collect());
        }
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        return Ok([comspec, "/d".into(), "/c".into(), path.to_string_lossy().into_owned()].into_iter().chain(rest).collect());
    }
    Ok(std::iter::once(path.to_string_lossy().into_owned()).chain(rest).collect())
}

#[cfg(unix)]
fn resolve(argv: &[String]) -> Result<Vec<String>> {
    Ok(argv.to_vec())
}

/// The command line that runs an agent's program in the background (`mail_channel`), found as its sessions are. A batch file
/// that is not npm's shim is refused: `cmd` would read symbols in an argument.
pub(crate) fn background_command(argv: Vec<String>) -> Result<Vec<String>> {
    let argv = wrap_for_platform(argv)?;
    #[cfg(windows)]
    anyhow::ensure!(!argv.get(1).is_some_and(|a| a == "/d"), "the agent is started by a batch file");
    Ok(argv)
}

/// Recognises the standard npm `cmd-shim` output:
/// `"%_prog%"  "%dp0%\node_modules\pkg\bin\cli.js" %*`
#[cfg(windows)]
fn parse_npm_shim(path: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let dir = path.parent()?;
    let script = dir.join(npm_shim_script(&text)?);
    if !script.exists() {
        return None;
    }
    let local_node = dir.join("node.exe");
    let node = if local_node.exists() { local_node } else { which("node")? };
    Some((node.to_string_lossy().into_owned(), script.to_string_lossy().into_owned()))
}

/// The script is the last `"%dp0%\…"` token ending in a JS extension; earlier tokens point at
/// `node.exe`.
#[cfg_attr(not(windows), allow(dead_code))]
fn npm_shim_script(text: &str) -> Option<&str> {
    text.rmatch_indices("\"%dp0%\\").find_map(|(start, m)| {
        let rest = &text[start + m.len()..];
        let rel = &rest[..rest.find('"')?];
        [".js", ".mjs", ".cjs"].iter().any(|ext| rel.ends_with(ext)).then_some(rel)
    })
}

/// PATH lookup honouring PATHEXT on Windows (extension-less files are skipped there because
/// npm/bun also drop POSIX shell scripts next to the real shims).
pub fn which(program: &str) -> Option<PathBuf> {
    kelpie_proto::command::which(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_keeps_the_persons_rules_beside_kelpies_tools() {
        let dir = std::env::temp_dir().join(format!("kelpie-agy-settings-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = dir.join("settings.json");
        let read = |p: PathBuf| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).unwrap()).unwrap();
        std::fs::write(&theirs, r#"{"model":"x","permissions":{"allow":["command(git)"],"deny":["command(rm)"]}}"#).unwrap();
        let out = read(write_agy_settings(&theirs, &dir).unwrap());
        let allow = out["permissions"]["allow"].as_array().unwrap();
        assert_eq!(allow[0], "command(git)");
        assert!(allow.contains(&serde_json::json!("mcp(kelpie/kelpie_message)")), "{allow:?}");
        assert!(!allow.iter().any(|r| r.as_str().unwrap().contains("browser_eval") || r.as_str().unwrap().contains('*')), "acting on a page still asks: {allow:?}");
        assert_eq!(out["permissions"]["deny"], serde_json::json!(["command(rm)"]));
        assert!(out.get("model").is_none(), "nothing else is overridden");
        std::fs::write(&theirs, "{ // a comment\n}").unwrap();
        assert!(write_agy_settings(&theirs, &dir).is_none(), "rules that cannot be read are not replaced");
        assert!(write_agy_settings(&dir.join("none.json"), &dir).is_some());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_installed_cache_serves_a_minute_and_refreshes_after() {
        use std::sync::atomic::Ordering;
        installed_cache_plant(None);
        let before = INSTALLED_SCANS.load(Ordering::SeqCst);
        let first = installed_presets_cached();
        let after_cold = INSTALLED_SCANS.load(Ordering::SeqCst);
        assert_eq!(after_cold, before + 1, "a cold cache scans once");
        let warm = INSTALLED_SCANS.load(Ordering::SeqCst);
        let second = installed_presets_cached();
        assert_eq!(INSTALLED_SCANS.load(Ordering::SeqCst), warm, "a warm cache never scans again");
        assert_eq!(first, second);
        // Aged past the minute: the next read scans again.
        installed_cache_plant(Some(std::time::Instant::now() - INSTALLED_TTL - std::time::Duration::from_secs(1)));
        let stale = INSTALLED_SCANS.load(Ordering::SeqCst);
        let _ = installed_presets_cached();
        assert_eq!(INSTALLED_SCANS.load(Ordering::SeqCst), stale + 1, "a stale cache refreshes");
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_is_shell_env_else_the_account_shell_else_the_platform_default() {
        let s = |v: &str| Some(v.to_string());
        assert_eq!(pick_login_shell(s("/usr/bin/fish"), s("/bin/bash"), false), "/usr/bin/fish");
        // A desktop launcher may start the app without SHELL.
        assert_eq!(pick_login_shell(None, s("/bin/bash"), false), "/bin/bash");
        assert_eq!(pick_login_shell(s(""), s("/usr/bin/zsh"), false), "/usr/bin/zsh");
        for unusable in ["/usr/sbin/nologin", "/bin/false", "bash", ""] {
            assert_eq!(pick_login_shell(None, s(unusable), false), "/bin/sh", "{unusable}");
        }
        assert_eq!(pick_login_shell(None, None, true), "/bin/zsh");
        // The test runner's own account has a shell the user database reports.
        assert!(login_shell().starts_with('/'));
    }

    /// A request a card is about is taken off by these: without them it would stay on the card until the turn ends.
    #[test]
    fn claude_is_told_to_report_what_ends_a_request() {
        let dir = std::env::temp_dir().join(format!("kelpie-hooks-events-{}", uuid::Uuid::new_v4()));
        let path = write_claude_hook_settings(Path::new("/fixture/kelpied"), &dir, false, false).unwrap();
        let settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for event in ["PermissionRequest", "PostToolUse", "PostToolUseFailure", "UserPromptSubmit", "Stop"] {
            assert!(settings["hooks"].get(event).is_some(), "{event}");
        }
        // The command gate has an entry of its own on Bash, with room to hold a command.
        let pre = settings["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[1]["matcher"], "Bash");
        assert_eq!(pre[1]["hooks"][0]["timeout"], 120);
        assert!(pre[1]["hooks"][0]["command"].as_str().unwrap().ends_with("hook claude-gate"));
        // The status line is Kelpie's, which keeps the plan limits and runs the person's own.
        assert_eq!(settings["statusLine"]["type"], "command");
        assert_eq!(settings["statusLine"]["command"], "\"/fixture/kelpied\" hook claude-status");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_args_for_each_agent() {
        fn plain(argv: Vec<String>) -> Result<Vec<String>> {
            Ok(argv)
        }
        let dir = std::env::temp_dir().join(format!("kelpie-fork-args-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let launch = |kind: &str, resume: Resume| build_launch_with(kind, &[], resume, None, Path::new("kelpied"), &dir, false, plain).unwrap();
        let at = |v: &[String], a: &str| v.iter().position(|x| x == a).unwrap_or_else(|| panic!("{a} in {v:?}"));

        // Claude: --resume <from> --fork-session, with --session-id <new> when Kelpie names the copy.
        let claude = launch("claude", Resume::Fork { from: "conv-1", new: Some("new-1") });
        let i = at(&claude.argv, "--resume");
        assert_eq!(claude.argv[i + 1..i + 5], ["conv-1", "--fork-session", "--session-id", "new-1"], "{:?}", claude.argv);
        let without_new = launch("claude", Resume::Fork { from: "conv-1", new: None });
        let i = at(&without_new.argv, "--fork-session");
        assert!(!without_new.argv.iter().skip(i + 1).any(|a| a == "--session-id"), "{:?}", without_new.argv);

        // Codex: the `fork` subcommand after the global `-c` options.
        let codex = launch("codex", Resume::Fork { from: "thread-1", new: None });
        let i = at(&codex.argv, "fork");
        assert_eq!(codex.argv[i + 1], "thread-1");
        assert!(at(&codex.argv, "-c") < i, "{:?}", codex.argv);

        // An agent that cannot fork gets no arguments.
        let gemini = launch("gemini", Resume::Fork { from: "x", new: None });
        assert!(!gemini.argv.iter().any(|a| a == "fork" || a == "--fork-session"), "{:?}", gemini.argv);

        // Devin: runs in-process by default (without duplicating user args), resumes exact slug or `--continue`.
        let devin_fresh = build_launch_with("devin", &[], Resume::None, None, Path::new("kelpied"), &dir, false, plain).unwrap();
        assert_eq!(devin_fresh.argv, ["devin", "--process-model", "in-process"]);
        let user_in_proc = vec!["--process-model".to_string(), "in-process".to_string(), "--permission-mode".to_string(), "bypass".to_string()];
        let devin_resume_id = build_launch_with("devin", &user_in_proc, Resume::Id("super-button"), None, Path::new("kelpied"), &dir, false, plain).unwrap();
        assert_eq!(
            devin_resume_id.argv,
            ["devin", "--resume", "super-button", "--process-model", "in-process", "--permission-mode", "bypass"]
        );
        let devin_latest = build_launch_with("devin", &[], Resume::Latest, None, Path::new("kelpied"), &dir, false, plain).unwrap();
        assert_eq!(devin_latest.argv, ["devin", "--process-model", "in-process", "--continue"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_hook_settings_are_published_as_complete_json() {
        use std::sync::{atomic::{AtomicUsize, Ordering}, Barrier};

        let dir = std::env::temp_dir().join(format!("kelpie-hooks-atomic-{}", uuid::Uuid::new_v4()));
        let path = write_claude_hook_settings(Path::new("/fixture/initial/kelpied"), &dir, false, false).unwrap();
        let start = Barrier::new(3);
        let done = AtomicUsize::new(0);
        let mut incomplete = false;
        std::thread::scope(|scope| {
            for writer in 0..2 {
                let (dir, start, done) = (&dir, &start, &done);
                scope.spawn(move || {
                    start.wait();
                    for revision in 0..128 {
                        let exe = PathBuf::from(format!("/fixture/{writer}/{revision}/kelpied"));
                        write_claude_hook_settings(&exe, dir, false, false).unwrap();
                    }
                    done.fetch_add(1, Ordering::Release);
                });
            }
            start.wait();
            loop {
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    // Windows can refuse to open a file in the very moment it is replaced. That is "not now", not torn content, and this
                    // test hammers the moment on purpose. Any other error is a failure.
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
                    Err(e) => panic!("reading the hook settings: {e}"),
                };
                if serde_json::from_slice::<serde_json::Value>(&bytes).is_err() {
                    incomplete = true;
                    break;
                }
                if done.load(Ordering::Acquire) == 2 {
                    break;
                }
            }
        });
        std::fs::remove_dir_all(dir).unwrap();
        assert!(!incomplete, "a consumer observed torn hook settings during concurrent launches");
    }


    #[test]
    fn user_args_that_choose_the_conversation() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(claude_args_pick_conversation(&a(&["--model", "opus", "--continue"])));
        assert!(claude_args_pick_conversation(&a(&["-r"])));
        assert!(claude_args_pick_conversation(&a(&["--session-id=1234"])));
        assert!(claude_args_pick_conversation(&a(&["--resume", "x", "--fork-session"])));
        assert!(!claude_args_pick_conversation(&a(&["--model", "opus", "--dangerously-skip-permissions"])));
    }

    #[test]
    fn finds_npm_shim_script() {
        let shim = "IF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\n\
                    \"%_prog%\"  \"%dp0%\\pkgs\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        assert_eq!(npm_shim_script(shim), Some("pkgs\\@openai\\codex\\bin\\codex.js"));
        assert_eq!(npm_shim_script("\"%dp0%\\node.exe\""), None);
    }


}

#[cfg(test)]
mod conversation_tests {
    use super::*;

    #[test]
    fn claude_conversation_saved_looks_in_the_sessions_config_home() {
        let home = std::env::temp_dir().join(format!("kelpie-claude-home-{}", std::process::id()));
        std::fs::create_dir_all(home.join("projects").join("C--some-project")).unwrap();
        std::fs::write(home.join("projects").join("C--some-project").join("abc-123.jsonl"), "{}\n").unwrap();
        let env: std::collections::BTreeMap<String, String> = [("CLAUDE_CONFIG_DIR".to_string(), home.to_string_lossy().into_owned())].into();
        assert!(claude_conversation_saved("abc-123", &env));
        assert!(!claude_conversation_saved("never-saved", &env));
        assert!(!claude_conversation_saved("../abc-123", &env));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_claude_chat_starts_a_conversation_never_saved_instead_of_resuming_it() {
        let home = std::env::temp_dir().join(format!("kelpie-claude-chat-home-{}", std::process::id()));
        std::fs::create_dir_all(home.join("projects").join("C--some-project")).unwrap();
        std::fs::write(home.join("projects").join("C--some-project").join("saved-id.jsonl"), "{}\n").unwrap();
        let env: std::collections::BTreeMap<String, String> = [("CLAUDE_CONFIG_DIR".to_string(), home.to_string_lossy().into_owned())].into();
        let argv = |flag: &str, id: &str| vec!["claude".to_string(), "-p".into(), flag.into(), id.into(), "--model".into(), "x".into()];
        assert_eq!(claude_chat_argv(argv("--resume", "saved-id"), &env), argv("--resume", "saved-id"));
        assert_eq!(claude_chat_argv(argv("--resume", "new-id"), &env), argv("--session-id", "new-id"));
        let plain = vec!["claude".to_string(), "-p".into()];
        assert_eq!(claude_chat_argv(plain.clone(), &env), plain);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn only_a_saved_codex_thread_counts() {
        let home = std::env::temp_dir().join(format!("kelpie-codex-home-{}", std::process::id()));
        let day = home.join("sessions").join("2026").join("10").join("23");
        std::fs::create_dir_all(&day).unwrap();
        // The conversation (saved) and a background thread of the same process 50 s later (not).
        std::fs::write(day.join("rollout-2026-10-23T14-52-03-01a167be-cb4f-7773-b37a-95835bbafc28.jsonl"), "{}\n").unwrap();
        assert!(codex_thread_saved("01a167be-cb4f-7773-b37a-95835bbafc28", &home));
        assert!(!codex_thread_saved("01a167bf-8fbc-7cc3-aa31-c874dd6af1d9", &home));
        // An id that is not time-ordered is looked for in every day.
        std::fs::write(day.join("rollout-2026-10-23T09-00-00-5a5f996e-bc9d-4b62-95c9-787b89fd1454.jsonl"), "{}\n").unwrap();
        assert!(codex_thread_saved("5a5f996e-bc9d-4b62-95c9-787b89fd1454", &home));
        assert!(!codex_thread_saved("../x", &home));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_749), (2026, 10, 23));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
    }
}

/// The command a launch runs as plain words joined by spaces. On Unix the argv is wrapped in the
/// login shell (`$SHELL -l -c "exec …"`, quoted by `shell_quote`); that layer is undone here so
/// tests read the same on every platform.
#[cfg(test)]
fn command_line(argv: &[String]) -> String {
    match argv {
        [_, l, c, cmd] if cfg!(unix) && l == "-l" && c == "-c" => match cmd.strip_prefix("exec ") {
            Some(rest) => shell_words(rest).join(" "),
            None => argv.join(" "),
        },
        _ => argv.join(" "),
    }
}

/// Splits a POSIX shell string of single-quoted and `\`-escaped words (what `shell_quote` writes).
#[cfg(test)]
fn shell_words(s: &str) -> Vec<String> {
    let (mut words, mut cur) = (Vec::new(), String::new());
    let (mut quoted, mut escaped, mut in_word) = (false, false, false);
    for c in s.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if !quoted => (escaped, in_word) = (true, true),
            '\'' => (quoted, in_word) = (!quoted, true),
            ' ' if !quoted => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            _ => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use crate::session::RemoteSpec;

    #[test]
    fn shell_words_undo_shell_quote() {
        let args = ["ssh", "-t", "a b", "it's", r#"exec "${SHELL:-/bin/sh}" -lc 'cd '\''/x y'\'''"#];
        let quoted = args.iter().map(|a| format!("'{}'", a.replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ");
        assert_eq!(shell_words(&quoted), args);
    }

    fn remote(tmux: bool) -> RemoteSpec {
        RemoteSpec { dest: "me@box".into(), port: Some(2222), config: None, tmux }
    }

    #[test]
    fn remote_shell_and_agent_commands() {
        let l = build_remote_launch("shell", &[], Resume::None, None, &remote(false), "/srv/my app", "abc").unwrap();
        let j = command_line(&l.argv);
        assert!(j.contains("-t") && j.contains("-p 2222") && j.contains("me@box --"), "{j}");
        assert!(j.ends_with(r#"exec "${SHELL:-/bin/sh}" -lc 'cd '\''/srv/my app'\'' && { [ -e "$HOME/.hushlogin" ] || cat /run/motd.dynamic /etc/motd 2>/dev/null; exec "${SHELL:-/bin/sh}" -l; }'"#), "{j}");
        let l = build_remote_launch("claude", &["--model".into(), "haiku".into()], Resume::Latest, None, &remote(false), "/srv/x", "abc").unwrap();
        let j = command_line(&l.argv);
        assert!(!j.contains("motd"), "agents start without the login banner: {j}");
        assert!(j.contains("exec '\\''claude'\\'' '\\''--continue'\\'' '\\''--model'\\'' '\\''haiku'\\''"), "{j}");
        assert!(!j.contains("--settings"), "no local hook settings on a remote host: {j}");
    }

    #[test]
    fn remote_tmux_reattaches_by_session() {
        let l = build_remote_launch("claude", &[], Resume::None, Some("fix it"), &remote(true), "/srv/x", "1234-5678-abcd").unwrap();
        let j = command_line(&l.argv);
        assert!(j.contains("tmux new-session -A -s \"$n\""), "{j}");
        assert!(j.contains(r"\; set-option mouse on; else"), "the wheel scrolls tmux's history, not the agent's input: {j}");
        // Quoted once more inside the remote shell's -c argument.
        assert!(j.contains(r"n='\''kelpie-12345678abcd'\''"), "{j}");
        assert!(j.contains(r"tmux has-session -t '\''=erka-12345678abcd'\'' 2>/dev/null && n='\''erka-12345678abcd'\''"), "re-attaches a pre-rename session: {j}");
        assert!(j.contains("command -v tmux"), "{j}");
        assert!(j.contains("fix it"), "{j}");
        assert!(!j.contains("motd"), "{j}");
    }

    #[test]
    fn remote_shell_shows_the_login_banner_once() {
        let l = build_remote_launch("shell", &[], Resume::None, None, &remote(true), "/srv/x", "abc").unwrap();
        let j = command_line(&l.argv);
        // Both as the tmux session's first command and in the no-tmux fallback.
        assert_eq!(j.matches("cat /run/motd.dynamic /etc/motd").count(), 2, "{j}");
        assert!(j.contains("hushlogin"), "{j}");
        let l = build_remote_launch("shell", &["htop".into()], Resume::None, None, &remote(true), "/srv/x", "abc").unwrap();
        assert!(!command_line(&l.argv).contains("motd"), "a shell running a command has no banner");
    }

    #[test]
    fn remote_claude_resumes_its_own_id_or_starts_it() {
        let id = "5a5f996e-bc9d-4b62-95c9-787b89fd1454";
        for tmux in [false, true] {
            let j = command_line(&build_remote_launch("claude", &["--model".into(), "haiku".into()], Resume::Id(id), None, &remote(tmux), "/srv/x", "abc").unwrap().argv);
            // The host decides: its transcript of that id exists, or not yet (nothing sent).
            assert!(j.contains(&format!("projects/*/{id}.jsonl")), "{j}");
            assert!(j.contains(&format!(r"exec '\''claude'\'' '\''--resume'\'' '\''{id}'\'' '\''--model'\''")), "{j}");
            assert!(j.contains(&format!(r"else exec '\''claude'\'' '\''--session-id'\'' '\''{id}'\''")), "{j}");
            assert!(!j.contains("&& exec if"), "{j}");
        }
        let j = command_line(&build_remote_launch("claude", &[], Resume::New(id), None, &remote(false), "/srv/x", "abc").unwrap().argv);
        assert!(j.contains("--session-id") && !j.contains("--resume") && !j.contains("jsonl"), "{j}");
        // Codex resumes the id it reported; no choice needed.
        let j = command_line(&build_remote_launch("codex", &[], Resume::Id(id), None, &remote(false), "/srv/x", "abc").unwrap().argv);
        assert!(j.contains("'\\''resume'\\''") && !j.contains("jsonl"), "{j}");
    }

    #[test]
    fn remote_claude_as_root_drops_the_bypass_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(without_claude_bypass(&a(&["claude", "--dangerously-skip-permissions", "--model", "opus"])), a(&["claude", "--model", "opus"]));
        assert_eq!(without_claude_bypass(&a(&["claude", "--permission-mode", "bypassPermissions", "--allow-dangerously-skip-permissions"])), a(&["claude"]));
        assert_eq!(without_claude_bypass(&a(&["claude", "--permission-mode=bypassPermissions", "--permission-mode", "plan"])), a(&["claude", "--permission-mode", "plan"]));
        // Settings may say bypassPermissions too: as root it starts in the default mode.
        assert_eq!(claude_as_root(&a(&["claude", "--dangerously-skip-permissions"])), a(&["claude", "--permission-mode", "default"]));
        assert_eq!(claude_as_root(&a(&["claude", "--dangerously-skip-permissions", "--permission-mode", "plan"])), a(&["claude", "--permission-mode", "plan"]));
        let id = "5a5f996e-bc9d-4b62-95c9-787b89fd1454";
        for tmux in [false, true] {
            let j = command_line(&build_remote_launch("claude", &["--dangerously-skip-permissions".into()], Resume::Id(id), None, &remote(tmux), "/srv/x", "abc").unwrap().argv);
            // The host decides: root without IS_SANDBOX=1 runs it without the flag, saying why.
            assert!(j.contains(r#"if [ "$(id -u)" = 0 ] && [ "${IS_SANDBOX:-}" != 1 ]; then printf"#), "{j}");
            assert!(j.contains("Logged in as root"), "{j}");
            assert!(j.contains(&format!(r"then exec '\''claude'\'' '\''--resume'\'' '\''{id}'\'' '\''--permission-mode'\'' '\''default'\''; else")), "as root, no flag: {j}");
            assert!(j.contains(r"'\''--dangerously-skip-permissions'\''; fi; fi"), "kept for other users: {j}");
        }
        let j = command_line(&build_remote_launch("claude", &["--model".into(), "haiku".into()], Resume::None, None, &remote(false), "/srv/x", "abc").unwrap().argv);
        assert!(!j.contains("id -u"), "no check without a bypass flag: {j}");
        let j = command_line(&build_remote_launch("codex", &["--dangerously-skip-permissions".into()], Resume::None, None, &remote(false), "/srv/x", "abc").unwrap().argv);
        assert!(!j.contains("id -u"), "only Claude refuses root: {j}");
    }

    #[test]
    fn remote_rejects_option_like_destinations() {
        let r = RemoteSpec { dest: "-oProxyCommand=calc".into(), ..Default::default() };
        assert!(build_remote_launch("shell", &[], Resume::None, None, &r, "/", "a").is_err());
    }
}

#[cfg(test)]
mod custom_tests {
    use super::*;

    #[test]
    fn plugin_agents_launch_and_resume_like_presets() {
        let _plugins = CUSTOM_IN_TEST.lock();
        // A program that exists everywhere (Windows resolves the binary on PATH at launch).
        let bin = if cfg!(windows) { "cmd" } else { "sh" };
        let def = AgentDef { id: "acme-bot".into(), label: "Acme Bot".into(), bin: bin.into(), launch: vec!["chat".into()], yolo: vec!["--yes".into()], resume_latest: vec!["--continue".into()], prompt: "flag:--ask".into(), acp: vec!["acp".into()] };
        set_custom(std::slice::from_ref(&def)).unwrap();
        let p = preset_for("acme-bot").unwrap();
        assert_eq!((p.bin, p.launch, p.resume_latest), (bin, &["chat"][..], &["--continue"][..]));
        let dir = std::env::temp_dir();
        let l = build_launch("acme-bot", &[], Resume::None, Some("do it"), Path::new("kelpied"), &dir, false).unwrap();
        let j = command_line(&l.argv);
        assert!(j.contains("chat --ask do it"), "{j}");
        // An option-like prompt is never placed after the prompt flag, where the agent would parse it as an option.
        let l = build_launch("acme-bot", &[], Resume::None, Some("--yes"), Path::new("kelpied"), &dir, false).unwrap();
        assert!(!l.argv.iter().any(|a| a == "--yes" || a == "--ask"), "{:?}", l.argv);
        assert_eq!(l.typed_prompt.map(|t| t.text).as_deref(), Some("--yes"));
        let l = build_launch("acme-bot", &[], Resume::Latest, None, Path::new("kelpied"), &dir, false).unwrap();
        assert!(command_line(&l.argv).contains("chat --continue"));
        assert!(set_custom(&[AgentDef { id: "claude".into(), ..def.clone() }]).is_err(), "built-in ids are taken");
        assert!(set_custom(&[AgentDef { id: "a b".into(), ..def }]).is_err());
        set_custom(&[]).unwrap();
        assert!(preset_for("acme-bot").is_none());
    }
}

#[cfg(test)]
mod sub_tool_tests {
    use super::*;
    use serde_json::Value;

    fn data_dir() -> PathBuf {
        std::env::temp_dir().join(format!("kelpie-sub-tools-{}", uuid::Uuid::new_v4()))
    }

    /// Windows resolves the program on PATH and Unix goes through a login shell: neither is what is checked here.
    fn plain(argv: Vec<String>) -> Result<Vec<String>> {
        Ok(argv)
    }

    fn launch(kind: &str, args: &[&str], prompt: Option<&str>, exe: &str, dir: &Path, on: bool) -> Launch {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        build_launch_with(kind, &args, Resume::None, prompt, Path::new(exe), dir, on, plain).unwrap()
    }

    #[test]
    fn claude_gets_the_tools_and_an_allow_rule_only_while_sub_sessions_are_on() {
        let dir = data_dir();
        let off = launch("claude", &["--model", "x"], Some("hi"), "/opt/kel pie/kelpied", &dir, false);
        assert_eq!(off.argv, ["claude", "--settings", &dir.join("claude-hooks.json").to_string_lossy(), "--model", "x", "hi"]);
        assert!(off.env.is_empty());
        let settings: Value = serde_json::from_slice(&std::fs::read(dir.join("claude-hooks.json")).unwrap()).unwrap();
        assert!(settings.get("permissions").is_none());
        assert!(!dir.join("claude-mcp.json").exists());

        let on = launch("claude", &["--model", "x"], Some("hi"), "/opt/kel pie/kelpied", &dir, true);
        // `--mcp-config` first: it takes every argument up to the next flag, the prompt among them.
        assert_eq!(
            on.argv,
            ["claude", "--mcp-config", &dir.join("claude-mcp.json").to_string_lossy(), "--settings", &dir.join("claude-hooks-sub.json").to_string_lossy(), "--model", "x", "hi"]
        );
        assert_eq!(on.env, [("KELPIE_CLI".to_string(), "/opt/kel pie/kelpied".to_string())]);
        let mcp: Value = serde_json::from_slice(&std::fs::read(dir.join("claude-mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp, serde_json::json!({"mcpServers": {"kelpie": {"command": "/opt/kel pie/kelpied", "args": ["mcp"]}}}));
        assert!(mcp.to_string().find("TOKEN").is_none(), "no secret, no env block: Claude passes its environment on");
        let settings: Value = serde_json::from_slice(&std::fs::read(dir.join("claude-hooks-sub.json")).unwrap()).unwrap();
        assert_eq!(settings["permissions"]["allow"], serde_json::json!(kelpie_allow_rules(false)));
        assert!(settings["hooks"]["Stop"].is_array());
        // With permission checks off, the whole server, in a file of its own.
        let yolo = launch("claude", &["--dangerously-skip-permissions"], None, "/k/kelpied", &dir, true);
        let path = dir.join("claude-hooks-sub-bypass.json").to_string_lossy().into_owned();
        assert!(yolo.argv.contains(&path), "{:?}", yolo.argv);
        let settings: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(settings["permissions"]["allow"], serde_json::json!(["mcp__kelpie"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_allows_every_kelpie_tool_but_acting_on_a_page_by_name() {
        let rules = kelpie_allow_rules(false);
        for name in crate::mcp::TOOL_NAMES.into_iter().chain(crate::mcp::browser::read_names()).chain(crate::mcp::window::read_names()) {
            assert!(rules.contains(&format!("mcp__kelpie__{name}")), "{name}");
        }
        // Starting a program, acting on a window and closing one are never approved by Kelpie's own rule.
        for name in crate::mcp::browser::acting_names().chain(crate::mcp::window::acting_names()) {
            assert!(!rules.iter().any(|r| r.ends_with(name)), "{name}");
        }
        for name in ["kelpie_window_launch", "kelpie_window_act", "kelpie_window_close"] {
            assert!(crate::mcp::window::acting_names().any(|n| n == name), "{name}");
            assert!(!rules.contains(&format!("mcp__kelpie__{name}")), "{name}");
        }
        for name in ["kelpie_window_list", "kelpie_window_tree", "kelpie_window_shot"] {
            assert!(rules.contains(&format!("mcp__kelpie__{name}")), "{name}");
        }
        assert!(!rules.contains(&"mcp__kelpie".to_string()), "no rule for the whole server");
        assert_eq!(rules.len(), crate::mcp::TOOL_NAMES.len() + 6 + 3);
        for name in ["kelpie_spawn", "kelpie_message", "kelpie_open_page", "kelpie_browser_snapshot", "kelpie_browser_screenshot"] {
            assert!(rules.contains(&format!("mcp__kelpie__{name}")), "{name}");
        }
        assert_eq!(kelpie_allow_rules(true), ["mcp__kelpie"]);
    }

    #[test]
    fn codex_gets_the_server_by_override_with_the_session_variables_by_name() {
        let dir = data_dir();
        let off = launch("codex", &[], None, "C:\\Program Files\\Kelpie\\kelpied.exe", &dir, false);
        // The command gate's hooks for this run come right after `notify` (the path has a space: PowerShell is given `.`).
        let gate = [
            "-c",
            "hooks.PreToolUse=[{matcher=\"Bash\",hooks=[{type=\"command\",command=\"'C:\\\\Program Files\\\\Kelpie\\\\kelpied.exe' hook codex-gate\",commandWindows=\". \\\"C:\\\\Program Files\\\\Kelpie\\\\kelpied.exe\\\" hook codex-gate\",timeout=120}]}]",
            "-c",
            "hooks.PostToolUse=[{matcher=\"Bash\",hooks=[{type=\"command\",command=\"'C:\\\\Program Files\\\\Kelpie\\\\kelpied.exe' hook codex-gate-end\",commandWindows=\". \\\"C:\\\\Program Files\\\\Kelpie\\\\kelpied.exe\\\" hook codex-gate-end\",timeout=10}]}]",
        ];
        let mut want = vec!["codex", "-c", "notify=['C:/Program Files/Kelpie/kelpied.exe','hook','codex']"];
        want.extend(gate);
        assert_eq!(off.argv, want);
        let on = launch("codex", &["--model", "m"], Some("go"), "C:\\Program Files\\Kelpie\\kelpied.exe", &dir, true);
        let expected = [
            "codex",
            "-c",
            "notify=['C:/Program Files/Kelpie/kelpied.exe','hook','codex']",
            gate[0],
            gate[1],
            gate[2],
            gate[3],
            "-c",
            "mcp_servers.kelpie.command=\"C:/Program Files/Kelpie/kelpied.exe\"",
            "-c",
            "mcp_servers.kelpie.args=[\"mcp\"]",
            "-c",
            "mcp_servers.kelpie.env_vars=[\"KELPIE_SESSION_ID\",\"KELPIE_SESSION_TOKEN\",\"KELPIE_SESSION_ENDPOINT\",\"KELPIE_ENDPOINT\",\"KELPIE_DATA_DIR\",\"XDG_DATA_HOME\"]",
            "-c",
            "mcp_servers.kelpie.tool_timeout_sec=1900",
            "-c",
            "mcp_servers.kelpie.default_tools_approval_mode=\"approve\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_browser_click.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_browser_type.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_browser_press.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_browser_navigate.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_browser_eval.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_window_launch.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_window_act.approval_mode=\"prompt\"",
            "-c",
            "mcp_servers.kelpie.tools.kelpie_window_close.approval_mode=\"prompt\"",
            "--model",
            "m",
            "go",
        ];
        assert_eq!(on.argv, expected);
        assert_eq!(on.env[0].0, "KELPIE_CLI");
        // With permission checks off nothing asks.
        let yolo = launch("codex", &["--dangerously-bypass-approvals-and-sandbox"], None, "/k/kelpied", &dir, true);
        assert!(!yolo.argv.iter().any(|a| a.contains(".tools.")), "{:?}", yolo.argv);
        assert!(yolo.argv.iter().any(|a| a.starts_with("mcp_servers.kelpie.default_tools_approval_mode")));
    }

    #[test]
    fn other_agents_and_shells_get_the_cli_variable_only() {
        let dir = data_dir();
        let gemini = launch("gemini", &[], None, "/k/kelpied", &dir, true);
        assert_eq!(gemini.argv, ["gemini"]);
        assert_eq!(gemini.env, [("KELPIE_CLI".to_string(), "/k/kelpied".to_string())]);
        let shell = launch("shell", &[], None, "/k/kelpied", &dir, true);
        assert_eq!(shell.env.len(), 1);
        assert!(launch("gemini", &[], None, "/k/kelpied", &dir, false).env.is_empty());
    }

    #[test]
    fn a_prompt_that_looks_like_an_option_is_typed_even_after_the_prompt_flag() {
        let dir = data_dir();
        let plain_prompt = launch("gemini", &[], Some("fix it"), "/k/kelpied", &dir, false);
        assert_eq!(plain_prompt.argv, ["gemini", "-i", "fix it"]);
        assert!(plain_prompt.typed_prompt.is_none());
        for kind in ["gemini", "opencode", "copilot"] {
            let l = launch(kind, &[], Some("--yolo"), "/k/kelpied", &dir, false);
            assert!(!l.argv.iter().any(|a| a == "--yolo"), "{kind}: {:?}", l.argv);
            assert_eq!(l.typed_prompt.map(|t| t.text).as_deref(), Some("--yolo"), "{kind}");
        }
    }

    #[test]
    fn chats_of_claude_and_codex_get_the_tools_and_other_chats_are_left_alone() {
        let dir = data_dir();
        let exe = Path::new("/opt/kelpie/kelpied");
        let own = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let claude = own(&["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--model", "x"]);
        let out = chat_with_sub_tools(claude.clone(), exe, &dir).unwrap();
        let mcp = dir.join("claude-mcp.json").to_string_lossy().into_owned();
        let settings = dir.join("claude-chat-sub.json").to_string_lossy().into_owned();
        assert_eq!(&out[..5], ["claude", "--mcp-config", &mcp, "--settings", &settings].map(str::to_string));
        assert_eq!(out[5..], claude[1..]);
        let rules: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        assert_eq!(rules, serde_json::json!({"permissions": {"allow": kelpie_allow_rules(false)}}), "no hooks of the terminal's status, only the rules");
        assert!(!out.iter().any(|a| a == "--allowedTools"));
        // The rule is not a bypass: the permission classifier sees the same thing before and after.
        assert_eq!(crate::subs::launch_permissions("claude", &[], &out), crate::subs::launch_permissions("claude", &[], &claude));

        let codex = chat_with_sub_tools(own(&["codex", "app-server", "-c", "model=\"m\""]), exe, &dir).unwrap();
        assert_eq!(&codex[..3], ["codex", "app-server", "-c"]);
        assert!(codex[3].starts_with("mcp_servers.kelpie.command=\"/opt/kelpie/kelpied\""), "{codex:?}");
        assert_eq!(codex[codex.len() - 2..], ["-c".to_string(), "model=\"m\"".to_string()]);
        assert!(codex.iter().any(|a| a.starts_with("mcp_servers.kelpie.default_tools_approval_mode")));
        assert!(!codex.iter().any(|a| a.contains(".tools.")), "the chat view cannot show Codex's approval of a tool");

        // ACP agents are configured by the app; a Claude or Codex command that is not the chat protocol is not touched either.
        for other in [own(&["gemini", "--experimental-acp"]), own(&["claude", "--version"]), own(&["codex", "exec"])] {
            assert_eq!(chat_with_sub_tools(other.clone(), exe, &dir).unwrap(), other);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_strings_are_escaped() {
        assert_eq!(toml_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(toml_string("tab\there"), "\"tab\\u0009here\"");
    }

    #[test]
    fn the_mcp_config_is_written_once_and_atomically_replaced_when_the_program_moves() {
        let dir = data_dir();
        let path = write_claude_mcp_config(Path::new("/a/kelpied"), &dir).unwrap();
        let first = std::fs::metadata(&path).unwrap().modified().unwrap();
        write_claude_mcp_config(Path::new("/a/kelpied"), &dir).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), first, "same content: not written again");
        write_claude_mcp_config(Path::new("/b/kelpied"), &dir).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("/b/kelpied"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_acp_server_carries_the_session_by_value_and_where_the_daemon_is() {
        let inherited = vec![("KELPIE_ENDPOINT".to_string(), "kelpie-dev".to_string())];
        let server = acp_mcp_server(Path::new("C:/k/kelpied.exe"), "sid", "tok", "ep", &inherited);
        assert_eq!((server["name"].clone(), server["args"].clone()), (serde_json::json!("kelpie"), serde_json::json!(["mcp"])));
        assert_eq!(server["command"], "C:/k/kelpied.exe");
        let env: Vec<(&str, &str)> = server["env"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["value"].as_str().unwrap())).collect();
        assert_eq!(env, [("KELPIE_SESSION_ID", "sid"), ("KELPIE_SESSION_TOKEN", "tok"), ("KELPIE_SESSION_ENDPOINT", "ep"), ("KELPIE_ENDPOINT", "kelpie-dev")]);
    }
    #[test]
    fn side_question_read_only_args_are_used_with_and_without_a_model() {
        use crate::subs::args_have_yolo;

        fn has_seq(argv: &[String], seq: &[&str]) -> bool {
            argv.windows(seq.len()).any(|w| w.iter().zip(seq).all(|(a, b)| a == b))
        }
        let dir = data_dir();
        for (kind, read_only) in [
            ("claude", &["--permission-mode", "plan"][..]),
            ("codex", &["--sandbox", "read-only", "--ask-for-approval", "never"][..]),
            ("gemini", &["--approval-mode", "plan"][..]),
        ] {
            let preset = preset_for(kind).unwrap();
            assert_eq!(preset.read_only, read_only, "{kind}");
            let args: Vec<String> = read_only.iter().map(|a| a.to_string()).collect();
            let unmodelled = build_launch_with(kind, &args, Resume::None, Some("answer this"), Path::new("/k/kelpied"), &dir, false, plain).unwrap();
            assert!(has_seq(&unmodelled.argv, read_only), "{kind}: {:?}", unmodelled.argv);
            assert!(!unmodelled.argv.iter().any(|a| a == "--model"), "{kind}: {:?}", unmodelled.argv);
            assert!(!args_have_yolo(preset.yolo, &unmodelled.argv), "{kind}: {:?}", unmodelled.argv);

            let mut with_model = args.clone();
            with_model.extend(crate::subs::model_args(kind, "haiku").unwrap());
            let modelled = build_launch_with(kind, &with_model, Resume::None, Some("answer this"), Path::new("/k/kelpied"), &dir, false, plain).unwrap();
            assert!(has_seq(&modelled.argv, read_only), "{kind}: {:?}", modelled.argv);
            assert!(has_seq(&modelled.argv, &["--model", "haiku"]), "{kind}: {:?}", modelled.argv);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
