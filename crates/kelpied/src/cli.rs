//! Friendly command line over the daemon RPCs, for scripts and for agents that drive other
//! sessions:
//!
//!   kelpied terminal list [--json]
//!   kelpied terminal read <session> [--lines N]
//!   kelpied terminal send <session> <text…> [--enter]
//!   kelpied terminal wait <session> [--timeout-ms N]      until it stops working
//!   kelpied worktree get [--path P] [--json]
//!   kelpied worktree set [--path P] [--comment TEXT] [--status todo|progress|review|done]
//!   kelpied review add <file>:<line> "<text>" [--old] [--base REF]    a review note on this worktree's diff
//!   kelpied review list [--json]
//!   kelpied run create|list|show|approve|retry|done|skip|cancel|delete|report|wait …  (see `run`)
//!   kelpied task add|list|approve|retry|cancel …                     the cross-project task board
//!   kelpied browser tabs|snapshot|click|type|press|navigate|wait|screenshot|console|network|eval …  (see `browser`)
//!
//! `<session>` is a handle number, a session id (or its prefix) or a session name.

use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::client::Client;

/// `--name value` from `args`, removing both.
fn take_opt(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    let before = args.len();
    args.retain(|a| a != name);
    args.len() != before
}

/// `--name <value>` out of the arguments, when present.
fn take_value(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    if i + 1 >= args.len() {
        return None;
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Some(v)
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Resolves a session reference against `session.list`.
fn find_session<'a>(list: &'a [Value], target: &str) -> Result<&'a Value> {
    let t = target.trim();
    if let Ok(h) = t.parse::<u64>() {
        if let Some(s) = list.iter().find(|s| s["handle"].as_u64() == Some(h)) {
            return Ok(s);
        }
    }
    let matches: Vec<&Value> = list
        .iter()
        .filter(|s| str_of(s, "id").starts_with(t) || str_of(s, "name").eq_ignore_ascii_case(t))
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => bail!("no session matches `{t}` (see `kelpied terminal list`)"),
        _ => bail!("`{t}` matches {} sessions; use the handle", matches.len()),
    }
}

async fn sessions(c: &mut Client) -> Result<Vec<Value>> {
    c.call("session.list", json!({})).await?.as_array().cloned().ok_or_else(|| anyhow!("bad session.list reply"))
}

pub async fn terminal(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let json_out = take_flag(&mut args, "--json");
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let mut c = Client::connect().await?;
    match sub.as_str() {
        "list" => {
            let list = sessions(&mut c).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            println!("{:>6}  {:<8}  {:<8}  {:<24}  FOLDER", "HANDLE", "KIND", "STATUS", "NAME / TITLE");
            for s in &list {
                let label = Some(str_of(s, "name")).filter(|n| !n.is_empty()).unwrap_or(str_of(s, "title"));
                let label: String = label.chars().take(24).collect();
                println!("{:>6}  {:<8}  {:<8}  {:<24}  {}", s["handle"], str_of(s, "kind"), str_of(s, "status"), label, str_of(s, "cwd"));
            }
        }
        "read" => {
            let lines = take_opt(&mut args, "--lines").map(|n| n.parse::<u64>()).transpose()?.unwrap_or(80);
            let target = args.first().ok_or_else(|| anyhow!("usage: kelpied terminal read <session> [--lines N]"))?;
            let list = sessions(&mut c).await?;
            let s = find_session(&list, target)?;
            let r = c.call("session.read", json!({"handle": s["handle"], "lines": lines})).await?;
            print!("{}", str_of(&r, "text"));
        }
        "send" => {
            let enter = take_flag(&mut args, "--enter");
            let text = take_opt(&mut args, "--text");
            if args.is_empty() {
                bail!("usage: kelpied terminal send <session> <text…> [--enter]");
            }
            let target = args.remove(0);
            let mut text = text.unwrap_or_else(|| args.join(" "));
            if enter {
                text.push('\r');
            }
            let list = sessions(&mut c).await?;
            let s = find_session(&list, &target)?;
            c.call("session.input", json!({"handle": s["handle"], "data": text})).await?;
        }
        "wait" => {
            let timeout = take_opt(&mut args, "--timeout-ms").map(|n| n.parse::<u64>()).transpose()?.unwrap_or(600_000);
            let target = args.first().ok_or_else(|| anyhow!("usage: kelpied terminal wait <session> [--timeout-ms N]"))?.clone();
            let started = Instant::now();
            let (mut seen_working, mut quiet_polls) = (false, 0);
            loop {
                let list = sessions(&mut c).await?;
                let s = find_session(&list, &target)?;
                let status = str_of(s, "status").to_string();
                if status == "working" {
                    seen_working = true;
                    quiet_polls = 0;
                } else {
                    quiet_polls += 1;
                }
                // Just after a `send` the agent may not have started yet: give it 3 s to.
                if status == "exited" || (quiet_polls >= 3 && (seen_working || started.elapsed() > Duration::from_secs(3))) {
                    println!("{status}");
                    return Ok(());
                }
                if started.elapsed() > Duration::from_millis(timeout) {
                    println!("{status}");
                    bail!("timed out after {timeout} ms");
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        _ => bail!("usage: kelpied terminal list|read|send|wait …"),
    }
    Ok(())
}

pub async fn worktree(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let json_out = take_flag(&mut args, "--json");
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    // Default: the git worktree containing the current folder (that is what a project is),
    // else the folder itself.
    let path = match take_opt(&mut args, "--path") {
        Some(p) => p,
        None => std::process::Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or(std::env::current_dir()?.to_string_lossy().into_owned()),
    };
    let mut c = Client::connect().await?;
    match sub.as_str() {
        "get" | "current" => {
            let m = c.call("meta.get", json!({"path": path})).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&m)?);
            } else if m.is_null() {
                println!("(no comment or status for {path})");
            } else {
                println!("status:  {}", m["status"].as_str().unwrap_or("-"));
                println!("comment: {}", m["comment"].as_str().unwrap_or("-"));
            }
        }
        "set" => {
            let comment = take_opt(&mut args, "--comment");
            let status = take_opt(&mut args, "--status");
            if comment.is_none() && status.is_none() {
                bail!("usage: kelpied worktree set [--path P] [--comment TEXT] [--status todo|progress|review|done]");
            }
            // Writes go to the folder's existing record (e.g. the worktree root above a
            // subfolder) when there is one.
            let existing = c.call("meta.get", json!({"path": path})).await?;
            let key = existing.get("path").and_then(Value::as_str).map(str::to_string).unwrap_or(path);
            let mut params = json!({"path": key});
            if let Some(v) = comment {
                params["comment"] = json!(v);
            }
            if let Some(v) = status {
                params["status"] = json!(v);
            }
            let m = c.call("meta.set", params).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&m)?);
            }
        }
        _ => bail!("usage: kelpied worktree get|set …"),
    }
    Ok(())
}

