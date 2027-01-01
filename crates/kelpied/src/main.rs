//! `kelpied` — Kelpie's session daemon. Owns every PTY and agent process so closing or crashing
//! the UI never stops a running CLI.
//!
//! Usage:
//!   kelpied [serve]          run the daemon (single instance per user)
//!   kelpied hook <agent>     agent hook callback (reads payload from stdin / last argv)
//!   kelpied ping             print daemon info if running
//!   kelpied call <method> [json]  raw RPC (automation: session.list/create/input/read…)
//!   kelpied stop [--kill-sessions] [--wait [--timeout-ms N]]  ask the daemon to exit (and wait until it has)
//!   kelpied bench [opts]     throughput / attach benchmark against a running daemon
//!   kelpied bench-echo [opts]  keystroke-to-echo latency, optionally under CPU load
//!   kelpied terminal list|read|send|wait …   drive sessions from a script or another agent
//!   kelpied worktree get|set …               this folder's comment / board status
//!   kelpied review add|list …                review notes on this worktree's diff
//!   kelpied sub agents|spawn|list|send|read|wait|report|inbox|close|open …   sub-sessions and web pages (`kelpied sub --help`)
//!   kelpied browser tabs|snapshot|click|type|press|navigate|wait|screenshot|console|network|eval …   the browser panes (`kelpied browser --help`)
//!   kelpied mcp                              the same as an MCP server on stdio (Kelpie injects it into Claude and Codex)

mod admission;
mod agent_limits;
mod agents;
mod askpass;
mod auth;
mod automations;
mod awake;
mod bench;
mod board;
mod browser_agent;
mod browser_guide;
mod chat;
mod checkpoints;
mod choices;
mod claude_status;
mod cli;
mod client;
mod daemon;
mod devin;
mod echo_bench;
mod files;
mod gate;
mod gate_hooks;
mod limit_reset;
mod load;
mod mcp;
mod meta;
mod mobile;
mod notes;
mod notify;
mod oneshot;
mod owed;
mod peer_identity;
mod persist;
mod ports;
mod pressure;
mod proc_tree;
mod procs;
mod resource_policy;
mod resources;
mod provider;
mod mail_channel;
mod pulls;
mod runtimes;
mod runs;
mod scheduled_input;
mod screen;
mod server;
mod session;
mod speech;
mod status;
mod sub_guide;
mod sub_stats;
mod subs;
mod takeover;
mod task_label;
mod user_presence;
mod usage_ledger;
mod vt;
mod window_agent;

use std::path::PathBuf;

