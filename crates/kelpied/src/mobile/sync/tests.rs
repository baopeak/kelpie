use super::*;
use crate::session::SessionSpec;
use serde_json::{json, Value};

fn rows(lines: &[&str]) -> Vec<Row> {
    lines.iter().map(|l| Row::new(Arc::from(*l), Vec::new())).collect()
}

fn view(lines: &[&str]) -> ScreenView {
    ScreenView { lines: lines.iter().map(|l| l.to_string()).collect(), styles: lines.iter().map(|_| Vec::new()).collect(), cursor: None, prompt: None, waiting_since: None, title: None, wait: None }
}

fn snapshot(lines: &[&str]) -> Snapshot {
    Snapshot::of(view(lines))
}

fn styled_snapshot(rows: &[(&str, Vec<Run>)]) -> Snapshot {
    Snapshot::of(ScreenView {
        lines: rows.iter().map(|(text, _)| text.to_string()).collect(),
        styles: rows.iter().map(|(_, runs)| runs.clone()).collect(),
        cursor: None,
        prompt: None,
        waiting_since: None,
        title: None,
        wait: None,
    })
}

fn json_of(next: Result<Next, Lost>) -> Option<Value> {
    match next {
        Ok(Next::Frame { text, .. }) => Some(serde_json::from_str(&text).unwrap()),
        Ok(_) => None,
        Err(_) => panic!("the connection no longer follows"),
    }
}

/// The frame for `lines`, the phone showing all of them (at the calmest level).
fn frame(views: &Views, device: &str, session: &str, conn: u64, lines: &[&str]) -> Option<Value> {
    json_of(views.frame(device, session, conn, &snapshot(lines), MAX_HEIGHT, Level::L0))
}

#[test]
fn only_changed_rows_are_sent() {
    let old = rows(&["a", "b", "c", "d"]);
    assert_eq!(diff(&old, &old), (0, vec![]));
    // Same text in another allocation, and a different row with the same length.
    assert_eq!(diff(&old, &rows(&["a", "b", "c", "d"])), (0, vec![]));
    assert_eq!(diff(&old, &rows(&["a", "x", "c", "d"])), (0, vec![1]));
    assert_eq!(diff(&old, &rows(&["a", "B", "c", "d"])), (0, vec![1]));
    // A screen redrawn from top to bottom costs every row.
    assert_eq!(diff(&old, &rows(&["w", "x", "y", "z"])).1.len(), 4);
}

#[test]
fn a_scrolled_screen_costs_the_new_lines_only() {
    let old = rows(&["l0", "l1", "l2", "l3"]);
    // Two lines were printed: the window moved up by two.
    assert_eq!(diff(&old, &rows(&["l2", "l3", "l4", "l5"])), (2, vec![2, 3]));
    // The window grew while the log was shorter than it.
    assert_eq!(diff(&rows(&["x"]), &rows(&["x", "y"])), (0, vec![1]));
    // Rows past the old window that are empty need no sending.
    assert_eq!(diff(&rows(&["x"]), &rows(&["x", ""])), (0, vec![]));
}

/// Rows with the same hash and different text (a collision) are still different rows.
#[test]
fn rows_are_compared_by_their_text_whatever_their_hashes() {
    let forged = |text: &str| Row { hash: 7, text: Arc::from(text), runs: Arc::from(Vec::<Run>::new()) };
    assert!(forged("a") != forged("b"));
    assert!(forged("a") == forged("a"));
    assert_eq!(diff(&[forged("a"), forged("b")], &[forged("a"), forged("c")]), (0, vec![1]));
    assert!(!unchanged(&[forged("a")], &[forged("b")]));
}

/// Whether a frame is needed is decided without the whole diff: it must say "nothing changed"
/// exactly when the diff finds no row to send and no scroll, for screens of every shape.
#[test]
fn nothing_changed_exactly_when_the_diff_finds_nothing() {
    let words = ["", "a", "b", "c"];
    // Screens of up to five rows of these words, from a fixed-seed generator.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut both = [0, 0];
    for _ in 0..20_000 {
        let (n, m) = (next() % 6, next() % 6);
        let a: Vec<&str> = (0..n).map(|_| words[(next() % 4) as usize]).collect();
        let b: Vec<&str> = (0..m).map(|_| words[(next() % 4) as usize]).collect();
        let (old, new) = (rows(&a), rows(&b));
        let nothing = diff(&old, &new) == (0, vec![]);
        assert_eq!(unchanged(&old, &new), nothing, "{a:?} -> {b:?}");
        both[usize::from(nothing)] += 1;
    }
    assert!(both[0] > 1000 && both[1] > 1000, "{both:?}");
}