/// `kelpied review …`: review notes on the diff of the worktree this folder is in. A session's
/// programs reach their own worktree only; the daemon fills in which side of the diff the line is
/// on and quotes it (see notes.rs).
///
///   kelpied review add <file>:<line> "<text>" [--old] [--base REF]
///   kelpied review list [--json]
pub async fn review(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let json_out = take_flag(&mut args, "--json");
    let old = take_flag(&mut args, "--old");
    let base = take_opt(&mut args, "--base");
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let path = std::env::current_dir()?.to_string_lossy().into_owned();
    let mut c = Client::connect().await?;
    match sub.as_str() {
        "add" => {
            let usage = || anyhow!("usage: kelpied review add <file>:<line> \"<text>\" [--old] [--base REF]");
            let target = args.first().ok_or_else(usage)?;
            let (file, line) = target.rsplit_once(':').and_then(|(f, l)| Some((f, l.parse::<u32>().ok()?))).ok_or_else(usage)?;
            let note = args[1..].join(" ");
            if note.trim().is_empty() {
                return Err(usage());
            }
            let mut params = json!({"path": path, "file": file, "line": line, "note": note, "old": old});
            if let Some(b) = base {
                params["base"] = json!(b);
            }
            let r = c.call("note.add", params).await?;
            let n = &r["note"];
            println!("noted {}:{} ({} side): {}", str_of(n, "path"), n["line"], if str_of(n, "side") == "old" { "removed" } else { "new" }, str_of(n, "text").trim());
        }
        "list" => {
            let r = c.call("note.list", json!({"path": path})).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&r)?);
                return Ok(());
            }
            for n in r.as_array().into_iter().flatten() {
                println!("{}:{}{}  {}", str_of(n, "path"), if str_of(n, "side") == "old" { "-" } else { "" }, n["line"], str_of(n, "note").replace('\n', " "));
            }
        }
        _ => bail!("usage: kelpied review add|list …"),
    }
    Ok(())
}