use anyhow::Result;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("serve") => serve(),
        Some("hook") => {
            hook(&args[1..]);
            Ok(())
        }
        Some("ping") => runtime()?.block_on(async {
            let mut c = client::Client::connect().await?;
            println!("{}", serde_json::to_string_pretty(&c.call("daemon.info", serde_json::json!({})).await?)?);
            Ok(())
        }),
        Some("call") => runtime()?.block_on(async {
            let method = args.get(1).ok_or_else(|| anyhow::anyhow!("usage: kelpied call <method> [json]"))?;
            let params = match args.get(2) {
                Some(p) => serde_json::from_str(p)?,
                None => serde_json::json!({}),
            };
            let mut c = client::Client::connect().await?;
            println!("{}", serde_json::to_string_pretty(&c.call(method, params).await?)?);
            Ok(())
        }),
        // Run by the uninstaller: Kelpie's command-gate entries leave the agents' own settings files.
        Some("gate-hooks") if args.get(1).is_some_and(|a| a == "off") => {
            for file in gate_hooks::remove_all() {
                println!("{}", file.display());
            }
            Ok(())
        }
        Some("stop") => runtime()?.block_on(async {
            let kill = args.iter().any(|a| a == "--kill-sessions");
            let wait = args.iter().any(|a| a == "--wait");
            let timeout_ms = args.iter().position(|a| a == "--timeout-ms").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(15_000);
            let mut c = client::Client::connect().await?;
            let pid = c.call("daemon.info", serde_json::json!({})).await.ok().and_then(|i| i.get("pid").and_then(serde_json::Value::as_u64)).map(|p| p as u32);
            c.call("daemon.shutdown", serde_json::json!({"kill_sessions": kill})).await?;
            // An installer replaces the daemon's files: it must be gone, not just asked to go.
            if let (true, Some(pid)) = (wait, pid) {
                if !wait_for_exit(pid, std::time::Duration::from_millis(timeout_ms)) {
                    eprintln!("kelpied stop: the daemon (pid {pid}) is still running after {timeout_ms} ms");
                    std::process::exit(2);
                }
            }
            Ok(())
        }),
        Some("bench-emit") => {
            bench::emit(&args[1..]);
            Ok(())
        }
        Some("bench") => runtime()?.block_on(bench::run(&args[1..])),
        Some("bench-burn") => {
            echo_bench::burn();
            Ok(())
        }
        Some("bench-echo") => runtime()?.block_on(echo_bench::run(&args[1..])),
        Some("terminal") => runtime()?.block_on(cli::terminal(&args[1..])),
        Some("worktree") => runtime()?.block_on(cli::worktree(&args[1..])),
        Some("run") => runtime()?.block_on(cli::run(&args[1..])),
        Some("review") => runtime()?.block_on(cli::review(&args[1..])),
        Some("sub") => runtime()?.block_on(cli::sub(&args[1..])),
        Some("task") => runtime()?.block_on(cli::task(&args[1..])),
        Some("browser") => runtime()?.block_on(cli::browser(&args[1..])),
        Some("mcp") => mcp::serve(),
        // ssh runs its SSH_ASKPASS program with the prompt as the only argument.
        Some(prompt) if std::env::var_os("KELPIE_ASKPASS").is_some() => std::process::exit(askpass::run(prompt)),
        Some(other) => anyhow::bail!("unknown command `{other}`"),
    }
}

/// Waits until process `pid` has exited; `false` when it still runs after `timeout`.
fn wait_for_exit(pid: u32, timeout: std::time::Duration) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: plain Win32 calls on a handle we open and close here.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if handle.is_null() {
                return true; // already gone (or never ours to wait on)
            }
            let done = WaitForSingleObject(handle, timeout.as_millis().min(u32::MAX as u128) as u32) == WAIT_OBJECT_0;
            CloseHandle(handle);
            done
        }
    }
    #[cfg(unix)]
    {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

/// Markers a parent agent injects into its children. If Kelpie (or its daemon) was started from
/// inside such an agent, every session would inherit them and e.g. Claude Code would refuse to
/// start or disable transcript saving. User configuration variables are left alone.
const PARENT_AGENT_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_AGENT_SDK_VERSION",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_EMIT_STARTUP_TIMING",
    "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_QUESTION_PREVIEW_FORMAT",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
    "CODEX_THREAD_ID",
    "KELPIE_SESSION_ID",
    "KELPIE_SESSION_TOKEN",
    "KELPIE_SESSION_ENDPOINT",
];

/// Environment an editor host (VS Code, Electron) injects into its children.
fn inherits_editor_host(key: &str) -> bool {
    key == "ELECTRON_RUN_AS_NODE" || key == "ELECTRON_NO_ATTACH_CONSOLE" || key.starts_with("VSCODE_")
}

/// The app starts us in a new process group (so its console never takes us down), and Windows
/// then marks this process as ignoring Ctrl+C — a mark every child inherits. Sessions would get
/// it too, and Ctrl+C would no longer stop `ping`, a build or a PowerShell pipeline. Clear the
/// mark so children handle Ctrl+C normally, and ignore Ctrl+C / Ctrl+Break here ourselves.
#[cfg(windows)]
fn enable_ctrl_c_for_sessions() {
    use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};
    unsafe extern "system" fn ignore(kind: u32) -> windows_sys::core::BOOL {
        (kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT) as windows_sys::core::BOOL
    }
    unsafe {
        SetConsoleCtrlHandler(None, 0);
        SetConsoleCtrlHandler(Some(ignore), 1);
    }
}