/// Each phone's slot has its own lock: working out one phone's frame never waits for another's.
#[test]
fn a_phones_frame_does_not_wait_for_another_phones_slot() {
    let views = Arc::new(Views::default());
    views.open("one", "s", 1, None);
    views.open("two", "s", 2, None);
    let held = views.slot("one", "s").unwrap();
    let _busy = held.lock();
    let (done, finished) = std::sync::mpsc::channel();
    let other = views.clone();
    std::thread::spawn(move || {
        let _ = done.send(json_of(other.frame("two", "s", 2, &snapshot(&["x"]), MAX_HEIGHT, Level::L0)));
    });
    let frame = finished.recv_timeout(Duration::from_secs(5)).expect("the frame waited for another phone's slot");
    assert_eq!(frame.unwrap()["rows"], json!([[0, "x"]]));
}

#[test]
fn a_styled_row_serializes_with_its_runs_and_an_unstyled_one_as_before() {
    let views = Views::default();
    views.open("d", "s", 1, None);
    let frame = json_of(views.frame("d", "s", 1, &styled_snapshot(&[("plain", Vec::new()), ("red", vec![(3, 1, -1, 0)])]), MAX_HEIGHT, Level::L0)).unwrap();
    assert_eq!(frame["rows"], json!([[0, "plain"], [1, "red", [[3, 1, -1, 0]]]]));
}

#[test]
fn a_colour_only_change_sends_the_row_again() {
    let views = Views::default();
    views.open("d", "s", 1, None);
    let first = json_of(views.frame("d", "s", 1, &styled_snapshot(&[("same", vec![(4, 1, -1, 0)])]), MAX_HEIGHT, Level::L0)).unwrap();
    views.ack("d", "s", 1, first["rev"].as_u64().unwrap());
    let second = json_of(views.frame("d", "s", 1, &styled_snapshot(&[("same", vec![(4, 2, -1, 0)])]), MAX_HEIGHT, Level::L0)).unwrap();
    assert_eq!(second["rows"], json!([[0, "same", [[4, 2, -1, 0]]]]), "{second}");
    // Nothing beyond the colour changed: it is still a diff on the acknowledged frame.
    assert_eq!(second["base"], first["rev"]);
}

#[test]
fn a_frames_byte_budget_counts_the_runs() {
    let text = "x".repeat(100);
    let rows: Vec<String> = (0..100).map(|_| text.clone()).collect();
    let plain: Vec<(&str, Vec<Run>)> = rows.iter().map(|r| (r.as_str(), Vec::new())).collect();
    let styled: Vec<(&str, Vec<Run>)> = rows.iter().map(|r| (r.as_str(), vec![(100, 1, -1, 0)])).collect();
    for (rows, more) in [(plain, false), (styled, true)] {
        let views = Views::default();
        views.open("d", "s", 1, None);
        match views.frame("d", "s", 1, &styled_snapshot(&rows), MAX_HEIGHT, Level::L3) {
            Ok(Next::Frame { more: got, .. }) => assert_eq!(got, more),
            other => panic!("not a frame: {}", matches!(other, Ok(Next::Same))),
        }
    }
}

#[test]
fn fitting_cuts_a_rows_runs_with_its_text() {
    let (text, runs) = cut_styled("abcdef", &[(3, 1, -1, 0), (3, 2, -1, 0)], 4);
    assert_eq!((text.as_str(), runs), ("abcd", vec![(3, 1, -1, 0), (1, 2, -1, 0)]));
    // UTF-16 units, not bytes or scalar values: the emoji is one character and two units.
    let (text, runs) = cut_styled("a🙂b", &[(4, 1, -1, 0)], 2);
    assert_eq!((text.as_str(), runs), ("a🙂", vec![(3, 1, -1, 0)]));
}

#[test]
fn rows_are_cut_to_a_frame() {
    let long = "x".repeat(MAX_ROW_CHARS * 2);
    let cut = fit(vec![(long.clone(), Vec::new()), ("short".into(), Vec::new()), ("é".repeat(MAX_ROW_CHARS + 1), Vec::new())]);
    assert_eq!((cut[0].0.chars().count(), cut[1].0.as_str(), cut[2].0.chars().count()), (MAX_ROW_CHARS, "short", MAX_ROW_CHARS));
    // A full screen of the longest rows still makes a frame under 64 KiB.
    let views = Views::default();
    views.open("d", "s", 1, None);
    let screen: Vec<&str> = vec![long.as_str(); MAX_HEIGHT];
    let frame = frame(&views, "d", "s", 1, &screen).unwrap();
    assert!(frame.to_string().len() < 64 * 1024, "{}", frame.to_string().len());
}

