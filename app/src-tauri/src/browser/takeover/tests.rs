use super::*;

#[test]
fn the_ladder_s_settings_are_kept_in_range() {
    let s = Settings::from(&json!({"quality": 500, "max_width": 1, "every_nth": 0}));
    assert_eq!(s, Settings { quality: 90, max_width: 320, every_nth: 1 });
    let cast = Settings::from(&json!({"quality": 55, "max_width": 1024, "every_nth": 12})).screencast();
    assert_eq!((cast["format"].as_str(), cast["quality"].as_u64(), cast["maxWidth"].as_u64(), cast["everyNthFrame"].as_u64()), (Some("jpeg"), Some(55), Some(1024), Some(12)));
}

#[test]
fn a_tap_is_a_press_and_a_release_and_a_drag_holds_the_button() {
    let mut pressed = None;
    let tap = protocol_events(&json!({"k": "tap", "x": 10.5, "y": 20}), &mut pressed);
    let kinds: Vec<&str> = tap.iter().map(|(_, p)| p["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
    assert_eq!((tap[1].1["x"].as_f64(), tap[1].1["button"].as_str(), tap[1].1["clickCount"].as_u64()), (Some(10.5), Some("left"), Some(1)));
    protocol_events(&json!({"k": "down", "x": 1, "y": 1}), &mut pressed);
    let moved = protocol_events(&json!({"k": "move", "x": 5, "y": 5}), &mut pressed);
    assert_eq!((moved[0].1["button"].as_str(), moved[0].1["buttons"].as_u64()), (Some("left"), Some(1)));
    assert_eq!(pressed, Some((5.0, 5.0)), "where it would be released");
    protocol_events(&json!({"k": "up", "x": 5, "y": 5}), &mut pressed);
    assert_eq!(pressed, None);
    let wheel = protocol_events(&json!({"k": "wheel", "x": 1, "y": 2, "dx": 0, "dy": 120}), &mut pressed);
    assert_eq!((wheel[0].1["type"].as_str(), wheel[0].1["deltaY"].as_f64()), (Some("mouseWheel"), Some(120.0)));
}

#[test]
fn a_release_with_no_press_sends_nothing() {
    let mut pressed = None;
    assert!(protocol_events(&json!({"k": "up", "x": 3, "y": 3}), &mut pressed).is_empty());
}

#[test]
fn a_fresh_start_sends_the_same_picture_again_at_once() {
    // The capture went, and may never have reached the phone (a link that dropped, a frame the daemon dropped): after the daemon's fresh request
    // the same picture is due at once and goes.
    let mut c = Captures::default();
    assert!(c.taken(10_000, "H"));
    assert!(!c.taken(10_500, "H"));
    c.forget();
    assert!(c.due(10_600, 0, settings(6), 0), "due at once");
    assert!(c.taken(10_600, "H"), "and it goes");
}

#[test]
fn an_older_notice_of_the_daemon_is_ignored_and_a_resume_starts_the_captures_over() {
    let (input, _rx) = mpsc::channel(1);
    let mut held = HashMap::new();
    held.insert("tk".to_string(), Held { pane: "browser-a".into(), target: "browser-a".into(), banner: String::new(), settings: Settings::from(&json!({})), paused: false, generation: 1, token: None, input, pressed: Arc::new(Mutex::new(None)), last_frame: Arc::new(AtomicU64::new(0)), last_input: Arc::new(AtomicU64::new(0)), version: 0, fresh: Arc::new(AtomicU64::new(0)) });
    // Resume (3) then pause (2), as two notices sent out of order arrive: the resume stands.
    assert!(apply_settings(&mut held, "tk", &json!({"v": 3, "paused": false, "fresh": true})));
    assert!(!apply_settings(&mut held, "tk", &json!({"v": 2, "paused": true})));
    let h = &held["tk"];
    assert!(!h.paused && h.version == 3);
    assert_eq!(h.fresh.load(Ordering::Relaxed), 1, "the resume started the captures over");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 4, "paused": true})));
    assert!(held["tk"].paused);
    assert_eq!(held["tk"].fresh.load(Ordering::Relaxed), 1, "a pause does not");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 5, "paused": false, "fresh": false})));
    assert_eq!(held["tk"].fresh.load(Ordering::Relaxed), 2, "coming out of a pause does, whatever it says");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 6, "paused": false, "fresh": false, "quality": 40})));
    assert_eq!(held["tk"].fresh.load(Ordering::Relaxed), 2, "a new ladder step alone does not: the same picture is not sent again for it");
    // A rebind's fresh request (5) overtaken by a ladder step (6) that says nothing of it: the step stands, and so does the request.
    assert!(!apply_settings(&mut held, "tk", &json!({"v": 5, "paused": false, "fresh": true})));
    assert_eq!((held["tk"].version, held["tk"].settings.quality), (6, 40), "the newer notice's settings stand");
    assert_eq!(held["tk"].fresh.load(Ordering::Relaxed), 3, "but the captures start over");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 7, "paused": true})));
    assert!(!apply_settings(&mut held, "tk", &json!({"v": 6, "paused": false, "fresh": true})));
    assert_eq!(held["tk"].fresh.load(Ordering::Relaxed), 3, "not while paused: the resume asks again");
    assert!(!apply_settings(&mut held, "other", &json!({"v": 9})));
}

