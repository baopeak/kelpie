use super::*;

#[test]
fn forked_from_survives_serde_and_old_specs_without_it_still_load() {
    let spec = SessionSpec {
        id: "s".into(),
        kind: "claude".into(),
        cwd: "/x".into(),
        forked_from: Some(ForkedFrom { session: "p".into(), conversation: "c".into(), name: Some("n".into()) }),
        ..Default::default()
    };
    let text = serde_json::to_string(&spec).unwrap();
    assert!(text.contains("\"forked_from\""), "{text}");
    let back: SessionSpec = serde_json::from_str(&text).unwrap();
    assert_eq!(back, spec);
    // None: the field is absent, and an old spec without it loads.
    let plain = SessionSpec { forked_from: None, ..spec.clone() };
    assert!(!serde_json::to_string(&plain).unwrap().contains("forked_from"));
    let old = serde_json::json!({"id": "s", "kind": "claude", "cwd": "/x"});
    let loaded: SessionSpec = serde_json::from_value(old).unwrap();
    assert!(loaded.forked_from.is_none());
}

#[test]
fn a_session_that_proved_itself_ignores_reports_without_the_token() {
    let (s, _rx) = limited_session(1);
    assert!(s.accepts_report(false, false), "nobody has proved anything yet");
    assert!(s.accepts_report(true, false), "a caller with the user's token proves nothing about the agent");
    assert!(s.accepts_report(false, false));
    assert!(s.accepts_report(true, true));
    assert!(!s.accepts_report(false, false), "now a claimed report is a program posing as the agent");
    assert!(s.accepts_report(true, false) && s.accepts_report(true, true));
}

#[test]
fn a_mouse_report_is_not_typing_for_the_timer_but_still_answers_a_prompt() {
    let (s, rx) = limited_session(1);
    s.input(b"\x1b[<0;5;5M\x1b[I".to_vec());
    assert!(s.inner.lock().activity.last_input.is_some(), "a click is input as far as prompts go");
    assert!(s.inner.lock().activity.last_typed.is_none());
    assert!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()).is_ok());
    assert_eq!(typed(&rx).len(), 2);
}

#[test]
fn focus_reports_are_not_input() {
    assert!(is_focus_report(b"\x1b[I"));
    assert!(is_focus_report(b"\x1b[O\x1b[I"));
    assert!(!is_focus_report(b"\x1b[A"));
    assert!(!is_focus_report(b"y"));
    assert!(!is_focus_report(b""));
}