/// Two windows of one phone. One holds a confirmed frame; the other hides and shows, which lets go of the session and takes it up
/// again. When the first comes back naming its frame it must not be taken for the second's: that would build on a screen it
/// does not hold, and those rows would stay wrong until they changed.
#[test]
fn a_frame_number_outlives_its_slot_so_another_window_is_not_mistaken_for_it() {
    let views = Views::default();
    views.open("phone", "s1", 1, None);
    let a = frame(&views, "phone", "s1", 1, &["what window A saw"]).unwrap()["rev"].as_u64().unwrap();
    views.ack("phone", "s1", 1, a);
    // Window B takes over, is hidden, and shows again: the slot goes and comes.
    views.open("phone", "s1", 2, None);
    views.close("phone", "s1", 2);
    views.open("phone", "s1", 2, None);
    let b = frame(&views, "phone", "s1", 2, &["what window B saw"]).unwrap()["rev"].as_u64().unwrap();
    assert!(b > a, "{b} after {a}");
    views.ack("phone", "s1", 2, b);
    // Window A comes back with what it holds: not what was confirmed last, so it is sent the whole screen.
    views.open("phone", "s1", 3, Some(a));
    let back = frame(&views, "phone", "s1", 3, &["what window B saw"]).unwrap();
    assert_eq!(back["base"], Value::Null, "{back}");
    assert_eq!(back["rows"], json!([[0, "what window B saw"]]));
    // Another phone or session never shares a number either.
    views.open("tablet", "s2", 4, None);
    assert!(frame(&views, "tablet", "s2", 4, &["x"]).unwrap()["rev"].as_u64().unwrap() > back["rev"].as_u64().unwrap());
}

#[test]
fn frames_follow_the_last_confirmed_one_and_resume_across_connections() {
    let views = Views::default();
    views.open("phone", "s1", 1, None);
    let first = frame(&views, "phone", "s1", 1, &["one", "two"]).unwrap();
    assert_eq!(first["base"], Value::Null);
    assert_eq!(first["rev"], 1);
    assert_eq!(first["rows"], json!([[0, "one"], [1, "two"]]));
    assert!(first["server_ts"].as_u64().unwrap() > 0 && first["level"] == 0, "{first}");
    assert!(frame(&views, "phone", "s1", 1, &["one", "two"]).is_none(), "nothing changed, nothing sent");
    // Nothing is confirmed yet: the next frame is whole again, and says so.
    let second = frame(&views, "phone", "s1", 1, &["one", "three"]).unwrap();
    assert_eq!((second["base"].clone(), second["rev"].clone(), second["rows"].clone()), (Value::Null, json!(2), json!([[0, "one"], [1, "three"]])));
    views.ack("phone", "s1", 1, 2);
    // From a confirmed frame the next carries only what differs from it.
    let third = frame(&views, "phone", "s1", 1, &["one", "three", "four"]).unwrap();
    assert_eq!((third["base"].clone(), third["rows"].clone()), (json!(2), json!([[2, "four"]])));
    // The phone confirms frame 3 late: frames sent before that still follow frame 2, and say everything since.
    let fourth = frame(&views, "phone", "s1", 1, &["one", "three", "four", "five"]).unwrap();
    assert_eq!((fourth["base"].clone(), fourth["rows"].clone()), (json!(2), json!([[2, "four"], [3, "five"]])));
    views.ack("phone", "s1", 1, 4);

    // The connection drops and the phone comes back on another with the last frame it confirmed.
    views.leave("phone", 1);
    views.open("phone", "s1", 2, Some(4));
    assert!(views.frame("phone", "s1", 1, &snapshot(&["x"]), MAX_HEIGHT, Level::L0).is_err(), "the old connection no longer follows");
    let resumed = frame(&views, "phone", "s1", 2, &["one", "three", "four", "five", "six"]).unwrap();
    assert_eq!((resumed["base"].clone(), resumed["rows"].clone(), resumed["rev"].clone()), (json!(4), json!([[4, "six"]]), json!(5)), "numbers are not reused");

    // A phone that lost its place (or a different device) gets the whole view.
    views.open("phone", "s1", 3, Some(3));
    let whole = frame(&views, "phone", "s1", 3, &["one", "three", "four", "five", "six"]).unwrap();
    assert_eq!(whole["base"], Value::Null);
    assert_eq!(whole["rows"].as_array().unwrap().len(), 5);
    views.open("other", "s1", 4, Some(4));
    assert_eq!(frame(&views, "other", "s1", 4, &["z"]).unwrap()["base"], Value::Null);
}