#[test]
fn a_stream_started_again_follows_the_hold_as_it_is_after_the_stop() {
    let (input, _rx) = mpsc::channel(1);
    let mut held = HashMap::new();
    held.insert("tk".to_string(), Held { pane: "browser-a".into(), target: "browser-a".into(), banner: String::new(), settings: Settings::from(&json!({})), paused: false, generation: 1, token: None, input, pressed: Arc::new(Mutex::new(None)), last_frame: Arc::new(AtomicU64::new(0)), last_input: Arc::new(AtomicU64::new(0)), version: 0, fresh: Arc::new(AtomicU64::new(0)) });
    // A resume (3) read the hold, then stopped the stream; a pause (4) was applied meanwhile: the resume's task does not start it again.
    assert!(apply_settings(&mut held, "tk", &json!({"v": 3, "paused": false})));
    assert!(start_after_stop(&held, "tk", "browser-a", 3).is_some(), "nothing came between");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 4, "paused": true})));
    assert_eq!(start_after_stop(&held, "tk", "browser-a", 3), None, "a newer notice owns the stream");
    assert_eq!(start_after_stop(&held, "tk", "browser-a", 4), None, "paused, the pause's own task starts nothing");
    assert!(apply_settings(&mut held, "tk", &json!({"v": 5, "paused": false, "quality": 50})));
    assert_eq!(start_after_stop(&held, "tk", "browser-a", 5).map(|s| s.quality), Some(50), "with the settings as they are now");
    assert_eq!(start_after_stop(&held, "tk", "browser-a-popup-1", 5), None, "another window is streamed now");
    assert_eq!(start_after_stop(&held, "gone", "browser-a", 5), None);
}

#[test]
fn keys_carry_their_codes_and_only_known_ones_go() {
    let mut pressed = None;
    let enter = protocol_events(&json!({"k": "key", "key": "Enter"}), &mut pressed);
    assert_eq!((enter[0].0, enter[0].1["type"].as_str(), enter[0].1["text"].as_str(), enter[0].1["windowsVirtualKeyCode"].as_u64()), ("Input.dispatchKeyEvent", Some("keyDown"), Some("\r"), Some(13)));
    assert_eq!(enter[1].1["type"], "keyUp");
    let tab = protocol_events(&json!({"k": "key", "key": "Tab"}), &mut pressed);
    assert_eq!(tab[0].1["type"], "rawKeyDown", "a key with no text");
    assert!(protocol_events(&json!({"k": "key", "key": "F12"}), &mut pressed).is_empty());
    assert!(protocol_events(&json!({"k": "eval", "x": 1, "y": 1}), &mut pressed).is_empty());
}