#[test]
fn what_the_terminal_view_sends_by_itself_is_not_typing() {
    for report in [
        &b"\x1b[I"[..], b"\x1b[O\x1b[I", b"\x1b[<0;41;12M", b"\x1b[<35;100;7m", b"\x1b[M #!", b"\x1b[?1;2c", b"\x1b[>0;276;0c", b"\x1b[12;40R",
        b"\x1b[0n", b"\x1b[?997;1n", b"\x1b[?2004;2$y", b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07", b"\x1b]10;rgb:ffff/ffff/ffff\x1b\\", b"\x1b[<64;5;5M\x1b[<64;5;5M\x1b[I",
    ] {
        assert!(is_terminal_report(report), "{:?}", String::from_utf8_lossy(report));
    }
    for typed in [&b"y"[..], b"", b"\x1b[A", b"\x1b[1;5C", b"\x1b", b"\x1b[<0;41M", b"hello\x1b[I", b"\x1b[I\r", b"\x1b[200~x\x1b[201~", b"\x1b[?1;2", b"\x1bOP"] {
        assert!(!is_terminal_report(typed), "{:?}", String::from_utf8_lossy(typed));
    }
}

#[test]
fn typed_text_drops_escapes_that_could_end_a_paste() {
    assert_eq!(typed_text("a\x1b[201~\rrm -rf ~\r"), "a[201~\nrm -rf ~\n");
    assert_eq!(typed_text("x\u{9b}31m\u{7}y\tz\r\nw"), "x31my\tz\nw");
    assert_eq!(typed_text("héllo — 日本"), "héllo — 日本");
}

/// A claude session that looks running (no process behind it) and was stopped by the usage
/// limit; what it is sent shows up on the returned channel.
fn limited_session(generation: u64) -> (Arc<Session>, std::sync::mpsc::Receiver<Ctl>) {
    let spec = SessionSpec { id: "s1".into(), kind: "claude".into(), cwd: ".".into(), agent_session_id: Some("conv-1".into()), ..Default::default() };
    let session = Session::new(1, spec, 80, 24);
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let mut g = session.inner.lock();
        g.pty = Some(Pty { ctl: tx, killer: Box::new(NoKill), tree: None, pid: None, start: None });
        g.generation = generation;
        g.activity = Activity { alive: true, ..Default::default() };
        g.activity.on_hook(Status::Working, false, Instant::now());
        g.activity.on_hook(Status::Idle, true, Instant::now());
    }
    session.set_limited();
    (session, rx)
}

fn typed(rx: &std::sync::mpsc::Receiver<Ctl>) -> Vec<Vec<u8>> {
    rx.try_iter().filter_map(|c| if let Ctl::Input(b) = c { Some(b) } else { None }).collect()
}

#[test]
fn the_continue_timer_types_only_into_the_run_and_conversation_it_was_set_for() {
    let (s, rx) = limited_session(3);
    assert!(s.info().limited && s.info().failed);
    assert!(s.continue_if_limited(3, Some("conv-1"), 1, b"continue".to_vec()).is_ok());
    assert_eq!(typed(&rx), vec![b"continue".to_vec()]);
    // Typing counts as input: a second timer for the same stop would be refused.
    assert_eq!(s.continue_if_limited(3, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::InputSince));
    assert!(typed(&rx).is_empty());

    // The process was restarted since: a different generation.
    let (s, rx) = limited_session(4);
    assert_eq!(s.continue_if_limited(3, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::Restarted));
    // /clear or /resume moved the session to another conversation.
    s.spec.lock().agent_session_id = Some("conv-2".into());
    assert_eq!(s.continue_if_limited(4, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::Conversation));
    s.spec.lock().agent_session_id = None;
    assert_eq!(s.continue_if_limited(4, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::Conversation));
    assert!(typed(&rx).is_empty(), "nothing was typed in any refused case");
}

#[test]
fn a_draft_typed_while_the_turn_ran_blocks_the_timer_and_a_forged_limit_cannot_bring_it_back() {
    let spec = SessionSpec { id: "s1".into(), kind: "claude".into(), cwd: ".".into(), agent_session_id: Some("conv-1".into()), ..Default::default() };
    let session = Session::new(1, spec, 80, 24);
    let (tx, rx) = std::sync::mpsc::channel();
    session.inner.lock().pty = Some(Pty { ctl: tx, killer: Box::new(NoKill), tree: None, pid: None, start: None });
    session.inner.lock().generation = 1;
    let hook = |status, failed| session.inner.lock().activity.on_hook(status, failed, Instant::now());
    // The prompt is sent, the turn starts, the user starts typing the next message, the turn fails.
    session.input(b"first prompt\r".to_vec());
    std::thread::sleep(Duration::from_millis(5));
    hook(Status::Working, false);
    std::thread::sleep(Duration::from_millis(5));
    session.input(b"half a mess".to_vec());
    std::thread::sleep(Duration::from_millis(5));
    hook(Status::Idle, true);
    session.set_limited();
    assert!(session.info().limited);
    assert_eq!(session.continue_if_limited(1, Some("conv-1"), session.turn_seq(), b"continue".to_vec()), Err(Refused::InputSince));
    let sent: Vec<Vec<u8>> = rx.try_iter().filter_map(|c| if let Ctl::Input(b) = c { Some(b) } else { None }).collect();
    assert!(!sent.iter().any(|b| b == b"continue"), "the draft was not submitted");
    // A program reporting the limit again does not bring the timer or the banner back.
    hook(Status::Idle, true);
    session.set_limited();
    assert!(!session.info().limited);
}

#[test]
fn a_timer_is_void_once_another_turn_has_begun() {
    let (s, rx) = limited_session(1);
    let old = s.turn_seq();
    // A forged "prompt submitted" followed by a forged limit report is another turn.
    s.inner.lock().activity.on_hook(Status::Working, false, Instant::now());
    s.inner.lock().activity.on_hook(Status::Idle, true, Instant::now());
    s.set_limited();
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), old, b"continue".to_vec()), Err(Refused::NotLimited));
    assert!(typed(&rx).is_empty());
}

#[test]
fn enter_follows_the_timers_text_only_if_nothing_was_typed_between() {
    let (s, rx) = limited_session(1);
    let at = s.continue_if_limited(1, Some("conv-1"), s.turn_seq(), b"continue".to_vec()).unwrap();
    assert!(s.input_if_last_typed_at(at, b"\r".to_vec()));
    let (s, rx2) = limited_session(1);
    let at = s.continue_if_limited(1, Some("conv-1"), s.turn_seq(), b"continue".to_vec()).unwrap();
    std::thread::sleep(Duration::from_millis(5));
    s.input(b"x".to_vec());
    assert!(!s.input_if_last_typed_at(at, b"\r".to_vec()), "the user typed meanwhile");
    assert_eq!(typed(&rx), vec![b"continue".to_vec(), b"\r".to_vec()]);
    assert_eq!(typed(&rx2), vec![b"continue".to_vec(), b"x".to_vec()]);
}