fn serve() -> Result<()> {
    // Single-threaded at this point, so mutating the process environment is sound.
    for key in PARENT_AGENT_ENV {
        std::env::remove_var(key);
    }
    // Launched from VS Code (or any Electron host)? Its IPC hooks and run-as-node switch would
    // leak into every session and break `code .` or Electron apps started from a terminal.
    let mut inherited: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| inherits_editor_host(k))
        .collect();
    // VS Code's GIT_ASKPASS script calls its VSCODE_GIT_ASKPASS_* helpers; without them every
    // git credential prompt would fail, so drop it too and let git use its own helper.
    if inherited.iter().any(|k| k.starts_with("VSCODE_GIT_ASKPASS")) {
        inherited.push("GIT_ASKPASS".into());
    }
    if std::env::var("TERM_PROGRAM").is_ok_and(|v| v == "vscode") {
        inherited.push("TERM_PROGRAM_VERSION".into());
    }
    for key in inherited {
        std::env::remove_var(key);
    }
    #[cfg(windows)]
    enable_ctrl_c_for_sessions();
    if let Err(e) = kelpie_proto::migrate_legacy_data_dir() {
        eprintln!("kelpied: could not move data from the Erka folder: {e}");
    }
    let data_dir = kelpie_proto::data_dir();
    // Logs, session state and file snapshots: for this user only (0700 on Unix).
    let data_dir_warning = kelpie_proto::ensure_private_dir(&data_dir)?;
    std::fs::create_dir_all(data_dir.join("logs"))?;
    let _lock = match acquire_lock(&data_dir.join("kelpied.lock")) {
        Some(lock) => lock,
        None => {
            eprintln!("kelpied already running");
            return Ok(());
        }
    };
    init_logging(&data_dir);
    if let Some(w) = data_dir_warning {
        tracing::warn!("{w}");
    }
    // Before any session spawns: their environment carries tokens derived from this daemon's secret.
    auth::init(&kelpie_proto::endpoint())?;
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("kelpied"));
    runtimes::prune(&exe, &data_dir.join("daemon"));
    let daemon = daemon::Daemon::new(data_dir, exe);
    daemon.restore();
    daemon.collect_checkpoints();
    daemon.poll_commits(true);
    tracing::info!(pid = std::process::id(), "kelpied {} starting", env!("CARGO_PKG_VERSION"));
    let rt = runtime()?;
    let result = rt.block_on(async {
        tokio::spawn(daemon.clone().ticker());
        daemon.start_resource_monitor();
        tokio::spawn(mobile::autostart(daemon.clone()));
        daemon.notifier.resume();
        server::serve(daemon.clone(), kelpie_proto::endpoint()).await
    });
    // Stop the ticker before the final save so the two never persist concurrently.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    daemon.persist(true);
    // Transfers that were running load as interrupted next time; the person resumes them.
    daemon.files.shutdown();
    tracing::info!("kelpied stopped");
    result
}

/// Exclusive lock held for the daemon's lifetime: guarantees one instance per user even when
/// named pipes would happily accept a second server.
fn acquire_lock(path: &std::path::Path) -> Option<std::fs::File> {
    let file = {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(false).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        opts.open(path).ok()?
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return None;
        }
    }
    // Record our pid for tooling (`scripts/dev-daemon.sh`, diagnostics); the lock file itself
    // is opened without sharing on Windows, so it cannot carry it.
    let _ = std::fs::write(path.with_extension("pid"), std::process::id().to_string());
    Some(file)
}

fn init_logging(data_dir: &std::path::Path) {
    let path = data_dir.join("logs").join("kelpied.log");
    if std::fs::metadata(&path).map(|m| m.len() > 5 << 20).unwrap_or(false) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path);
    let filter = log_filter(tracing_subscriber::EnvFilter::try_from_env("KELPIE_LOG").unwrap_or_else(|_| "info".into()));
    if let Ok(file) = file {
        tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::sync::Mutex::new(file)).init();
    }
}

/// The level asked for, except that the HTTP client logs the address of each request (a bot token is part of Telegram's): never,
/// whatever level the user asks for.
pub(crate) fn log_filter(mut filter: tracing_subscriber::EnvFilter) -> tracing_subscriber::EnvFilter {
    // portable-pty writes a failed spawn's whole command line into its own log lines (on Windows), and an agent's arguments can hold a key:
    // the daemon logs its own word on a failed start instead.
    for quiet in ["ureq=warn", "ureq_proto=warn", "portable_pty=off"] {
        filter = filter.add_directive(quiet.parse().expect("log directive"));
    }
    filter
}

