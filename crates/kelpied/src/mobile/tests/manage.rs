//! `manage`: a phone that types names, stops, starts, closes and takes back; one that only watches does not.

use super::*;

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
}

fn ask(op: &str) -> Value {
    json!({"type": "manage", "id": "t1", "op": op})
}

#[tokio::test]
async fn a_phone_that_types_manages_a_session_and_one_that_only_watches_does_not() {
    let mut r = rig();
    for op in ["rename", "stop", "restart", "close", "turns", "undo", "procs", "kill", "usage", "autos", "auto_run", "accounts", "account_use", "account_switch", "chat_resume", "fork", "preview"] {
        assert_eq!(code(&r.ask(Permission::Read, ask(op)).await), Some("read_only"), "{op}");
    }
    let mut named = ask("rename");
    named["name"] = json!("  Fix the\nlogin ");
    assert_eq!(r.ask_write(named).await["type"], "ack");
    assert_eq!(r.term.spec.lock().name.as_deref(), Some("Fix thelogin"));
    assert_eq!(r.ask_write(ask("rename")).await["type"], "ack");
    assert_eq!(r.term.spec.lock().name, None, "an empty name gives the session its own title back");
    assert_eq!(code(&r.ask_write(ask("restart")).await), Some("failed"), "one that runs is not started again");
    assert_eq!(code(&r.ask_write(ask("nonsense")).await), Some("failed"));
    let mut gone = ask("stop");
    gone["id"] = json!("nobody");
    assert_eq!(code(&r.ask_write(gone).await), Some("no_session"));
    assert_eq!(r.ask_write(ask("close")).await["type"], "ack");
    assert!(r.daemon.by_id("t1").is_none());
    let log = r.daemon.mobile.audit_of(50, None).to_string();
    assert!(log.contains("t1: close") && log.contains("t1: restart (refused)"), "{log}");
    assert!(r.typed.writes().is_empty());
}

#[tokio::test]
async fn a_terminal_takes_no_chat_setting_and_the_try_is_kept() {
    let mut r = rig();
    let set = |setting: &str, value: &str| {
        let mut q = ask("setting");
        q["setting"] = json!(setting);
        q["value"] = json!(value);
        q
    };
    assert_eq!(code(&r.ask(Permission::Read, set("mode", "plan")).await), Some("read_only"));
    assert_eq!(code(&r.ask_write(set("mode", "plan")).await), Some("failed"), "a terminal has none");
    assert!(r.typed.writes().is_empty());
    assert!(r.daemon.mobile.audit_of(50, None).to_string().contains("t1: set mode to plan (refused)"));
}

#[tokio::test]
async fn a_turn_is_taken_back_from_a_phone_and_a_later_change_is_asked_about() {
    use crate::checkpoints::{Job, Kind as Snap};
    let mut r = rig();
    let dir = r.daemon.data_dir.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.join("b.txt"), "one\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-qm", "first"]);
    r.term.spec.lock().cwd = dir.to_string_lossy().into_owned();
    let snap = |kind, at| Job { sid: "t1".into(), cwd: dir.to_string_lossy().into_owned(), kind, source: "test".into(), approximate: false, started: at, at };
    let now = kelpie_proto::time::now_ms;
    r.daemon.checkpoints_for_test().run_job(&snap(Snap::Baseline, now())).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let began = now();
    r.daemon.checkpoints_for_test().run_job(&snap(Snap::Start, began)).unwrap();
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    std::fs::write(dir.join("b.txt"), "two\n").unwrap();
    r.daemon.checkpoints_for_test().run_job(&snap(Snap::Turn, began)).unwrap();

    let turns = r.ask_write(ask("turns")).await;
    assert_eq!(turns["manage"]["turns"].as_array().map(Vec::len), Some(1), "{turns}");
    let n = turns["manage"]["turns"][0]["n"].clone();
    let with = |op: &str, more: Value| {
        let mut q = ask(op);
        q["n"] = n.clone();
        q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        q
    };
    let diff = r.ask_write(with("turn_diff", json!({"path": "a.txt"}))).await;
    assert!(diff["manage"]["diff"].as_str().unwrap().contains("-one\n+two"), "{diff}");
    assert_eq!(code(&r.ask_write(with("turn_diff", json!({"path": "../a.txt"}))).await), Some("failed"));
    assert_eq!(code(&r.ask_write(with("undo", json!({}))).await), Some("failed"), "the files are named");

    std::fs::write(dir.join("b.txt"), "three\n").unwrap();
    let both = json!({"paths": ["a.txt", "b.txt"]});
    let asked = r.ask_write(with("undo", both.clone())).await;
    assert_eq!(asked["manage"]["applied"], false, "{asked}");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "two\n");
    let mut sure = both;
    sure["confirm"] = json!(["b.txt"]);
    let undone = r.ask_write(with("undo", sure)).await;
    assert_eq!(undone["manage"]["applied"], true, "{undone}");
    for f in ["a.txt", "b.txt"] {
        assert_eq!(std::fs::read_to_string(dir.join(f)).unwrap(), "one\n", "{f}");
    }
    assert_eq!(r.daemon.mobile.audit_of(50, None).to_string().matches("undo turn").count(), 2, "one refused for want of files, one done");
}