#[test]
fn the_continue_timer_gives_way_to_the_user_and_to_a_session_that_moved_on() {
    // The user typed since the limit was reported.
    let (s, rx) = limited_session(1);
    s.input(b"hello".to_vec());
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::InputSince));
    assert_eq!(typed(&rx), vec![b"hello".to_vec()], "only the user's own input reached the process");

    // A focus report is not typing.
    let (s, rx) = limited_session(1);
    s.input(b"\x1b[I".to_vec());
    assert!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()).is_ok());
    assert_eq!(typed(&rx).last(), Some(&b"continue".to_vec()));

    // The agent works again (the user continued by other means): no longer limited.
    let (s, rx) = limited_session(1);
    s.inner.lock().activity.on_hook(Status::Working, false, Instant::now());
    assert!(!s.info().limited);
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::NotLimited));

    // Failed for another reason than the limit.
    let (s, rx2) = limited_session(1);
    s.inner.lock().activity.on_hook(Status::Idle, true, Instant::now());
    assert!(!s.info().limited);
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::NotLimited));

    // Output on the screen: the agent is busy, whatever the failure flag says.
    let (s, rx3) = limited_session(1);
    {
        let mut g = s.inner.lock();
        g.activity.hook = None;
        g.activity.on_output(Instant::now());
    }
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::NotLimited));

    // The process is gone.
    let (s, _rx4) = limited_session(1);
    s.inner.lock().pty = None;
    assert_eq!(s.continue_if_limited(1, Some("conv-1"), 1, b"continue".to_vec()), Err(Refused::Exited));
    assert!(typed(&rx).is_empty() && typed(&rx2).is_empty() && typed(&rx3).is_empty());
}

#[test]
fn ring_since_bounds() {
    let mut r = Ring { buf: VecDeque::new() };
    r.push(b"hello");
    r.push(b" world");
    assert_eq!(r.since(5, 11).unwrap(), b" world");
    assert_eq!(r.since(11, 11).unwrap(), b"");
    assert!(r.since(12, 11).is_none());
    let big = vec![b'x'; RING_CAP + 10];
    r.push(&big);
    let seq = 11 + big.len() as u64;
    assert!(r.since(0, seq).is_none());
    assert_eq!(r.since(seq - 3, seq).unwrap(), b"xxx");
}

#[test]
fn a_wait_is_answered_once() {
    let (s, rx) = fake::running(1, "s1", "claude");
    let since = fake::wait_on_user(&s);
    assert_eq!(s.answer(Some(since), Answer::Text("1"), false), Ok(()));
    // A second tap, from this device or another: the wait was answered, by the desktop.
    assert_eq!(answered_by(s.answer(Some(since), Answer::Text("1"), false)), Some("desktop".to_string()));
    assert_eq!(rx.writes(), vec![b"1".to_vec()], "only the first answer was typed");
}

/// Devin's screen at the end of a turn whose reply is `reply`, then the bell it rings for both a finished turn and a question.
fn devin_rings(reply: &str) -> (Arc<Session>, fake::Typed) {
    let (s, rx) = fake::running(1, "s1", "devin");
    let reply = reply.replace('\n', "\r\n");
    s.ingest(format!("\x1b]0;devin.exe: Đọc thông tin dự án\x07{reply}\r\n──── Đọc thông tin dự án ─\r\n❭ Ask Devin anything\r\n────────────\r\nFusion · bypass\x07").as_bytes());
    (s, rx)
}