#[test]
fn at_most_four_frames_wait_for_an_acknowledgement() {
    let views = Views::default();
    views.open("p", "s", 1, None);
    for n in 1..=WINDOW_FRAMES {
        let lines = [format!("line {n}")];
        let sent = frame(&views, "p", "s", 1, &[lines[0].as_str()]);
        assert_eq!(sent.map(|f| f["rev"].as_u64().unwrap()), Some(n as u64));
    }
    let before = views.frame("p", "s", 1, &snapshot(&["line 5"]), MAX_HEIGHT, Level::L0);
    assert!(matches!(before, Ok(Next::Blocked)), "the fifth waits");
    // Acknowledging frame 2 makes room, and what goes next is the latest state, after frame 2.
    views.ack("p", "s", 1, 2);
    let after = frame(&views, "p", "s", 1, &["line 5"]).unwrap();
    assert_eq!((after["base"].clone(), after["rows"].clone()), (json!(2), json!([[0, "line 5"]])));
    // An acknowledgement of a frame never sent, or an old one, changes nothing.
    views.ack("p", "s", 1, 99);
    views.ack("p", "s", 1, 1);
    assert_eq!(views.slot("p", "s").unwrap().lock().acked.as_ref().unwrap().rev, 2);
}

#[test]
fn a_phone_that_cannot_acknowledge_is_not_held_back_and_frames_follow_the_last_sent() {
    let views = Views::default();
    views.open_as("old", "s", 1, None, true);
    let mut previous = None;
    for n in 1..=(2 * WINDOW_FRAMES) {
        let line = format!("line {n}");
        let sent = frame(&views, "old", "s", 1, &[line.as_str()]).expect("never blocked");
        assert_eq!(sent["base"], previous.map_or(Value::Null, |rev: u64| json!(rev)), "frame {n} follows the one before");
        previous = sent["rev"].as_u64();
    }
    // An acknowledging phone, for contrast, is stopped after four.
    views.open("new", "s", 2, None);
    let sent: usize = (0..2 * WINDOW_FRAMES).filter(|n| frame(&views, "new", "s", 2, &[format!("line {n}").as_str()]).is_some()).count();
    assert_eq!(sent, WINDOW_FRAMES);
}

#[test]
fn the_window_is_bytes_too() {
    let views = Views::default();
    views.open("p", "s", 1, None);
    // Screens of long rows: a frame is about 55 KB, so two fit in 128 KiB and a third is the last.
    let big = |c: char| vec![c.to_string().repeat(280); 195];
    let mut frames = 0;
    for c in ['a', 'b', 'c', 'd'] {
        let lines = big(c);
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        match views.frame("p", "s", 1, &snapshot(&refs), MAX_HEIGHT, Level::L0).unwrap() {
            Next::Frame { text, .. } => {
                assert!(text.len() < 64 * 1024, "{}", text.len());
                frames += 1;
            }
            Next::Blocked => break,
            Next::Same => unreachable!(),
        }
    }
    assert_eq!(frames, 3, "the window is {WINDOW_BYTES} bytes, not only {WINDOW_FRAMES} frames");
}

#[test]
fn when_the_machine_is_loaded_a_frame_carries_the_bottom_rows_that_fit_and_the_rest_follows() {
    let views = Views::default();
    views.open("p", "s", 1, None);
    let lines: Vec<String> = (0..60).map(|i| format!("{i:03} {}", "x".repeat(290))).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let snap = snapshot(&refs);
    let Ok(Next::Frame { text, more }) = views.frame("p", "s", 1, &snap, MAX_HEIGHT, Level::L3) else { panic!("a frame") };
    let first: Value = serde_json::from_str(&text).unwrap();
    assert!(text.len() <= 16 * 1024, "{} bytes at L3", text.len());
    assert!(more, "not everything fit");
    let sent: Vec<u64> = first["rows"].as_array().unwrap().iter().map(|r| r[0].as_u64().unwrap()).collect();
    assert_eq!(*sent.last().unwrap(), 59, "the bottom row first");
    assert!(sent.len() < 60 && sent.windows(2).all(|w| w[1] == w[0] + 1), "{sent:?}");
    assert_eq!(first["level"], 3);
    // Once it is confirmed, the rest goes (in as many frames as it takes), and nothing is sent twice.
    let mut got = sent.len();
    let mut rev = first["rev"].as_u64().unwrap();
    loop {
        views.ack("p", "s", 1, rev);
        match views.frame("p", "s", 1, &snap, MAX_HEIGHT, Level::L3).unwrap() {
            Next::Frame { text, .. } => {
                let frame: Value = serde_json::from_str(&text).unwrap();
                got += frame["rows"].as_array().unwrap().len();
                rev = frame["rev"].as_u64().unwrap();
            }
            Next::Same => break,
            Next::Blocked => panic!("blocked after an acknowledgement"),
        }
    }
    assert_eq!(got, 60);
}