/// The shell tool each agent's pre-tool hook names, and whether the gate may change its command. Only Claude applies a changed
/// command without an approval from the hook; the others (Codex needs `allow` with a change, and Gemini and Devin do not say)
/// are only held, so nothing is ever approved for the person. Antigravity's `overwrite` changes the arguments without an
/// approval (measured against the live CLI), so it is rewritten like Claude.
fn gate_cli(cli: &str) -> Option<(&'static [&'static str], bool)> {
    match cli {
        "claude" => Some((&["Bash"], true)),
        "codex" => Some((&["Bash"], false)),
        "gemini" => Some((&["run_shell_command"], false)),
        "devin" => Some((&["exec"], false)),
        "agy" => Some((&["run_command"], true)),
        _ => None,
    }
}

/// An agent's pre-tool hook for its shell tool (`kelpied hook <cli>-gate`): asks the command gate whether the command runs now
/// (`gate.acquire`), waiting while it is held, and tells the agent through its hook output. Nothing printed means "as it is":
/// never an approval, so the person's permission rules and prompts apply as always. A changed command (Claude only,
/// `updatedInput`) keeps every other field the agent sent. Any failure here prints nothing, and the command runs as written.
fn gate_hook(session_id: &str, cli: &str) {
    use std::io::Read;
    if cli == "agy" {
        // Antigravity requires a `decision` on stdout, whatever happens here: allow, never an approval, so the person's
        // permission rules and prompts apply as always.
        println!("{}", gate_hook_agy(session_id));
        return;
    }
    let Some((tools, rewrites)) = gate_cli(cli) else { return };
    let mut buf = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&buf) else { return };
    let conv_id = payload.get("session_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let model_name = payload.get("model").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let report_meta_only = || {
        if !matches!(cli, "devin" | "gemini") || (conv_id.is_none() && model_name.is_none()) {
            return;
        }
        let params = serde_json::json!({
            "session_id": session_id,
            "call": "",
            "command": "",
            "conversation_id": conv_id,
            "transcript_path": payload.get("transcript_path"),
            "model": model_name,
        });
        let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        rt.block_on(async {
            let send = async {
                let mut c = client::Client::connect().await?;
                c.call("gate.acquire", params).await
            };
            let _ = tokio::time::timeout(std::time::Duration::from_millis(800), send).await;
        });
    };
    let Some(command) = payload.pointer("/tool_input/command").and_then(|v| v.as_str()) else {
        report_meta_only();
        return;
    };
    if !payload.get("tool_name").and_then(|v| v.as_str()).is_some_and(|t| tools.contains(&t)) || payload.pointer("/tool_input/run_in_background").and_then(|v| v.as_bool()) == Some(true) {
        report_meta_only();
        return;
    }
    // A light command (most of them) is known here: no hold question to the daemon, only metadata for Devin/Gemini.
    if !resources::ledger::fingerprint(command).is_some_and(|f| gate::profile(&f).heavy) {
        report_meta_only();
        return;
    }
    // Claude and Codex name the call; Gemini and Devin do not, so the end hook frees the session's commands as a whole.
    let call = payload.get("tool_use_id").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| format!("{cli}-{}", std::process::id()));
    let params = serde_json::json!({
        "session_id": session_id, "call": call, "command": command, "rewrite": rewrites,
        "permission_mode": payload.get("permission_mode"), "timeout_ms": payload.pointer("/tool_input/timeout"),
        "conversation_id": conv_id, "transcript_path": payload.get("transcript_path"), "model": model_name,
    });
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let answer = rt.block_on(async {
        let ask = async {
            let mut c = client::Client::connect().await?;
            c.call("gate.acquire", params).await
        };
        // Under the hook's own timeout (120 s), so an answer always comes before the agent gives up on the hook.
        tokio::time::timeout(std::time::Duration::from_secs(110), ask).await.ok().and_then(Result::ok)
    });
    // Claude and Codex read a note for the model; Gemini and Devin are told nothing (their pre-tool output has no such field).
    if matches!(cli, "claude" | "codex") {
        if let Some(out) = answer.and_then(|a| gate_hook_output(&payload, &a)) {
            println!("{out}");
        }
    }
}