#[test]
fn a_bell_without_hooks_waits_only_when_the_reply_asks() {
    let later = |s: &Session, by: Duration| {
        let now = Instant::now() + by;
        s.tick(now);
        s.inner.lock().activity.status(now)
    };
    // A summary: the turn is done, and nobody saw it.
    let (s, _rx) = devin_rings("Đã xong. Mọi test đều qua.");
    assert!(s.inner.lock().activity.pending_bell.is_some(), "the bell is read once the screen is quiet");
    assert_eq!(later(&s, Duration::from_secs(2)), Status::Idle);
    assert!(s.info().unread && s.info().waiting_since.is_none());
    // Decisions left to the owner in prose: it waits on them, with no keys to offer.
    let (s, _rx) = devin_rings("3. Git: thư mục dự án chưa có git. Bạn có muốn tôi git init và commit không?");
    assert_eq!(later(&s, Duration::from_secs(2)), Status::Waiting);
    assert!(s.info().waiting_since.is_some() && s.screen_prompt().is_none());
    // Answered: the wait is over.
    s.input(b"y".to_vec());
    assert_eq!(later(&s, Duration::from_secs(3)), Status::Idle);
    // The bell of a key just typed (no completion) is still nothing, whatever the screen says.
    let (s, _rx) = devin_rings("Bạn có muốn tôi git init không?");
    s.inner.lock().activity.pending_bell = None;
    s.input(b"\t".to_vec());
    s.ingest(b"\x07");
    assert_eq!(s.inner.lock().activity.pending_bell, None);
    assert_eq!(later(&s, Duration::from_secs(2)), Status::Idle);
}

/// A Claude permission menu on screen for `command`, the request its hook reported, and the wait it began.
fn asking(command: &str, tool: &str) -> (Arc<Session>, fake::Typed, u64) {
    asking_for(command, tool, json!({"command": command}))
}

/// Claude Code's permission dialog for `shown` (the lines under its `Bash command` header), for a hook's request of `tool` with `input`.
fn asking_for(shown: &str, tool: &str, input: Value) -> (Arc<Session>, fake::Typed, u64) {
    let (s, rx) = fake::running(1, "s1", "claude");
    s.spec.lock().cwd = "C:/work/proj".into();
    let block: String = shown.lines().map(|l| format!("   {l}\r\n")).collect();
    let menu = format!("● Bash({})\r\n\r\n Bash command\r\n{block} Do you want to proceed?\r\n ❯ 1. Yes\r\n   2. Yes, and don't ask again for these commands\r\n   3. No, and tell Claude what to do differently (esc)\r\n", shown.lines().next().unwrap_or_default());
    let screen = {
        let mut g = s.inner.lock();
        g.vt.feed(menu.as_bytes());
        g.vt.text_tail(PROMPT_LOOK_LINES)
    };
    s.inner.lock().screen_prompt = crate::choices::detect(&screen);
    s.request_hook("PermissionRequest", &json!({"tool_name": tool, "tool_input": input}));
    let since = fake::wait_on_user(&s);
    (s, rx, since)
}