/// `kelpied run …`: orchestration runs (see runs.rs).
///
///   kelpied run create <file.json | ->           a run: {name, objective, cwd, tasks: [...]}
///   kelpied run list [--json]
///   kelpied run show <run> [--json]
///   kelpied run approve|retry|done|skip <run> <task>
///   kelpied run cancel|delete <run>
///   kelpied run report done|failed|progress|needs_user [--dispatch <id>] [summary…]  from inside a task's agent session
///   kelpied run wait <run> [--timeout-ms N]      until the run has finished
pub async fn run(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let json_out = take_flag(&mut args, "--json");
    let timeout = take_opt(&mut args, "--timeout-ms").map(|n| n.parse::<u64>()).transpose()?.unwrap_or(3_600_000);
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let mut c = Client::connect().await?;
    let arg = |i: usize, what: &str| args.get(i).cloned().ok_or_else(|| anyhow!("missing {what} (see `kelpied run` usage)"));
    let print_run = |r: &Value| {
        println!("{}  {}  [{}]", &str_of(r, "id")[..8.min(str_of(r, "id").len())], str_of(r, "name"), str_of(r, "status"));
        for t in r["tasks"].as_array().into_iter().flatten() {
            let deps = t["deps"].as_array().map(|d| d.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")).unwrap_or_default();
            println!(
                "  {:<12} {:<16} {:<8} {}{}",
                str_of(t, "id"),
                str_of(t, "status"),
                str_of(t, "kind"),
                str_of(t, "title"),
                if deps.is_empty() { String::new() } else { format!("  (after {deps})") }
            );
            if let Some(s) = t["summary"].as_str().or(t["error"].as_str()) {
                println!("               {}", s.lines().next().unwrap_or(""));
            }
        }
    };
    match sub.as_str() {
        "create" => {
            let src = arg(0, "a run file")?;
            let text = if src == "-" {
                let mut s = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)?;
                s
            } else {
                std::fs::read_to_string(&src)?
            };
            let mut spec: Value = serde_json::from_str(&text).map_err(|e| anyhow!("run file is not valid JSON: {e}"))?;
            if spec.get("cwd").and_then(Value::as_str).is_none_or(str::is_empty) {
                spec["cwd"] = json!(std::env::current_dir()?.to_string_lossy());
            }
            let r = c.call("run.create", spec).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_run(&r);
            }
        }
        "list" => {
            let list = c.call("run.list", json!({})).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for r in list.as_array().into_iter().flatten() {
                let tasks = r["tasks"].as_array().map_or(0, Vec::len);
                let done = r["tasks"].as_array().map_or(0, |t| t.iter().filter(|t| t["status"] == "done").count());
                println!("{}  {:<10} {done}/{tasks}  {}", &str_of(r, "id")[..8.min(str_of(r, "id").len())], str_of(r, "status"), str_of(r, "name"));
            }
        }
        "show" => {
            let r = c.call("run.get", json!({"id": arg(0, "a run id")?})).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                print_run(&r);
            }
        }
        "approve" | "retry" | "done" | "skip" => {
            let method = match sub.as_str() {
                "done" => "run.task_done",
                "skip" => "run.task_skip",
                s => if s == "approve" { "run.approve" } else { "run.retry" },
            };
            let r = c.call(method, json!({"id": arg(0, "a run id")?, "task": arg(1, "a task id")?})).await?;
            print_run(&r);
        }
        "cancel" | "delete" => {
            c.call(&format!("run.{sub}"), json!({"id": arg(0, "a run id")?})).await?;
        }
        "report" => {
            let status = arg(0, "done, failed, progress or needs_user")?;
            anyhow::ensure!(matches!(status.as_str(), "done" | "failed" | "progress" | "needs_user"), "usage: kelpied run report done|failed|progress|needs_user [summary…]");
            let dispatch_flag = take_value(&mut args, "--dispatch");
            let session = std::env::var("KELPIE_SESSION_ID").map_err(|_| anyhow!("run this from inside the task's agent session (KELPIE_SESSION_ID is not set)"))?;
            let summary = args[1..].join(" ");
            // The attempt this session works under, when it is known: a report of an attempt replaced by a retry changes nothing.
            let dispatch = dispatch_flag.or_else(|| std::env::var("KELPIE_DISPATCH_ID").ok()).filter(|d| !d.is_empty());
            let mut params = json!({"session_id": session, "status": status, "summary": summary});
            if let Some(d) = dispatch {
                params["dispatch_id"] = json!(d);
            }
            let r = c.call("run.report", params).await?;
            if r["ignored"].as_bool() == Some(true) {
                println!("ignored: {}", r["reason"].as_str().unwrap_or("an earlier attempt"));
                return Ok(());
            }
            println!("reported {status} for task {} of run {}", str_of(&r, "task"), &str_of(&r, "run")[..8.min(str_of(&r, "run").len())]);
        }
        "wait" => {
            let id = arg(0, "a run id")?;
            let started = Instant::now();
            loop {
                let r = c.call("run.get", json!({"id": id})).await?;
                let status = str_of(&r, "status").to_string();
                if status != "running" {
                    print_run(&r);
                    if status == "done" { return Ok(()) } else { bail!("run {status}") }
                }
                if started.elapsed() > Duration::from_millis(timeout) {
                    bail!("timed out after {timeout} ms");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        _ => bail!("usage: kelpied run create|list|show|approve|retry|done|skip|cancel|delete|report|wait …"),
    }
    Ok(())
}

const SUB_USAGE: &str = "\
usage: kelpied sub <command> [--json]
  agents                                        installed agents to open, with how earlier sub-sessions fared
  spawn <agent> \"<task>\" [--name N] [--cwd DIR] [--worktree] [--model M]
  list [--all]                                  your sub-sessions (--all: every session)
  send <session> <text…>                        message a session (delivered when it is idle)
  read <session> [--lines N]                    the end of a session's screen
  wait [<session>…] [--timeout-s N]             until you have mail or a sub-session stops working
  report [--owes kind:what:closes_by]… <status> <summary…>
                                                to the session that opened you: progress|done|failed|blocked|needs_user.
                                                --owes (up to 4) records a check you could not run yourself; kind is
                                                real_app|phone|clean_machine|soak|owner; what is owed has no colon in it
  inbox                                         take the mail waiting for you
  close <session>                               close a sub-session you opened
  open <url> [--title T]                        show an http(s) page to the person in a background tab of your project
<session> is a handle, an id or a name. Run inside a session started by Kelpie.";

/// The options of a command that ends in free text (`spawn`, `send`, `report`): `fixed` words come first (the agent, the session,
/// the status), then the text. Options are read before the text, or after it when the text is one argument (a quoted one), so
/// `--json` or `--name` inside an unquoted sentence stay words; `--` ends the options explicitly.
fn text_command(args: &mut Vec<String>, fixed: usize, valued: &[&str], flags: &[&str]) -> Result<(Vec<String>, String, serde_json::Map<String, Value>)> {
    let mut opts = serde_json::Map::new();
    // One option at the head of `rest`, if it is one. `Ok(false)`: not an option; `Err`: a value is missing.
    let head = |rest: &mut Vec<String>, opts: &mut serde_json::Map<String, Value>| -> Result<bool> {
        let Some(first) = rest.first().cloned() else { return Ok(false) };
        if flags.contains(&first.as_str()) {
            opts.insert(first.trim_start_matches('-').into(), json!(true));
            rest.remove(0);
        } else if valued.contains(&first.as_str()) {
            anyhow::ensure!(rest.len() > 1, "{first} needs a value");
            if first == "--owes" {
                // The one option that may repeat: its values are collected, in order.
                let list = opts.entry("owes").or_insert_with(|| json!([]));
                if let Some(list) = list.as_array_mut() {
                    list.push(json!(rest[1]));
                }
            } else {
                opts.insert(first.trim_start_matches('-').into(), json!(rest[1]));
            }
            rest.drain(..2);
        } else {
            return Ok(false);
        }
        Ok(true)
    };
    let mut rest = std::mem::take(args);
    let mut lead = Vec::new();
    let mut explicit_end = false;
    while lead.len() < fixed || !explicit_end {
        if rest.first().is_some_and(|a| a == "--") {
            rest.remove(0);
            explicit_end = true;
            if lead.len() >= fixed {
                break;
            }
            continue;
        }
        if head(&mut rest, &mut opts)? {
            continue;
        }
        if lead.len() < fixed && !rest.is_empty() {
            lead.push(rest.remove(0));
            continue;
        }
        break;
    }
    if !explicit_end && rest.len() > 1 {
        // Options after a single quoted text argument.
        let mut tail = rest.clone();
        let mut trailing = serde_json::Map::new();
        let text = tail.remove(0);
        while !tail.is_empty() && head(&mut tail, &mut trailing).unwrap_or(false) {}
        if tail.is_empty() {
            opts.extend(trailing);
            rest = vec![text];
        }
    }
    Ok((lead, rest.join(" "), opts))
}

/// One `--owes kind:what:closes_by` value: the kind is up to the first colon and what is owed up to the second, so a link
/// may be the way it closes (`closes_by` takes the rest). The daemon checks the kind and the texts.
fn parse_owes(spec: &str) -> Result<Value> {
    let form = "--owes takes kind:what:closes_by (kinds: real_app, phone, clean_machine, soak, owner)";
    let (kind, rest) = spec.split_once(':').ok_or_else(|| anyhow!("{form}"))?;
    let (what, closes_by) = rest.split_once(':').ok_or_else(|| anyhow!("{form}"))?;
    Ok(json!({"kind": kind.trim(), "what": what.trim(), "closes_by": closes_by.trim()}))
}

/// `kelpied sub …` as the tool and arguments it stands for (`mcp::run_tool`), and whether to print JSON.
fn parse_sub(args: &[String]) -> Result<(&'static str, Value, bool)> {
    let mut args = args.to_vec();
    // `--json` before the command name works for every command; the others read it anywhere, the text ones as an option.
    let mut json_out = false;
    while args.first().is_some_and(|a| a == "--json") {
        args.remove(0);
        json_out = true;
    }
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let usage = |what: &str| anyhow!("usage: kelpied sub {what}");
    let number = |v: Option<String>, flag: &str| v.map(|n| n.parse::<u64>().map_err(|_| anyhow!("{flag} takes a whole number"))).transpose();
    let parsed = match sub.as_str() {
        "spawn" => {
            let text = "spawn [--name N] [--cwd DIR] [--worktree] [--model M] [--effort E] [--role plan|implement|review|research] <agent|-> \"<task>\"";
            let (lead, task, mut opts) = text_command(&mut args, 1, &["--name", "--cwd", "--model", "--role", "--effort"], &["--worktree", "--json"])?;
            json_out |= opts.remove("json").is_some();
            if lead.is_empty() || task.is_empty() {
                return Err(usage(text));
            }
            // `-`: the agent of the pair's seat for `--role`.
            if lead[0] != "-" {
                opts.insert("agent".into(), json!(lead[0]));
            }
            opts.insert("task".into(), json!(task));
            ("kelpie_spawn", Value::Object(opts))
        }
        "send" => {
            let (lead, text, mut opts) = text_command(&mut args, 1, &[], &["--json", "--now"])?;
            json_out |= opts.remove("json").is_some();
            if lead.is_empty() || text.is_empty() {
                return Err(usage("send [--now] <session> <text…>"));
            }
            let mut params = json!({"to": lead[0], "text": text});
            if opts.remove("now").is_some() {
                params["now"] = json!(true);
            }
            ("kelpie_message", params)
        }
        "report" => {
            let (lead, summary, mut opts) = text_command(&mut args, 1, &["--owes", "--dispatch"], &["--json"])?;
            json_out |= opts.remove("json").is_some();
            if lead.is_empty() || summary.is_empty() {
                return Err(usage("report [--owes kind:what:closes_by]… <progress|done|failed|blocked|needs_user> <summary…>"));
            }
            let mut params = json!({"status": lead[0], "summary": summary});
            if let Some(owes) = opts.remove("owes") {
                params["owes"] = json!(owes.as_array().into_iter().flatten().filter_map(Value::as_str).map(parse_owes).collect::<Result<Vec<_>>>()?);
            }
            if let Some(d) = opts.remove("dispatch").and_then(|v| v.as_str().map(str::to_string)).or_else(|| std::env::var("KELPIE_DISPATCH_ID").ok()).filter(|d| !d.is_empty()) {
                params["dispatch_id"] = json!(d);
            }
            ("kelpie_report", params)
        }
        other => {
            json_out |= take_flag(&mut args, "--json");
            match other {
                "board" => {
                    let action = if args.is_empty() { String::new() } else { args.remove(0) };
                    let own = take_flag(&mut args, "--own");
                    match action.as_str() {
                        "post" => {
                            let mut paths = Vec::new();
                            while let Some(path) = take_value(&mut args, "--path") {
                                paths.push(path);
                            }
                            let text = args.join(" ");
                            if text.trim().is_empty() {
                                return Err(usage("board post [--path P]… [--own] \"<text>\""));
                            }
                            let mut params = json!({"text": text, "paths": paths});
                            if own {
                                params["board"] = json!("own");
                            }
                            ("kelpie_board_post", params)
                        }
                        "read" => {
                            let since = number(take_opt(&mut args, "--since"), "--since")?;
                            let mut params = json!({"since": since});
                            if own {
                                params["board"] = json!("own");
                            }
                            ("kelpie_board_read", params)
                        }
                        _ => return Err(usage("board post|read …")),
                    }
                }
                "list" => ("kelpie_sessions", json!({"scope": if take_flag(&mut args, "--all") { "all" } else { "children" }})),
                "read" => {
                    let lines = number(take_opt(&mut args, "--lines"), "--lines")?;
                    let session = args.first().ok_or_else(|| usage("read <session> [--lines N]"))?;
                    ("kelpie_read", json!({"session": session, "lines": lines}))
                }
                "wait" => {
                    let timeout = number(take_opt(&mut args, "--timeout-s"), "--timeout-s")?;
                    ("kelpie_wait", json!({"sessions": args, "timeout_s": timeout}))
                }
                "agents" => ("kelpie_agents", json!({})),
                "inbox" => ("kelpie_inbox", json!({})),
                "close" => ("kelpie_close", json!({"session": args.first().ok_or_else(|| usage("close <session>"))?})),
                "open" => {
                    let title = take_opt(&mut args, "--title");
                    match args.as_slice() {
                        [url] => ("kelpie_open_page", json!({"url": url, "title": title})),
                        _ => return Err(usage("open <url> [--title T]")),
                    }
                }
                _ => bail!("{SUB_USAGE}\n\n{}", crate::sub_guide::GUIDE),
            }
        }
    };
    Ok((parsed.0, parsed.1, json_out))
}

/// `kelpied sub …`: the sub-session operations of the MCP tools, for agents without them and for scripts. The text is the tools'.
pub async fn sub(args: &[String]) -> Result<()> {
    if args.iter().all(|a| a == "--json") || matches!(args.first().map(String::as_str), Some("help" | "--help" | "-h")) {
        println!("{SUB_USAGE}\n\n{}", crate::sub_guide::GUIDE);
        return Ok(());
    }
    let (tool, params, json_out) = parse_sub(args)?;
    let mut live = crate::mcp::Live::connect(false).await?;
    let out = crate::mcp::run_tool(&mut live, tool, &params).await;
    if out.is_error {
        bail!("{}", out.text);
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&out.data)?);
    } else {
        println!("{}", out.text);
    }
    Ok(())
}