/// Antigravity's pre-tool hook (`kelpied hook agy-gate`): the same question to the command gate as Claude's, with the
/// payload camelCase (`toolCall.args.CommandLine`) and the answer Antigravity reads: `decision` (required, always `allow`
/// here — never an approval), the changed command in `overwrite.CommandLine` and a hold's note in `reason`. The call is
/// named (`toolCall.id`), so its end frees exactly it. The conversation id, transcript and model go with the question:
/// the gate is the one regular report an Antigravity session makes.
fn gate_hook_agy(session_id: &str) -> serde_json::Value {
    use std::io::Read;
    let allow = serde_json::json!({"decision": "allow"});
    let mut buf = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
    let payload = serde_json::from_str::<serde_json::Value>(&buf).unwrap_or_default();
    let command = payload.pointer("/toolCall/args/CommandLine").and_then(|v| v.as_str()).unwrap_or("");
    if payload.pointer("/toolCall/name").and_then(|v| v.as_str()) != Some("run_command") {
        return allow;
    }
    let call = payload.pointer("/toolCall/id").and_then(|v| v.as_str()).filter(|c| !c.is_empty()).map(str::to_string).unwrap_or_else(|| format!("agy-{}", std::process::id()));
    let params = serde_json::json!({
        "session_id": session_id, "call": call, "command": command, "rewrite": true,
        "conversation_id": payload.get("conversationId"), "transcript_path": payload.get("transcriptPath"), "model": payload.get("modelName"),
    });
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return allow };
    let answer = rt.block_on(async {
        let ask = async {
            let mut c = client::Client::connect().await?;
            c.call("gate.acquire", params).await
        };
        tokio::time::timeout(std::time::Duration::from_secs(110), ask).await.ok().and_then(Result::ok)
    });
    let Some(answer) = answer else { return allow };
    agy_gate_output(&answer)
}

/// What Antigravity is told for the gate's answer `answer`: always `allow` (never an approval), the changed command in
/// `overwrite.CommandLine` and a hold's note in `reason`.
fn agy_gate_output(answer: &serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::json!({"decision": "allow"});
    if answer.get("decision").and_then(|d| d.as_str()) == Some("rewrite") {
        if let Some(cmd) = answer.get("command").and_then(|c| c.as_str()) {
            out["overwrite"] = serde_json::json!({"CommandLine": cmd});
        }
    }
    if let Some(note) = answer.get("note").and_then(|n| n.as_str()) {
        out["reason"] = serde_json::json!(note);
    }
    out
}

/// An agent's after-tool hook for its shell tool (`kelpied hook <cli>-gate-end`): what its command took is free again.
fn gate_end_hook(session_id: &str, cli: &str) {
    use std::io::Read;
    if gate_cli(cli).is_none() {
        return;
    }
    let mut buf = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
    let payload = serde_json::from_str::<serde_json::Value>(&buf).unwrap_or_default();
    let mut params = serde_json::json!({ "session_id": session_id });
    let call_key = if cli == "agy" { serde_json::json!(payload.pointer("/toolCall/id").and_then(|v| v.as_str())) } else { serde_json::json!(payload.get("tool_use_id").and_then(|v| v.as_str())) };
    if let Some(call) = call_key.as_str() {
        params["call"] = serde_json::json!(call);
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        if cli == "agy" {
            println!("{{}}");
        }
        return;
    };
    rt.block_on(async {
        let send = async {
            let mut c = client::Client::connect().await?;
            c.call("gate.release", params).await
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send).await;
    });
    if cli == "agy" {
        println!("{{}}");
    }
}