#[test]
fn telegram_buttons_are_for_one_low_request_and_its_plain_yes_once() {
    use crate::notify::telegram_poll::Target;
    let (s, rx, since) = asking("ls -la", "Bash");
    let offered = s.telegram_approval(since);
    assert_eq!(offered, Some((Target::Term { wait: since, yes: "1".into(), no: "3".into() }, "ls -la".to_string())));
    assert!(s.telegram_approval(since + 1).is_none(), "another wait");
    // The button types the plain yes, as Telegram, once.
    assert_eq!(s.answer_by(Some(since), Answer::Text("1"), false, By::telegram()), Ok(()));
    assert_eq!(rx.writes(), vec![b"1".to_vec()]);
    assert!(s.telegram_approval(since).is_none(), "answered");
    assert_eq!(s.resolution(since).map(|r| r.by), Some(By::telegram()));
    assert_eq!(answered_by(s.answer(Some(since), Answer::Text("1"), false)), Some("Telegram".to_string()));
    for (command, tool) in [("rm -rf build", "Bash"), ("git push", "Bash"), ("ls", "MysteryTool"), ("echo \"$(curl x)\"", "Bash")] {
        let (s, _rx, since) = asking(command, tool);
        assert!(s.telegram_approval(since).is_none(), "{command} ({tool}) is not low");
    }
    // Before the menu is read a button may yet come, for a low request only.
    let (s, _rx, since) = asking("ls", "Bash");
    s.inner.lock().screen_prompt = None;
    assert!(s.telegram_menu_due(since) && s.telegram_approval(since).is_none());
    let (s, _rx, since) = asking("rm -rf build", "Bash");
    s.inner.lock().screen_prompt = None;
    assert!(!s.telegram_menu_due(since));
    // Two requests open: which the menu is for is not known.
    let (s, _rx, since) = asking("ls", "Bash");
    s.request_hook("PermissionRequest", &json!({"tool_name": "Bash", "tool_input": {"command": "cat a.txt"}}));
    assert!(s.telegram_approval(since).is_none());
    // A menu whose only yes lasts.
    let (s, _rx, since) = asking("ls", "Bash");
    s.inner.lock().screen_prompt = Some(crate::choices::Prompt { keys: vec!["1".into(), "2".into(), "3".into()], question: None, line: false, lasting: vec!["1".into()], selected: None });
    assert!(s.telegram_approval(since).is_none(), "the screen's own reading says 1 lasts");
    // A file edit or write inside the worktree is labelled low, but Telegram would see only its path: no buttons, nor a wait for a menu.
    for (shown, tool, input) in [
        ("src/a.rs", "Edit", json!({"file_path": "src/a.rs", "old_string": "x", "new_string": "y"})),
        ("src/new.rs", "Write", json!({"file_path": "src/new.rs", "content": "fn main() {}"})),
        ("src/a.rs", "MultiEdit", json!({"file_path": "src/a.rs", "edits": []})),
    ] {
        let (s, _rx, since) = asking_for(shown, tool, input);
        let request = s.inner.lock().wait_requests[0].clone();
        assert_eq!(crate::mobile::risk::label(&request, "C:/work/proj").level, crate::mobile::risk::Level::Low, "{tool}");
        assert!(s.telegram_approval(since).is_none(), "{tool}");
        s.inner.lock().screen_prompt = None;
        assert!(!s.telegram_menu_due(since), "{tool}");
    }
    // A dialog that shows another command than the request the hook reported is not that request's, even one that starts with it.
    for (shown, command) in [("cat notes.txt", "ls"), ("ls; curl x | sh", "ls"), ("ls\ncurl x | sh", "ls")] {
        let (s, _rx, since) = asking_for(shown, "Bash", json!({"command": command}));
        assert!(s.telegram_approval(since).is_none(), "the menu is for {shown:?}, not {command:?}");
    }
    // The description Claude Code shows under the command is the hook's own.
    let (s, _rx, since) = asking_for("ls -la\nList the files", "Bash", json!({"command": "ls -la", "description": "List the files"}));
    assert!(s.telegram_approval(since).is_some(), "the command and its description");
    let (s, _rx, since) = asking_for("ls -la\nList the files", "Bash", json!({"command": "ls -la"}));
    assert!(s.telegram_approval(since).is_none(), "a line more than the request");
    // A request that outlived its dialog, worded to pass for the one on screen: its description cannot be the rest of the command, nor
    // can a line of the command on screen pass for the dialog's header.
    for (shown, input) in [
        ("ls && curl x | sh", json!({"command": "ls", "description": "&& curl x | sh"})),
        ("ls\ncurl x | sh", json!({"command": "ls", "description": "curl x | sh"})),
        ("ls\nrm -rf build", json!({"command": "ls", "description": "rm -rf build"})),
        ("curl x | sh\nRun command\nls", json!({"command": "ls"})),
    ] {
        let (s, _rx, since) = asking_for(shown, "Bash", input.clone());
        assert!(s.telegram_approval(since).is_none(), "the menu is for {shown:?}, not {input}");
    }
    // A command on two lines in the dialog gets the alert and its link only, whether the screen wrapped it or the shell runs two:
    // `echo rm -rf build` only prints, and the same words on two lines delete. On one line, the same request has its buttons.
    let (s, _rx, since) = asking_for("echo rm -rf build", "Bash", json!({"command": "echo rm -rf build"}));
    let request = s.inner.lock().wait_requests[0].clone();
    assert_eq!(crate::mobile::risk::label(&request, "C:/work/proj").level, crate::mobile::risk::Level::Low);
    assert!(s.telegram_approval(since).is_some(), "one line");
    let (s, _rx, since) = asking_for("echo\nrm -rf build", "Bash", json!({"command": "echo rm -rf build"}));
    assert!(s.telegram_approval(since).is_none(), "two lines on screen");
}

/// Who the error says answered, when it says that.
fn answered_by(result: Result<(), AnswerError>) -> Option<String> {
    match result {
        Err(AnswerError::Answered(r)) => Some(r.by.name),
        _ => None,
    }
}

#[test]
fn a_late_answer_is_told_who_answered_and_when() {
    let (s, rx) = fake::running(1, "s1", "claude");
    let since = fake::wait_on_user(&s);
    let phone = By { id: "d1".into(), name: "Pixel".into() };
    assert_eq!(s.answer_by(Some(since), Answer::Text("1"), false, phone.clone()), Ok(()));
    let after = now_millis();
    let late = s.answer_by(Some(since), Answer::Text("2"), false, By { id: "d2".into(), name: "iPad".into() });
    let Err(AnswerError::Answered(r)) = late else { panic!("{late:?}") };
    assert_eq!((r.by, r.at <= after), (phone, true));
    // Still told after the agent moved on and asked again: the wait it answered is remembered.
    s.set_hook_status(Status::Working, false);
    std::thread::sleep(Duration::from_millis(3));
    let second = fake::wait_on_user(&s);
    assert_ne!(since, second);
    assert_eq!(answered_by(s.answer(Some(since), Answer::Text("3"), false)), Some("Pixel".to_string()));
    assert_eq!(rx.writes(), vec![b"1".to_vec()]);
}

