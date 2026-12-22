//! A session the usage limit stops gets its "continue" timer from the daemon itself, when the setting is on.
use super::*;
use crate::session::fake;

fn daemon(name: &str) -> (Arc<Daemon>, PathBuf) {
    let dir = std::env::temp_dir().join(format!("kelpie-{name}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    (Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new()), dir)
}

fn call(d: &Arc<Daemon>, method: &str, params: Value) -> Result<Value> {
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(1, &tx, &json!(1), method, params).map(|v| v.expect("answered at once"))
}

/// What Claude Code prints when the limit stops it, for a reset two hours from now (local clock, as it prints it).
fn limit_text() -> (String, u64) {
    let at = chrono::Local::now() + chrono::Duration::hours(2);
    let text = format!("You've hit your 5-hour limit · resets {} (Asia/Ho_Chi_Minh)", at.format("%-I:%M%P"));
    (text, at.timestamp_millis() as u64)
}

/// A Claude terminal session that runs a turn and stops on the usage limit (its hooks, as Claude Code reports them).
fn limited_terminal(d: &Daemon, id: &str) -> Arc<Session> {
    let (session, _typed) = fake::running(1, id, "claude");
    d.insert_for_test(Entry::Term(session.clone()));
    let hook = |payload: Value| d.hook(&json!({"session_id": id, "agent": "claude", "payload": payload})).unwrap();
    hook(json!({"hook_event_name": "UserPromptSubmit", "session_id": "conv-1"}));
    hook(json!({"hook_event_name": "StopFailure", "session_id": "conv-1", "error": "rate_limit", "last_assistant_message": limit_text().0}));
    session
}

#[test]
fn a_terminal_stopped_by_the_limit_gets_a_timer_at_the_time_its_message_names() {
    let (d, dir) = daemon("auto-continue-term");
    let session = limited_terminal(&d, "t1");
    assert!(session.info().limited);
    let timers = d.scheduled.list();
    assert_eq!(timers.len(), 1, "{timers:?}");
    let item = &timers[0];
    assert_eq!((item.session.as_str(), item.source.as_str(), item.agent_session_id.as_deref()), ("t1", "message", Some("conv-1")));
    assert_eq!((item.generation, item.turn), (session.generation(), session.turn_seq()));
    // To the minute the message names, plus the margin.
    let reset = limit_text().1;
    assert!(item.fire_at > reset - 61_000 && item.fire_at <= reset + crate::scheduled_input::RESET_MARGIN_MS, "{} vs {reset}", item.fire_at);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_limit_either_path_reports_marks_the_agent_limited_for_the_roster() {
    let (d, dir) = daemon("limits-registry");
    assert_eq!(d.agent_limited_until("claude"), None);
    limited_terminal(&d, "t1");
    // The terminal's hook named a reset two hours on: the registry holds about that.
    let until = d.agent_limited_until("claude").expect("the hook's limit is registered");
    let reset = limit_text().1;
    assert!((until as i64 - reset as i64).abs() < 120_000, "{until} vs {reset}");
    let _ = std::fs::remove_dir_all(dir);
    // And a chat's limit line registers it too (a daemon of its own, so the terminal's entry does not cover it).
    let (d2, dir2) = daemon("limits-registry-chat");
    let (chat, _stdin) = limited_chat(&d2, limit_text().1);
    d2.chat_limit(&chat);
    assert!(d2.agent_limited_until("claude").is_some(), "the chat's limit is registered");
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn with_the_setting_off_nothing_is_set_and_the_choice_survives_a_restart() {
    let (d, dir) = daemon("auto-continue-off");
    assert_eq!(call(&d, "daemon.policy", json!({})).unwrap()["auto_continue"], true, "on by default");
    let set = call(&d, "daemon.set_policy", json!({"auto_continue": false})).unwrap();
    assert_eq!(set["auto_continue"], false);
    let session = limited_terminal(&d, "t1");
    assert!(session.info().limited, "the banner still shows");
    assert!(d.scheduled.list().is_empty(), "no timer: the person decides");
    let again = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
    assert_eq!(call(&again, "daemon.policy", json!({})).unwrap()["auto_continue"], false, "kept in policy.json");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_limit_message_without_a_time_sets_nothing() {
    let (d, dir) = daemon("auto-continue-no-time");
    let (session, _typed) = fake::running(1, "t1", "claude");
    d.insert_for_test(Entry::Term(session.clone()));
    let hook = |payload: Value| d.hook(&json!({"session_id": "t1", "agent": "claude", "payload": payload})).unwrap();
    hook(json!({"hook_event_name": "UserPromptSubmit"}));
    hook(json!({"hook_event_name": "StopFailure", "error": "rate_limit", "last_assistant_message": "You've hit your limit"}));
    assert!(session.info().limited);
    assert!(d.scheduled.list().is_empty(), "never set on a guess (the app's usage meter may fill it in)");
    let _ = std::fs::remove_dir_all(dir);
}

/// A Claude chat whose turn ends on the usage limit, as `claude -p --output-format stream-json` prints it.
fn limited_chat(d: &Daemon, reset_ms: u64) -> (Arc<ChatSession>, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
    let chat = ChatSession::new(2, SessionSpec { id: "c1".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
    let stdin = chat.live_for_test();
    d.insert_for_test(Entry::Chat(chat.clone()));
    chat.ingest_for_test(json!({"type": "system", "subtype": "init", "session_id": "conv-c"}).to_string());
    chat.ingest_for_test(json!({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": reset_ms / 1000, "rateLimitType": "five_hour"}, "session_id": "conv-c"}).to_string());
    chat.ingest_for_test(
        json!({"type": "assistant", "error": "rate_limit", "session_id": "conv-c", "message": {"model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": limit_text().0}]}}).to_string(),
    );
    chat.ingest_for_test(json!({"type": "result", "subtype": "success", "is_error": true, "result": limit_text().0, "session_id": "conv-c"}).to_string());
    (chat, stdin)
}

fn written_turns(stdin: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(bytes) = stdin.try_recv() {
        out.extend(bytes.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice::<Value>(l).ok()));
    }
    out
}

#[test]
fn a_chat_stopped_by_the_limit_is_continued_through_its_queue_once() {
    let (d, dir) = daemon("auto-continue-chat");
    let reset = limit_text().1;
    let (chat, mut stdin) = limited_chat(&d, reset);
    assert!(chat.info().limited && chat.info().failed);
    d.chat_limit(&chat);
    d.chat_limit(&chat);
    let timers = d.scheduled.list();
    assert_eq!(timers.len(), 1, "{timers:?}");
    assert_eq!((timers[0].source.as_str(), timers[0].agent_session_id.as_deref()), ("message", Some("conv-c")));
    // The event's own reset, to the second.
    assert_eq!(timers[0].fire_at, reset / 1000 * 1000 + crate::scheduled_input::RESET_MARGIN_MS);
    d.fire_scheduled(timers[0].clone());
    let turns = written_turns(&mut stdin);
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0]["type"], "user");
    assert_eq!(turns[0].pointer("/message/content").map(|c| c.to_string().contains("continue")), Some(true), "{}", turns[0]);
    assert!(!chat.info().limited, "a message went: the limit is over as far as Kelpie can tell");
    // A second firing of the same timer finds the turn moved on.
    d.fire_scheduled(timers[0].clone());
    assert!(written_turns(&mut stdin).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_chat_the_person_wrote_to_or_that_moved_on_is_never_continued() {
    let (d, dir) = daemon("auto-continue-chat-guards");
    let (chat, mut stdin) = limited_chat(&d, limit_text().1);
    let limit = chat.limited_now().expect("limited");
    // The person sends something first.
    chat.input(format!("{}\n", json!({"type": "user", "message": {"role": "user", "content": "hello"}})).into_bytes());
    let _ = written_turns(&mut stdin);
    assert!(!chat.info().limited);
    assert_eq!(chat.continue_if_limited(&limit, "continue"), Err(crate::session::Refused::InputSince));
    assert!(written_turns(&mut stdin).is_empty());
    // Another conversation, or another run of the process.
    let (chat, mut stdin) = limited_chat(&d, limit_text().1);
    let limit = chat.limited_now().unwrap();
    let other = crate::chat::ChatLimit { conversation: Some("conv-other".into()), ..limit.clone() };
    assert_eq!(chat.continue_if_limited(&other, "continue"), Err(crate::session::Refused::Conversation));
    let older = crate::chat::ChatLimit { run: limit.run + 1, ..limit.clone() };
    assert_eq!(chat.continue_if_limited(&older, "continue"), Err(crate::session::Refused::Restarted));
    assert!(written_turns(&mut stdin).is_empty());
    // The setting off: the chat shows the banner, and nothing is set.
    call(&d, "daemon.set_policy", json!({"auto_continue": false})).unwrap();
    let (chat, _stdin) = limited_chat(&d, limit_text().1);
    d.chat_limit(&chat);
    assert!(chat.info().limited && d.scheduled.list().is_empty());
    // The person sets one from the banner instead.
    call(&d, "session.schedule_continue", json!({"handle": 2, "at": now_millis() + 60_000, "source": "meter"})).unwrap();
    assert_eq!(d.scheduled.list().len(), 1);
    assert!(call(&d, "session.schedule_continue", json!({"handle": 2, "at": now_millis() + 60_000, "source": "message"})).is_err(), "only the daemon reads the message");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_cancel_sticks_for_that_stop_and_turning_the_setting_off_drops_what_kelpie_set() {
    let (d, dir) = daemon("auto-continue-cancel");
    let session = limited_terminal(&d, "t1");
    let handle = session.handle;
    assert_eq!(d.scheduled.list().len(), 1);
    assert_eq!(call(&d, "session.cancel_scheduled", json!({"handle": handle})).unwrap(), true);
    // The window comes back and its banner would fill in the meter's time by itself, or the agent reports the same stop again.
    let soon = now_millis() + 60_000;
    assert!(call(&d, "session.schedule_continue", json!({"handle": handle, "at": soon, "source": "meter-auto"})).is_err(), "cancelled for this stop");
    d.hook(&json!({"session_id": "t1", "agent": "claude", "payload": {"hook_event_name": "StopFailure", "session_id": "conv-1", "error": "rate_limit", "last_assistant_message": limit_text().0}})).unwrap();
    assert!(d.scheduled.list().is_empty(), "a repeated report does not set it again");
    // The person may still set one.
    call(&d, "session.schedule_continue", json!({"handle": handle, "at": soon, "source": "meter"})).unwrap();
    assert_eq!(d.scheduled.list()[0].source, "meter");
    // Turning the setting off drops only what Kelpie set by itself, and the banner's fill-in is refused.
    let (other, _typed) = fake::running(2, "t2", "claude");
    d.insert_for_test(Entry::Term(other.clone()));
    let hook = |payload: Value| d.hook(&json!({"session_id": "t2", "agent": "claude", "payload": payload})).unwrap();
    hook(json!({"hook_event_name": "UserPromptSubmit"}));
    hook(json!({"hook_event_name": "StopFailure", "error": "rate_limit", "last_assistant_message": limit_text().0}));
    assert_eq!(d.scheduled.list().len(), 2);
    call(&d, "daemon.set_policy", json!({"auto_continue": false})).unwrap();
    let left = d.scheduled.list();
    assert_eq!((left.len(), left[0].session.as_str()), (1, "t1"), "{left:?}");
    assert!(call(&d, "session.schedule_continue", json!({"handle": 2, "at": soon, "source": "meter-auto"})).is_err(), "off: nothing by itself");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn codex_and_agy_terminals_detect_screen_limits_and_type_continue() {
    let (d, dir) = daemon("auto-continue-codex-agy-term");
    let at = chrono::Local::now() + chrono::Duration::hours(2);
    let codex_msg = format!(
        "\r\n■ You've hit your usage limit. Try again at {}.\r\n",
        at.format("%b %-d, %Y %-I:%M %p")
    );

    // 1. Codex terminal: user submits prompt -> TUI prints "You've hit your usage limit. Try again at ..."
    let (codex, codex_typed) = fake::running(10, "codex-t", "codex");
    d.insert_for_test(Entry::Term(codex.clone()));
    codex.input(b"implement feature\r".to_vec());
    let _ = codex_typed.writes();
    codex.ingest(codex_msg.as_bytes());
    let _ = codex.tick(Instant::now() + Duration::from_secs(3));
    d.term_limit(&codex);
    assert!(codex.info().limited, "codex screen limit must mark session limited");
    let timers = d.scheduled.list();
    assert_eq!(timers.len(), 1, "{timers:?}");
    assert_eq!(timers[0].session, "codex-t");
    codex
        .continue_if_limited(timers[0].generation, timers[0].agent_session_id.as_deref(), timers[0].turn, b"continue".to_vec())
        .expect("codex continue_if_limited must succeed after on_submit");
    assert_eq!(codex_typed.writes(), vec![b"continue".to_vec()]);

    // 2. Antigravity (`agy`) terminal: user submits prompt -> TUI prints "You have exhausted your quota on this model."
    let (agy, agy_typed) = fake::running(11, "agy-t", "agy");
    d.insert_for_test(Entry::Term(agy.clone()));
    agy.input(b"refactor module\r".to_vec());
    let _ = agy_typed.writes();
    agy.ingest(b"\r\nError: You have exhausted your quota on this model.\r\n");
    let _ = agy.tick(Instant::now() + Duration::from_secs(3));
    d.term_limit(&agy);
    assert!(agy.info().limited, "agy screen limit must mark session limited");
    let meter_reset = now_millis() + 120_000;
    call(&d, "session.schedule_continue", json!({"handle": 11, "at": meter_reset, "source": "meter-auto"})).unwrap();
    let agy_timer = d.scheduled.list().into_iter().find(|t| t.session == "agy-t").expect("agy meter-auto timer");
    agy.continue_if_limited(agy_timer.generation, agy_timer.agent_session_id.as_deref(), agy_timer.turn, b"continue".to_vec())
        .expect("agy continue_if_limited must succeed");
    assert_eq!(agy_typed.writes(), vec![b"continue".to_vec()]);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn codex_and_agy_chats_detect_jsonrpc_limits_and_send_continue() {
    let (d, dir) = daemon("auto-continue-codex-agy-chat");
    let at = chrono::Local::now() + chrono::Duration::hours(2);
    let codex_err = format!("You've hit your usage limit. Try again at {}.", at.format("%b %-d, %Y %-I:%M %p"));

    // 1. Codex `app-server` chat
    let codex_chat = ChatSession::new(20, SessionSpec { id: "codex-c".into(), kind: "codex".into(), cwd: ".".into(), ..Default::default() });
    let mut codex_stdin = codex_chat.live_for_test();
    d.insert_for_test(Entry::Chat(codex_chat.clone()));
    codex_chat.ingest_for_test(json!({"method": "thread/started", "params": {"thread": {"id": "thr-123"}}}).to_string());
    codex_chat.input(format!("{}\n", json!({"jsonrpc": "2.0", "id": "kelpie-turn-1", "method": "turn/start", "params": {"threadId": "thr-123", "input": [{"type": "text", "text": "hi"}]}})).into_bytes());
    let _ = written_turns(&mut codex_stdin);
    codex_chat.ingest_for_test(
        json!({"method": "turn/completed", "params": {"turn": {"status": "failed", "error": {"message": codex_err}}}}).to_string(),
    );
    assert!(codex_chat.info().limited && codex_chat.info().failed);
    d.chat_limit(&codex_chat);
    let codex_timer = d.scheduled.list().into_iter().find(|t| t.session == "codex-c").expect("codex chat timer");
    assert_eq!(codex_timer.agent_session_id.as_deref(), Some("thr-123"));
    d.fire_scheduled(codex_timer);
    let sent_codex = written_turns(&mut codex_stdin);
    assert_eq!(sent_codex.len(), 1, "{sent_codex:?}");
    assert_eq!(sent_codex[0]["method"], "turn/start");
    assert_eq!(sent_codex[0]["params"]["threadId"], "thr-123");
    assert!(sent_codex[0]["params"]["input"].to_string().contains("continue"), "{}", sent_codex[0]);

    // 2. Antigravity (`agy`) ACP chat
    let agy_chat = ChatSession::new(21, SessionSpec { id: "agy-c".into(), kind: "agy".into(), cwd: ".".into(), ..Default::default() });
    let mut agy_stdin = agy_chat.live_for_test();
    d.insert_for_test(Entry::Chat(agy_chat.clone()));
    agy_chat.input(
        format!("{}\n", json!({"jsonrpc": "2.0", "id": "kelpie-prompt-1", "method": "session/prompt", "params": {"sessionId": "acp-sess-9", "prompt": [{"type": "text", "text": "build"}]}})).into_bytes(),
    );
    let _ = written_turns(&mut agy_stdin);
    agy_chat.ingest_for_test(
        json!({"jsonrpc": "2.0", "id": "kelpie-prompt-1", "error": {"code": -32000, "message": "You have exhausted your quota on this model."}}).to_string(),
    );
    assert!(agy_chat.info().limited && agy_chat.info().failed);
    let agy_reset = now_millis() + 120_000;
    call(&d, "session.schedule_continue", json!({"handle": 21, "at": agy_reset, "source": "meter-auto"})).unwrap();
    let agy_timer = d.scheduled.list().into_iter().find(|t| t.session == "agy-c").expect("agy chat timer");
    assert_eq!(agy_timer.agent_session_id.as_deref(), Some("acp-sess-9"));
    d.fire_scheduled(agy_timer);
    let sent_agy = written_turns(&mut agy_stdin);
    assert_eq!(sent_agy.len(), 1, "{sent_agy:?}");
    assert_eq!(sent_agy[0]["method"], "session/prompt");
    assert_eq!(sent_agy[0]["params"]["sessionId"], "acp-sess-9");
    assert!(sent_agy[0]["params"]["prompt"].to_string().contains("continue"), "{}", sent_agy[0]);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn devin_sessions_resolve_exact_lock_slug_by_pid() {
    let (d, dir) = daemon("devin-lock-sync");
    let cli_dir = dir.join("devin-cli");
    let locks = cli_dir.join("session_locks");
    std::fs::create_dir_all(&locks).unwrap();
    std::fs::write(locks.join("sore-august.lock"), "888001\n").unwrap();
    std::fs::write(locks.join("super-button.lock"), "888002\n").unwrap();

    let (s1, _) = fake::running(30, "dev-1", "devin");
    let (s2, _) = fake::running(31, "dev-2", "devin");
    s1.fake_process(888001, None);
    s2.fake_process(888002, None);
    s1.spec.lock().env.insert("KELPIE_DEVIN_CLI_DIR".into(), cli_dir.to_string_lossy().into_owned());
    s2.spec.lock().env.insert("KELPIE_DEVIN_CLI_DIR".into(), cli_dir.to_string_lossy().into_owned());
    d.insert_for_test(Entry::Term(s1.clone()));
    d.insert_for_test(Entry::Term(s2.clone()));

    assert!(d.sync_devin_session_id(&s1, false));
    assert!(d.sync_devin_session_id(&s2, false));
    assert_eq!(s1.spec.lock().agent_session_id.as_deref(), Some("sore-august"));
    assert_eq!(s2.spec.lock().agent_session_id.as_deref(), Some("super-button"));

    let _ = std::fs::remove_dir_all(dir);
}