/// `kelpied task …`: the cross-project task board, for scripts and for filing work without the window.
/// The params of `task add` from its words and flags, pure so the parsing is tested without a daemon.
fn parse_task_add(args: &[String]) -> Result<Value> {
    let mut args = args.to_vec();
    let project = take_opt(&mut args, "--project").ok_or_else(|| anyhow!("missing --project <id|path>"))?;
    let template = take_opt(&mut args, "--template");
    let priority = take_opt(&mut args, "--priority");
    let hold = take_flag(&mut args, "--hold");
    let race = take_flag(&mut args, "--race");
    let title = args.first().cloned().ok_or_else(|| anyhow!("usage: kelpied task add --project <id|path> [--template single|plan_implement_review] [--priority low|normal|high] [--hold] \"<title>\" \"<spec>\""))?;
    let spec = args.get(1).cloned().ok_or_else(|| anyhow!("task add takes the spec as its second argument"))?;
    let mut params = json!({"project": project, "title": title, "spec": spec});
    if let Some(t) = template {
        params["template"] = json!(t);
    }
    if let Some(p) = priority {
        params["priority"] = json!(p);
    }
    if hold {
        params["approve"] = json!(true);
    }
    if race {
        params["race"] = json!(true);
    }
    Ok(params)
}

pub async fn task(args: &[String]) -> Result<()> {
    let mut args = args.to_vec();
    let json_out = take_flag(&mut args, "--json");
    let sub = if args.is_empty() { String::new() } else { args.remove(0) };
    let mut c = Client::connect().await?;
    match sub.as_str() {
        "add" => {
            let params = parse_task_add(&args)?;
            let r = c.call("task.add", params).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("{}  [{}]  {}", str_of(&r, "id"), str_of(&r, "status"), str_of(&r, "title"));
            }
        }
        "list" => {
            let project = take_opt(&mut args, "--project");
            let mut params = json!({});
            if let Some(p) = project {
                params["project"] = json!(p);
            }
            let list = c.call("task.list", params).await?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            for t in list.as_array().into_iter().flatten() {
                println!(
                    "{:<6} {:<11} {:<7} {:<14} {}{}",
                    str_of(t, "id"),
                    str_of(t, "status"),
                    str_of(t, "priority"),
                    str_of(t, "project_name"),
                    str_of(t, "title"),
                    t["note"].as_str().map(|n| format!("  — {n}")).unwrap_or_default()
                );
            }
        }
        "pick" => {
            let id = args.first().cloned().ok_or_else(|| anyhow!("missing a task id"))?;
            let run = args.get(1).cloned().ok_or_else(|| anyhow!("usage: kelpied task pick <id> <run>"))?;
            c.call("task.pick", json!({"id": id, "run_id": run})).await?;
            println!("{id}: done");
        }
        "approve" | "retry" | "cancel" => {
            let id = args.first().cloned().ok_or_else(|| anyhow!("missing a task id"))?;
            c.call(&format!("task.{sub}"), json!({"id": id})).await?;
            println!("{id}: {}", match sub.as_str() { "approve" => "approved", "retry" => "retried", _ => "cancelled" });
        }
        _ => bail!("usage: kelpied task add|list|approve|retry|cancel|pick …"),
    }
    Ok(())
}