#[test]
fn a_phone_that_wants_fewer_rows_gets_the_last_of_them() {
    let views = Views::default();
    views.open("phone", "s1", 1, None);
    let mut snap = snapshot(&["a", "b", "c", "d"]);
    snap.cursor = Some((3, 2));
    let frame = json_of(views.frame("phone", "s1", 1, &snap, 2, Level::L0)).unwrap();
    assert_eq!((frame["height"].clone(), frame["rows"].clone(), frame["cursor"].clone()), (json!(2), json!([[0, "c"], [1, "d"]]), json!([1, 2])));
    // A cursor above the rows it shows is not shown.
    snap.cursor = Some((0, 0));
    let frame = json_of(views.frame("phone", "s1", 1, &snap, 2, Level::L0)).unwrap();
    assert_eq!(frame["cursor"], Value::Null);
}

#[test]
fn what_was_confirmed_is_kept_for_five_minutes_after_leaving() {
    let views = Views::default();
    views.open("phone", "s1", 1, None);
    frame(&views, "phone", "s1", 1, &["a"]).unwrap();
    views.ack("phone", "s1", 1, 1);
    views.leave("phone", 1);
    views.slot("phone", "s1").unwrap().lock().left = Some(Instant::now() - RESUME_TTL - Duration::from_secs(1));
    views.open("phone", "s2", 1, None);
    assert!(!views.slots.lock().contains_key(&("phone".to_string(), "s1".to_string())), "expired slots are dropped");
}

#[test]
fn the_resume_cache_has_limits_and_drops_the_least_recently_used() {
    let views = Views::default();
    // A device keeps twenty sessions; the twenty-first pushes out the one used longest ago.
    for i in 0..=RESUME_SESSIONS_PER_DEVICE {
        views.open("phone", &format!("s{i}"), i as u64, None);
        views.leave("phone", i as u64);
    }
    let held = |views: &Views, d: &str| views.slots.lock().keys().filter(|k| k.0 == d).count();
    assert_eq!(held(&views, "phone"), RESUME_SESSIONS_PER_DEVICE);
    assert!(!views.slots.lock().contains_key(&("phone".to_string(), "s0".to_string())));
    // Eight devices; a ninth takes the place of the one used longest ago.
    for d in 0..=RESUME_DEVICES {
        views.open(&format!("device{d}"), "s", 100 + d as u64, None);
        views.leave(&format!("device{d}"), 100 + d as u64);
    }
    let devices: std::collections::HashSet<String> = views.slots.lock().keys().map(|k| k.0.clone()).collect();
    assert_eq!(devices.len(), RESUME_DEVICES, "{devices:?}");
    assert!(devices.contains(&format!("device{RESUME_DEVICES}")));
    // What a phone that is connected follows is never dropped for the cache's sake.
    views.open("live", "s", 500, None);
    for d in 0..20 {
        views.open(&format!("other{d}"), "s", 600 + d, None);
        views.leave(&format!("other{d}"), 600 + d);
    }
    assert!(views.slots.lock().contains_key(&("live".to_string(), "s".to_string())));
    // Short of memory, everything nobody follows goes; busy for other reasons, it stays.
    let before = views.slots.lock().len();
    assert!(before > 1);
    views.load.set_reasons_for_test(Level::L3, &["cpu"]);
    views.sweep();
    assert_eq!(views.slots.lock().len(), before, "L3 for CPU or lag frees almost nothing: kept");
    views.load.set_reasons_for_test(Level::L3, &["memory"]);
    views.sweep();
    assert_eq!(views.slots.lock().len(), 1);
}

#[test]
fn prompt_wait_and_title_changes_are_frames_too() {
    let views = Views::default();
    views.open("p", "s", 1, None);
    frame(&views, "p", "s", 1, &["a"]).unwrap();
    views.ack("p", "s", 1, 1);
    let mut snap = snapshot(&["a"]);
    snap.waiting_since = Some(5);
    let frame = json_of(views.frame("p", "s", 1, &snap, MAX_HEIGHT, Level::L0)).unwrap();
    assert_eq!((frame["rows"].clone(), frame["waiting_since"].clone()), (json!([]), json!(5)));
}