#[test]
fn input_meant_for_another_window_or_too_old_is_dropped_but_a_release_always_goes() {
    let now = 10_000;
    let mut pressed = None;
    let tap = || vec![json!({"k": "tap", "x": 1, "y": 1})];
    assert_eq!(plan(Queued::Ops { ops: tap(), window: 2, st: now }, 3, false, now, &mut pressed), Plan::Calls(vec![]), "aimed at the window before a popup opened");
    assert_eq!(plan(Queued::Ops { ops: tap(), window: 3, st: now - 1500 }, 3, false, now, &mut pressed), Plan::Calls(vec![]), "a tap that waited too long");
    let late = |pressed: &mut Option<(f64, f64)>| plan(Queued::Ops { ops: vec![json!({"k": "move", "x": 9, "y": 9}), json!({"k": "up", "x": 4, "y": 4})], window: 3, st: now - 1500 }, 3, false, now, pressed);
    assert_eq!(late(&mut None), Plan::Calls(vec![]), "a late release with no press recorded sends nothing");
    let mut held_down = Some((1.0, 2.0));
    let Plan::Calls(late_release) = late(&mut held_down) else { panic!() };
    assert_eq!(late_release.iter().map(|(_, p)| (p["type"].as_str().unwrap(), p["x"].as_f64(), p["y"].as_f64())).collect::<Vec<_>>(), [("mouseReleased", Some(1.0), Some(2.0))], "only the release, where the button went down");
    assert_eq!(held_down, None);
    let Plan::Calls(fresh) = plan(Queued::Ops { ops: tap(), window: 3, st: now - 100 }, 3, false, now, &mut pressed) else { panic!() };
    assert_eq!(fresh.len(), 3);
    assert_eq!(plan(Queued::Text { text: "pw".into(), window: 2, st: now, preq: 5 }, 3, false, now, &mut pressed), Plan::Text { preq: 5, text: None, why: "the window changed: check the page, then type it again" });
    assert_eq!(plan(Queued::Text { text: "pw".into(), window: 3, st: now - 5000, preq: 6 }, 3, false, now, &mut pressed), Plan::Text { preq: 6, text: None, why: "not sent: it came too late" });
    assert_eq!(plan(Queued::Text { text: "pw".into(), window: 3, st: now, preq: 7 }, 3, false, now, &mut pressed), Plan::Text { preq: 7, text: Some("pw".into()), why: "" });
}

#[test]
fn nothing_but_a_release_goes_to_a_pane_the_window_hides() {
    // WebView2 keeps such input until the pane is shown again, and then clicks whatever is there by then.
    let now = 10_000;
    let tap = || vec![json!({"k": "tap", "x": 1, "y": 1})];
    assert_eq!(plan(Queued::Ops { ops: tap(), window: 3, st: now }, 3, true, now, &mut None), Plan::Calls(vec![]), "a tap");
    let mut held_down = Some((1.0, 2.0));
    let Plan::Calls(release) = plan(Queued::Ops { ops: vec![json!({"k": "up", "x": 4, "y": 4})], window: 3, st: now }, 3, true, now, &mut held_down) else { panic!() };
    assert_eq!(release.iter().map(|(_, p)| (p["type"].as_str().unwrap(), p["x"].as_f64())).collect::<Vec<_>>(), [("mouseReleased", Some(1.0))], "the release, where the button went down");
    assert_eq!(plan(Queued::Text { text: "pw".into(), window: 3, st: now, preq: 8 }, 3, true, now, &mut None), Plan::Text { preq: 8, text: None, why: "not sent: the pane is hidden on the computer" });
    let t = Takeovers::default();
    t.set_visible("browser-a", false);
    assert!(t.hidden("browser-a") && !t.hidden("browser-b"));
    t.set_visible("browser-a", true);
    assert!(!t.hidden("browser-a"), "shown again, input goes");
}

/// The calls a queue made, and its answers to text.
type Driven = (Vec<String>, Vec<(u64, Result<Value, String>)>);