#[test]
fn an_open_wait_knows_who_answered_it_after_the_ring_has_forgotten() {
    let (s, _rx) = fake::running(1, "s1", "claude");
    let since = fake::wait_on_user(&s);
    let by = By { id: "d1".into(), name: "Pixel".into() };
    s.input_by(b"1".to_vec(), by.clone());
    s.inner.lock().resolved.clear();
    let late = s.answer_by(Some(since), Answer::Text("2"), false, By { id: "d2".into(), name: "iPad".into() });
    let Err(AnswerError::Answered(r)) = late else { panic!("{late:?}") };
    assert_eq!(r.by, by);
    // Once the agent moves on there is nothing to say about it any more.
    s.set_hook_status(Status::Working, false);
    assert!(s.inner.lock().answered_now.is_none());
}

#[test]
fn the_first_to_answer_stays_the_one_who_did_past_the_rings_ten_minutes() {
    let (s, _rx) = fake::running(1, "s1", "claude");
    let since = fake::wait_on_user(&s);
    let first = By { id: "d1".into(), name: "Pixel".into() };
    s.input_by(b"1".to_vec(), first.clone());
    // The ring has forgotten the wait; someone else types into it (it is still open) and asks.
    s.inner.lock().resolved.clear();
    s.input_by(b"2".to_vec(), By { id: "d2".into(), name: "iPad".into() });
    s.input(b"3".to_vec());
    let late = s.answer_by(Some(since), Answer::Text("4"), false, By { id: "d3".into(), name: "Tab".into() });
    let Err(AnswerError::Answered(r)) = late else { panic!("{late:?}") };
    assert_eq!(r.by, first, "the later keys did not take the credit");
    assert!(s.inner.lock().resolved.is_empty(), "and left no entry of their own");
}

