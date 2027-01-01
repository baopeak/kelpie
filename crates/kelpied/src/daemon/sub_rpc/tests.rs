use super::*;
use crate::auth::Role;
use crate::session::fake;

fn daemon(name: &str) -> (Arc<Daemon>, PathBuf) {
    let dir = std::env::temp_dir().join(format!("kelpie-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    (Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new()), dir)
}

/// A running agent session without a process; what is typed into it arrives on the returned receiver.
fn add(d: &Daemon, handle: u32, id: &str, kind: &str, parent: Option<(&str, u8)>) -> (Arc<Session>, fake::Typed) {
    let (session, typed) = fake::running(handle, id, kind);
    {
        let mut spec = session.spec.lock();
        spec.name = Some(id.into());
        spec.parent = parent.map(|(p, _)| p.to_string());
        spec.depth = parent.map_or(0, |(_, depth)| depth);
    }
    // The ticker would have looked at it by now: its status is what the daemon reads.
    session.tick(Instant::now());
    d.insert_for_test(Entry::Term(session.clone()));
    (session, typed)
}

fn call(d: &Arc<Daemon>, method: &str, params: Value) -> Result<Value> {
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(1, &tx, &json!(1), method, params).map(|v| v.expect("answered at once"))
}

fn decoded(rx: &mut tokio::sync::mpsc::UnboundedReceiver<crate::session::Outgoing>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(o) = rx.try_recv() {
        out.push(serde_json::from_slice(&o.data[5..]).unwrap());
    }
    out
}

fn mail_from(text: &str) -> NewMail {
    NewMail { from_id: "x".into(), from_label: "x".into(), kind: MailKind::Message, status: None, text: text.into() }
}

fn request(id: &str, session: &str) -> Request {
    Request { id: id.into(), session: session.into(), from_label: "x".into(), agent: "codex".into(), cwd: ".".into(), worktree: false, name: None, task: "t".into(), model: None, skips_prompts: false, at: 1 }
}

#[test]
fn the_policy_defaults_to_asking_and_survives_a_restart_with_unknown_keys_kept() {
    let (d, dir) = daemon("sub-policy");
    let p = call(&d, "daemon.policy", json!({})).unwrap();
    assert_eq!(p["agents_control_others"], true);
    assert_eq!(p["sub_sessions"], "ask");
    assert_eq!(p["sub_max"], 0);
    assert_eq!(p["sub_auto_max"], subs::machine_cap());
    // A file from before sub-sessions, plus a key some other version wrote.
    std::fs::write(dir.join(POLICY_FILE), r#"{"agents_control_others": false, "from_the_future": [1, 2]}"#).unwrap();
    let old = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    let p = call(&old, "daemon.policy", json!({})).unwrap();
    assert_eq!((p["agents_control_others"].clone(), p["sub_sessions"].clone(), p["sub_max"].clone()), (json!(false), json!("ask"), json!(0)));
    let set = call(&old, "daemon.set_policy", json!({"sub_sessions": "allow", "sub_max": 3})).unwrap();
    assert_eq!((set["sub_sessions"].clone(), set["sub_max"].clone(), set["agents_control_others"].clone()), (json!("allow"), json!(3), json!(false)));
    let file: Value = serde_json::from_slice(&std::fs::read(dir.join(POLICY_FILE)).unwrap()).unwrap();
    assert_eq!(file["from_the_future"], json!([1, 2]));
    let again = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    let p = call(&again, "daemon.policy", json!({})).unwrap();
    assert_eq!((p["sub_sessions"].clone(), p["sub_max"].clone(), p["agents_control_others"].clone()), (json!("allow"), json!(3), json!(false)));
    // The old setting alone changes only itself.
    let only = call(&again, "daemon.set_policy", json!({"agents_control_others": true})).unwrap();
    assert_eq!((only["sub_sessions"].clone(), only["agents_control_others"].clone()), (json!("allow"), json!(true)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_bad_policy_value_changes_nothing() {
    let (d, dir) = daemon("sub-policy-bad");
    for bad in [json!({"sub_sessions": "yes"}), json!({"sub_sessions": 1}), json!({"sub_max": -1}), json!({"sub_max": 65}), json!({"sub_max": "3"})] {
        let mut params = bad.clone();
        params["agents_control_others"] = json!(false);
        assert!(call(&d, "daemon.set_policy", params).is_err(), "{bad}");
        let p = call(&d, "daemon.policy", json!({})).unwrap();
        assert_eq!((p["agents_control_others"].clone(), p["sub_sessions"].clone(), p["sub_max"].clone()), (json!(true), json!("ask"), json!(0)), "{bad}");
    }
    assert!(!dir.join(POLICY_FILE).exists(), "nothing was saved");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_program_cannot_speak_for_another_session_or_for_the_user() {
    let (d, dir) = daemon("sub-auth");
    add(&d, 1, "c", "codex", Some(("p", 1)));
    let me = Role::Session("c".into());
    for method in ["sub.spawn", "sub.message", "sub.report", "sub.inbox", "sub.close", "sub.board_post", "sub.board_read"] {
        let mut forged = json!({"session_id": "someone-else", "status": "done"});
        crate::auth::authorize(&d, &me, method, &mut forged).unwrap();
        assert_eq!(forged["session_id"], "c", "{method}");
    }
    for method in ["sub.answer", "sub.pending"] {
        assert!(crate::auth::authorize(&d, &me, method, &mut json!({"id": "x", "decision": "once"})).is_err(), "{method}");
    }
    // A restricted session reports and reads its own mail, and nothing else of this.
    let (restricted, _) = add(&d, 2, "r", "claude", Some(("p", 1)));
    restricted.spec.lock().restricted = true;
    let me = Role::Session("r".into());
    for method in ["sub.report", "sub.inbox"] {
        assert!(crate::auth::authorize(&d, &me, method, &mut json!({})).is_ok(), "{method}");
    }
    for method in ["sub.spawn", "sub.message", "sub.close"] {
        assert!(crate::auth::authorize(&d, &me, method, &mut json!({})).is_err(), "{method}");
    }
    // Board posts and reads are own-session calls, but the app-only board view and its change event are not.
    for method in ["sub.board_post", "sub.board_read"] {
        assert!(crate::auth::authorize(&d, &me, method, &mut json!({})).is_ok(), "restricted {method}");
    }
    for role in [Role::Session("c".into()), Role::Claimed("c".into()), Role::Anonymous] {
        assert!(crate::auth::authorize(&d, &role, "sub.board", &mut json!({"lead_id": "p"})).is_err(), "sub.board {role:?}");
    }
    assert!(crate::auth::authorize(&d, &Role::User, "sub.board", &mut json!({"lead_id": "p"})).is_ok());
    // The events about requests are the user's alone.
    for event in ["sub.request", "sub.request_done", "sub.board_changed"] {
        for role in [Role::Session("c".into()), Role::Claimed("c".into()), Role::Anonymous] {
            assert!(matches!(crate::auth::event_visibility(&d, &role, event, &json!({}), None), crate::auth::EventVisibility::Hidden), "{event} {role:?}");
        }
        assert!(matches!(crate::auth::event_visibility(&d, &Role::User, event, &json!({}), None), crate::auth::EventVisibility::Full));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn children_share_a_board_overlaps_are_live_and_cleanup_follows_the_family() {
    let (d, dir) = daemon("sub-board-rpc");
    add(&d, 1, "lead", "claude", None);
    let (c1_session, _) = add(&d, 2, "c1", "codex", Some(("lead", 1)));
    add(&d, 3, "c2", "claude", Some(("lead", 1)));

    let first = d.sub_rpc("sub.board_post", &json!({"session_id": "c1", "text": "editing parser", "paths": ["src/parser.rs"]})).unwrap();
    assert_eq!((first["seq"].clone(), first["overlaps"].as_array().unwrap().len()), (json!(1), 0));
    let read = d.sub_rpc("sub.board_read", &json!({"session_id": "c2"})).unwrap();
    assert_eq!(read["posts"].as_array().unwrap().len(), 1);
    assert_eq!(read["posts"][0]["mine"], false);
    assert_eq!(read["cursor"], 1);

    let second = d.sub_rpc("sub.board_post", &json!({"session_id": "c2", "text": "touching parser too", "paths": ["src"]})).unwrap();
    let overlaps = second["overlaps"].as_array().unwrap();
    assert_eq!(overlaps.len(), 1, "{second}");
    assert_eq!((overlaps[0]["from_id"].clone(), overlaps[0]["seq"].clone()), (json!("c1"), json!(1)));
    assert_eq!(overlaps[0]["from_label"], "sub-session \"c1\" (Codex, #2)");

    fake::exit(&c1_session);
    let third = d.sub_rpc("sub.board_post", &json!({"session_id": "c2", "text": "still touching parser", "paths": ["src/parser.rs"]})).unwrap();
    assert!(third["overlaps"].as_array().unwrap().is_empty(), "an exited sender is not a live overlapping claim: {third}");
    // The exited row still exists until it is closed; the board itself lives while c2 does.

    let own = d.sub_rpc("sub.board_read", &json!({"session_id": "lead", "board": "own"})).unwrap();
    assert_eq!(own["posts"].as_array().unwrap().len(), 3);
    let app_view = d.sub_rpc("sub.board", &json!({"lead_id": "lead"})).unwrap();
    assert_eq!(app_view["posts"].as_array().unwrap().len(), 3);

    d.close(2).unwrap();
    let still = d.sub_rpc("sub.board", &json!({"lead_id": "lead"})).unwrap();
    assert_eq!(still["posts"].as_array().unwrap().len(), 3, "one live child keeps the board");
    d.close(3).unwrap();
    let gone = d.sub_rpc("sub.board", &json!({"lead_id": "lead"})).unwrap();
    assert!(gone["posts"].as_array().unwrap().is_empty(), "the last live child closing drops the board");
    assert!(d.sub_rpc("sub.board_read", &json!({"session_id": "lead", "board": "own"})).unwrap_err().to_string().contains("no sub-sessions"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn board_selection_errors_and_lead_close_are_explicit() {
    let (d, dir) = daemon("sub-board-errors");
    add(&d, 1, "solo", "claude", None);
    assert!(d.sub_rpc("sub.board_post", &json!({"session_id": "solo", "text": "x", "board": "parent"})).unwrap_err().to_string().contains("no lead"));
    assert!(d.sub_rpc("sub.board_post", &json!({"session_id": "solo", "text": "x"})).unwrap_err().to_string().contains("no sub-sessions"));
    assert!(d.sub_rpc("sub.board_read", &json!({"session_id": "solo", "board": "elsewhere"})).unwrap_err().to_string().contains("parent or own"));

    add(&d, 2, "lead", "claude", None);
    add(&d, 3, "child", "codex", Some(("lead", 1)));
    d.sub_rpc("sub.board_post", &json!({"session_id": "child", "text": "note"})).unwrap();
    d.close(2).unwrap();
    let gone = d.sub_rpc("sub.board", &json!({"lead_id": "lead"})).unwrap();
    assert!(gone["posts"].as_array().unwrap().is_empty(), "closing the lead drops its board even while a child remains");
    assert!(d.sub_rpc("sub.board_post", &json!({"session_id": "child", "text": "late"})).unwrap_err().to_string().contains("no longer exists"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_report_shows_on_the_row_and_goes_to_the_parent_that_reads_or_receives_it() {
    let (d, dir) = daemon("sub-report");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let out = d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "fixed #1 \u{1b}[31mred"})).unwrap();
    assert!(out["delivered_to"].as_str().unwrap().starts_with("session \"p\""), "{out}");
    let row = child.spec.lock().report.clone().unwrap();
    assert_eq!((row.status.as_str(), row.auto), ("done", false));
    assert!(row.summary.starts_with("fixed #1") && !row.summary.contains('\u{1b}'));
    let peek = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    let mail = &peek["mails"][0];
    assert_eq!((mail["kind"].clone(), mail["status"].clone()), (json!("report"), json!("done")));
    assert_eq!(mail["from_label"], format!("sub-session \"c\" ({}, #2)", agents::preset_for("codex").unwrap().label), "the agent's name, not its id");
    assert_eq!(d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap()["mails"].as_array().unwrap().len(), 1, "reading does not take");
    assert_eq!(d.sub_rpc("sub.inbox", &json!({"session_id": "p", "take": true})).unwrap()["mails"].as_array().unwrap().len(), 1);
    assert!(d.sub_rpc("sub.inbox", &json!({"session_id": "p", "take": true})).unwrap()["mails"].as_array().unwrap().is_empty());
    // A session nobody opened keeps its report and mails no one; a bad status is refused.
    assert!(d.sub_rpc("sub.report", &json!({"session_id": "p", "status": "progress", "summary": "x"})).unwrap()["delivered_to"].is_null());
    assert!(d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "great"})).is_err());
    assert!(d.sub_rpc("sub.report", &json!({"status": "done"})).unwrap_err().to_string().contains("running in a Kelpie session"));
    let _ = std::fs::remove_dir_all(dir);
}

fn idle_mails(d: &Arc<Daemon>, to: &str) -> Vec<Value> {
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": to, "take": true})).unwrap();
    mails["mails"].as_array().unwrap().iter().filter(|m| m["status"] == "idle").cloned().collect()
}

#[test]
fn a_codex_like_child_is_reported_idle_on_its_turn_end_signal_and_not_on_going_quiet() {
    let (d, dir) = daemon("sub-idle-signal");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let entry = d.by_id("c").unwrap();
    let info = |status: Status| {
        let mut i = d.by_id("c").unwrap().info();
        i.status = status;
        i
    };
    let t0 = Instant::now() - Duration::from_secs(120);
    let s = Duration::from_secs;
    // Start-up, then a quiet moment between two steps of the turn: three "idle"s, as the real run saw, and none is mailed.
    for (status, at) in [(Status::Waiting, 0), (Status::Working, 5), (Status::Idle, 9), (Status::Working, 12), (Status::Idle, 20), (Status::Working, 22), (Status::Idle, 40)] {
        d.sub_status_changed(&entry, &info(status), t0 + s(at));
    }
    d.sub_quiet_check(t0 + s(115));
    assert!(idle_mails(&d, "p").is_empty(), "no signal, no report, however long the quiet");
    assert!(child.spec.lock().report.as_ref().is_none_or(|r| r.status != "idle"));
    // Codex's notify: the turn really ended.
    d.hook(&json!({"session_id": "c", "agent": "codex", "verified": true, "payload": {"type": "agent-turn-complete"}})).unwrap();
    let mails = idle_mails(&d, "p");
    assert_eq!(mails.len(), 1, "{mails:?}");
    let text = mails[0]["text"].as_str().unwrap();
    assert!(text.contains("ended a turn without a report") && text.contains("may still be at work") && !text.contains('\n'), "{text}");
    assert_eq!(child.spec.lock().report.as_ref().unwrap().status, "idle");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn no_idle_mail_follows_a_child_that_reported_done_however_its_screen_flickers() {
    let (d, dir) = daemon("sub-idle-flicker");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let entry = d.by_id("c").unwrap();
    let info = |status: Status| {
        let mut i = d.by_id("c").unwrap().info();
        i.status = status;
        i
    };
    let t0 = Instant::now() - Duration::from_secs(120);
    let s = Duration::from_secs;
    d.sub_status_changed(&entry, &info(Status::Working), t0);
    // The child reports done, then its hooks run: the screen goes Idle -> Working -> Idle -> Working.
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "wrote hello.txt"})).unwrap();
    for (status, at) in [(Status::Idle, 20), (Status::Working, 21), (Status::Idle, 30), (Status::Working, 31)] {
        d.sub_status_changed(&entry, &info(status), t0 + s(at));
    }
    d.hook(&json!({"session_id": "c", "agent": "codex", "verified": true, "payload": {"type": "agent-turn-complete"}})).unwrap();
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "p", "take": true})).unwrap();
    let statuses: Vec<&str> = mails["mails"].as_array().unwrap().iter().map(|m| m["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["done"], "only its own report");
    let row = child.spec.lock().report.clone().unwrap();
    assert_eq!((row.status.as_str(), row.auto), ("done", false), "and its words stay on the row");
    // A prompt delivered to it begins a new turn: that one is reported.
    child.set_last_submit_for_test(Instant::now());
    d.sub_status_changed(&entry, &info(Status::Working), t0 + s(40));
    d.hook(&json!({"session_id": "c", "agent": "codex", "verified": true, "payload": {"type": "agent-turn-complete"}})).unwrap();
    assert_eq!(idle_mails(&d, "p").len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

fn flicker_then_turn_end(d: &Arc<Daemon>, entry: &Entry, t0: Instant) {
    let info = |status: Status| {
        let mut i = entry.info();
        i.status = status;
        i
    };
    let s = Duration::from_secs;
    for (status, at) in [(Status::Idle, 20), (Status::Working, 21), (Status::Idle, 30), (Status::Working, 31)] {
        d.sub_status_changed(entry, &info(status), t0 + s(at));
    }
    d.hook(&json!({"session_id": entry.spec().id, "agent": "codex", "verified": true, "payload": {"type": "agent-turn-complete"}})).unwrap();
}

#[test]
fn terminal_replies_and_keys_that_submit_nothing_do_not_begin_a_turn() {
    let (d, dir) = daemon("sub-turn-input");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let entry = d.by_id("c").unwrap();
    let t0 = Instant::now() - Duration::from_secs(120);
    let mut working = entry.info();
    working.status = Status::Working;
    d.sub_status_changed(&entry, &working, t0);
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "ok"})).unwrap();
    // The terminal answers the agent's queries by itself, the window sends focus and mouse reports, a cursor key is pressed.
    for bytes in [&b"\x1b[12;40R"[..], b"\x1b[?62;4c", b"\x1b[I", b"\x1b[<0;10;5M", b"\x1b[A", b"abc"] {
        child.input(bytes.to_vec());
    }
    assert!(child.last_submit().is_none(), "nothing was submitted");
    flicker_then_turn_end(&d, &entry, t0);
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "p", "take": true})).unwrap();
    let statuses: Vec<&str> = mails["mails"].as_array().unwrap().iter().map(|m| m["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["done"]);
    // An Enter that submits (a prompt, or the one that ends mail Kelpie typed) begins the next turn.
    child.input(b"next task\r".to_vec());
    assert!(child.last_submit().is_some());
    d.sub_status_changed(&entry, &working, t0 + Duration::from_secs(40));
    d.hook(&json!({"session_id": "c", "agent": "codex", "verified": true, "payload": {"type": "agent-turn-complete"}})).unwrap();
    assert_eq!(idle_mails(&d, "p").len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn any_explicit_report_but_a_progress_note_counts_as_having_reported_the_turn() {
    for (status, mailed) in [("progress", 1), ("blocked", 0), ("needs_user", 0), ("done", 0), ("failed", 0)] {
        let (d, dir) = daemon("sub-verdict");
        add(&d, 1, "p", "claude", None);
        add(&d, 2, "c", "codex", Some(("p", 1)));
        let entry = d.by_id("c").unwrap();
        let t0 = Instant::now() - Duration::from_secs(120);
        let mut working = entry.info();
        working.status = Status::Working;
        d.sub_status_changed(&entry, &working, t0);
        d.sub_rpc("sub.report", &json!({"session_id": "c", "status": status, "summary": "so far"})).unwrap();
        flicker_then_turn_end(&d, &entry, t0);
        assert_eq!(idle_mails(&d, "p").len(), mailed, "{status}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_claude_or_codex_child_whose_hooks_never_came_is_judged_by_its_quiet() {
    let t0 = Instant::now() - Duration::from_secs(1000);
    let s = Duration::from_secs;
    for (kind, quiet, expected) in [("claude", 31, 1), ("claude", 20, 0), ("codex", 31, 0), ("codex", 121, 1)] {
        let (d, dir) = daemon("sub-nohooks");
        add(&d, 1, "p", "claude", None);
        let (_, _) = add(&d, 2, "c", kind, Some(("p", 1)));
        let entry = d.by_id("c").unwrap();
        let info = |status: Status| {
            let mut i = entry.info();
            i.status = status;
            i
        };
        d.sub_status_changed(&entry, &info(Status::Working), t0);
        d.sub_status_changed(&entry, &info(Status::Idle), t0 + s(10));
        d.sub_quiet_check(t0 + s(10 + quiet));
        assert_eq!(idle_mails(&d, "p").len(), expected, "{kind} after {quiet} s");
        let _ = std::fs::remove_dir_all(dir);
    }
    // Once its hooks have been heard from, the quiet says nothing for Claude.
    let (d, dir) = daemon("sub-hooks-seen");
    add(&d, 1, "p", "claude", None);
    let (_, _) = add(&d, 2, "c", "claude", Some(("p", 1)));
    d.hook(&json!({"session_id": "c", "agent": "claude", "verified": true, "payload": {"hook_event_name": "SessionStart"}})).unwrap();
    let entry = d.by_id("c").unwrap();
    let info = |status: Status| {
        let mut i = entry.info();
        i.status = status;
        i
    };
    d.sub_status_changed(&entry, &info(Status::Working), t0);
    d.sub_status_changed(&entry, &info(Status::Idle), t0 + s(10));
    d.sub_quiet_check(t0 + s(500));
    assert!(idle_mails(&d, "p").is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mail_is_not_typed_into_a_hook_agent_between_its_prompt_and_its_turn_end() {
    let (d, dir) = daemon("sub-mail-midturn");
    let (parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    d.subs.mail.lock().add("p", mail_from("hello"), Instant::now(), 1, true).unwrap();
    // Codex announced the end of a turn, then was sent a prompt: its screen may go quiet (status Idle), but the turn is not over.
    parent.set_hook_status(Status::Idle, false);
    std::thread::sleep(Duration::from_millis(20));
    fake::typed_draft(&parent, Duration::from_secs(90), Some(Duration::ZERO));
    d.deliver_mail();
    assert!(typed.next_within(300).is_none(), "mid-turn: the mail waits");
    assert_eq!(d.subs.mail.lock().recipients().len(), 1);
    // The turn ends: the mail may go.
    parent.set_hook_status(Status::Idle, false);
    d.deliver_mail();
    assert!(typed.next_within(1000).is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_child_without_a_signal_is_reported_once_after_thirty_quiet_seconds_and_never_while_it_starts() {
    let (d, dir) = daemon("sub-idle-quiet");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "g", "gemini", Some(("p", 1)));
    let entry = d.by_id("g").unwrap();
    let info = |status: Status| {
        let mut i = d.by_id("g").unwrap().info();
        i.status = status;
        i
    };
    let t0 = Instant::now() - Duration::from_secs(300);
    let s = Duration::from_secs;
    d.sub_status_changed(&entry, &info(Status::Working), t0);
    d.sub_status_changed(&entry, &info(Status::Idle), t0 + s(10));
    // Quiet for less than 30 s: nothing. The first prompt still to be typed: nothing, however long.
    d.sub_quiet_check(t0 + s(39));
    assert!(idle_mails(&d, "p").is_empty());
    child.queue_prompt(crate::agents::TypedPrompt { text: "go".into(), paste: true });
    d.sub_quiet_check(t0 + s(100));
    assert!(idle_mails(&d, "p").is_empty(), "start-up is not a finished turn");
    // The prompt has been typed (here: dropped) and the agent has been quiet for the time: one report.
    child.drop_pending_prompt_for_test();
    d.sub_quiet_check(t0 + s(101));
    let mails = idle_mails(&d, "p");
    assert_eq!(mails.len(), 1);
    assert!(mails[0]["text"].as_str().unwrap().contains("ended a turn without a report"));
    d.sub_quiet_check(t0 + s(200));
    assert!(idle_mails(&d, "p").is_empty(), "once per quiet spell");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_waiting_and_exit_reports_are_unchanged_for_both_kinds() {
    let (d, dir) = daemon("sub-idle-others");
    add(&d, 1, "p", "claude", None);
    for (handle, id, kind) in [(2, "c", "codex"), (3, "g", "gemini")] {
        let (_, _) = add(&d, handle, id, kind, Some(("p", 1)));
        let entry = d.by_id(id).unwrap();
        let info = |status: Status| {
            let mut i = d.by_id(id).unwrap().info();
            i.status = status;
            i
        };
        let t0 = Instant::now();
        d.sub_status_changed(&entry, &info(Status::Working), t0);
        d.sub_status_changed(&entry, &info(Status::Waiting), t0 + Duration::from_secs(1));
        d.sub_status_changed(&entry, &info(Status::Exited), t0 + Duration::from_secs(2));
    }
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    let statuses: Vec<&str> = mails["mails"].as_array().unwrap().iter().map(|m| m["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["needs_user", "exited", "needs_user", "exited"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_request_whose_program_was_interrupted_is_withdrawn_and_a_later_allow_starts_nothing() {
    let Some(agent) = agents::installed_presets().first().copied() else { return };
    let (d, dir) = daemon("sub-hangup");
    add(&d, 1, "p", "claude", None);
    let (user_tx, mut user_rx) = crate::session::client_channel();
    d.register_client(7, user_tx.clone());
    d.set_client_role(7, &Role::User);
    let (program_tx, program_rx) = crate::session::client_channel();
    let folder = dir.to_string_lossy().into_owned();
    let asked = d.dispatch(8, &program_tx, &json!(5), "sub.spawn", json!({"session_id": "p", "agent": agent, "task": "t", "cwd": folder})).unwrap();
    assert!(asked.is_none());
    let request = d.subs.pending.lock().list()[0].id.clone();
    // The program is interrupted: its connection closes.
    drop(program_rx);
    drop(program_tx);
    let started = Instant::now();
    while !d.subs.pending.lock().list().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(10), "the request stayed");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(call(&d, "sub.answer", json!({"id": request, "decision": "once"})).is_err(), "nothing left to allow");
    std::thread::sleep(Duration::from_millis(300));
    let events = decoded(&mut user_rx);
    assert!(events.iter().any(|e| e["event"] == "sub.request_done" && e["params"]["decision"] == "cancelled"), "{events:?}");
    assert_eq!(d.list().len(), 1, "no child was started");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn finished_sub_sessions_are_recorded_once_and_shown_with_the_agent_presets() {
    let (d, dir) = daemon("sub-stats");
    add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    add(&d, 3, "g", "codex", Some(("p", 1)));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "progress", "summary": "x"})).unwrap();
    assert!(d.subs.stats.by_agent().is_empty(), "progress is not an end");
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "x"})).unwrap();
    d.close(2).unwrap();
    d.close(3).unwrap();
    d.close(1).unwrap();
    // c: done (the close after it adds nothing); g: closed; p opened by no one: not counted.
    let stats = d.subs.stats.by_agent();
    assert_eq!(stats.len(), 1);
    assert_eq!((stats[0].agent.as_str(), stats[0].count, stats[0].judged, stats[0].done_share), ("codex", 2, 1, Some(1.0)));
    let presets = call(&d, "agent.presets", json!({})).unwrap();
    let codex = presets.as_array().unwrap().iter().find(|p| p["id"] == "codex").unwrap();
    assert_eq!(codex["outcomes"]["count"], 2);
    assert!(presets.as_array().unwrap().iter().find(|p| p["id"] == "claude").unwrap()["outcomes"].is_null());
    // The record is kept for the next start.
    let again = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    assert_eq!(again.subs.stats.by_agent()[0].count, 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn new_sessions_get_the_tools_only_while_the_policy_is_not_off() {
    let (d, dir) = daemon("sub-tools-policy");
    assert!(d.sub_tools_on());
    call(&d, "daemon.set_policy", json!({"sub_sessions": "off"})).unwrap();
    assert!(!d.sub_tools_on());
    call(&d, "daemon.set_policy", json!({"sub_sessions": "allow"})).unwrap();
    assert!(d.sub_tools_on());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mail_is_typed_into_an_idle_session_as_one_paste_with_its_own_enter() {
    let (d, dir) = daemon("sub-deliver");
    let (_parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    d.deliver_mail();
    assert!(typed.writes().is_empty(), "no mail, nothing typed");
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "all green"})).unwrap();
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "progress", "summary": "and a second"})).unwrap();
    d.deliver_mail();
    let paste = String::from_utf8(typed.next_within(1000).expect("the paste")).unwrap();
    assert!(paste.contains("From other sessions, not the user"), "{paste}");
    assert!(paste.contains("all green") && paste.contains("and a second"), "{paste}");
    assert_eq!(typed.next_within(2000).expect("Enter"), b"\r", "Enter is a write of its own");
    assert!(d.subs.mail.lock().recipients().is_empty(), "what was typed is no longer waiting");
    d.deliver_mail();
    assert!(typed.next_within(100).is_none(), "once");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mail_waits_while_the_session_waits_on_a_prompt_and_after_it_ended() {
    let (d, dir) = daemon("sub-hold");
    let (parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "needs_user", "summary": "which db?"})).unwrap();
    fake::wait_on_user(&parent);
    d.deliver_mail();
    assert!(typed.next_within(200).is_none(), "never typed into a prompt");
    assert_eq!(d.subs.mail.lock().recipients(), vec!["p".to_string()]);
    fake::stop(&parent);
    d.deliver_mail();
    assert!(typed.next_within(200).is_none(), "not into an ended session either");
    assert_eq!(d.subs.mail.lock().recipients().len(), 1, "still waiting for it");
    // A session that is closed takes its mail with it.
    d.close(1).unwrap();
    assert!(d.subs.mail.lock().recipients().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_message_goes_to_an_agent_that_runs_and_not_to_a_shell_or_oneself() {
    let (d, dir) = daemon("sub-message");
    add(&d, 1, "a", "claude", None);
    add(&d, 2, "b", "codex", None);
    add(&d, 3, "sh", "shell", None);
    let ended = add(&d, 4, "gone", "claude", None).0;
    fake::stop(&ended);
    let send = |from: Option<&str>, to: &str, text: &str| {
        let mut params = json!({"to": to, "text": text});
        if let Some(from) = from {
            params["session_id"] = json!(from);
        }
        d.sub_rpc("sub.message", &params)
    };
    let sent = send(Some("a"), "b", "which port?").unwrap();
    assert_eq!((sent["queued"].clone(), sent["to"]["handle"].clone()), (json!(true), json!(2)));
    assert_eq!(send(Some("a"), "b", "which port?").unwrap()["queued"], false, "the same text again is one mail");
    assert!(send(Some("a"), "a", "hi").unwrap_err().to_string().contains("itself"));
    assert!(send(Some("a"), "sh", "rm -rf x").unwrap_err().to_string().contains("not an agent"));
    assert!(send(Some("a"), "gone", "hi").unwrap_err().to_string().contains("not running"));
    assert!(send(Some("a"), "nobody", "hi").is_err());
    assert!(send(Some("a"), "b", "   ").is_err());
    // The user's own message (no session) is "you".
    send(None, "b", "from a script of the user").unwrap();
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "b"})).unwrap();
    let labels: Vec<&str> = mails["mails"].as_array().unwrap().iter().map(|m| m["from_label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["session \"a\" (Claude Code, #1)", "a program run by the user"], "the agent's name, not its id");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_closes_its_own_descendants_and_nobody_elses() {
    let (d, dir) = daemon("sub-close");
    add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    add(&d, 3, "g", "codex", Some(("c", 2)));
    add(&d, 4, "other", "claude", None);
    let close = |caller: &str, target: &str| d.sub_rpc("sub.close", &json!({"session_id": caller, "session": target}));
    assert!(close("p", "other").unwrap_err().to_string().contains("can close only the sub-sessions it opened"));
    assert!(close("c", "p").is_err(), "not an ancestor");
    assert!(close("g", "c").is_err());
    assert!(close("c", "c").is_err(), "not itself");
    d.subs.mail.lock().add("g", mail_from("hi"), Instant::now(), 1, true).unwrap();
    assert_eq!(close("p", "g").unwrap(), json!(true), "a grandchild is a descendant");
    assert!(d.by_id("g").is_none() && d.subs.mail.lock().recipients().is_empty(), "its mail went with it");
    assert_eq!(close("p", "2").unwrap(), json!(true), "by handle");
    assert!(d.by_id("c").is_none() && d.by_id("p").is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_spawn_is_refused_in_the_order_of_the_caps_before_anything_is_asked() {
    let (d, dir) = daemon("sub-caps");
    let (caller, _) = add(&d, 1, "p", "claude", None);
    let spawn = |agent: &str| call(&d, "sub.spawn", json!({"session_id": "p", "agent": agent, "task": "t"})).unwrap_err().to_string();
    assert!(call(&d, "sub.spawn", json!({"agent": "codex", "task": "t"})).unwrap_err().to_string().contains("running in a Kelpie session"));
    d.subs.policy.write().mode = Mode::Off;
    assert!(spawn("codex").contains("turned off"));
    d.subs.policy.write().mode = Mode::Allow;
    assert!(spawn("no-such-agent").contains("unknown agent `no-such-agent`"));
    assert!(spawn("shell").contains("unknown agent"), "only agents the user could open");
    caller.spec.lock().depth = 3;
    assert!(spawn("codex").contains("3 levels"));
    caller.spec.lock().depth = 0;
    caller.spec.lock().restricted = true;
    assert!(spawn("codex").contains("restricted"));
    caller.spec.lock().restricted = false;
    // The computer's limit, counted from the sessions that run.
    d.subs.policy.write().max = 2;
    add(&d, 2, "k1", "codex", Some(("elsewhere", 1)));
    let (second, _) = add(&d, 3, "k2", "codex", Some(("elsewhere", 1)));
    assert_eq!(spawn("codex"), "2 sub-sessions are running, the limit on this computer; wait for one with kelpie_wait or close one");
    // A child that ended no longer counts (the next spawn would have a place; this test never lets one start).
    assert_eq!(d.live_sub_counts("p", &Default::default()), (0, 2));
    fake::stop(&second);
    assert_eq!(d.live_sub_counts("p", &Default::default()), (0, 1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_request_for_an_installed_agent_is_shown_to_the_user_and_a_denial_answers_the_caller() {
    let Some(agent) = agents::installed_presets().first().copied() else { return };
    let (d, dir) = daemon("sub-ask");
    add(&d, 1, "p", "claude", None);
    // The user's window hears of the request; a program in a session does not.
    let (user_tx, mut user_rx) = crate::session::client_channel();
    d.register_client(7, user_tx.clone());
    d.set_client_role(7, &Role::User);
    let (program_tx, mut program_rx) = crate::session::client_channel();
    d.register_client(8, program_tx);
    d.set_client_role(8, &Role::Session("p".into()));
    let folder = dir.to_string_lossy().into_owned();
    let task = "t".repeat(900);
    let asked = d.dispatch(7, &user_tx, &json!(5), "sub.spawn", json!({"session_id": "p", "agent": agent, "task": task, "cwd": folder, "worktree": true, "name": "fix"})).unwrap();
    assert!(asked.is_none(), "the reply waits for the user");
    let pending = call(&d, "sub.pending", json!({})).unwrap();
    let request = &pending[0];
    assert_eq!((request["agent"].clone(), request["name"].clone(), request["worktree"].clone()), (json!(agent), json!("fix"), json!(true)));
    assert_eq!(request["task"].as_str().unwrap().chars().count(), subs::TASK_PREVIEW);
    assert_eq!(request["from_label"], "session \"p\" (Claude Code, #1)");
    let seen = decoded(&mut user_rx);
    assert!(seen.iter().any(|e| e["event"] == "sub.request" && e["params"]["id"] == request["id"]), "{seen:?}");
    assert!(decoded(&mut program_rx).iter().all(|e| e["event"] != "sub.request"));
    // A bad decision and an unknown request are refused.
    assert!(call(&d, "sub.answer", json!({"id": request["id"], "decision": "maybe"})).is_err());
    assert!(call(&d, "sub.answer", json!({"id": "nope", "decision": "once"})).is_err());
    assert_eq!(call(&d, "sub.answer", json!({"id": request["id"], "decision": "deny"})).unwrap(), json!(true));
    let reply = loop {
        let o = user_rx.blocking_recv().expect("a reply");
        let v: Value = serde_json::from_slice(&o.data[5..]).unwrap();
        if v.get("id") == Some(&json!(5)) {
            break v;
        }
    };
    assert!(reply["error"]["message"].as_str().unwrap().contains("denied"), "{reply}");
    assert!(call(&d, "sub.pending", json!({})).unwrap().as_array().unwrap().is_empty());
    assert!(call(&d, "sub.answer", json!({"id": request["id"], "decision": "once"})).is_err(), "answered once");
    // Nothing was started.
    assert_eq!(d.list().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn allowing_for_a_session_or_always_is_remembered_as_far_as_it_says() {
    let (d, dir) = daemon("sub-grant");
    add(&d, 1, "p", "claude", None);
    // The waiting end of each request is kept alive for the test.
    let mut waiters = Vec::new();
    let mut open = |id: &str, session: &str| waiters.push(d.subs.pending.lock().open(request(id, session)).unwrap());
    open("r1", "p");
    d.sub_answer(&json!({"id": "r1", "decision": "once"})).unwrap();
    assert!(!d.subs.granted("p"));
    open("r2", "p");
    d.sub_answer(&json!({"id": "r2", "decision": "session"})).unwrap();
    assert!(d.subs.granted("p"));
    assert_eq!(d.subs.policy.read().mode, Mode::Ask, "only that session");
    d.close(1).unwrap();
    assert!(!d.subs.granted("p"), "the grant goes with the session");
    add(&d, 2, "q", "claude", None);
    open("r3", "q");
    d.sub_answer(&json!({"id": "r3", "decision": "always"})).unwrap();
    assert_eq!(d.subs.policy.read().mode, Mode::Allow);
    let file: Value = serde_json::from_slice(&std::fs::read(dir.join(POLICY_FILE)).unwrap()).unwrap();
    assert_eq!(file["sub_sessions"], "allow");
    // Closing the asking session withdraws what it asked.
    open("r4", "q");
    d.close(2).unwrap();
    assert!(d.subs.pending.lock().list().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_automatic_report_follows_the_child_to_its_row_and_its_parent() {
    let (d, dir) = daemon("sub-auto");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let info = |status: Status, code: Option<i32>| {
        let mut i = d.by_id("c").unwrap().info();
        i.status = status;
        i.exit_code = code;
        i
    };
    let entry = d.by_id("c").unwrap();
    let t0 = Instant::now();
    d.sub_status_changed(&entry, &info(Status::Working, None), t0);
    // The idle status alone says nothing; the agent's own turn-end signal does.
    d.sub_status_changed(&entry, &info(Status::Idle, None), t0 + Duration::from_secs(10));
    assert!(child.spec.lock().report.is_none());
    d.sub_turn_ended(&entry, t0 + Duration::from_secs(10));
    let row = child.spec.lock().report.clone().unwrap();
    assert_eq!((row.status.as_str(), row.auto), ("idle", true));
    // The agent speaks for itself in the next turn: its words stay on the row when the daemon sees the turn end.
    d.sub_status_changed(&entry, &info(Status::Working, None), t0 + Duration::from_secs(20));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "merged"})).unwrap();
    d.sub_status_changed(&entry, &info(Status::Idle, None), t0 + Duration::from_secs(30));
    d.sub_turn_ended(&entry, t0 + Duration::from_secs(30));
    d.sub_status_changed(&entry, &info(Status::Exited, Some(1)), t0 + Duration::from_secs(31));
    // Going idle after it reported leaves its words on the row; the exit is news and replaces them.
    let row = child.spec.lock().report.clone().unwrap();
    assert_eq!((row.status.as_str(), row.auto), ("exited", true));
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    let said: Vec<(String, String)> = mails["mails"].as_array().unwrap().iter().map(|m| (m["status"].as_str().unwrap().into(), m["text"].as_str().unwrap().into())).collect();
    assert_eq!(said.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["done", "exited"], "its own report takes the place of the unread idle notice");
    assert_eq!(said[1].1, "exited with code 1");
    // No report to a parent that is gone, but the row still shows it.
    d.close(1).unwrap();
    d.sub_status_changed(&entry, &info(Status::Working, None), t0 + Duration::from_secs(40));
    d.sub_status_changed(&entry, &info(Status::Waiting, None), t0 + Duration::from_secs(41));
    assert_eq!(child.spec.lock().report.as_ref().unwrap().status, "needs_user");
    assert!(d.subs.mail.lock().recipients().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn folders_are_checked_and_named_plainly() {
    let dir = std::env::temp_dir().join(format!("kelpie-sub-folder-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(dir.join("file.txt"), "x").unwrap();
    let base = dir.to_string_lossy().into_owned();
    let inner = existing_folder(&base, "inner").unwrap();
    assert!(inner.ends_with("inner") && !inner.starts_with(r"\\?\"), "{inner}");
    assert!(existing_folder(&base, &base).is_ok());
    assert!(existing_folder(&base, "missing").unwrap_err().to_string().contains("does not exist"));
    assert!(existing_folder(&base, "file.txt").unwrap_err().to_string().contains("not a folder"));
    assert_eq!(name_from_task("\n  Fix the login bug\nmore"), "Fix the login bug");
    assert_eq!(name_from_task("  "), "sub-session");
    assert!(name_from_task(&"w".repeat(100)).chars().count() <= 40);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mail_for_a_shell_is_never_typed_and_waits_in_its_inbox() {
    let (d, dir) = daemon("sub-shell");
    let (_shell, typed) = add(&d, 1, "sh", "shell", None);
    add(&d, 2, "c", "codex", Some(("sh", 1)));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "x\n  rm -rf /"})).unwrap();
    d.deliver_mail();
    assert!(typed.next_within(300).is_none(), "a shell would run it");
    assert_eq!(d.subs.mail.lock().recipients(), vec!["sh".to_string()]);
    let inbox = d.sub_rpc("sub.inbox", &json!({"session_id": "sh", "take": true})).unwrap();
    assert_eq!(inbox["mails"].as_array().unwrap().len(), 1);
    // A shell (a script, or an agent started by hand in it) can still ask for a sub-session: it passes the gates and
    // fails only on the agent that does not exist.
    d.subs.policy.write().mode = Mode::Allow;
    let err = call(&d, "sub.spawn", json!({"session_id": "sh", "agent": "no-such-agent", "task": "t"})).unwrap_err().to_string();
    assert!(err.contains("unknown agent"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mail_waits_for_a_draft_in_the_prompt_to_be_sent_or_gone() {
    let (d, dir) = daemon("sub-draft");
    let (parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "ready"})).unwrap();
    // Typed 31 s ago (past the quiet time) after the turn began 60 s ago: a half-written message may be there.
    fake::typed_draft(&parent, Duration::from_secs(31), Some(Duration::from_secs(60)));
    d.deliver_mail();
    assert!(typed.next_within(300).is_none(), "not appended to somebody's draft");
    assert_eq!(d.subs.mail.lock().recipients().len(), 1);
    // The draft was sent (a turn began after it): the mail may go.
    fake::typed_draft(&parent, Duration::from_secs(90), Some(Duration::from_secs(60)));
    d.deliver_mail();
    assert!(typed.next_within(1000).is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_that_asks_before_acting_cannot_make_one_that_does_not_ask_act() {
    let (d, dir) = daemon("sub-yolo");
    add(&d, 1, "careful", "claude", None);
    let (bold, _) = add(&d, 2, "bold", "claude", None);
    bold.spec.lock().args = vec!["--dangerously-skip-permissions".into()];
    let (bold_codex, _) = add(&d, 3, "daring", "codex", None);
    bold_codex.spec.lock().args = vec!["--dangerously-bypass-approvals-and-sandbox".into()];
    let say = |from: Option<&str>, to: &str| {
        let mut params = json!({"to": to, "text": "do this"});
        if let Some(from) = from {
            params["session_id"] = json!(from);
        }
        d.sub_rpc("sub.message", &params)
    };
    let refused = say(Some("careful"), "bold").unwrap_err().to_string();
    assert!(refused.contains("permission checks off") && refused.contains("Ask the user"), "{refused}");
    assert!(say(Some("careful"), "daring").is_err());
    assert!(say(Some("bold"), "daring").is_ok(), "one that skips its prompts too");
    assert!(say(Some("bold"), "careful").is_ok(), "towards a session that asks is fine");
    assert!(say(None, "bold").is_ok(), "the user always may");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn session_create_from_a_session_is_a_capped_sub_session_and_the_users_is_unchanged() {
    let (d, dir) = daemon("sub-create");
    add(&d, 1, "p", "claude", None);
    d.register_client(7, crate::session::client_channel().0);
    d.set_client_role(7, &Role::Session("p".into()));
    d.register_client(8, crate::session::client_channel().0);
    d.set_client_role(8, &Role::User);
    let folder = dir.to_string_lossy().into_owned();
    let create = |client: u64, params: Value| {
        let (tx, _rx) = crate::session::client_channel();
        d.dispatch(client, &tx, &json!(1), "session.create", params).map(|v| v.expect("answered at once")).unwrap_err().to_string()
    };
    // The user: the old door, with its own errors only.
    assert!(create(8, json!({"kind": "custom", "cwd": folder, "args": []})).contains("custom session needs a command"));
    // A program in a session: agents only, and nothing that gets round the gates.
    for kind in ["shell", "custom"] {
        let why = create(7, json!({"kind": kind, "cwd": folder}));
        assert!(why.contains("agent sessions only"), "{why}");
    }
    assert!(create(7, json!({"cwd": folder})).contains("agent sessions only"), "shell is the default kind");
    for (key, value) in [("id", json!("p")), ("env", json!({"A": "b"})), ("chat_argv", json!(["x"])), ("remote", json!({"dest": "h"})), ("agent_session_id", json!("c1")), ("lineage_from", json!("p"))] {
        let mut params = json!({"kind": "codex", "cwd": folder});
        params[key] = value;
        d.subs.policy.write().mode = Mode::Allow;
        // Reaches the parse (the policy lets it), where the key is refused before anything else.
        let why = create(7, params);
        assert!(why.contains(&format!("cannot set `{key}`")), "{key}: {why}");
    }
    // The policy and the caps apply as for sub.spawn.
    d.subs.policy.write().mode = Mode::Off;
    assert!(create(7, json!({"kind": "codex", "cwd": folder})).contains("turned off"));
    d.subs.policy.write().mode = Mode::Allow;
    d.subs.policy.write().max = 1;
    add(&d, 2, "k1", "codex", Some(("elsewhere", 1)));
    assert!(create(7, json!({"kind": "codex", "cwd": folder})).contains("1 sub-session is running"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_create_child_is_linked_and_gets_only_the_model_the_caller_chose() {
    let (d, dir) = daemon("sub-create-args");
    let (caller, _) = add(&d, 1, "p", "claude", None);
    caller.spec.lock().depth = 1;
    caller.spec.lock().project_id = Some("proj".into());
    let spec = caller.spec.lock().clone();
    let known = ["claude", "codex", "omp"];
    let folder = dir.to_string_lossy().into_owned();
    let plan = |params: Value| d.parse_create(&params, &spec, &known, &known).unwrap();
    let careful = plan(json!({"kind": "claude", "cwd": folder, "args": ["--model", "x"], "prompt": "  do it ", "name": "n", "cols": 90, "rows": 30, "restricted": true, "project_id": "other"}));
    assert_eq!(careful.model.as_deref(), Some("x"));
    let (params, depth) = child_params(&careful, &spec, false, "session p", &folder, Some("n"), 10);
    assert_eq!(depth, 2, "one below the caller");
    assert_eq!(params["args"], json!(["--model", "x"]), "the prompts stay on");
    assert_eq!((params["project_id"].clone(), params["prompt"].clone(), params["cols"].clone(), params["restricted"].clone()), (json!("proj"), json!("do it"), json!(90), json!(true)));
    let codex = plan(json!({"kind": "codex", "cwd": folder}));
    assert_eq!(child_params(&codex, &spec, false, "p", &folder, None, 10).0["args"], json!([]));
    assert_eq!(child_params(&codex, &spec, false, "p", &folder, None, 10).0["prompt"], Value::Null, "no prompt, none sent");
    // Nothing but a model, whatever the agent and whoever asks.
    for (kind, args) in [
        ("omp", json!(["--auto-approve"])),
        ("omp", json!(["--approval-mode=yolo"])),
        ("claude", json!(["--allowedTools", "Bash"])),
        ("claude", json!(["--mcp-config", "{}"])),
        ("claude", json!(["--settings", "{\"permissions\":{\"defaultMode\":\"bypassPermissions\"}}"])),
        ("codex", json!(["-c", "approval_policy=\"never\""])),
        ("codex", json!(["-p", "any-profile"])),
        ("codex", json!(["--model", "m", "--full-auto"])),
        ("claude", json!(["--dangerously-skip-permissions"])),
    ] {
        let why = d.parse_create(&json!({"kind": kind, "cwd": folder, "args": args}), &spec, &known, &known).err().unwrap().to_string();
        assert!(why.contains("only a model"), "{kind} {args}: {why}");
    }
    // A caller that runs without asking gives its child the child agent's own flags, and the same model.
    let mut bold = spec.clone();
    bold.args = vec!["--permission-mode".into(), "bypassPermissions".into()];
    assert!(skips_permissions(&Entry::Term({
        let (s, _) = add(&d, 5, "bold", "claude", None);
        s.spec.lock().args = bold.args.clone();
        s
    })));
    let (params, _) = child_params(&careful, &bold, true, "p", &folder, Some("n"), 10);
    assert_eq!(params["args"], json!(["--dangerously-skip-permissions", "--model", "x"]));
    let (params, _) = child_params(&plan(json!({"kind": "omp", "cwd": folder})), &bold, true, "p", &folder, None, 10);
    assert_eq!(params["args"], json!(["--auto-approve"]), "omp has its flag now");
    // The sub.spawn shape: the brief and the model; the agent's own flags only when the caller skips prompts.
    let sub = d.parse_spawn(&json!({"agent": "codex", "task": "fix it", "model": "m"}), &spec, &known, &known).unwrap();
    let (params, depth) = child_params(&sub, &spec, false, "session p", &folder, Some("fix it"), 10);
    assert_eq!((depth, params["args"].clone()), (2, json!(["--model", "m"])));
    assert!(params["prompt"].as_str().unwrap().contains("Task:\nfix it"));
    let (params, _) = child_params(&sub, &bold, true, "session p", &folder, Some("fix it"), 10);
    assert_eq!(params["args"], json!(["--dangerously-bypass-approvals-and-sandbox", "--model", "m"]));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_that_skips_prompts_is_recognised_by_its_arguments_and_by_a_chats_mode() {
    let (d, dir) = daemon("sub-skips");
    for (kind, args) in [
        ("claude", vec!["--permission-mode", "bypassPermissions"]),
        ("claude", vec!["--allowedTools", "Bash"]),
        ("omp", vec!["--auto-approve"]),
        ("codex", vec!["-a", "never", "-s", "danger-full-access"]),
        ("codex", vec!["-c", "approval_policy=never"]),
        ("gemini", vec!["--approval-mode=yolo"]),
    ] {
        let (s, _) = add(&d, 9, "x", kind, None);
        s.spec.lock().args = args.iter().map(|a| a.to_string()).collect();
        assert!(skips_permissions(&Entry::Term(s)), "{kind} {args:?}");
    }
    let (plain, _) = add(&d, 10, "y", "claude", None);
    assert!(!skips_permissions(&Entry::Term(plain)));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_id_a_closed_parent_left_on_its_children_cannot_be_taken_over() {
    let (d, dir) = daemon("sub-id");
    add(&d, 1, "c", "codex", Some(("gone-parent", 1)));
    let why = d.create(json!({"id": "gone-parent", "kind": "custom", "cwd": "."})).unwrap_err().to_string();
    assert!(why.contains("history of a sub-session"), "{why}");
    let ok = d.create(json!({"id": "fresh", "kind": "custom", "cwd": "."})).unwrap_err().to_string();
    assert!(ok.contains("custom session needs a command"), "an ordinary id gets as far as starting: {ok}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_worktree_made_for_a_session_that_would_not_start_is_taken_back() {
    let dir = std::env::temp_dir().join(format!("kelpie-sub-wt-{}", uuid::Uuid::new_v4()));
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(&repo).status().unwrap().success());
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);
    let cwd = repo.to_string_lossy().into_owned();
    let w = create_worktree(&cwd, "sub-fix-ab12", None, "a sub-session worktree needs the folder").unwrap();
    assert!(std::path::Path::new(&w.path).is_dir());
    assert_eq!(discard_worktree(&cwd, &w), None);
    assert!(!std::path::Path::new(&w.path).exists());
    assert!(run_git(&["-C", &cwd, "branch", "--list", &w.branch]).unwrap().is_empty(), "the branch went too");
    let err = create_worktree(&dir.to_string_lossy(), "x", None, "a sub-session worktree needs the folder").err().unwrap().to_string();
    assert!(err.contains("git repository"), "{err}");
    assert_eq!(branch_slug("   "), "task");
    assert_eq!(branch_slug("Run tests"), "run-tests");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_unreadable_policy_file_is_kept_not_written_over() {
    let (d, dir) = daemon("sub-policy-keep");
    std::fs::write(dir.join(POLICY_FILE), "{ not json").unwrap();
    call(&d, "daemon.set_policy", json!({"sub_sessions": "allow"})).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join(format!("{POLICY_FILE}.unreadable"))).unwrap(), "{ not json");
    let file: Value = serde_json::from_slice(&std::fs::read(dir.join(POLICY_FILE)).unwrap()).unwrap();
    assert_eq!(file["sub_sessions"], "allow");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_policy_file_zeroed_by_a_power_cut_comes_back_from_its_previous_version() {
    let (d, dir) = daemon("sub-policy-prev");
    call(&d, "daemon.set_policy", json!({"sub_sessions": "allow", "agents_control_others": false})).unwrap();
    call(&d, "daemon.set_policy", json!({"sub_sessions": "ask"})).unwrap();
    let size = std::fs::metadata(dir.join(POLICY_FILE)).unwrap().len() as usize;
    std::fs::write(dir.join(POLICY_FILE), vec![0u8; size]).unwrap();
    let policy = crate::daemon::load_policy(&dir);
    assert_eq!(policy.sub.mode.as_str(), "allow", "the version before the last save");
    assert!(!policy.agents_control_others);
    assert!(!dir.join(format!("{POLICY_FILE}.unreadable")).exists(), "nothing was lost, so nothing is set aside");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_create_from_a_session_asks_the_user_like_a_spawn() {
    let Some(agent) = agents::installed_presets().first().copied() else { return };
    let (d, dir) = daemon("sub-create-ask");
    add(&d, 1, "p", "claude", None);
    let (tx, mut rx) = crate::session::client_channel();
    d.register_client(7, tx.clone());
    d.set_client_role(7, &Role::Session("p".into()));
    let folder = dir.to_string_lossy().into_owned();
    let asked = d.dispatch(7, &tx, &json!(9), "session.create", json!({"kind": agent, "cwd": folder})).unwrap();
    assert!(asked.is_none(), "waits for the user");
    let pending = call(&d, "sub.pending", json!({})).unwrap();
    assert_eq!(pending[0]["agent"], json!(agent));
    call(&d, "sub.answer", json!({"id": pending[0]["id"], "decision": "deny"})).unwrap();
    let reply = loop {
        let o = rx.blocking_recv().expect("a reply");
        let v: Value = serde_json::from_slice(&o.data[5..]).unwrap();
        if v.get("id") == Some(&json!(9)) {
            break v;
        }
    };
    assert!(reply["error"]["message"].as_str().unwrap().contains("denied"), "{reply}");
    assert_eq!(d.list().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

fn new_run(folder: &str, tasks: Value) -> NewRun {
    serde_json::from_value(json!({"name": "R", "cwd": folder, "tasks": tasks})).unwrap()
}

#[test]
fn a_run_a_session_makes_is_asked_for_checked_and_kept_to_a_model() {
    let (d, dir) = daemon("sub-run-prepare");
    let (caller, _) = add(&d, 1, "p", "claude", None);
    caller.spec.lock().project_id = Some("proj".into());
    let spec = caller.spec.lock().clone();
    let folder = dir.to_string_lossy().into_owned();
    let known = ["claude", "codex"];
    let prepare = |tasks: Value| d.prepare_session_run("p", &spec, new_run(&folder, tasks), &known, &known);
    let task = |extra: Value| {
        let mut t = json!({"title": "t", "prompt": "p"});
        t.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        t
    };
    // Ask (the default): every task waits for the user on the Runs page.
    let asked = prepare(json!([task(json!({"kind": "codex", "args": ["--model", "m"]})), task(json!({"approve": false}))])).unwrap();
    assert!(asked.tasks.iter().all(|t| t.approve));
    assert_eq!(asked.tasks[0].args, vec!["--model", "m"]);
    assert_eq!(asked.tasks[1].kind.as_deref(), Some("claude"), "the default agent is named");
    assert_eq!(asked.project_id.as_deref(), Some("proj"));
    assert!(asked.materialize.is_none());
    // Allowed (or allowed for this session): the tasks start on their own, unless the program asked for approval itself.
    d.subs.policy.write().mode = Mode::Allow;
    let allowed = prepare(json!([task(json!({})), task(json!({"approve": true}))])).unwrap();
    assert_eq!(allowed.tasks.iter().map(|t| t.approve).collect::<Vec<_>>(), [false, true]);
    d.subs.policy.write().mode = Mode::Ask;
    d.subs.grant("p");
    assert!(!prepare(json!([task(json!({}))])).unwrap().tasks[0].approve);
    d.subs.forget("p");
    // Off: no run at all.
    d.subs.policy.write().mode = Mode::Off;
    assert!(prepare(json!([task(json!({}))])).unwrap_err().to_string().contains("turned off"));
    d.subs.policy.write().mode = Mode::Allow;
    // What a task of a program may not hold.
    for (extra, why) in [
        (json!({"kind": "shell"}), "unknown agent"),
        (json!({"kind": "custom", "args": ["cmd"]}), "unknown agent"),
        (json!({"kind": "codex", "args": ["--full-auto"]}), "only a model"),
        (json!({"args": ["--dangerously-skip-permissions"]}), "only a model"),
        (json!({"env": {"A": "b"}}), "cannot set `env`"),
        (json!({"host": {"dest": "h", "path": "/x"}}), "SSH host"),
    ] {
        let err = prepare(json!([task(extra.clone())])).unwrap_err().to_string();
        assert!(err.contains(why), "{extra}: {err}");
    }
    assert!(d.prepare_session_run("p", &spec, new_run(&dir.join("missing").to_string_lossy(), json!([task(json!({}))])), &known, &known).unwrap_err().to_string().contains("does not exist"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn run_create_from_a_session_is_gated_and_the_user_run_is_unchanged() {
    let (d, dir) = daemon("sub-run-create");
    add(&d, 1, "p", "claude", None);
    d.register_client(7, crate::session::client_channel().0);
    d.set_client_role(7, &Role::Session("p".into()));
    d.register_client(8, crate::session::client_channel().0);
    d.set_client_role(8, &Role::User);
    let folder = dir.to_string_lossy().into_owned();
    let create = |client: u64, kind: &str| {
        let (tx, _rx) = crate::session::client_channel();
        d.dispatch(client, &tx, &json!(1), "run.create", json!({"name": "R", "cwd": folder, "tasks": [{"title": "t", "prompt": "p", "kind": kind, "approve": false}]}))
    };
    // The user: a shell task, as ever; no creator.
    let made = create(8, "shell").unwrap().unwrap();
    assert!(made.get("creator").is_none());
    assert_eq!((made["tasks"][0]["kind"].clone(), made["tasks"][0]["approve"].clone()), (json!("shell"), json!(false)));
    // A program in a session: sub-sessions off refuses; otherwise a shell is no agent.
    d.subs.policy.write().mode = Mode::Off;
    assert!(create(7, "codex").unwrap_err().to_string().contains("turned off"));
    d.subs.policy.write().mode = Mode::Allow;
    assert!(create(7, "shell").unwrap_err().to_string().contains("unknown agent"));
    assert_eq!(d.runs.lock().list.len(), 1, "only the user run exists");
    if let Some(agent) = agents::installed_presets().first().copied() {
        let made = create(7, agent).unwrap().unwrap();
        assert_eq!(made["creator"], "p");
        assert_eq!(d.runs.lock().list.len(), 2);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_task_of_a_session_run_waits_for_room_and_fails_when_it_never_can_start() {
    let (d, dir) = daemon("sub-run-start");
    add(&d, 1, "p", "claude", None);
    let folder = dir.to_string_lossy().into_owned();
    let made = |creator: Option<&str>| {
        let mut run = runs::build_run(new_run(&folder, json!([{"id": "t", "title": "t", "prompt": "p", "kind": "codex", "args": ["--model", "m"]}])), uuid::Uuid::new_v4().to_string(), 0).unwrap();
        run.creator = creator.map(str::to_string);
        run.tasks[0].status = TaskStatus::Starting;
        let id = run.id.clone();
        d.runs.lock().list.insert(0, run);
        id
    };
    let status = |run: &str| {
        let runs = d.runs.lock();
        let t = &runs.get(run).unwrap().tasks[0];
        (t.status, t.error.clone())
    };
    // The limit is full: the task goes back to ready, nothing starts, nothing fails.
    d.subs.policy.write().mode = Mode::Allow;
    d.subs.policy.write().max = 1;
    add(&d, 2, "k1", "codex", Some(("elsewhere", 1)));
    let waiting = made(Some("p"));
    assert!(matches!(d.run_gate("p", &Default::default()), runs::Gate::Wait(_)));
    d.start_task(&waiting, "t");
    assert_eq!(status(&waiting), (TaskStatus::Pending, None));
    assert_eq!(d.list().len(), 2, "no session was started");
    // Sub-sessions turned off, or the session that made the run closed: it fails, with the reason.
    d.subs.policy.write().mode = Mode::Off;
    assert!(matches!(d.run_gate("p", &Default::default()), runs::Gate::Fail(_)));
    let off = made(Some("p"));
    d.start_task(&off, "t");
    let (state, error) = status(&off);
    assert_eq!(state, TaskStatus::Failed);
    assert!(error.unwrap().contains("turned off"));
    d.subs.policy.write().mode = Mode::Allow;
    d.close(1).unwrap();
    let gone = made(Some("p"));
    assert!(matches!(d.run_gate("p", &Default::default()), runs::Gate::Fail(_)));
    d.start_task(&gone, "t");
    assert!(status(&gone).1.unwrap().contains("closed"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_runs_tasks_get_the_model_and_only_a_skipping_creators_flags() {
    let (d, dir) = daemon("sub-run-args");
    let (careful, _) = add(&d, 1, "p", "claude", None);
    let (bold, _) = add(&d, 2, "b", "claude", None);
    bold.spec.lock().args = vec!["--permission-mode".into(), "bypassPermissions".into()];
    let folder = dir.to_string_lossy().into_owned();
    let run = runs::build_run(new_run(&folder, json!([{"title": "t", "prompt": "p", "kind": "codex", "args": ["--model", "m"]}])), "r1".into(), 0).unwrap();
    let task = &run.tasks[0];
    let (depth, args, _slot) = d.task_lineage("p", task).unwrap();
    assert_eq!((depth, args), (1, vec!["--model".to_string(), "m".to_string()]));
    let (_, args, _slot) = d.task_lineage("b", task).unwrap();
    assert_eq!(args, vec!["--dangerously-bypass-approvals-and-sandbox", "--model", "m"]);
    careful.spec.lock().depth = 3;
    assert!(matches!(d.task_lineage("p", task), Err(runs::Gate::Fail(_))));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_child_inherits_only_from_a_parent_in_full_bypass() {
    let (d, dir) = daemon("sub-strict");
    let folder = dir.to_string_lossy().into_owned();
    let known = ["claude", "codex"];
    let parent_with = |handle: u32, id: &str, kind: &str, args: &[&str]| {
        let (s, _) = add(&d, handle, id, kind, None);
        s.spec.lock().args = args.iter().map(|a| a.to_string()).collect();
        s
    };
    let child_args = |parent: &Arc<Session>, agent: &str| {
        let spec = parent.spec.lock().clone();
        let plan = d.parse_spawn(&json!({"agent": agent, "task": "t"}), &spec, &known, &known).unwrap();
        child_params(&plan, &spec, bypasses_permissions(&Entry::Term(parent.clone())), "p", &folder, None, 10).0["args"].clone()
    };
    // Partial or sandboxed ways of not asking: the child asks.
    for (kind, args) in [
        ("claude", vec!["--allowedTools", "Read"]),
        ("claude", vec!["--allowedTools", "Bash"]),
        ("codex", vec!["--full-auto"]),
        ("codex", vec!["-a", "never"]),
        ("codex", vec!["-c", "approval_policy=never"]),
    ] {
        let parent = parent_with(1, "x", kind, &args);
        assert!(skips_permissions(&Entry::Term(parent.clone())), "{kind} {args:?}: still the broad answer for messages");
        assert!(!bypasses_permissions(&Entry::Term(parent.clone())), "{kind} {args:?}");
        assert_eq!(child_args(&parent, "codex"), json!([]), "{kind} {args:?}");
        assert_eq!(child_args(&parent, "claude"), json!([]), "{kind} {args:?}");
    }
    // Full bypass: the child agent's own flags.
    for (kind, args) in [
        ("claude", vec!["--dangerously-skip-permissions"]),
        ("claude", vec!["--permission-mode=bypassPermissions"]),
        ("codex", vec!["--dangerously-bypass-approvals-and-sandbox"]),
        ("codex", vec!["--yolo"]),
    ] {
        let parent = parent_with(2, "y", kind, &args);
        assert_eq!(child_args(&parent, "claude"), json!(["--dangerously-skip-permissions"]), "{kind} {args:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_chat_started_in_bypass_is_known_by_its_command_line() {
    let claude_argv: Vec<String> = ["claude", "-p", "--input-format", "stream-json", "--permission-mode", "bypassPermissions"].iter().map(|a| a.to_string()).collect();
    let codex_argv: Vec<String> = ["codex", "app-server", "-c", "approval_policy=never"].iter().map(|a| a.to_string()).collect();
    let plain: Vec<String> = ["claude", "-p", "--permission-mode", "plan"].iter().map(|a| a.to_string()).collect();
    assert_eq!(subs::launch_permissions("claude", &["--dangerously-skip-permissions"], &claude_argv), (true, true));
    assert_eq!(subs::launch_permissions("codex", &[], &codex_argv), (true, false), "never asking, but sandboxed: not a bypass");
    assert_eq!(subs::launch_permissions("claude", &["--dangerously-skip-permissions"], &plain), (false, false));
    let chat = crate::chat::ChatSession::new(3, SessionSpec { id: "c".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
    chat.set_launch_permissions(true, true);
    let entry = Entry::Chat(chat);
    assert!(skips_permissions(&entry) && bypasses_permissions(&entry));
}

#[test]
fn only_busy_children_count_and_a_run_of_three_tasks_finishes_under_a_cap_of_two() {
    let (d, dir) = daemon("sub-busy");
    add(&d, 1, "p", "claude", None);
    d.subs.policy.write().mode = Mode::Allow;
    d.subs.policy.write().max = 2;
    let (sa, _) = add(&d, 2, "sa", "codex", Some(("p", 1)));
    let (sb, _) = add(&d, 3, "sb", "codex", Some(("p", 1)));
    let folder = dir.to_string_lossy().into_owned();
    let mut run = runs::build_run(
        new_run(&folder, json!([{"id": "a", "title": "a", "prompt": "p", "kind": "codex"}, {"id": "b", "title": "b", "prompt": "p", "kind": "codex", "deps": ["a"]}, {"id": "c", "title": "c", "prompt": "p", "kind": "codex", "deps": ["b"]}])),
        "r1".into(),
        0,
    )
    .unwrap();
    run.creator = Some("p".into());
    // a and b are done; their agents idle on, alive.
    for (i, sid) in [(0, "sa"), (1, "sb")] {
        run.tasks[i].status = TaskStatus::Done;
        run.tasks[i].session_id = Some(sid.into());
    }
    d.runs.lock().list.insert(0, run);
    assert_eq!(d.live_sub_counts("p", &Default::default()), (2, 2), "counted as running, the two places are taken");
    assert_eq!(d.live_sub_counts("p", &d.finished_task_sessions()), (0, 0), "a finished task's agent holds no place");
    let (actions, _) = d.runs.lock().step_gated(1, |_| None, |_ready, finished| d.run_gate("p", finished));
    assert_eq!(actions, vec![Action::Start { run: "r1".into(), task: "c".into() }], "the third task starts");
    // The agent that reported itself done holds no place either.
    d.runs.lock().list[0].tasks[2].status = TaskStatus::Pending;
    let (busy, _) = add(&d, 4, "sc", "codex", Some(("p", 1)));
    assert_eq!(d.live_sub_counts("p", &d.finished_task_sessions()).0, 1);
    d.sub_rpc("sub.report", &json!({"session_id": "sc", "status": "done", "summary": "x"})).unwrap();
    assert_eq!(d.live_sub_counts("p", &d.finished_task_sessions()).0, 0);
    // Given more work, a finished child (by its report or by its run task) is busy again and counts.
    busy.set_hook_status(Status::Working, false);
    sa.set_hook_status(Status::Waiting, false);
    busy.tick(Instant::now());
    sa.tick(Instant::now());
    assert_eq!(d.live_sub_counts("p", &d.finished_task_sessions()), (2, 2), "working and waiting children hold their places");
    drop((busy, sa, sb));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_task_that_waits_for_room_says_why_once_and_tells_its_session_once() {
    let (d, dir) = daemon("sub-wait");
    add(&d, 1, "p", "claude", None);
    d.subs.policy.write().mode = Mode::Allow;
    d.subs.policy.write().max = 2;
    add(&d, 2, "s1", "codex", Some(("p", 1)));
    add(&d, 3, "s2", "codex", Some(("p", 1)));
    let folder = dir.to_string_lossy().into_owned();
    let mut run = runs::build_run(new_run(&folder, json!([{"id": "c", "title": "the third", "prompt": "p", "kind": "codex"}])), "r1".into(), 0).unwrap();
    run.creator = Some("p".into());
    d.runs.lock().list.insert(0, run);
    let step = |now: u64| d.runs.lock().step_gated(now, |_| None, |_ready, finished| d.run_gate("p", finished)).0;
    let actions = step(1);
    let [Action::Waiting { run, task, reason }] = actions.as_slice() else { panic!("{actions:?}") };
    assert_eq!(reason, "waiting for a free sub-session slot (2 of 2 busy)");
    assert_eq!(d.runs.lock().get("r1").unwrap().tasks[0].note.as_deref(), Some(reason.as_str()));
    d.announce_waiting(run, task, reason);
    assert!(step(2).is_empty() && step(3).is_empty(), "not at every tick");
    let mails = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    assert_eq!(mails["mails"].as_array().unwrap().len(), 1);
    let mail = &mails["mails"][0];
    assert_eq!(mail["from_label"], "run \"R\"");
    assert!(mail["text"].as_str().unwrap().contains("the third") && mail["text"].as_str().unwrap().contains("2 of 2 busy"), "{mail}");
    // A place frees: it starts and the note goes.
    let Some(Entry::Term(s2)) = d.by_id("s2") else { unreachable!() };
    fake::stop(&s2);
    assert!(matches!(step(4).as_slice(), [Action::Start { .. }]));
    assert_eq!(d.runs.lock().get("r1").unwrap().tasks[0].note, None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn alt_enter_and_backslash_enter_do_not_send_a_draft() {
    let (d, dir) = daemon("sub-keys");
    let blocked = |keys: &[&[u8]]| {
        let (s, _) = add(&d, 1, "p", "claude", None);
        for k in keys {
            s.input(k.to_vec());
        }
        s.type_mail_when_idle("m", Duration::ZERO).is_none()
    };
    assert!(blocked(&[b"half a sentence"]), "a draft");
    assert!(!blocked(&[b"a sentence", b"\r"]), "Enter sends it");
    assert!(blocked(&[b"line one", b"\x1b\r"]), "Alt+Enter is a new line");
    assert!(blocked(&[b"line one\\", b"\r"]), "backslash, Enter is a new line");
    assert!(blocked(&[b"line one\\\r"]), "in one write too");
    assert!(!blocked(&[b"line one\\", b"x", b"\r"]), "a backslash further back does not matter");
    assert!(!blocked(&[b"a sentence", b"\r", b"\x1b[D", b"\x1b[A"]), "cursor keys leave nothing to send");
    assert!(blocked(&[b"a sentence", b"\r", b"more"]), "a new draft after the send");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_run_of_a_session_at_the_deepest_level_is_refused_and_the_user_adopts_an_orphaned_one() {
    let (d, dir) = daemon("sub-adopt");
    let (deep, _) = add(&d, 1, "p", "claude", None);
    d.subs.policy.write().mode = Mode::Allow;
    let folder = dir.to_string_lossy().into_owned();
    let known = ["codex"];
    let mut spec = deep.spec.lock().clone();
    spec.depth = 3;
    let tasks = json!([{"title": "t", "prompt": "p", "kind": "codex"}]);
    assert!(d.prepare_session_run("p", &spec, new_run(&folder, tasks.clone()), &known, &known).unwrap_err().to_string().contains("levels deep"));
    spec.depth = 2;
    assert!(d.prepare_session_run("p", &spec, new_run(&folder, tasks), &known, &known).is_ok());
    // The creating session is closed; the user retries a failed task: the run is theirs now, and a session cannot do that.
    let mut run = runs::build_run(new_run(&folder, json!([{"id": "t", "title": "t", "prompt": "p", "kind": "codex"}])), "r1".into(), 0).unwrap();
    run.creator = Some("gone".into());
    run.tasks[0].status = TaskStatus::Failed;
    d.runs.lock().list.insert(0, run);
    d.register_client(7, crate::session::client_channel().0);
    d.set_client_role(7, &Role::Session("p".into()));
    d.register_client(8, crate::session::client_channel().0);
    d.set_client_role(8, &Role::User);
    let retry = |client: u64| {
        let (tx, _rx) = crate::session::client_channel();
        d.runs.lock().get_mut("r1").unwrap().tasks[0].status = TaskStatus::Failed;
        d.dispatch(client, &tx, &json!(1), "run.retry", json!({"id": "r1", "task": "t"})).unwrap();
        d.runs.lock().get("r1").unwrap().creator.clone()
    };
    assert_eq!(retry(7).as_deref(), Some("gone"), "a program in a session does not adopt it");
    assert_eq!(retry(8), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_that_replaces_another_takes_its_place_among_the_sub_sessions() {
    let (d, dir) = daemon("sub-lineage");
    add(&d, 1, "parent", "claude", None);
    let (old, _) = add(&d, 2, "old", "claude", Some(("parent", 1)));
    let report = crate::session::SubReport { status: "done".into(), summary: "fixed it".into(), at: 5, auto: false };
    old.spec.lock().report = Some(report.clone());
    add(&d, 3, "grandchild", "codex", Some(("old", 2)));
    add(&d, 4, "sibling", "codex", Some(("parent", 1)));
    let (new, _) = add(&d, 5, "new", "claude", None);
    d.subs.mail.lock().add("old", mail_from("for you"), Instant::now(), 1, false).unwrap();
    d.subs.grant("old");

    // What the new session is given at creation, and what the old one stops being.
    let place = crate::daemon::place_among_subs(None, Some(&old.spec.lock().clone()));
    assert_eq!(place, (Some("parent".to_string()), 1, Some(report)));
    assert_eq!(crate::daemon::place_among_subs(Some(("p".into(), 2)), Some(&old.spec.lock().clone())), (Some("p".to_string()), 2, None), "a spawn's own lineage wins");
    assert_eq!(crate::daemon::place_among_subs(None, None), (None, 0, None));

    // An automatic report (the exit that the stop of the switch makes) describes the old process and is not carried.
    let exited = crate::session::SubReport { status: "exited".into(), summary: "exited with code 1".into(), at: 6, auto: true };
    old.spec.lock().report = Some(exited);
    assert_eq!(crate::daemon::place_among_subs(None, Some(&old.spec.lock().clone())).2, None, "only what the agent said itself");
    old.spec.lock().report = Some(crate::session::SubReport { status: "done".into(), summary: "fixed it".into(), at: 5, auto: false });
    // A run the old session made.
    let run = crate::runs::build_run(
        crate::runs::NewRun {
            name: "R".into(), objective: "o".into(), cwd: ".".into(), project_id: None, idle_done_secs: Some(60), materialize: None,
            tasks: vec![crate::runs::NewTask { id: Some("a".into()), title: "a".into(), prompt: "do a".into(), kind: None, args: vec![], env: Default::default(), deps: vec![], approve: false, worktree: false, host: None, reviews: None, role: None, model: None }],
         report_required: None, },
        "r1".into(),
        0,
    );
    let mut run = run.unwrap();
    run.creator = Some("old".into());
    d.runs.lock().list.push(run);

    d.hand_over_lineage("old", &new.info());
    assert_eq!(d.runs.lock().get("r1").and_then(|r| r.creator.clone()).as_deref(), Some("new"), "its runs go on with the new session");
    let note = d.subs.mail.lock().peek("parent").0;
    assert_eq!(note.len(), 1, "the parent is told once");
    assert!(note[0].text.contains(&format!("#{}", new.handle)) && note[0].text.contains("#2 is closed"), "{}", note[0].text);
    let parent_of = |id: &str| d.by_id(id).unwrap().spec().parent;
    assert_eq!(parent_of("grandchild").as_deref(), Some("new"), "its children follow");
    assert_eq!(parent_of("sibling").as_deref(), Some("parent"), "the others stay where they are");
    let old_spec = d.by_id("old").unwrap().spec();
    assert_eq!((old_spec.parent, old_spec.depth, old_spec.report), (None, 0, None), "the old one is nobody's sub-session now");
    assert!(new.spec.lock().parent.is_none(), "the new session's own place is set when it is created, not here");
    assert_eq!(d.subs.mail.lock().peek("new").0.len(), 1);
    assert!(d.subs.granted("new") && !d.subs.granted("old"));
    // The new session is the parent now: it may close its child, the old one may not.
    assert!(d.is_descendant("new", &d.by_id("grandchild").unwrap().spec()));
    assert!(!d.is_descendant("old", &d.by_id("grandchild").unwrap().spec()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_view_switch_is_not_reported_as_an_exit_unless_it_never_happens() {
    let (d, dir) = daemon("sub-switch");
    add(&d, 1, "parent", "claude", None);
    let (child, _) = add(&d, 2, "kid", "codex", Some(("parent", 1)));
    // The app says the stop is a switch, before it stops the process.
    call(&d, "session.update", json!({"handle": 2, "handover": true})).unwrap();
    assert!(child.spec.lock().switching);
    let now = Instant::now();
    d.subs.watch.lock().observe("kid", Status::Working, now);
    fake::exit(&child);
    child.tick(now);
    let entry = d.by_id("kid").unwrap();
    let info = entry.info();
    assert!(!info.alive && info.spec.switching);
    d.sub_status_changed(&entry, &info, now);
    assert!(d.subs.mail.lock().peek("parent").0.is_empty(), "no exit is mailed to the parent");
    assert!(child.spec.lock().report.is_none(), "and none is put on the row");
    // The replacement does not come: after the grace period the exit is reported as it would have been.
    assert!(d.subs.due_handovers(now).is_empty(), "not before the time");
    d.subs.set_handover("kid", true, now - subs::HANDOVER_GRACE);
    d.flush_handovers();
    let mail = d.subs.mail.lock().peek("parent").0;
    assert_eq!(mail.len(), 1, "reported now");
    assert_eq!(mail[0].status.as_deref(), Some("exited"));
    assert!(!child.spec.lock().switching);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_chat_child_reports_idle_again_after_a_new_turn_and_its_old_question_leaves_the_row() {
    let (d, dir) = daemon("sub-chat-turns");
    add(&d, 1, "p", "claude", None);
    let chat = crate::chat::ChatSession::new(2, SessionSpec { id: "c".into(), kind: "claude".into(), cwd: ".".into(), parent: Some("p".into()), depth: 1, ..Default::default() });
    let _stdin = chat.live_for_test();
    d.insert_for_test(Entry::Chat(chat.clone()));
    let entry = d.by_id("c").unwrap();
    let t0 = Instant::now() - Duration::from_secs(300);
    let s = Duration::from_secs;
    let info = |status: Status| {
        let mut i = entry.info();
        i.status = status;
        i
    };
    d.sub_status_changed(&entry, &info(Status::Working), t0);
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "blocked", "summary": "which db?"})).unwrap();
    assert_eq!(chat.spec.lock().report.as_ref().unwrap().status, "blocked");
    // The turn goes quiet: the explicit report holds, no idle report.
    d.sub_status_changed(&entry, &info(Status::Idle), t0 + s(20));
    d.sub_quiet_check(t0 + s(60));
    assert!(idle_mails(&d, "p").is_empty());
    // Permission answers and an interrupt are not turns.
    chat.input(b"{\"type\":\"control_response\",\"response\":{\"request_id\":\"r1\",\"subtype\":\"success\"}}
".to_vec());
    chat.input(b"{\"type\":\"control_request\",\"request_id\":\"i1\",\"request\":{\"subtype\":\"interrupt\"}}
".to_vec());
    assert_eq!(chat.turn_count(), 0);
    d.sub_status_changed(&entry, &info(Status::Working), t0 + s(70));
    assert_eq!(chat.spec.lock().report.as_ref().map(|r| r.status.as_str()), Some("blocked"), "still the same turn");
    // The parent answers: a user turn is written. The question is no longer news, and the next quiet is reported again.
    chat.input(b"{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"use sqlite\"}}
".to_vec());
    assert_eq!(chat.turn_count(), 1);
    d.sub_status_changed(&entry, &info(Status::Working), t0 + s(80));
    assert!(chat.spec.lock().report.is_none(), "an answered question leaves the row");
    // The agent finishes the turn it was given.
    chat.ingest_for_test(json!({"type": "assistant", "message": {}}).to_string());
    chat.ingest_for_test(json!({"type": "result", "subtype": "success"}).to_string());
    chat.tick(Instant::now());
    d.sub_status_changed(&entry, &info(Status::Idle), t0 + s(100));
    d.sub_quiet_check(t0 + s(140));
    assert_eq!(idle_mails(&d, "p").len(), 1);
    assert_eq!(chat.spec.lock().report.as_ref().unwrap().status, "idle");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_new_turn_clears_a_blocked_row_but_not_a_verdict_and_not_the_report_just_made() {
    for (status, kept) in [("blocked", false), ("needs_user", false), ("done", true), ("failed", true)] {
        let (d, dir) = daemon("sub-stale-question");
        add(&d, 1, "p", "claude", None);
        let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
        let entry = d.by_id("c").unwrap();
        let t0 = Instant::now() - Duration::from_secs(120);
        let mut working = entry.info();
        working.status = Status::Working;
        d.sub_status_changed(&entry, &working, t0);
        d.sub_rpc("sub.report", &json!({"session_id": "c", "status": status, "summary": "so far"})).unwrap();
        // Answered: input is submitted and the agent starts on it (a short turn that never reports by itself).
        child.input(b"go on\r".to_vec());
        d.sub_status_changed(&entry, &working, t0 + Duration::from_secs(10));
        assert_eq!(child.spec.lock().report.is_some(), kept, "{status}");
        let _ = std::fs::remove_dir_all(dir);
    }
    // A report made in a new turn is not wiped by that turn's own start being noticed late.
    let (d, dir) = daemon("sub-report-after-input");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    let entry = d.by_id("c").unwrap();
    let mut working = entry.info();
    working.status = Status::Working;
    d.sub_status_changed(&entry, &working, Instant::now() - Duration::from_secs(60));
    child.input(b"next\r".to_vec());
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "blocked", "summary": "need a key"})).unwrap();
    assert_eq!(child.spec.lock().report.as_ref().unwrap().status, "blocked");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_page_address_is_http_or_https_with_a_host_and_nothing_hidden_in_it() {
    // What the window is sent is the address as a browser reads it (WHATWG): the window's own parser takes it as it is.
    for (ok, href) in [
        ("http://localhost:5173/", "http://localhost:5173/"),
        ("https://example.com", "https://example.com/"),
        ("HTTPS://Example.com/a?b=c#d", "https://example.com/a?b=c#d"),
        ("http://127.0.0.1:8080/x", "http://127.0.0.1:8080/x"),
        ("http://[::1]:3000/", "http://[::1]:3000/"),
        ("http://[::1]/", "http://[::1]/"),
        ("http://[0:0:0:0:0:0:0:1]:80/", "http://[::1]/"),
        ("https://host:/path", "https://host/path"),
        ("http://bücher.example/", "http://xn--bcher-kva.example/"),
        ("http://localhost:5173/a/../b?q=a%20b", "http://localhost:5173/b?q=a%20b"),
        // `\` ends the host as a browser reads it, so what follows it is a path, not credentials.
        ("http://example.com\\@other.com/", "http://example.com/@other.com/"),
    ] {
        assert_eq!(page_url(&format!(" {ok} ")).as_deref(), Ok(href), "{ok}");
    }
    for (bad, why) in [
        ("", "missing `url`"),
        ("file:///C:/Windows/win.ini", "only http:// and https://"),
        ("javascript://alert(1)", "only http:// and https://"),
        ("ftp://host/x", "only http:// and https://"),
        ("example.com", "not a web address"),
        ("http://user:pass@example.com/", "user name or password"),
        ("http://user@example.com/", "user name or password"),
        ("http://example.com\u{0}/", "control characters"),
        ("http://exa mple.com/", "spaces"),
        ("http://example.com/\u{7f}", "control characters"),
        ("http://:80/", "not an address a browser can open"),
        ("http://[::1", "not an address a browser can open"),
        ("http://host:99999/", "not an address a browser can open"),
        ("http://host:1:2/", "not an address a browser can open"),
        // A port is ASCII digits only, a bracketed host an IPv6 address, and a host has no forbidden code points.
        ("http://h:+80/", "not an address a browser can open"),
        ("http://[zz]/", "not an address a browser can open"),
        ("http://[fe80::1%25eth0]/", "not an address a browser can open"),
        ("http://a^b/", "not an address a browser can open"),
        ("http://a|b/", "not an address a browser can open"),
        ("http://a<b/", "not an address a browser can open"),
        ("http://a%zz/", "not an address a browser can open"),
    ] {
        let err = page_url(bad).unwrap_err();
        assert!(err.contains(why), "{bad:?}: {err}");
    }
    assert!(page_url(&format!("http://h/{}", "a".repeat(MAX_PAGE_URL))).unwrap_err().contains("longer than"));
    // Percent-encoding can make an address longer than it was given: the normalized one is held to the cap too.
    assert!(page_url(&format!("http://h/{}", "é".repeat(MAX_PAGE_URL - 9))).unwrap_err().contains("longer than"));
    assert_eq!(page_title(" Docs\n\u{1b}[31m   page "), "Docs [31m page");
    // Nothing in a title turns the text around it or hides in it.
    assert_eq!(page_title("GitHub\u{202E}moc.live\u{202C} sign\u{200B}-in\u{2066}\u{FEFF}"), "GitHubmoc.live sign-in");
}

#[test]
fn an_agent_asks_for_a_page_and_only_the_apps_windows_hear_of_it() {
    let (d, dir) = daemon("page-open");
    let (session, _) = add(&d, 1, "p", "claude", None);
    session.spec.lock().project_id = Some("proj".into());
    let ask = |params: Value| call(&d, "page.open", params);
    // No window: the agent is told, with the address to pass on.
    let err = ask(json!({"session_id": "p", "url": "http://localhost:5173/"})).unwrap_err().to_string();
    assert!(err.contains("window is not open") && err.contains("http://localhost:5173/"), "{err}");
    // The app's window, a script holding the user token and a program in a session.
    let (app_tx, mut app_rx) = crate::session::client_channel();
    d.register_client(7, app_tx);
    d.set_client_role(7, &Role::User);
    d.mark_app(7, true);
    let (user_tx, mut user_rx) = crate::session::client_channel();
    d.register_client(8, user_tx);
    d.set_client_role(8, &Role::User);
    d.mark_app(8, false);
    let (program_tx, mut program_rx) = crate::session::client_channel();
    d.register_client(9, program_tx);
    d.set_client_role(9, &Role::Session("p".into()));
    let out = ask(json!({"session_id": "p", "url": " https://example.com/a?b#c ", "title": "Docs\n page"})).unwrap();
    assert_eq!(out, json!({"url": "https://example.com/a?b#c", "title": "Docs page", "project_id": "proj"}));
    assert_eq!(decoded(&mut app_rx), vec![json!({"event": "page.open", "params": {"session_id": "p", "project_id": "proj", "url": "https://example.com/a?b#c", "title": "Docs page"}})]);
    assert!(decoded(&mut user_rx).is_empty() && decoded(&mut program_rx).is_empty(), "the window alone hears of it");
    // No title is null; a bad address reaches no window.
    ask(json!({"session_id": "p", "url": "http://localhost:3000"})).unwrap();
    assert_eq!(decoded(&mut app_rx)[0]["params"]["title"], Value::Null);
    assert!(ask(json!({"session_id": "p", "url": "file:///etc/passwd"})).unwrap_err().to_string().contains("only http:// and https://"));
    assert!(decoded(&mut app_rx).is_empty());
    // Only a program in a session asks (the user's own connection names no session); a session with no project has nowhere to show it.
    assert!(ask(json!({"url": "http://localhost:3000"})).unwrap_err().to_string().contains("for programs running in a Kelpie session"));
    session.spec.lock().project_id = None;
    let err = ask(json!({"session_id": "p", "url": "http://localhost:3000"})).unwrap_err().to_string();
    assert!(err.contains("no project"), "{err}");
    assert!(decoded(&mut app_rx).is_empty());
    // The window that closes is no longer told.
    session.spec.lock().project_id = Some("proj".into());
    d.unregister_client(7);
    assert!(ask(json!({"session_id": "p", "url": "http://localhost:3000"})).unwrap_err().to_string().contains("window is not open"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_page_is_asked_for_by_the_calling_session_only() {
    let (d, dir) = daemon("page-open-auth");
    let (restricted, _) = add(&d, 1, "r", "claude", None);
    restricted.spec.lock().restricted = true;
    let (c, _) = add(&d, 2, "c", "codex", None);
    // The id is the caller's whatever it says, restricted or not, and whether or not it may script other sessions.
    for me in ["r", "c"] {
        let mut forged = json!({"session_id": "someone-else", "url": "http://localhost:1"});
        crate::auth::authorize(&d, &Role::Session(me.into()), "page.open", &mut forged).unwrap();
        assert_eq!(forged["session_id"], me);
    }
    // A claimed id (its token went missing) proves nothing.
    assert!(crate::auth::authorize(&d, &Role::Claimed("c".into()), "page.open", &mut json!({})).is_err());
    // The event goes to the connections that said they are the app at `auth` (`tell_apps`), and to no program connected as a
    // session, a claimed id or nobody, whatever `event_visibility` would let them see.
    c.spec.lock().project_id = Some("proj".into());
    let (app_tx, mut app_rx) = crate::session::client_channel();
    d.register_client(10, app_tx);
    d.set_client_role(10, &Role::App);
    d.mark_app(10, true);
    let mut programs = Vec::new();
    for (id, role) in [(11, Role::Session("c".into())), (12, Role::Claimed("c".into())), (13, Role::Anonymous)] {
        let (tx, rx) = crate::session::client_channel();
        d.register_client(id, tx);
        d.set_client_role(id, &role);
        programs.push((role, rx));
    }
    call(&d, "page.open", json!({"session_id": "c", "url": "http://localhost:1"})).unwrap();
    assert_eq!(decoded(&mut app_rx).len(), 1);
    for (role, mut rx) in programs {
        assert!(decoded(&mut rx).is_empty(), "{role:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_session_asks_for_at_most_ten_pages_a_minute() {
    let (d, dir) = daemon("page-open-cap");
    for (handle, id) in [(1, "a"), (2, "b")] {
        add(&d, handle, id, "claude", None).0.spec.lock().project_id = Some("proj".into());
    }
    let (app_tx, mut app_rx) = crate::session::client_channel();
    d.register_client(7, app_tx);
    d.set_client_role(7, &Role::App);
    d.mark_app(7, true);
    let ask = |sid: &str, n: usize| call(&d, "page.open", json!({"session_id": sid, "url": format!("http://localhost:{}/", 3000 + n)}));
    // A refused address does not count.
    assert!(ask("a", 99999).is_err());
    for n in 0..PAGE_OPENS_PER_MINUTE {
        ask("a", n).unwrap();
    }
    let err = ask("a", 10).unwrap_err().to_string();
    assert!(err.contains("already asked for 10 pages in the last minute") && err.contains("tell the person the address"), "{err}");
    assert_eq!(decoded(&mut app_rx).len(), PAGE_OPENS_PER_MINUTE, "the window hears of none past the cap");
    // Another session has its own count; a minute later the first may ask again.
    ask("b", 0).unwrap();
    assert!(d.count_page_open("a", Instant::now() + Duration::from_secs(61)).is_ok());
    assert!(d.page_opens.lock().get("b").is_none(), "a session that asked for nothing for a minute is forgotten");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_message_to_a_session_idle_past_its_cache_waits_until_it_works_unless_it_cannot() {
    let (d, dir) = daemon("sub-cold");
    let (cold, typed) = add(&d, 1, "cold", "claude", None);
    add(&d, 2, "b", "codex", None);
    // Idle for two hours: Claude's cache (an hour) has gone.
    cold.set_last_activity(now_millis() - 2 * 3_600_000);
    let r = d.sub_rpc("sub.message", &json!({"session_id": "b", "to": "cold", "text": "when you can"})).unwrap();
    assert_eq!((r["queued"].clone(), r["held"].clone()), (json!(true), json!(true)));
    d.deliver_mail();
    assert!(typed.next_within(300).is_none(), "held while its cache is cold");
    // One that cannot wait goes now, with what waited.
    let r = d.sub_rpc("sub.message", &json!({"session_id": "b", "to": "cold", "text": "urgent", "now": true})).unwrap();
    assert_eq!(r["held"], false);
    d.deliver_mail();
    let paste = String::from_utf8(typed.next_within(1000).expect("the paste")).unwrap();
    assert!(paste.contains("when you can") && paste.contains("urgent"), "{paste}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_report_to_a_parent_idle_past_its_cache_is_never_held() {
    let (d, dir) = daemon("sub-cold-report");
    let (parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    parent.set_last_activity(now_millis() - 2 * 3_600_000);
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "finished"})).unwrap();
    d.deliver_mail();
    assert!(String::from_utf8(typed.next_within(1000).expect("the report")).unwrap().contains("finished"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_role_opens_the_pairs_seat_and_a_tier_gives_its_model_when_none_is_named() {
    use crate::resource_policy::{Pair, Seat, Tier};
    let (d, dir) = daemon("sub-pair");
    let (lead, _) = add(&d, 1, "lead", "claude", None);
    lead.spec.lock().project_id = Some("proj".into());
    let seat = |agent: &str, model: &str| Seat { agent: agent.into(), model: Some(model.into()), ..Seat::default() };
    let pair = Pair { lead: seat("claude", "opus"), sidekick: seat("codex", "gpt-mini") };
    d.priorities.lock().set_project_spend("proj", None, Some(Some(pair))).unwrap();
    let spec = lead.spec.lock().clone();
    let known = ["claude", "codex"];
    let plan = |p: Value| d.parse_spawn(&p, &spec, &known, &known);
    let side = plan(json!({"role": "implement", "task": "write it"})).unwrap();
    assert_eq!((side.agent.as_str(), side.model.as_deref(), side.model_args.clone()), ("codex", Some("gpt-mini"), vec!["--model".to_string(), "gpt-mini".into()]));
    let review = plan(json!({"role": "review", "task": "look"})).unwrap();
    assert_eq!((review.agent.as_str(), review.model.as_deref()), ("claude", Some("opus")));
    // A model named wins; another agent than the seat's takes none of the seat's.
    assert_eq!(plan(json!({"role": "implement", "agent": "codex", "model": "big", "task": "t"})).unwrap().model.as_deref(), Some("big"));
    assert_eq!(plan(json!({"role": "implement", "agent": "claude", "task": "t"})).unwrap().model, None);
    assert!(plan(json!({"role": "boss", "task": "t"})).err().unwrap().to_string().contains("plan, implement, review or research"));
    // The tier's model, for a background project.
    d.priorities.lock().set_project("proj", Some(Tier::Background), None, None).unwrap();
    d.priorities.lock().file.models.insert(Tier::Background, [("claude".to_string(), "haiku".to_string())].into());
    assert_eq!(plan(json!({"agent": "claude", "task": "t"})).unwrap().model.as_deref(), Some("haiku"));
    assert_eq!(plan(json!({"agent": "codex", "task": "t"})).unwrap().model, None, "none set for codex");
    // Without a pair the built-in roster answers: codex implements (both are installed here).
    d.priorities.lock().set_project_spend("proj", None, Some(None)).unwrap();
    let fallback = plan(json!({"role": "implement", "task": "t"})).unwrap();
    assert_eq!(fallback.agent, "codex");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_role_without_an_agent_uses_the_roster_pick() {
    use crate::resource_policy::{Roster, Seat};
    let (d, dir) = daemon("sub-roster-pick");
    let (lead, _) = add(&d, 1, "lead", "claude", None);
    lead.spec.lock().project_id = Some("proj".into());
    let spec = lead.spec.lock().clone();
    let known = ["claude", "codex", "agy"];
    let plan = |p: Value| d.parse_spawn(&p, &spec, &known, &known);
    // The project's own roster: agy implements (a seat the builtin does not lead with).
    let mut roster = Roster::default();
    roster.plan = vec![Seat { agent: "claude".into(), model: Some("opus".into()), ..Seat::default() }];
    roster.implement = vec![Seat { agent: "agy".into(), effort: Some("low".into()), ..Seat::default() }, Seat { agent: "codex".into(), ..Seat::default() }];
    d.priorities.lock().set_project_roster("proj", Some(Some(roster)), None).unwrap();
    let picked = plan(json!({"role": "implement", "task": "t"})).unwrap();
    assert_eq!(picked.agent, "agy");
    assert_eq!(picked.model_args, vec!["--effort".to_string(), "low".into()], "the seat's effort follows the pick");
    // The first implement seat limited: the pick falls to the next.
    d.agent_limits.lock().set("agy", None, now_millis());
    let picked = plan(json!({"role": "implement", "task": "t"})).unwrap();
    assert_eq!(picked.agent, "codex");
    // All of them limited: no seat is available, and the reasons say why.
    d.agent_limits.lock().set("codex", None, now_millis());
    let err = plan(json!({"role": "implement", "task": "t"})).err().unwrap().to_string();
    assert!(err.contains("no implement seat is available:"), "{err}");
    assert!(err.contains("is limited until"), "{err}");
    // A review prefers another agent than the implement pick's when the list is not the project's own.
    d.priorities.lock().set_project_roster("proj", Some(None), None).unwrap();
    let review = plan(json!({"role": "review", "task": "t"})).unwrap();
    assert_eq!(review.agent, "claude", "implement is limited to codex here, and the builtin review list leads with claude anyway");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn roster_only_refuses_an_agent_off_the_roster_and_research_is_a_role() {
    use crate::resource_policy::{Roster, Seat};
    let (d, dir) = daemon("sub-roster-only");
    let (lead, _) = add(&d, 1, "lead", "claude", None);
    lead.spec.lock().project_id = Some("proj".into());
    let spec = lead.spec.lock().clone();
    let known = ["claude", "codex", "agy", "gemini"];
    let plan = |p: Value| d.parse_spawn(&p, &spec, &known, &known);
    let mut roster = Roster::default();
    roster.implement = vec![Seat { agent: "codex".into(), ..Seat::default() }];
    d.priorities.lock().set_project_roster("proj", Some(Some(roster)), Some(true)).unwrap();
    // A named agent on the roster is fine; one off it is refused, only while roster_only holds.
    assert_eq!(plan(json!({"role": "implement", "agent": "codex", "task": "t"})).unwrap().agent, "codex");
    let err = plan(json!({"role": "implement", "agent": "gemini", "task": "t"})).err().unwrap().to_string();
    assert!(err.contains("gemini is not on this project's implement roster"), "{err}");
    assert!(plan(json!({"agent": "gemini", "task": "t"})).is_ok(), "without a role the roster does not bind");
    d.priorities.lock().set_project_roster("proj", None, Some(false)).unwrap();
    assert!(plan(json!({"role": "implement", "agent": "gemini", "task": "t"})).is_ok());
    // Research is a role of its own.
    assert_eq!(plan(json!({"role": "research", "task": "t"})).unwrap().role, Some(crate::resource_policy::Role::Research));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn effort_args_are_codexs_and_agys_only() {
    assert_eq!(subs::effort_args("codex", "high").unwrap(), vec!["-c".to_string(), "model_reasoning_effort=high".to_string()]);
    assert_eq!(subs::effort_args("agy", "max").unwrap(), vec!["--effort".to_string(), "max".to_string()]);
    assert!(subs::effort_args("claude", "high").unwrap_err().contains("claude has no effort setting"));
    assert!(subs::effort_args("codex", "max").is_err());
    // An explicit effort wins over the seat's.
    let (d, dir) = daemon("sub-effort");
    let (lead, _) = add(&d, 1, "lead", "claude", None);
    lead.spec.lock().project_id = Some("proj".into());
    let spec = lead.spec.lock().clone();
    let known = ["codex"];
    let plan = |p: Value| d.parse_spawn(&p, &spec, &known, &known);
    let mut roster = crate::resource_policy::Roster::default();
    roster.implement = vec![crate::resource_policy::Seat { agent: "codex".into(), effort: Some("low".into()), ..Default::default() }];
    d.priorities.lock().set_project_roster("proj", Some(Some(roster)), None).unwrap();
    let picked = plan(json!({"role": "implement", "effort": "xhigh", "task": "t"})).unwrap();
    assert!(picked.model_args.iter().any(|a| a == "model_reasoning_effort=xhigh"), "{:?}", picked.model_args);
    // A seat's effort on an agent that has none is a save-time error, so spawn never sees one.
    let _ = std::fs::remove_dir_all(dir);
}


#[test]
fn a_project_whose_budget_is_spent_opens_no_sub_session() {
    use crate::resource_policy::Budget;
    let (d, dir) = daemon("sub-budget");
    let (lead, _) = add(&d, 1, "lead", "claude", None);
    lead.spec.lock().project_id = Some("proj".into());
    let file = dir.join("t.jsonl");
    let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    let line = format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"m","model":"claude-sonnet-4-6","usage":{{"input_tokens":100000,"output_tokens":10000}}}}}}"#);
    std::fs::write(&file, format!("{line}\n")).unwrap();
    assert!(d.usage.read(kelpie_proto::usage::UsageAgent::Claude, &file, "lead", "proj"));
    d.priorities.lock().set_project_spend("proj", Some(Some(Budget { day_usd: Some(0.01), ..Default::default() })), None).unwrap();
    let err = call(&d, "sub.spawn", json!({"session_id": "lead", "agent": "codex", "task": "t"})).err().unwrap().to_string();
    assert!(err.contains("usage budget (today's $0.01) is spent"), "{err}");
    let got = call(&d, "usage.get", json!({"project": "proj"})).unwrap();
    assert_eq!(got["projects"]["proj"]["standing"]["level"], "over");
    assert!(got["sessions"]["lead"]["usd"].as_f64().unwrap() > 0.0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_review_that_reports_failure_sends_its_findings_back_and_its_old_sessions_close() {
    let (d, dir) = daemon("run-review");
    add(&d, 1, "impl-s", "codex", None);
    add(&d, 2, "review-s", "claude", None);
    let task = |id: &str, deps: &[&str], reviews: Option<&str>| crate::runs::NewTask {
        id: Some(id.into()), title: id.into(), prompt: format!("do {id}"), kind: None, args: vec![], env: Default::default(),
        deps: deps.iter().map(|s| s.to_string()).collect(), approve: false, worktree: false, host: None, reviews: reviews.map(str::to_string), role: None, model: None,
    };
    let new = crate::runs::NewRun { name: "R".into(), objective: "o".into(), cwd: dir.to_string_lossy().into_owned(), project_id: None, tasks: vec![task("impl", &[], None), task("review", &["impl"], Some("impl"))], idle_done_secs: None, materialize: None, report_required: None, };
    let mut run = crate::runs::build_run(new, "run1".into(), 0).unwrap();
    run.tasks[0].status = TaskStatus::Done;
    run.tasks[0].session_id = Some("impl-s".into());
    run.tasks[1].status = TaskStatus::Running;
    run.tasks[1].session_id = Some("review-s".into());
    d.runs.lock().list.push(run);
    // As the review's agent reports it.
    call(&d, "run.report", json!({"session_id": "review-s", "status": "failed", "summary": "1. the parser drops the last line"})).unwrap();
    let (actions, _) = d.runs.lock().step(now_millis(), |_| None);
    let run = d.runs.lock().get("run1").unwrap().clone();
    assert!(run.tasks[0].prompt.contains("the parser drops the last line"), "the findings went back");
    assert!(run.tasks[1].revised && run.tasks[1].status == TaskStatus::Pending);
    let closes: Vec<String> = actions.iter().filter_map(|a| match a { crate::runs::Action::Close { session } => Some(session.clone()), _ => None }).collect();
    assert_eq!(closes, vec!["impl-s".to_string(), "review-s".to_string()]);
    // Closing them returns (no lock is held twice) and they are gone.
    for id in &closes {
        d.close_by_id(id);
    }
    assert!(d.by_id("impl-s").is_none() && d.by_id("review-s").is_none());
    let _ = std::fs::remove_dir_all(dir);
}


#[test]
fn a_report_of_another_dispatch_is_mailed_prefixed_and_changes_nothing() {
    let (d, dir) = daemon("sub-stale-dispatch");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    child.spec.lock().dispatch_id = Some("d-current01".into());
    let out = d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "old result", "dispatch_id": "d-stale999"})).unwrap();
    assert_eq!(out["earlier_attempt"], true, "{out}");
    // Mailed to the parent, prefixed; the row and the outcomes are untouched.
    let peek = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    assert_eq!(peek["mails"][0]["text"].as_str().unwrap(), "(earlier attempt d-stale999) old result");
    assert!(child.spec.lock().report.is_none(), "no row for an earlier attempt");
    assert!(d.subs.stats.by_agent().iter().all(|a| a.count == 0), "no outcome");
    // The session's own dispatch reports as before, without the prefix.
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "real", "dispatch_id": "d-current01"})).unwrap();
    let peek = d.sub_rpc("sub.inbox", &json!({"session_id": "p"})).unwrap();
    let texts: Vec<&str> = peek["mails"].as_array().unwrap().iter().filter_map(|m| m["text"].as_str()).collect();
    assert!(texts.contains(&"real"), "{texts:?}");
    assert!(child.spec.lock().report.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_second_done_of_the_same_dispatch_records_one_outcome() {
    let (d, dir) = daemon("sub-outcome-once");
    add(&d, 1, "p", "claude", None);
    let (child, _) = add(&d, 2, "c", "codex", Some(("p", 1)));
    child.spec.lock().dispatch_id = Some("d-current01".into());
    for _ in 0..2 {
        d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "x", "dispatch_id": "d-current01"})).unwrap();
    }
    let outcomes: usize = d.subs.stats.by_agent().iter().map(|a| a.count).sum();
    assert_eq!(outcomes, 1, "one outcome per dispatch");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_progress_report_is_mail_that_may_wait() {
    let (d, dir) = daemon("sub-progress-wait");
    add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "progress", "summary": "halfway"})).unwrap();
    assert!(d.subs.mail.lock().all_may_wait("p"), "progress mail waits for the parent to work again rather than wake it cache-cold");
    // Other reports still go at once.
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "blocked", "summary": "stuck"})).unwrap();
    assert!(!d.subs.mail.lock().all_may_wait("p"), "a blocked report is not held back");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_spawned_child_works_under_a_dispatch_of_its_own() {
    let (d, dir) = daemon("sub-spawn-dispatch");
    add(&d, 1, "p", "claude", None);
    // What spawn_child hands create_inner: a dispatch id the session keeps and breathes.
    let spec = crate::session::SessionSpec { dispatch_id: Some(crate::runs::new_dispatch_id()), ..Default::default() };
    assert!(spec.dispatch_id.as_deref().is_some_and(|x| x.starts_with("d-")));
    // It survives the spec's serialization, the way the role does not have to.
    let round: crate::session::SessionSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
    assert_eq!(round.dispatch_id, spec.dispatch_id);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_board_built_run_tasks_end_records_its_role_model_project_and_review_rounds() {
    let (d, dir) = daemon("run-task-outcome");
    let (session, _) = add(&d, 1, "s1", "claude", None);
    // The run the board's template builds: an implement task with a review sent back once.
    let task = |id: &str, deps: &[&str], reviews: Option<&str>, role: Option<&str>, model: Option<&str>| crate::runs::NewTask {
        id: Some(id.into()), title: id.into(), prompt: "p".into(), kind: Some("claude".into()), args: vec![], env: Default::default(),
        deps: deps.iter().map(|s| s.to_string()).collect(), approve: false, worktree: false, host: None, reviews: reviews.map(str::to_string),
        role: role.map(str::to_string), model: model.map(str::to_string),
    };
    let new = crate::runs::NewRun {
        name: "R".into(), objective: "o".into(), cwd: "C:/tmp/proj".into(), project_id: Some("web".into()),
        tasks: vec![task("implement", &[], None, Some("implement"), Some("opus")), task("review", &["implement"], Some("implement"), Some("review"), None)],
        idle_done_secs: None, materialize: None,
     report_required: None, };
    let mut run = crate::runs::build_run(new, "run1".into(), 0).unwrap();
    run.project_id = Some("web".into());
    run.tasks[0].status = crate::runs::TaskStatus::Done;
    run.tasks[0].session_id = Some("s1".into());
    run.tasks[1].revised = true;
    d.runs.lock().list.push(run.clone());
    d.record_run_task_outcome(&session.spec.lock().clone(), "done", &run, &run.tasks[0].clone());
    let costs = d.subs.stats.costs(None);
    assert_eq!(costs.len(), 1);
    let c = &costs[0];
    assert_eq!(c.role.as_deref(), Some("implement"));
    assert_eq!(c.model.as_deref(), Some("opus"));
    assert_eq!(c.median_review_rounds, Some(1.0), "the review sent it back once");
    let project_costs = d.subs.stats.costs(Some("web"));
    assert_eq!(project_costs.len(), 1, "the run's project_id is the outcome's project");
    assert!(d.subs.stats.costs(Some("other")).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_roster_answer_carries_each_seats_costs_and_a_hint() {
    let (d, dir) = daemon("roster-costs");
    // Evidence: the builtin implement pick (codex) is expensive here, claude does the same role cheaper without failing more.
    for i in 0..12 {
        d.subs.stats.record(
            &format!("c{i}"), "codex", "done", true, Some(5.0),
            crate::sub_stats::Spent { role: Some("implement".into()), model: None, tokens: Some(1000), usd: Some(1.10), project: Some("web".into()), review_rounds: None },
        );
        d.subs.stats.record(
            &format!("p{i}"), "claude", "done", true, Some(5.0),
            crate::sub_stats::Spent { role: Some("implement".into()), model: None, tokens: Some(1000), usd: Some(0.30), project: Some("web".into()), review_rounds: None },
        );
    }
    // The installed list is given, not the machine's: the builtin implement pick is codex, and claude is the
    // cheaper seat the hint names.
    let answer = d.roster_json_with("web", &["claude", "codex"]);
    let costs = answer["costs"]["implement"].as_array().expect("costs per role");
    assert!(costs.iter().any(|c| c["agent"] == "claude"), "{costs:?}");
    assert!(costs.iter().any(|c| c["agent"] == "codex"), "{costs:?}");
    let hints = answer["hints"]["implement"].as_array().expect("a hint");
    assert!(hints[0].as_str().unwrap().to_lowercase().contains("claude"), "{}", hints[0]);
    let _ = std::fs::remove_dir_all(dir);
}

/// Sessions sent one brief by `/goal`, which Claude Code gives no title: each is named by its own work, the name agents see is the
/// name the row shows, and another conversation in the session starts over.
#[test]
fn sessions_without_a_title_are_named_by_their_first_prompt() {
    let (d, dir) = daemon("task-hook");
    let start = |handle: u32, conv: &str, folder: &str| {
        let (s, _typed) = add(&d, handle, &format!("s{handle}"), "claude", None);
        s.spec.lock().name = None;
        s.ingest("\x1b]0;✳ Claude Code\x07".as_bytes());
        let brief = format!("<command-name>/goal</command-name><command-args>Make one long film for the channel. Folder: `items/{folder}`.</command-args>");
        std::fs::write(dir.join(format!("{conv}.jsonl")), json!({"type": "user", "message": {"content": brief}}).to_string() + "\n").unwrap();
        s
    };
    let hook = |id: &str, conv: &str, event: &str, prompt: Option<&str>| {
        let path = dir.join(format!("{conv}.jsonl"));
        d.hook(&json!({"session_id": id, "agent": "claude", "payload": {"hook_event_name": event, "session_id": conv, "transcript_path": path, "prompt": prompt}})).unwrap();
    };
    let (a, b) = (start(1, "conv-a", "261224-steel-tube"), start(2, "conv-b", "261224-red-ring"));
    hook("s1", "conv-a", "PreToolUse", None);
    assert!(a.info().spec.task.unwrap().starts_with("Make one long film"), "alone, the prompt itself");
    hook("s2", "conv-b", "PreToolUse", None);
    assert_eq!((a.info().spec.task.as_deref(), b.info().spec.task.as_deref()), (Some("steel-tube"), Some("red-ring")));
    let tag = d.session_tag(&a.info());
    assert!(tag.contains("steel-tube") && tag.contains("#1"), "{tag}");

    // Later prompts say what it is on and never rename it; mail from another session is not the person's.
    hook("s1", "conv-a", "UserPromptSubmit", Some("Now draw the cover"));
    hook("s1", "conv-a", "UserPromptSubmit", Some("[Kelpie] 1 message from another session (not from the user)"));
    assert_eq!((a.info().spec.task.as_deref(), a.info().doing.as_deref()), (Some("steel-tube"), Some("Now draw the cover")));

    // `/clear`: another conversation.
    hook("s1", "conv-c", "SessionStart", None);
    assert_eq!((a.info().spec.task, a.info().doing), (None, None));
    hook("s1", "conv-c", "UserPromptSubmit", Some("Clean up drive D"));
    assert_eq!(a.info().spec.task.as_deref(), Some("Clean up drive D"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Claude session whose hook waits is woken through it: a draft and a scrolled-up view do not hold it back, nothing is typed.
#[test]
fn a_waiting_claude_hook_gets_the_mail_and_nothing_is_typed() {
    let (d, dir) = daemon("sub-silent");
    let (parent, typed) = add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    fake::typed_draft(&parent, Duration::from_secs(1), None);
    let hook = |payload: Value| d.hook(&json!({"session_id": "p", "agent": "claude", "verified": true, "payload": payload})).unwrap();
    let wait = |n: u64| {
        let (tx, rx) = crate::session::client_channel();
        assert!(d.dispatch(n, &tx, &json!(7), "sub.mail_wait", json!({"session_id": "p"})).unwrap().is_none(), "answered later");
        rx
    };
    let mut first = wait(50);
    let mut second = wait(51);
    assert_eq!(decoded(&mut first)[0]["result"], json!({}), "a later turn's hook takes the place of the earlier");
    d.sub_rpc("sub.report", &json!({"session_id": "c", "status": "done", "summary": "all green"})).unwrap();
    d.deliver_mail();
    assert!(decoded(&mut second).is_empty(), "a hook that only just waits is not answered yet");
    d.subs.silent.lock().min_wait = Duration::ZERO;
    d.deliver_mail();
    let got = decoded(&mut second);
    assert!(got[0]["result"]["text"].as_str().unwrap().contains("done: all green"), "{got:?}");
    assert!(!d.subs.mail.lock().recipients().is_empty(), "kept until the session began a turn with it");
    // The turn it begins leaves the draft a draft, and the mail is delivered.
    hook(json!({"hook_event_name": "UserPromptSubmit", "prompt": "<task-notification>\n<summary>x"}));
    d.deliver_mail();
    assert!(d.subs.mail.lock().recipients().is_empty());
    hook(json!({"hook_event_name": "Stop"}));
    assert!(parent.type_mail_when_idle("x", Duration::ZERO).is_none(), "an Enter would send the draft");
    // More mail before the next hook is there waits for it instead of being typed.
    d.sub_rpc("sub.message", &json!({"session_id": "c", "to": "p", "text": "one more"})).unwrap();
    d.deliver_mail();
    assert!(typed.writes().is_empty(), "nothing was typed");
    let mut third = wait(52);
    d.deliver_mail();
    assert!(decoded(&mut third)[0]["result"]["text"].as_str().unwrap().contains("one more"));
    // A session that ends lets its hook go.
    let mut fourth = wait(53);
    fake::stop(&parent);
    d.deliver_mail();
    assert_eq!(decoded(&mut fourth)[0]["result"], json!({}));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_long_message_or_report_is_refused_with_what_to_do_instead() {
    let (d, dir) = daemon("sub-long");
    add(&d, 1, "p", "claude", None);
    add(&d, 2, "c", "codex", Some(("p", 1)));
    let long = "x".repeat(crate::subs::MAX_SENT_TEXT + 1);
    for (method, params) in [("sub.report", json!({"session_id": "c", "status": "done", "summary": long})), ("sub.message", json!({"session_id": "c", "to": "p", "text": long}))] {
        let e = d.sub_rpc(method, &params).unwrap_err().to_string();
        assert!(e.contains("2001 characters") && e.contains("name a file"), "{e}");
    }
    assert!(d.subs.mail.lock().is_empty());
    d.sub_rpc("sub.message", &json!({"to": "p", "text": long})).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