#[tokio::test]
async fn automations_are_listed_without_what_they_hold_and_turned_off_from_a_phone() {
    let mut r = rig();
    let dir = r.daemon.data_dir.to_string_lossy().into_owned();
    let made = r.daemon.save_automation_for_test(json!({"id": "", "name": "Nightly", "kind": "claude", "prompt": "check the build", "cwd": dir, "env": {"SOME_KEY": "hidden-value"}}));
    let listed = r.ask_write(json!({"type": "manage", "op": "autos"})).await;
    assert_eq!((listed["manage"]["autos"][0]["name"].as_str(), listed["manage"]["autos"][0]["enabled"].as_bool()), (Some("Nightly"), Some(true)), "{listed}");
    assert!(!listed.to_string().contains("hidden-value"));
    assert_eq!(r.ask_write(json!({"type": "manage", "op": "auto_enable", "auto": made, "on": false})).await["type"], "ack");
    let listed = r.ask_write(json!({"type": "manage", "op": "autos"})).await;
    assert_eq!(listed["manage"]["autos"][0]["enabled"], false);
    assert_eq!(r.ask_write(json!({"type": "manage", "op": "usage"})).await["type"], "ack");
}

/// Kelpie's window, as `lib/phone-ask.ts` answers.
fn window(d: &Arc<Daemon>) -> Arc<Mutex<Vec<Value>>> {
    let (tx, mut rx) = crate::session::client_channel();
    d.providers.register(700, &crate::auth::Role::App, "browser", None, &tx).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (d, kept) = (d.clone(), asked.clone());
    tokio::spawn(async move {
        while let Some(o) = rx.recv().await {
            let m: Value = serde_json::from_slice(&o.data[5..]).unwrap();
            let Some(id) = m["preq"].as_u64() else { continue };
            kept.lock().push(m["params"].clone());
            let reply = if m["params"]["op"] == "fork" { json!({"preq": id, "error": {"message": "Not a git repository"}}) } else { json!({"preq": id, "result": {"id": "new-1"}}) };
            d.providers.reply(700, &reply);
        }
    });
    asked
}

#[tokio::test]
async fn what_the_window_keeps_is_asked_of_it_and_a_closed_window_says_so() {
    let mut r = rig();
    let closed = r.ask_write(ask("chat_resume")).await;
    assert!(closed["message"].as_str().unwrap_or_default().contains("not open"), "{closed}");
    let asked = window(&r.daemon);
    let done = r.ask_write(ask("chat_resume")).await;
    assert_eq!((done["type"].as_str(), done["manage"]["id"].as_str()), (Some("ack"), Some("new-1")), "{done}");
    let mut fork = ask("fork");
    fork["where"] = json!("worktree");
    let refused = r.ask_write(fork).await;
    assert!(refused["message"].as_str().unwrap_or_default().contains("Not a git repository"), "{refused}");
    let asked = asked.lock().clone();
    assert_eq!(asked.iter().map(|a| (a["op"].as_str().unwrap(), a["id"].as_str().unwrap())).collect::<Vec<_>>(), [("chat_resume", "t1"), ("fork", "t1")]);
}

#[tokio::test]
async fn a_page_no_program_serves_opens_no_way_in() {
    let mut r = rig();
    let mut q = ask("preview");
    assert_eq!(code(&r.ask_write(q.clone()).await), Some("bad_request"));
    q["port"] = json!(1);
    let no = r.ask_write(q).await;
    assert!(matches!(code(&no), Some("not_running" | "no_way")), "{no}");
}