fn session() -> Arc<Session> {
    Session::new(1, SessionSpec { id: "s1".into(), kind: "shell".into(), cwd: ".".into(), ..Default::default() }, 80, 24)
}

fn follow(views: &Arc<Views>, device: &str, conn: u64, s: &Arc<Session>, height: usize, out: mpsc::Sender<String>) -> tokio::task::JoinHandle<()> {
    let acked = views.open(device, "s1", conn, None);
    tokio::spawn(run(Follow { views: views.clone(), device: device.into(), conn, id: "s1".into(), height, session: Arc::downgrade(s), out, focused: Arc::new(AtomicBool::new(true)), acked }))
}

/// The frames that arrive in `ms`, each confirmed as a phone does.
async fn frames_in(views: &Views, who: (&str, u64), rx: &mut mpsc::Receiver<String>, ms: u64) -> Vec<Value> {
    let mut got = Vec::new();
    let end = tokio::time::Instant::now() + Duration::from_millis(ms);
    while let Ok(Some(f)) = tokio::time::timeout_at(end, rx.recv()).await {
        let frame: Value = serde_json::from_str(&f).unwrap();
        views.ack(who.0, "s1", who.1, frame["rev"].as_u64().unwrap());
        got.push(frame);
    }
    got
}

#[tokio::test]
async fn a_session_printing_flat_out_costs_ten_frames_a_second() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(8);
    let task = follow(&views, "phone", 1, &s, 50, out);
    // Output as often as the timer allows, for a second.
    let printer = {
        let s = s.clone();
        tokio::spawn(async move {
            let start = Instant::now();
            let mut i = 0;
            while start.elapsed() < Duration::from_secs(1) {
                s.ingest(format!("line {i}\r\n").as_bytes());
                i += 1;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
    };
    let frames = frames_in(&views, ("phone", 1), &mut rx, 1100).await;
    printer.await.unwrap();
    assert!((5..=12).contains(&frames.len()), "{} frames in a second", frames.len());
    let last = frames.last().unwrap();
    assert!(last["rows"].as_array().unwrap().iter().any(|r| r[1].as_str().unwrap().starts_with("line ")), "{last}");
    task.abort();
}

#[tokio::test]
async fn an_idle_session_sends_nothing_and_a_change_arrives_at_once() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(8);
    let task = follow(&views, "phone", 1, &s, 50, out);
    assert_eq!(frames_in(&views, ("phone", 1), &mut rx, 400).await.len(), 1, "the first view, then nothing while nothing changes");
    let at = Instant::now();
    s.ingest(b"hello\r\n");
    let frame: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_millis(500), rx.recv()).await.unwrap().unwrap()).unwrap();
    assert!(at.elapsed() < Duration::from_millis(150), "{:?}", at.elapsed());
    assert_eq!(frame["rows"], json!([[0, "hello"]]));
    task.abort();
}

#[tokio::test]
async fn a_slow_socket_gets_the_latest_state_not_a_queue() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(1);
    let task = follow(&views, "phone", 1, &s, 50, out);
    // Nobody reads for a while, and the session prints meanwhile.
    for i in 0..20 {
        s.ingest(format!("old {i}\r\n").as_bytes());
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    s.ingest(b"newest\r\n");
    let frames = frames_in(&views, ("phone", 1), &mut rx, 600).await;
    assert!(frames.len() <= 3, "{} frames queued", frames.len());
    let text = frames.iter().flat_map(|f| f["rows"].as_array().unwrap().clone()).map(|r| r[1].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(text.iter().any(|t| t == "newest"), "{text:?}");
    task.abort();
}

#[tokio::test]
async fn a_phone_that_never_acknowledges_gets_four_frames_and_then_the_latest_state_once_it_does() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(16);
    let task = follow(&views, "phone", 1, &s, 50, out);
    for i in 0..12 {
        s.ingest(format!("line {i}\r\n").as_bytes());
        tokio::time::sleep(Duration::from_millis(130)).await;
    }
    let mut got = Vec::new();
    while let Ok(f) = rx.try_recv() {
        got.push(serde_json::from_str::<Value>(&f).unwrap());
    }
    assert_eq!(got.len(), WINDOW_FRAMES, "{} frames with no acknowledgement", got.len());
    views.ack("phone", "s1", 1, got[1]["rev"].as_u64().unwrap());
    let next: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap()).unwrap();
    assert_eq!(next["base"], got[1]["rev"], "it follows what was confirmed");
    assert!(next["rows"].as_array().unwrap().iter().any(|r| r[1] == "line 11"), "the latest state: {next}");
    task.abort();
}