/// How the queue runs `items` on window 1. `look_hidden`: what the look at each item's turn says. `hidden_after`: once that many calls were made,
/// what is known here says the pane is hidden. `refused_at`: the window thread finds it hidden at that call. The calls made (`type`, "text", and
/// " unguarded" for one the window thread does not check), and the answers to text.
fn drive(items: Vec<Queued>, pressed: Pressed, look_hidden: bool, hidden_after: Option<usize>, refused_at: Option<usize>) -> Driven {
    tauri::async_runtime::block_on(async move {
        let (tx, rx) = mpsc::channel(QUEUE);
        for item in items {
            tx.try_send(item).unwrap();
        }
        drop(tx);
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let answers = Arc::new(Mutex::new(Vec::new()));
        let (seen, made, told) = (calls.clone(), calls.clone(), answers.clone());
        let refused = Arc::new(AtomicU64::new(0));
        run_queue(
            rx,
            move || async move { Some((1, look_hidden)) },
            move || Some((1, hidden_after.is_some_and(|n| made.lock().len() >= n))),
            pressed,
            move |window, method, params, guarded| {
                let (seen, refused) = (seen.clone(), refused.clone());
                async move {
                    assert_eq!(window, 1, "the window the item was meant for");
                    // Each call takes a while, as a round trip to the window's thread does.
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    if guarded && refused_at == Some(seen.lock().len()) && refused.fetch_add(1, Ordering::Relaxed) == 0 {
                        return Err(NOT_SHOWN.to_string());
                    }
                    let kind = if method == "Input.insertText" { "text" } else { params["type"].as_str().unwrap_or_default() };
                    seen.lock().push(format!("{kind}{}", if guarded { "" } else { " unguarded" }));
                    Ok(json!({}))
                }
            },
            move |preq, result| told.lock().push((preq, result)),
        )
        .await;
        let made = calls.lock().clone();
        let told = answers.lock().clone();
        (made, told)
    })
}

fn ops(window: u64, ops: Vec<Value>) -> Queued {
    Queued::Ops { ops, window, st: now_ms() }
}

#[test]
fn text_never_overtakes_the_tap_before_it() {
    let items = vec![ops(1, vec![json!({"k": "tap", "x": 150, "y": 118})]), Queued::Text { text: "secret".into(), window: 1, st: now_ms(), preq: 9 }];
    let (calls, answers) = drive(items, Arc::new(Mutex::new(None)), false, None, None);
    assert_eq!(calls, ["mouseMoved", "mousePressed", "mouseReleased unguarded", "text"]);
    assert_eq!(answers, [(9, Ok(json!(true)))], "answered once it is typed");
}

#[test]
fn a_pane_hidden_in_the_middle_of_a_tap_gets_nothing_more() {
    let pressed: Pressed = Arc::new(Mutex::new(None));
    let (calls, _) = drive(vec![ops(1, vec![json!({"k": "tap", "x": 5, "y": 5})])], pressed.clone(), false, Some(1), None);
    assert_eq!(calls, ["mouseMoved"], "no press, so no click when it shows again");
    assert_eq!(*pressed.lock(), None);
}

#[test]
fn a_drag_whose_pane_is_hidden_moves_no_further_and_is_released_once() {
    let pressed: Pressed = Arc::new(Mutex::new(None));
    let items = vec![ops(1, vec![json!({"k": "down", "x": 10, "y": 10})]), ops(1, vec![json!({"k": "move", "x": 20, "y": 20})]), ops(1, vec![json!({"k": "up", "x": 20, "y": 20})])];
    let (calls, _) = drive(items, pressed.clone(), false, Some(2), None);
    assert_eq!(calls, ["mouseMoved", "mousePressed", "mouseReleased unguarded"]);
    assert_eq!(*pressed.lock(), None);
}

#[test]
fn a_press_the_window_thread_refuses_is_not_counted_as_down() {
    let pressed: Pressed = Arc::new(Mutex::new(None));
    let (calls, _) = drive(vec![ops(1, vec![json!({"k": "tap", "x": 5, "y": 5})]), ops(1, vec![json!({"k": "up", "x": 5, "y": 5})])], pressed.clone(), false, None, Some(1));
    assert_eq!(calls, ["mouseMoved"], "the item ends at the refusal, and the next release has no press to release");
    assert_eq!(*pressed.lock(), None);
}