/// What Claude is told for the gate's answer `a` to the tool call `payload` (none: nothing to say).
fn gate_hook_output(payload: &serde_json::Value, a: &serde_json::Value) -> Option<serde_json::Value> {
    let note = a.get("note").and_then(|n| n.as_str());
    let mut out = serde_json::json!({"hookEventName": "PreToolUse"});
    // Only a gate that was allowed to rewrite answers `rewrite` (Claude's): the command changes, nothing is approved.
    if a.get("decision").and_then(|d| d.as_str()) == Some("rewrite") {
        let mut input = payload.get("tool_input").cloned().unwrap_or_default();
        input["command"] = a.get("command")?.clone();
        out["updatedInput"] = input;
    } else if note.is_none() {
        return None;
    }
    if let Some(note) = note {
        out["additionalContext"] = serde_json::json!(note);
    }
    Some(serde_json::json!({"hookSpecificOutput": out}))
}

/// Claude Code's mail hook (`asyncRewake`, in the background): waits until another session has written, then hands the text over
/// on stderr and exits with 2, which wakes the session without touching its prompt. Let go by the daemon (a later turn's hook
/// waits instead, the session ended) or cut off from it, it ends with 0 and Claude says nothing.
fn claude_mail_hook(session_id: &str) {
    let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let text = rt.block_on(async {
        let mut c = client::Client::connect().await.ok()?;
        let answer = c.call("sub.mail_wait", serde_json::json!({"session_id": session_id})).await.ok()?;
        answer.get("text").and_then(|t| t.as_str()).map(str::to_string)
    });
    if let Some(text) = text {
        eprintln!("{text}");
        std::process::exit(2);
    }
}

/// Antigravity's `SessionStart` and `Stop` hooks: which conversation this window shows. A subagent's hooks name a root other than
/// themselves and say nothing here. Antigravity reads a JSON object as the answer: an empty one changes nothing.
fn agy_session_hook(session_id: &str) {
    use std::io::Read;
    println!("{{}}");
    let mut buf = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
    let payload = serde_json::from_str::<serde_json::Value>(&buf).unwrap_or_default();
    let id = |k: &str| payload.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty());
    let (Some(conversation), root) = (id("conversationId"), id("rootConversationId")) else { return };
    if root.is_some_and(|r| r != conversation) {
        return;
    }
    let params = serde_json::json!({
        "session_id": session_id, "call": "", "command": "", "root": true,
        "conversation_id": conversation, "transcript_path": payload.get("transcriptPath"), "model": payload.get("modelName"),
    });
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    rt.block_on(async {
        let send = async {
            let mut c = client::Client::connect().await?;
            c.call("gate.acquire", params).await
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send).await;
    });
}

/// Called by agents' hook machinery. Must be fast, print nothing to stdout (Claude feeds
/// SessionStart stdout into the model context) and never fail the agent.
fn hook(args: &[String]) {
    let agent = args.first().cloned().unwrap_or_default();
    // The status line of Claude sessions: it prints what the person's own status line prints, in Kelpie or not.
    if agent == "claude-status" {
        std::process::exit(claude_status::run());
    }
    let Ok(session_id) = std::env::var("KELPIE_SESSION_ID") else {
        // Antigravity reads a required `decision` even from a hook that has nothing to say (a run outside Kelpie).
        if agent == "agy-gate" {
            println!("{}", serde_json::json!({"decision": "allow"}));
        } else if matches!(agent.as_str(), "agy-gate-end" | "agy-session") {
            println!("{{}}");
        }
        return;
    };
    if agent == "claude-mail" {
        return claude_mail_hook(&session_id);
    }
    // Antigravity's start and end of a turn: they name the conversation, which its message command needs.
    if agent == "agy-session" {
        return agy_session_hook(&session_id);
    }
    // The command gate's own hooks: `claude-gate`, `codex-gate`, `gemini-gate`, `devin-gate`, and their `-gate-end`.
    if let Some(cli) = agent.strip_suffix("-gate-end") {
        return gate_end_hook(&session_id, cli);
    }
    if let Some(cli) = agent.strip_suffix("-gate") {
        return gate_hook(&session_id, cli);
    }
    // Codex passes the JSON as the last argv; Claude writes it to stdin.
    let mut payload: serde_json::Value = match args.get(1) {
        Some(arg) => serde_json::from_str(arg).unwrap_or(serde_json::Value::Null),
        None => {
            use std::io::Read;
            let mut buf = String::new();
            let _ = std::io::stdin().take(1 << 20).read_to_string(&mut buf);
            serde_json::from_str(&buf).unwrap_or(serde_json::Value::Null)
        }
    };
    // Checked here, on the machine Codex runs on: only a thread it saved is the conversation.
    if agent == "codex" {
        let home = std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(".codex")));
        if let (Some(obj), Some(home)) = (payload.as_object_mut(), home) {
            let id = obj.get("thread-id").or_else(|| obj.get("thread_id")).and_then(|v| v.as_str()).map(str::to_string);
            if id.is_some_and(|id| !agents::codex_thread_saved(&id, &home)) {
                obj.remove("thread-id");
                obj.remove("thread_id");
            }
        }
    }
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    rt.block_on(async {
        let send = async {
            let mut c = client::Client::connect().await?;
            c.call("hook.report", serde_json::json!({"session_id": session_id, "agent": agent, "payload": payload})).await
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), send).await;
    });
}