#[tokio::test]
async fn phones_share_one_render_which_stops_with_the_last_of_them() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out1, mut rx1) = mpsc::channel(8);
    let (out2, mut rx2) = mpsc::channel(8);
    let first = follow(&views, "one", 1, &s, 50, out1);
    let second = follow(&views, "two", 2, &s, 10, out2);
    s.ingest(b"a\r\nb\r\nc\r\n");
    let (a, b) = (frames_in(&views, ("one", 1), &mut rx1, 400).await, frames_in(&views, ("two", 2), &mut rx2, 400).await);
    assert_eq!(views.feeds.lock().len(), 1, "one render for both");
    assert_eq!((a.last().unwrap()["height"].clone(), b.last().unwrap()["height"].clone()), (json!(3), json!(3)));
    first.abort();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(views.feeds.lock().len(), 1, "still followed");
    second.abort();
    // The render ends when its last follower is gone.
    let ended = ps_wait(|| views.feeds.lock().is_empty()).await;
    assert!(ended, "the render outlived its followers");
}

async fn ps_wait(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..40 {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn a_busy_machine_gets_fewer_frames_and_the_sessions_in_the_background_least() {
    let s = session();
    let load = Load::new();
    let views = Arc::new(Views::new(load.clone()));
    let printer = |s: Arc<Session>| {
        tokio::spawn(async move {
            let start = Instant::now();
            let mut i = 0;
            while start.elapsed() < Duration::from_millis(1700) {
                s.ingest(format!("line {i}\r\n").as_bytes());
                i += 1;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    };
    let count = |level: Level, focused: bool| {
        let (s, views, load) = (s.clone(), views.clone(), load.clone());
        async move {
            load.set_for_test(level);
            let (out, mut rx) = mpsc::channel(8);
            let acked = views.open("phone", "s1", 7, None);
            let flag = Arc::new(AtomicBool::new(focused));
            let task = tokio::spawn(run(Follow { views: views.clone(), device: "phone".into(), conn: 7, id: "s1".into(), height: 50, session: Arc::downgrade(&s), out, focused: flag, acked }));
            let feeder = printer(s.clone());
            let frames = frames_in(&views, ("phone", 7), &mut rx, 1500).await.len();
            feeder.await.unwrap();
            task.abort();
            views.close("phone", "s1", 7);
            frames
        }
    };
    let calm = count(Level::L0, true).await;
    let loaded = count(Level::L2, true).await;
    let loaded_background = count(Level::L2, false).await;
    let overloaded_background = count(Level::L3, false).await;
    assert!(calm >= 6, "{calm} frames in 1.5 s when calm");
    assert!((4..=7).contains(&loaded), "{loaded} frames at L2 (250 ms apart)");
    assert!((1..=3).contains(&loaded_background), "{loaded_background} frames of a background session at L2 (1 s apart)");
    assert_eq!(overloaded_background, 0, "background sessions pause at L3");
}

#[tokio::test]
async fn typing_into_a_session_gets_its_echo_at_the_calm_rate_even_when_the_machine_is_overloaded() {
    let s = session();
    let load = Load::new();
    load.set_for_test(Level::L3);
    let views = Arc::new(Views::new(load));
    let (out, mut rx) = mpsc::channel(8);
    let task = follow(&views, "phone", 1, &s, 50, out);
    assert_eq!(frames_in(&views, ("phone", 1), &mut rx, 200).await.len(), 1, "the first view");
    // Output now waits for the L3 gap (a second)…
    s.ingest(b"quiet\r\n");
    assert!(frames_in(&views, ("phone", 1), &mut rx, 300).await.is_empty());
    // …unless somebody types: the echo of a key is what they wait for.
    views.boost("s1");
    let at = Instant::now();
    s.ingest(b"echo\r\n");
    let frames = frames_in(&views, ("phone", 1), &mut rx, 400).await;
    assert!(!frames.is_empty() && at.elapsed() < Duration::from_millis(600), "{} frames", frames.len());
    let text: String = frames.iter().flat_map(|f| f["rows"].as_array().unwrap().iter().map(|r| r[1].as_str().unwrap().to_string())).collect();
    assert!(text.contains("echo"), "{text}");
    task.abort();
}

/// How fast three sessions take output in, flat out, for `seconds`, in MB/s: with `phones`
/// phones following all of them (frames serialized and dropped as a socket would take them).
async fn ingest_rate(phones: usize, seconds: f64) -> f64 {
    let sessions: Vec<Arc<Session>> = (0..3).map(|i| Session::new(i, SessionSpec { id: format!("s{i}"), kind: "shell".into(), cwd: ".".into(), ..Default::default() }, 120, 30)).collect();
    let views = Arc::new(Views::default());
    let mut tasks = Vec::new();
    for p in 0..phones {
        for (i, s) in sessions.iter().enumerate() {
            let (out, mut rx) = mpsc::channel::<String>(8);
            let acked = views.open(&format!("p{p}"), &format!("s{i}"), p as u64, None);
            tasks.push(tokio::spawn(run(Follow { views: views.clone(), device: format!("p{p}"), conn: p as u64, id: format!("s{i}"), height: 200, session: Arc::downgrade(s), out, focused: Arc::new(AtomicBool::new(true)), acked })));
            let (views, device, id, conn) = (views.clone(), format!("p{p}"), format!("s{i}"), p as u64);
            tasks.push(tokio::spawn(async move {
                while let Some(f) = rx.recv().await {
                    if let Some(rev) = serde_json::from_str::<Value>(&f).ok().and_then(|f| f["rev"].as_u64()) {
                        views.ack(&device, &id, conn, rev);
                    }
                }
            }));
        }
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let total = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let feeders: Vec<_> = sessions
        .iter()
        .map(|s| {
            let (s, stop, total) = (s.clone(), stop.clone(), total.clone());
            std::thread::spawn(move || {
                // 64 KiB reads of coloured lines, as the PTY reader thread gets them.
                let mut chunk = String::new();
                let mut n = 0u64;
                while chunk.len() < 64 * 1024 {
                    n += 1;
                    chunk.push_str(&format!("\x1b[32mline {n:08}\x1b[0m {}\r\n", "0123456789abcdef".repeat(4)));
                }
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    s.ingest(chunk.as_bytes());
                    total.fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::Relaxed);
                }
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for f in feeders {
        f.join().unwrap();
    }
    for t in tasks {
        t.abort();
    }
    total.load(std::sync::atomic::Ordering::Relaxed) as f64 / seconds / 1e6
}

/// The phones' effect on how fast output is taken in. Meaningful in a release build only:
/// `cargo test --release -p kelpied --bin kelpied -- --ignored ingest_speed --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn ingest_speed_with_eight_phones() {
    let (mut without, mut with) = (Vec::new(), Vec::new());
    // Alternating, and many: a run varies by ten percent on its own.
    for _ in 0..7 {
        without.push(ingest_rate(0, 2.5).await);
        with.push(ingest_rate(8, 2.5).await);
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };
    let (a, b) = (median(&mut without), median(&mut with));
    println!("ingest, three sessions flat out: {a:.1} MB/s without phones ({without:.1?}), {b:.1} MB/s with eight ({with:.1?}), {:+.1} %", (b / a - 1.0) * 100.0);
    // The target is 5 %, but one invocation varies by about 10 % on its own (ten invocations are
    // needed to see it): this catches a real slowdown, not noise.
    assert!(b >= a * 0.85, "ingest slowed from {a:.1} to {b:.1} MB/s");
}

#[tokio::test]
async fn a_closed_session_ends_its_tasks() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(8);
    let task = follow(&views, "phone", 1, &s, 50, out);
    frames_in(&views, ("phone", 1), &mut rx, 200).await;
    drop(s);
    tokio::time::timeout(Duration::from_secs(2), task).await.expect("the task ends with the session").unwrap();
    assert!(views.slots.lock().is_empty());
    assert!(ps_wait(|| views.feeds.lock().is_empty()).await);
}

#[tokio::test]
async fn a_session_that_redraws_everything_is_followed_at_five_frames_a_second() {
    let s = session();
    let views = Arc::new(Views::default());
    let (out, mut rx) = mpsc::channel(64);
    let task = follow(&views, "phone", 1, &s, 200, out);
    let printer = {
        let s = s.clone();
        tokio::spawn(async move {
            let start = Instant::now();
            let mut i = 0u64;
            // A screenful of fresh long lines each time: every frame is heavy.
            while start.elapsed() < Duration::from_secs(2) {
                for n in 0..250 {
                    s.ingest(format!("{i:06} {n:03} {}\r\n", "abcdef0123456789".repeat(5)).as_bytes());
                }
                i += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    };
    let frames = frames_in(&views, ("phone", 1), &mut rx, 2200).await;
    printer.await.unwrap();
    let heavy = frames.iter().filter(|f| f.to_string().len() > 8 * 1024).count();
    assert!(heavy > 3, "{heavy} heavy frames");
    assert!(frames.len() <= 14, "{} frames in two seconds", frames.len());
    task.abort();
}