const BROWSER_USAGE: &str = "\
usage: kelpied browser <tool> [--pane P] [--json]
  tabs                                          the panes you may use
  snapshot [--mode compact|full] [--root REF] [--max-chars N]
  click <ref> [--button left|right] [--double] [--dialog accept|dismiss] [--snapshot-after none|diff|full]
  type <ref> <text…> [--clear false] [--submit] [--dialog D] [--snapshot-after S]     (`type <ref> \"\"` empties the field)
  press <key> [--modifiers Control,Shift] [--ref REF] [--dialog D] [--snapshot-after S]
  navigate <url>|back|forward|reload [--timeout-s N]
  wait --text T | --text-gone T | --selector S | --url-contains U | --load   [--timeout-s N]
  screenshot [--ref REF] [--full-page]          prints where the picture was saved
  console [--level error|warning|all] [--since N] [--max N]
  network [--filter F] [--failed-only] [--since N] [--max N]
  eval <expression…>
Run inside a session started by Kelpie, while browser control is on (Settings → Agents → Browser panes). What you type and the
scripts you run are on this command line, where other programs can see them: for a secret, use the kelpie_browser_* tools.";

/// What a value of an option of `kelpied browser` is.
#[derive(Clone, Copy)]
enum BrowserOpt {
    Text,
    Number,
    /// A word that is true or false (`--clear false`).
    Bool,
    /// Present means true.
    Flag,
    /// A comma-separated list.
    List,
}