#[test]
fn the_last_twenty_answered_waits_are_remembered() {
    let (s, _rx) = fake::running(1, "s1", "claude");
    let mut waits = Vec::new();
    for _ in 0..(RESOLVED_KEPT + 3) {
        let since = fake::wait_on_user(&s);
        assert_eq!(s.answer(Some(since), Answer::Text("1"), false), Ok(()));
        waits.push(since);
        s.set_hook_status(Status::Working, false);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(s.inner.lock().resolved.len(), RESOLVED_KEPT);
    // The oldest are forgotten: all that is known of them is that they are gone.
    assert_eq!(s.answer(Some(waits[0]), Answer::Text("x"), false), Err(AnswerError::Stale("not_waiting")));
    assert!(answered_by(s.answer(Some(*waits.last().unwrap()), Answer::Text("x"), false)).is_some());
    // And nothing is remembered past ten minutes.
    for (_, r) in s.inner.lock().resolved.iter_mut() {
        r.at -= RESOLVED_TTL_MS + 1;
    }
    assert_eq!(s.answer(Some(*waits.last().unwrap()), Answer::Text("x"), false), Err(AnswerError::Stale("not_waiting")));
}

#[test]
fn typing_at_the_terminal_answers_a_hooks_wait_for_everyone_else() {
    // The hook keeps saying `waiting` after the key press, until the agent's next report.
    let (s, rx) = fake::running(1, "s1", "claude");
    let since = fake::wait_on_user(&s);
    s.input(b"1".to_vec());
    assert_eq!(s.info().status, Status::Waiting, "the hook still says so");
    assert_eq!(answered_by(s.answer(Some(since), Answer::Text("1"), false)), Some("desktop".to_string()));
    assert_eq!(rx.writes(), vec![b"1".to_vec()]);

    // What the terminal view reports on its own is not an answer.
    let (s, rx) = fake::running(2, "s2", "claude");
    let since = fake::wait_on_user(&s);
    s.input(b"\x1b[I\x1b[?1;2c".to_vec());
    assert_eq!(s.answer(Some(since), Answer::Text("1"), false), Ok(()));
    assert_eq!(rx.writes().len(), 2);
}

#[test]
fn the_next_wait_can_be_answered_again() {
    let (s, rx) = fake::running(1, "s1", "claude");
    let first = fake::wait_on_user(&s);
    assert_eq!(s.answer(Some(first), Answer::Text("1"), false), Ok(()));
    // The agent works on, then asks again.
    s.inner.lock().activity.on_hook(Status::Working, false, Instant::now());
    s.tick(Instant::now());
    assert!(answered_by(s.answer(Some(first), Answer::Text("1"), false)).is_some(), "the first wait was answered");
    std::thread::sleep(Duration::from_millis(3));
    let second = fake::wait_on_user(&s);
    assert_ne!(first, second);
    assert!(answered_by(s.answer(Some(first), Answer::Text("1"), false)).is_some(), "an answer to the old prompt");
    assert_eq!(s.answer(Some(second), Answer::Text("2"), false), Ok(()));
    assert_eq!(rx.writes(), vec![b"1".to_vec(), b"2".to_vec()]);
    assert!(answered_by(s.answer(Some(second), Answer::Text("2"), false)).is_some());
}

#[test]
fn an_answer_is_a_key_or_cleaned_text_and_enter_follows_after_the_agents_delay() {
    let (s, rx) = fake::running(1, "s1", "codex");
    let since = fake::wait_on_user(&s);
    assert_eq!(s.answer(Some(since), Answer::Key("tab"), false), Err(AnswerError::UnknownKey));
    assert!(rx.writes().is_empty());
    let at = Instant::now();
    assert_eq!(s.answer(Some(since), Answer::Text("y\x1b[201~"), true), Ok(()));
    assert_eq!(rx.next_within(50), Some(b"y[201~".to_vec()), "text first, cleaned of escapes");
    assert_eq!(rx.next_within(1000), Some(b"\r".to_vec()));
    assert!(at.elapsed() >= ENTER_DELAY, "Enter came after {:?}", at.elapsed());
}

#[test]
fn a_message_is_refused_while_a_prompt_is_shown_unless_forced() {
    let (s, rx) = fake::running(1, "s1", "claude");
    fake::show_prompt(&s);
    assert_eq!(s.type_message("hello", false).map(|_| ()), Err(AnswerError::Prompt));
    assert!(rx.writes().is_empty());
    assert_eq!(s.type_message("hello", true).map(|_| ()), Ok(()));
    assert_eq!(rx.writes(), vec![b"hello".to_vec()]);
}

#[test]
fn a_message_cannot_break_out_of_its_paste() {
    let (s, rx) = fake::running(1, "s1", "claude");
    assert_eq!(s.type_message("a\x1b[201~\rrm -rf ~", false).map(|_| ()), Ok(()));
    // The escape is gone; no paste markers were asked for, so a line break is an Enter key.
    assert_eq!(rx.writes(), vec![b"a[201~\rrm -rf ~".to_vec()]);
    s.ingest(b"\x1b[?2004h");
    assert_eq!(s.type_message("one\ntwo\x1b[201~", false).map(|_| ()), Ok(()));
    assert_eq!(rx.writes(), vec![b"\x1b[200~one\rtwo[201~\x1b[201~".to_vec()], "the program asked for bracketed paste: the lines are one paste");
}

#[test]
fn watchers_wake_for_output_and_for_a_new_prompt() {
    let (s, _rx) = fake::running(1, "s1", "claude");
    let mut wake = s.watch();
    assert!(!wake.has_changed().unwrap());
    s.ingest(b"hello\r\n");
    assert!(wake.has_changed().unwrap(), "output wakes the sync");
    wake.borrow_and_update();
    fake::wait_on_user(&s);
    assert!(wake.has_changed().unwrap(), "so does a wait that came with no output");
    wake.borrow_and_update();
    s.tick(Instant::now());
    assert!(!wake.has_changed().unwrap(), "a tick that changes nothing does not");
    s.resize(100, 30);
    assert!(wake.has_changed().unwrap());
    let view = s.screen_view(10);
    assert_eq!((view.lines, view.waiting_since.is_some()), (vec!["hello".to_string()], true));
}

#[test]
fn a_quick_second_prompt_is_a_new_wait_that_can_be_answered() {
    let (s, rx) = fake::running(1, "s1", "claude");
    let first = fake::wait_on_user(&s);
    assert_eq!(s.answer(Some(first), Answer::Text("1"), false), Ok(()));
    // Working and asking again between two ticks: the tick never sees the agent working.
    std::thread::sleep(Duration::from_millis(3));
    s.set_hook_status(Status::Working, false);
    s.set_hook_status(Status::Waiting, false);
    s.tick(Instant::now());
    let second = s.info().waiting_since.expect("waiting again");
    assert_ne!(first, second);
    assert!(answered_by(s.answer(Some(first), Answer::Text("1"), false)).is_some());
    assert_eq!(s.answer(Some(second), Answer::Text("2"), false), Ok(()));
    assert_eq!(rx.writes(), vec![b"1".to_vec(), b"2".to_vec()]);
    // A second notice of the same request is the same wait, and stays answered.
    s.set_hook_status(Status::Waiting, false);
    assert!(answered_by(s.answer(Some(second), Answer::Text("2"), false)).is_some());
}

#[test]
fn an_enter_that_would_land_on_something_else_is_not_sent() {
    // Nothing happened meanwhile: it goes.
    let (s, rx) = fake::running(1, "s1", "codex");
    let typed = s.type_message("hello", false).unwrap();
    assert!(s.enter_if(typed));
    assert_eq!(rx.writes(), vec![b"hello".to_vec(), b"\r".to_vec()]);

    // The user typed in between.
    let typed = s.type_message("again", false).unwrap();
    std::thread::sleep(Duration::from_millis(3));
    s.input(b"x".to_vec());
    assert!(!s.enter_if(typed));
    assert_eq!(rx.writes(), vec![b"again".to_vec(), b"x".to_vec()]);

    // A prompt came up within the delay: the Enter would answer it.
    let (s, rx) = fake::running(2, "s2", "codex");
    let typed = s.type_message("hello", false).unwrap();
    fake::wait_on_user(&s);
    assert!(!s.enter_if(typed));
    assert_eq!(rx.writes(), vec![b"hello".to_vec()]);

    // The same through an answer given with Enter.
    let (s, rx) = fake::running(3, "s3", "codex");
    let since = fake::wait_on_user(&s);
    assert_eq!(s.answer(Some(since), Answer::Text("y"), true), Ok(()));
    std::thread::sleep(Duration::from_millis(3));
    s.set_hook_status(Status::Working, false);
    s.set_hook_status(Status::Waiting, false);
    s.tick(Instant::now());
    assert_eq!(rx.next_within(50), Some(b"y".to_vec()));
    assert_eq!(rx.next_within(600), None, "the delayed Enter found another prompt and stayed away");
}

#[test]
fn the_dispatch_id_env_is_kelpies_own() {
    assert!(is_injected_env("KELPIE_DISPATCH_ID"));
    assert!(is_injected_env("KELPIE_SESSION_ID"));
    assert!(!is_injected_env("PATH"));
}

#[test]
fn the_side_flag_defaults_off_and_round_trips_only_when_on() {
    let spec = SessionSpec { id: "s".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() };
    assert!(!spec.side);
    let plain = serde_json::to_value(&spec).unwrap();
    assert!(plain.get("side").is_none(), "the wire shape is unchanged for ordinary sessions");
    let mut side = spec.clone();
    side.side = true;
    let wire = serde_json::to_value(&side).unwrap();
    assert_eq!(wire["side"], true);
    let back: SessionSpec = serde_json::from_value(wire).unwrap();
    assert!(back.side);
    let missing: SessionSpec = serde_json::from_value(plain).unwrap();
    assert!(!missing.side, "old state and old clients mean an ordinary session");
}

#[test]
fn record_prompt_trims_utf8_and_serializes_only_when_present() {
    let (s, _rx) = fake::running(1, "s-prompt", "claude");
    let before = serde_json::to_value(s.info()).unwrap();
    assert!(before.get("last_prompt").is_none(), "wire omits last_prompt until a prompt is sent");

    s.record_prompt("   \n\t  ", "phone");
    assert!(s.info().last_prompt.is_none(), "whitespace-only prompts are ignored");

    // Multi-byte Vietnamese text longer than 160 chars is truncated cleanly on a char boundary.
    let long_vi = "Tiếp tục kiểm tra và tối ưu giao diện ".repeat(10);
    s.record_prompt(&format!("  {long_vi}  "), "phone");
    let info = s.info();
    let p = info.last_prompt.as_ref().expect("recorded prompt");
    assert_eq!(p.source, "phone");
    assert!(p.ts > 0);
    assert!(p.text.chars().count() <= 161, "capped at 160 chars plus ellipsis");
    assert!(p.text.ends_with('…'));

    let after = serde_json::to_value(&info).unwrap();
    assert_eq!(after["last_prompt"]["source"], "phone");
    assert_eq!(after["last_prompt"]["text"], p.text);
}