#[test]
fn a_release_someone_else_sent_first_is_not_sent_again() {
    // The window released the button before it hid the pane (`hiding`): the queue finds nothing left to release.
    let pressed: Pressed = Arc::new(Mutex::new(Some((3.0, 3.0))));
    let p = pressed.clone();
    let (calls, _) = tauri::async_runtime::block_on(async move {
        let (tx, rx) = mpsc::channel(QUEUE);
        tx.try_send(ops(1, vec![json!({"k": "move", "x": 4, "y": 4}), json!({"k": "up", "x": 4, "y": 4})])).unwrap();
        drop(tx);
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = calls.clone();
        run_queue(
            rx,
            || async { Some((1, false)) },
            || Some((1, false)),
            p.clone(),
            move |_, _, params, _| {
                let (seen, p) = (seen.clone(), p.clone());
                async move {
                    // The move goes; meanwhile the window releases the button and hides the pane.
                    p.lock().take();
                    seen.lock().push(params["type"].as_str().unwrap_or_default().to_string());
                    Ok(json!({}))
                }
            },
            |_, _| {},
        )
        .await;
        let made = calls.lock().clone();
        (made, ())
    });
    assert_eq!(calls, ["mouseMoved"]);
    assert_eq!(*pressed.lock(), None);
}

#[test]
fn text_for_a_pane_hidden_since_its_turn_is_not_typed() {
    let text = || Queued::Text { text: "pw".into(), window: 1, st: now_ms(), preq: 4 };
    assert_eq!(drive(vec![text()], Arc::new(Mutex::new(None)), true, None, None), (vec![], vec![(4, Err(HIDDEN_TEXT.to_string()))]), "hidden at its turn");
    assert_eq!(drive(vec![text()], Arc::new(Mutex::new(None)), false, Some(0), None), (vec![], vec![(4, Err(HIDDEN_TEXT.to_string()))]), "hidden by the time it goes");
    assert_eq!(drive(vec![text()], Arc::new(Mutex::new(None)), false, None, Some(0)), (vec![], vec![(4, Err(HIDDEN_TEXT.to_string()))]), "found hidden on the window thread");
    assert_eq!(drive(vec![ops(1, vec![json!({"k": "tap", "x": 1, "y": 1})])], Arc::new(Mutex::new(None)), true, None, None).0, Vec::<String>::new(), "and no tap at its turn either");
}

#[test]
fn a_full_queue_refuses_more_rather_than_growing() {
    let (tx, _rx) = mpsc::channel::<Queued>(QUEUE);
    for _ in 0..QUEUE {
        tx.try_send(Queued::Ops { ops: vec![], window: 1, st: 0 }).unwrap();
    }
    assert!(tx.try_send(Queued::Ops { ops: vec![], window: 1, st: 0 }).is_err());
}

fn settings(every_nth: u8) -> Settings {
    Settings { quality: 70, max_width: 1280, every_nth }
}

#[test]
fn a_silent_stream_is_captured_at_the_ladders_rate_and_never_faster_than_twice_a_second() {
    let c = Captures::default();
    assert!(!c.due(10_000, 9_500, settings(6), 0), "frames came lately: nothing to capture");
    assert!(c.due(10_000, 8_000, settings(6), 0));
    assert_eq!(c.gap(settings(6), 0), CAPTURE_MIN_MS, "10 a second on the ladder is still 2 captures a second");
    assert_eq!(c.gap(settings(60), 0), 1000, "1 a second on the ladder: 1 capture a second");
    let mut c = Captures::default();
    assert!(c.taken(10_000, "picture"));
    assert!(!c.due(10_200, 0, settings(6), 0), "the gap since the last capture");
    assert!(c.due(10_500, 0, settings(6), 0));
}

#[test]
fn the_same_capture_is_not_sent_again_and_a_still_page_is_looked_at_less_often() {
    let mut c = Captures::default();
    assert!(c.taken(0, "still"));
    for i in 1..=STILL_AFTER {
        assert!(!c.taken(u64::from(i) * 500, "still"), "the phone has it");
    }
    assert_eq!(c.gap(settings(6), STILL_INPUT_MS), STILL_MS, "a still page nobody touches");
    assert_eq!(c.gap(settings(6), 100), CAPTURE_MIN_MS, "input: it may change now");
    assert!(c.taken(5_000, "changed"), "a new picture goes");
    assert_eq!(c.gap(settings(6), STILL_INPUT_MS), CAPTURE_MIN_MS);
    assert!(!c.taken(5_500, "changed"));
    c.streamed();
    assert!(c.taken(6_000, "changed"), "after a screencast frame the phone shows that one: the capture is new to it");
}