/// The options of each browser tool (the MCP arguments, `--` and dashes for underscores) besides `--pane`, and the arguments its words
/// fill in order; the last of `words` takes the rest of the line when `rest` is set.
fn browser_spec(tool: &str) -> Option<(&'static [&'static str], bool, &'static [(&'static str, BrowserOpt)])> {
    use BrowserOpt::*;
    Some(match tool {
        "tabs" => (&[], false, &[]),
        "snapshot" => (&[], false, &[("mode", Text), ("root", Text), ("max_chars", Number)]),
        "click" => (&["ref"], false, &[("button", Text), ("double", Flag), ("dialog", Text), ("snapshot_after", Text)]),
        "type" => (&["ref", "text"], true, &[("clear", Bool), ("submit", Flag), ("dialog", Text), ("snapshot_after", Text)]),
        "press" => (&["key"], false, &[("modifiers", List), ("ref", Text), ("dialog", Text), ("snapshot_after", Text)]),
        "navigate" => (&["url"], false, &[("timeout_s", Number)]),
        "wait" => (&[], false, &[("text", Text), ("text_gone", Text), ("selector", Text), ("url_contains", Text), ("load", Flag), ("timeout_s", Number)]),
        "screenshot" => (&[], false, &[("ref", Text), ("full_page", Flag)]),
        "console" => (&[], false, &[("level", Text), ("since", Number), ("max", Number)]),
        "network" => (&[], false, &[("filter", Text), ("failed_only", Flag), ("since", Number), ("max", Number)]),
        "eval" => (&["expression"], true, &[]),
        _ => return None,
    })
}

/// `kelpied browser …` as the tool and arguments it stands for (`mcp::run_tool`), and whether to print JSON.
fn parse_browser(args: &[String]) -> Result<(&'static str, Value, bool)> {
    let mut args = args.to_vec();
    let tool = if args.is_empty() { String::new() } else { args.remove(0) };
    let (words, rest, opts) = browser_spec(&tool).ok_or_else(|| anyhow!("{BROWSER_USAGE}"))?;
    let name = crate::mcp::browser::NAMES.into_iter().find(|n| crate::mcp::browser::short(n) == Some(tool.as_str())).ok_or_else(|| anyhow!("{BROWSER_USAGE}"))?;
    let flag_of = |key: &str| format!("--{}", key.replace('_', "-"));
    let all: Vec<(&str, BrowserOpt)> = opts.iter().copied().chain([("pane", BrowserOpt::Text)]).collect();
    let valued: Vec<String> = all.iter().filter(|(_, k)| !matches!(k, BrowserOpt::Flag)).map(|(key, _)| flag_of(key)).collect();
    let mut flags: Vec<String> = all.iter().filter(|(_, k)| matches!(k, BrowserOpt::Flag)).map(|(key, _)| flag_of(key)).collect();
    flags.push("--json".into());
    // Options, then the words; a command that ends in free text reads its options the way `sub send` does.
    let (lead, tail, found) = if rest {
        let valued: Vec<&str> = valued.iter().map(String::as_str).collect();
        let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
        // An empty argument is an empty text given on purpose (`type e3 ""` empties the field), not a missing one.
        let empty_given = args.iter().any(String::is_empty);
        let (lead, text, found) = text_command(&mut args, words.len() - 1, &valued, &flags)?;
        let given = !text.is_empty() || (empty_given && lead.len() + 1 == words.len());
        (lead, given.then_some(text), found)
    } else {
        let mut found = serde_json::Map::new();
        for f in &flags {
            if take_flag(&mut args, f) {
                found.insert(f.trim_start_matches('-').into(), json!(true));
            }
        }
        for f in &valued {
            if let Some(i) = args.iter().position(|a| a == f) {
                anyhow::ensure!(i + 1 < args.len(), "{f} needs a value");
                let v = args.remove(i + 1);
                args.remove(i);
                found.insert(f.trim_start_matches('-').into(), json!(v));
            }
        }
        anyhow::ensure!(args.len() <= words.len(), "{BROWSER_USAGE}");
        (args, None, found)
    };
    let mut out = serde_json::Map::new();
    let mut json_out = false;
    for (flag, value) in found {
        if flag == "json" {
            json_out = true;
            continue;
        }
        let key = flag.replace('-', "_");
        let kind = all.iter().find(|(k, _)| *k == key).map(|(_, kind)| *kind).ok_or_else(|| anyhow!("{BROWSER_USAGE}"))?;
        let text = value.as_str().unwrap_or_default().to_string();
        let value = match kind {
            BrowserOpt::Flag => json!(true),
            BrowserOpt::Text => json!(text),
            BrowserOpt::Number => json!(text.parse::<u64>().map_err(|_| anyhow!("--{flag} takes a whole number"))?),
            BrowserOpt::Bool => json!(match text.as_str() {
                "true" | "yes" => true,
                "false" | "no" => false,
                _ => bail!("--{flag} takes true or false"),
            }),
            BrowserOpt::List => json!(text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>()),
        };
        out.insert(key, value);
    }
    for (word, value) in words.iter().zip(lead.into_iter().chain(tail)) {
        out.insert(word.to_string(), json!(value));
    }
    // `navigate back` is an action, anything else an address.
    if let Some(action) = out.get("url").and_then(Value::as_str).filter(|u| matches!(*u, "back" | "forward" | "reload")).map(str::to_string) {
        out.remove("url");
        out.insert("action".into(), json!(action));
    }
    Ok((name, Value::Object(out), json_out))
}