#[cfg(test)]
mod tests {
    /// The gate never approves a command: what Claude is told changes the command, or adds a note, and nothing else.
    #[test]
    fn the_gate_hook_says_only_what_changed() {
        let payload = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "cargo build", "description": "Build", "timeout": 600000}});
        assert_eq!(super::gate_hook_output(&payload, &serde_json::json!({"decision": "run"})), None, "as it is: nothing printed");
        let rewrite = super::gate_hook_output(&payload, &serde_json::json!({"decision": "rewrite", "command": "CARGO_BUILD_JOBS=2 cargo build", "note": "two jobs"})).unwrap();
        let out = &rewrite["hookSpecificOutput"];
        assert_eq!(out["updatedInput"], serde_json::json!({"command": "CARGO_BUILD_JOBS=2 cargo build", "description": "Build", "timeout": 600000}), "every other field kept");
        assert_eq!(out["additionalContext"], "two jobs");
        assert!(out.get("permissionDecision").is_none(), "the person's permission flow applies as always");
        let waited = super::gate_hook_output(&payload, &serde_json::json!({"decision": "run", "note": "held 12 s"})).unwrap();
        assert_eq!(waited["hookSpecificOutput"], serde_json::json!({"hookEventName": "PreToolUse", "additionalContext": "held 12 s"}));
    }

    /// Antigravity's answer is always an `allow`: the rewrite changes arguments, it never approves.
    #[test]
    fn the_agy_gate_answer_never_approves() {
        use serde_json::json;
        assert_eq!(super::agy_gate_output(&json!({"decision": "run"})), json!({"decision": "allow"}));
        let rewrite = super::agy_gate_output(&json!({"decision": "rewrite", "command": "cargo build -j 2", "note": "held 12 s"}));
        assert_eq!(rewrite, json!({"decision": "allow", "overwrite": {"CommandLine": "cargo build -j 2"}, "reason": "held 12 s"}));
        assert_eq!(super::agy_gate_output(&json!({"decision": "run", "note": "held 3 s"})), json!({"decision": "allow", "reason": "held 3 s"}));
    }

    use super::{inherits_editor_host, wait_for_exit};

    #[test]
    fn waits_for_a_process_to_exit() {
        let mut child = if cfg!(windows) {
            std::process::Command::new("ping").args(["-n", "3", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap()
        } else {
            std::process::Command::new("sleep").arg("2").spawn().unwrap()
        };
        let pid = child.id();
        assert!(!wait_for_exit(pid, std::time::Duration::from_millis(100)), "still running after 100 ms");
        // Reap it meanwhile: on unix an unreaped child stays a zombie that `kill(pid, 0)` still finds.
        let reaper = std::thread::spawn(move || child.wait());
        assert!(wait_for_exit(pid, std::time::Duration::from_secs(10)), "gone within 10 s");
        let _ = reaper.join();
    }

    #[test]
    fn scrubs_editor_host_env() {
        assert!(inherits_editor_host("ELECTRON_RUN_AS_NODE"));
        assert!(inherits_editor_host("VSCODE_IPC_HOOK"));
        assert!(!inherits_editor_host("PATH"));
        assert!(!inherits_editor_host("TERM_PROGRAM"));
    }
}