/// `kelpied browser …`: the browser tools for agents without them and for scripts. A screenshot prints where it was saved, never the picture.
pub async fn browser(args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        println!("{BROWSER_USAGE}\n\n{}", crate::browser_guide::GUIDE);
        return Ok(());
    }
    let (tool, params, json_out) = parse_browser(args)?;
    let mut live = crate::mcp::Live::connect(false).await?;
    let out = crate::mcp::run_tool(&mut live, tool, &params).await;
    if out.is_error {
        bail!("{}", out.text);
    }
    if json_out && out.images.is_empty() {
        println!("{}", serde_json::to_string_pretty(&out.data)?);
    } else {
        println!("{}", out.text);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn task_add_parses_its_flags_and_defaults() {
        let v = |args: &[&str]| parse_task_add(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let full = v(&["--project", "web", "--template", "single", "--priority", "high", "--hold", "the title", "the spec"]).unwrap();
        assert_eq!(
            full,
            json!({"project": "web", "title": "the title", "spec": "the spec", "template": "single", "priority": "high", "approve": true})
        );
        let plain = v(&["--project", "web", "t", "s"]).unwrap();
        assert_eq!(plain, json!({"project": "web", "title": "t", "spec": "s"}), "absent flags leave no keys: no hold, defaults server-side");
        assert!(v(&["t", "s"]).is_err(), "the project is required");
        assert!(v(&["--project", "web"]).is_err(), "the title is required");
        assert!(v(&["--project", "web", "t"]).is_err(), "the spec is required");
    }

    use super::*;

    fn parse(line: &str) -> Result<(&'static str, Value, bool)> {
        parse_sub(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    fn browser_words(args: &[&str]) -> Result<(&'static str, Value, bool)> {
        parse_browser(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn browser_commands_map_to_the_tools() {
        assert_eq!(browser_words(&["tabs", "--json"]).unwrap(), ("kelpie_browser_tabs", json!({}), true));
        assert_eq!(browser_words(&["snapshot", "--mode", "full", "--max-chars", "9000", "--pane", "p2"]).unwrap().1, json!({"mode": "full", "max_chars": 9000, "pane": "p2"}));
        assert_eq!(browser_words(&["click", "e6", "--double", "--snapshot-after", "none"]).unwrap(), ("kelpie_browser_click", json!({"ref": "e6", "double": true, "snapshot_after": "none"}), false));
        assert_eq!(browser_words(&["type", "e3", "hello", "world"]).unwrap().1, json!({"ref": "e3", "text": "hello world"}));
        assert_eq!(browser_words(&["type", "e3", ""]).unwrap().1, json!({"ref": "e3", "text": ""}), "an empty text empties the field");
        assert_eq!(browser_words(&["type", "e3"]).unwrap().1, json!({"ref": "e3"}), "no text is left for the tool to refuse");
        assert_eq!(browser_words(&["type", "--clear", "false", "--submit", "e3", "a --submit b"]).unwrap().1, json!({"ref": "e3", "text": "a --submit b", "clear": false, "submit": true}));
        assert_eq!(browser_words(&["press", "Enter", "--modifiers", "Control, Shift"]).unwrap().1, json!({"key": "Enter", "modifiers": ["Control", "Shift"]}));
        assert_eq!(browser_words(&["navigate", "http://localhost:3000", "--timeout-s", "20"]).unwrap().1, json!({"url": "http://localhost:3000", "timeout_s": 20}));
        assert_eq!(browser_words(&["navigate", "back"]).unwrap().1, json!({"action": "back"}));
        assert_eq!(browser_words(&["wait", "--text-gone", "Loading", "--timeout-s", "5"]).unwrap().1, json!({"text_gone": "Loading", "timeout_s": 5}));
        assert_eq!(browser_words(&["wait", "--load"]).unwrap().1, json!({"load": true}));
        assert_eq!(browser_words(&["screenshot", "--full-page"]).unwrap(), ("kelpie_browser_screenshot", json!({"full_page": true}), false));
        assert_eq!(browser_words(&["console", "--level", "error", "--since", "4"]).unwrap().1, json!({"level": "error", "since": 4}));
        assert_eq!(browser_words(&["network", "--failed-only", "--filter", "/api"]).unwrap().1, json!({"failed_only": true, "filter": "/api"}));
        assert_eq!(browser_words(&["eval", "document.title", "+", "1"]).unwrap(), ("kelpie_browser_eval", json!({"expression": "document.title + 1"}), false));
    }

    #[test]
    fn browser_arguments_are_checked() {
        for bad in [&["drag"][..], &[""], &["snapshot", "--max-chars", "lots"], &["type", "--clear", "maybe", "e1", "x"], &["click", "e1", "e2"], &["console", "--bogus", "1"], &["wait", "--timeout-s"]] {
            assert!(browser_words(bad).is_err(), "{bad:?}");
        }
        assert!(browser_words(&["drag"]).unwrap_err().to_string().contains("usage: kelpied browser"));
        // What the words leave out is the daemon's to refuse, with the tool's wording.
        assert_eq!(browser_words(&["click"]).unwrap().1, json!({}));
    }

    #[test]
    fn sub_commands_map_to_the_tools() {
        assert_eq!(parse("agents --json").unwrap(), ("kelpie_agents", json!({}), true));
        assert_eq!(
            words(&["spawn", "codex", "fix the login", "--name", "login", "--cwd", "src", "--worktree", "--model", "gpt-x"]).unwrap(),
            ("kelpie_spawn", json!({"agent": "codex", "task": "fix the login", "name": "login", "cwd": "src", "worktree": true, "model": "gpt-x"}), false)
        );
        assert_eq!(parse("list").unwrap().1, json!({"scope": "children"}));
        assert_eq!(parse("list --all").unwrap().1, json!({"scope": "all"}));
        assert_eq!(parse("send 3 please rebase now").unwrap(), ("kelpie_message", json!({"to": "3", "text": "please rebase now"}), false));
        assert_eq!(parse("send --now 3 rebase").unwrap().1, json!({"to": "3", "text": "rebase", "now": true}));
        assert_eq!(parse("spawn --role implement - write the parser").unwrap().1, json!({"role": "implement", "task": "write the parser"}), "the pair's sidekick");
        assert_eq!(parse("read api --lines 40").unwrap().1, json!({"session": "api", "lines": 40}));
        assert_eq!(parse("wait a b --timeout-s 90").unwrap().1, json!({"sessions": ["a", "b"], "timeout_s": 90}));
        assert_eq!(parse("wait").unwrap().1, json!({"sessions": [], "timeout_s": null}));
        assert_eq!(parse("report done all tests pass").unwrap(), ("kelpie_report", json!({"status": "done", "summary": "all tests pass"}), false));
        assert_eq!(parse("inbox").unwrap().0, "kelpie_inbox");
        assert_eq!(parse("close 4").unwrap().1, json!({"session": "4"}));
        assert_eq!(parse("open http://localhost:5173/").unwrap(), ("kelpie_open_page", json!({"url": "http://localhost:5173/", "title": null}), false));
        assert_eq!(parse("board post --path src/a.rs --path src working here").unwrap(), ("kelpie_board_post", json!({"text": "working here", "paths": ["src/a.rs", "src"]}), false));
        assert_eq!(parse("board post --own note").unwrap().1["board"], "own");
        assert_eq!(parse("board read --since 4 --own").unwrap(), ("kelpie_board_read", json!({"since": 4, "board": "own"}), false));
        assert_eq!(words(&["open", "--title", "The studio", "https://example.com", "--json"]).unwrap(), ("kelpie_open_page", json!({"url": "https://example.com", "title": "The studio"}), true));
    }


    fn words(args: &[&str]) -> Result<(&'static str, Value, bool)> {
        parse_sub(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_report_carries_the_dispatch_flag_or_the_sessions_own() {
        assert_eq!(parse("report --dispatch d-abc1234567 done shipped it").unwrap().1, json!({"status": "done", "summary": "shipped it", "dispatch_id": "d-abc1234567"}), "the explicit flag");
        // The environment of a session spawned under a dispatch, as the brief says.
        std::env::set_var("KELPIE_DISPATCH_ID", "d-env0000001");
        assert_eq!(parse("report done shipped it").unwrap().1["dispatch_id"], "d-env0000001");
        std::env::remove_var("KELPIE_DISPATCH_ID");
        assert!(parse("report done shipped it").unwrap().1.get("dispatch_id").is_none(), "nothing without either");
    }

    #[test]
    fn words_that_look_like_options_inside_the_text_stay_words() {
        // An unquoted sentence is all text.
        assert_eq!(parse("report done fixed --json output").unwrap(), ("kelpie_report", json!({"status": "done", "summary": "fixed --json output"}), false));
        assert_eq!(parse("send 3 use --name carefully --cwd").unwrap().1, json!({"to": "3", "text": "use --name carefully --cwd"}));
        assert_eq!(parse("spawn codex fix --worktree handling in git").unwrap().1, json!({"agent": "codex", "task": "fix --worktree handling in git"}));
        // Options before the text, or after one quoted text.
        assert_eq!(
            words(&["spawn", "--name", "login", "--worktree", "codex", "fix the login"]).unwrap().1,
            json!({"name": "login", "worktree": true, "agent": "codex", "task": "fix the login"})
        );
        assert_eq!(
            words(&["spawn", "codex", "fix the login", "--model", "gpt-x", "--cwd", "src", "--json"]).unwrap(),
            ("kelpie_spawn", json!({"model": "gpt-x", "cwd": "src", "agent": "codex", "task": "fix the login"}), true)
        );
        assert_eq!(words(&["spawn", "codex", "--name", "n", "do it"]).unwrap().1["name"], "n");
        // `--` ends the options.
        assert_eq!(words(&["report", "done", "--", "--json", "was", "fine"]).unwrap(), ("kelpie_report", json!({"status": "done", "summary": "--json was fine"}), false));
        assert!(words(&["--json", "list"]).unwrap().2);
        assert!(words(&["spawn", "codex", "task", "--name"]).is_ok(), "a lone --name after words is text");
        assert!(words(&["spawn", "--name"]).is_err());
    }

    #[test]
    fn report_collects_every_owes_option() {
        let got = words(&["report", "--owes", "phone:open it on a phone:a photo", "--owes", "owner:look at it:https://example.com/x", "done", "fixed it"]).unwrap();
        assert_eq!(
            got.1,
            json!({"status": "done", "summary": "fixed it", "owes": [
                {"kind": "phone", "what": "open it on a phone", "closes_by": "a photo"},
                {"kind": "owner", "what": "look at it", "closes_by": "https://example.com/x"},
            ]})
        );
        // After one quoted summary, too; without the option the arguments are what they were.
        assert_eq!(words(&["report", "done", "fixed it", "--owes", "soak:a day of use:no crash"]).unwrap().1["owes"][0]["kind"], "soak");
        assert!(words(&["report", "done", "fixed it"]).unwrap().1.get("owes").is_none());
        assert!(words(&["report", "--owes", "phone-only", "done", "fixed it"]).is_err());
        assert!(words(&["report", "--owes", "phone:no way to close it", "done", "fixed it"]).is_err());
    }

    #[test]
    fn sub_arguments_are_checked() {
        for bad in ["spawn codex", "send 3", "read", "read x --lines many", "report done", "close", "wait --timeout-s soon", "open", "open a b"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let help = parse("").unwrap_err().to_string();
        assert!(help.contains("usage: kelpied sub") && help.contains(crate::sub_guide::GUIDE), "{help}");
        assert!(parse("--help").unwrap_err().to_string().contains("usage: kelpied sub"));
    }
}
