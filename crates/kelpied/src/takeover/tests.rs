use super::*;
use crate::auth::Role;

/// A daemon with an app that provides browser panes (answering as `answer` says), and a phone connection's lane.
struct Rig {
    d: Arc<Daemon>,
    out: mpsc::Sender<String>,
    phone: mpsc::Receiver<String>,
    /// What the app was told without a request.
    notes: Arc<Mutex<Vec<Value>>>,
}

const APP: u64 = 900;

/// How the app answers a start.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    Ok,
    Fail,
    /// After this many milliseconds.
    Slow(u64),
}

fn rig() -> Rig {
    rig_with(Start::Ok)
}

fn rig_with(start: Start) -> Rig {
    let dir = std::env::temp_dir().join(format!("kelpie-takeover-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = Daemon::with_secrets(dir, std::path::PathBuf::from("kelpied"), crate::notify::Memory::new());
    // Devices given control, as the store has them: a hold rests on its record as well as on its grant.
    d.mobile.add_test_controller("phone");
    d.mobile.add_test_controller("tablet");
    let (tx, mut rx) = crate::session::client_channel();
    d.providers.register(APP, &Role::App, "browser", None, &tx).unwrap();
    let notes = Arc::new(Mutex::new(Vec::new()));
    let (app, kept) = (d.clone(), notes.clone());
    tokio::spawn(async move {
        while let Some(o) = rx.recv().await {
            let m: Value = serde_json::from_slice(&o.data[5..]).unwrap();
            if let Some(id) = m["preq"].as_u64() {
                let (app, method) = (app.clone(), m["method"].as_str().unwrap_or_default().to_string());
                tokio::spawn(async move {
                    let answer = match method.as_str() {
                        "browser.panes" => json!({"result": {"panes": [{"pane": "browser-a", "title": "Sign in", "host": "accounts.example", "project": "p1", "project_name": "Shop"}]}}),
                        "browser.takeover_start" => match start {
                            Start::Fail => json!({"error": {"message": "no such pane"}}),
                            Start::Slow(ms) => {
                                tokio::time::sleep(Duration::from_millis(ms)).await;
                                json!({"result": {"title": "Sign in", "host": "accounts.example"}})
                            }
                            Start::Ok => json!({"result": {"title": "Sign in", "host": "accounts.example"}}),
                        },
                        _ => json!({"result": true}),
                    };
                    let mut reply = answer;
                    reply["preq"] = json!(id);
                    app.providers.reply(APP, &reply);
                });
            } else {
                kept.lock().push(m);
            }
        }
    });
    let (out, phone) = mpsc::channel(16);
    Rig { d, out, phone, notes }
}

impl Rig {
    fn phone(&self) -> Phone<'_> {
        Phone { device: "phone", name: "Phone", conn: 1, out: &self.out }
    }

    async fn verb(&self, verb: &str, req: Value) -> Result<Option<Value>, Refused> {
        self.d.takeover.phone_verb(&self.d, self.phone(), verb, &req).await
    }

    async fn start(&self) -> String {
        let reply = self.verb("tk_start", json!({"pane": "browser-a"})).await.unwrap().unwrap();
        reply["tk"].as_str().unwrap().to_string()
    }

    fn frame(&self, tk: &str, data: &str) {
        self.d.takeover.on_event(&self.d, APP, &json!({"kind": "frame", "tk": tk, "data": data, "meta": {"deviceWidth": 800, "deviceHeight": 600}}));
    }

    async fn next(&mut self, kind: &str) -> Option<Value> {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            match tokio::time::timeout(Duration::from_millis(100), self.phone.recv()).await {
                Ok(Some(m)) => {
                    let v: Value = serde_json::from_str(&m).unwrap();
                    if v["type"] == kind {
                        return Some(v);
                    }
                }
                Ok(None) => return None,
                Err(_) => {}
            }
        }
        None
    }

    /// What the app was told, once its task has taken it.
    async fn told_now(&self, method: &str) -> Vec<Value> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.told(method)
    }

    fn told(&self, method: &str) -> Vec<Value> {
        self.notes.lock().iter().filter(|n| n["pnote"] == method).map(|n| n["params"].clone()).collect()
    }
}

#[tokio::test]
async fn panes_come_from_the_app_and_a_takeover_streams_the_newest_frame_on_credit() {
    let mut r = rig();
    let panes = r.verb("panes", json!({})).await.unwrap().unwrap();
    assert_eq!(panes["panes"][0]["host"], "accounts.example");
    assert_eq!(panes["panes"][0]["held"], false);
    let tk = r.start().await;
    assert_eq!(r.verb("panes", json!({})).await.unwrap().unwrap()["panes"][0]["held"], false, "its own hold is not taken from it");
    let (out2, _rx2) = mpsc::channel(4);
    let tablet = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2 };
    assert_eq!(r.d.takeover.phone_verb(&r.d, tablet, "panes", &json!({})).await.unwrap().unwrap()["panes"][0]["held"], true, "another device sees it taken");
    r.frame(&tk, "one");
    let first = r.next("tk_frame").await.expect("a frame");
    assert_eq!((first["seq"].as_u64(), first["data"].as_str(), first["meta"]["deviceWidth"].as_u64()), (Some(1), Some("one"), Some(800)));
    // Frames that come while the phone has no credit are not queued: the newest replaces the others.
    r.frame(&tk, "two");
    r.next("tk_frame").await.expect("the second credit");
    for data in ["three", "four", "five"] {
        r.frame(&tk, data);
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    r.verb("tk_ack", json!({"tk": tk, "seq": 2})).await.unwrap();
    let next = r.next("tk_frame").await.expect("one more once acknowledged");
    assert_eq!((next["seq"].as_u64(), next["data"].as_str()), (Some(3), Some("five")));
    assert!(r.next("tk_fhb").await.is_some(), "a heartbeat, frames or not");
    // Stop from the phone: the app is told, and the audit log has the start and the end and nothing typed.
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 10, "y": 20}], "st": now_millis(), "w": 1})).await.unwrap();
    r.verb("tk_stop", json!({"tk": tk})).await.unwrap();
    assert_eq!(r.next("tk_end").await.unwrap()["reason"], "phone");
    assert_eq!(r.told_now("browser.takeover_stop").await.len(), 1);
    assert_eq!(r.d.takeover.count(), 0);
    let audit = r.d.mobile.audit_of(20, None).to_string();
    assert!(audit.contains("takeover_start") && audit.contains("takeover_stop") && !audit.contains("\"x\""), "{audit}");
}

#[tokio::test]
async fn a_revoke_ends_the_hold_within_a_second_and_input_stops_at_once() {
    let mut r = rig();
    let tk = r.start().await;
    let at = std::time::Instant::now();
    let _ = r.d.mobile.revoke("phone");
    let late = r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 1, "y": 1}], "st": now_millis(), "w": 1})).await;
    assert_eq!(late.unwrap_err().code, "tk_gone", "the grant is checked on every input");
    assert_eq!(r.next("tk_end").await.expect("told")["reason"], "revoked");
    // The hold looks at its grant every `WATCH` (250 ms) and a revoke wakes it, so a second is what a person gets. The bound here is
    // wider because it also measures the test runner: on a loaded Windows runner (the suite took three minutes) it was 1.3 s.
    assert!(at.elapsed() < Duration::from_secs(3), "{:?}", at.elapsed());
    assert!(r.told_now("browser.takeover_input").await.is_empty());
    assert_eq!(r.told("browser.takeover_stop").len(), 1, "the app lets go of the pane");
    assert_eq!(r.d.takeover.count(), 0);
}

/// Shortens a hold's idle time and the window a dropped link keeps it for.
fn shorten(r: &Rig, tk: &str, idle: Duration, rebind: Duration) {
    let hold = r.d.takeover.hold(tk).unwrap();
    {
        let mut st = hold.state.lock();
        st.idle = idle;
        st.rebind = rebind;
    }
    hold.wake.notify_one();
}

#[tokio::test]
async fn a_hold_nobody_types_into_ends_after_ten_minutes() {
    let mut r = rig();
    let tk = r.start().await;
    shorten(&r, &tk, Duration::from_millis(1500), REBIND_WINDOW);
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "key", "key": "Tab"}], "st": now_millis(), "w": 1})).await.unwrap();
    }
    assert_eq!(r.d.takeover.count(), 1, "typing starts the time over");
    assert_eq!(r.next("tk_end").await.expect("told")["reason"], "idle");
    assert_eq!(r.told_now("browser.takeover_stop").await[0]["reason"], "idle");
}

#[tokio::test]
async fn a_dropped_link_keeps_the_hold_for_the_same_device_for_a_while() {
    let r = rig();
    let tk = r.start().await;
    r.d.takeover.link_closed(1);
    let (out2, mut phone2) = mpsc::channel(16);
    let other = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2 };
    assert_eq!(r.d.takeover.phone_verb(&r.d, other, "tk_rebind", &json!({"tk": tk})).await.unwrap_err().code, "tk_gone", "another device cannot take it");
    let back = Phone { device: "phone", name: "Phone", conn: 3, out: &out2 };
    r.d.takeover.phone_verb(&r.d, back, "tk_rebind", &json!({"tk": tk})).await.unwrap();
    assert!(r.told_now("browser.takeover_set").await.iter().any(|s| s["fresh"] == true), "a fresh frame after the gap");
    r.frame(&tk, "after");
    let v: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(2), phone2.recv()).await.unwrap().unwrap()).unwrap();
    assert_eq!(v["type"], "tk_frame");
    // Gone for longer than the window: released.
    shorten(&r, &tk, IDLE_STOP, Duration::from_millis(800));
    r.d.takeover.link_closed(3);
    tokio::time::sleep(WATCH).await;
    assert_eq!(r.d.takeover.count(), 1, "within the window it waits");
    tokio::time::sleep(Duration::from_millis(800) + WATCH * 2).await;
    assert_eq!(r.d.takeover.count(), 0);
}

#[tokio::test]
async fn the_app_going_away_ends_its_holds() {
    let mut r = rig();
    r.start().await;
    r.d.takeover.provider_gone(&r.d, APP + 1);
    assert_eq!(r.d.takeover.count(), 1, "only the hold's own provider counts");
    r.d.takeover.provider_gone(&r.d, APP);
    assert_eq!(r.next("tk_end").await.unwrap()["reason"], "app_closed");
}

#[tokio::test]
async fn late_input_is_dropped_and_only_input_a_page_takes_goes() {
    let r = rig();
    let tk = r.start().await;
    let old = now_millis() - 1500;
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 5, "y": 5}], "st": old, "w": 1})).await.unwrap();
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 5, "y": 5}], "w": 1})).await.unwrap();
    assert!(r.told("browser.takeover_input").is_empty(), "a tap after a gap never clicks");
    assert_eq!(r.verb("tk_text", json!({"tk": tk, "text": "hunter2", "st": old, "w": 1})).await.unwrap_err().code, "not_sent");
    for bad in [json!([]), json!([{"k": "eval", "x": 1, "y": 1}]), json!([{"k": "tap", "x": -1, "y": 1}]), json!([{"k": "tap", "x": "1", "y": 1}]), json!([{"k": "key", "key": "F12"}]), json!(vec![json!({"k": "tap", "x": 1, "y": 1}); MAX_OPS + 1])] {
        assert_eq!(r.verb("tk_input", json!({"tk": tk, "ops": bad, "st": now_millis(), "w": 1})).await.unwrap_err().code, "bad_request", "{bad}");
    }
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "wheel", "x": 5, "y": 5, "dx": 0, "dy": 120}, {"k": "key", "key": "Enter"}], "st": now_millis(), "w": 1})).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(r.told("browser.takeover_input").len(), 1);
    let sent = r.verb("tk_text", json!({"tk": tk, "text": "hunter2", "st": now_millis(), "w": 1})).await.unwrap().unwrap();
    assert_eq!(sent["result"], "sent");
    let other = Phone { device: "phone", name: "Phone", conn: 9, out: &r.out };
    assert_eq!(r.d.takeover.phone_verb(&r.d, other, "tk_input", &json!({"tk": tk, "ops": [{"k": "tap", "x": 1, "y": 1}], "st": now_millis(), "w": 1})).await.unwrap_err().code, "tk_elsewhere");
}

#[tokio::test]
async fn a_busy_computer_starts_no_takeover_and_a_pane_has_one_holder() {
    let r = rig();
    r.d.mobile.load.set_for_test(Level::L2);
    assert_eq!(r.verb("tk_start", json!({"pane": "browser-a"})).await.unwrap_err().code, "host_busy");
    r.d.mobile.load.set_for_test(Level::L0);
    r.start().await;
    let (out2, _rx) = mpsc::channel(4);
    let tablet = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2 };
    assert_eq!(r.d.takeover.phone_verb(&r.d, tablet, "tk_start", &json!({"pane": "browser-a"})).await.unwrap_err().code, "tk_taken");
}

#[test]
fn a_frame_that_goes_fits_one_link_message_and_a_larger_one_steps_down() {
    let biggest = json!({"type": "tk_frame", "tk": "f".repeat(32), "seq": u64::MAX, "data": "A".repeat(MAX_FRAME_B64), "meta": {"deviceWidth": 1e9, "deviceHeight": 1e9, "pageScaleFactor": 1.0, "offsetTop": 0, "scrollOffsetX": 1e9, "scrollOffsetY": 1e9, "window": "popup"}, "server_ts": u64::MAX, "req": "r999999"}).to_string();
    assert!(biggest.len() < kelpie_link::MAX_APP_MESSAGE, "{}", biggest.len());
    let now = Instant::now();
    let mut ladder = Ladder::new(now);
    ladder.too_big(now);
    assert!(ladder.step().width < STEPS[0].width, "smaller frames next");
    for _ in 0..10 {
        ladder.too_big(now);
    }
    assert_eq!(ladder.step(), *STEPS.last().unwrap());
    assert!(STEPS.iter().all(|s| s.quality >= 40));
}

#[tokio::test]
async fn an_oversized_frame_is_not_sent() {
    let mut r = rig();
    let tk = r.start().await;
    r.frame(&tk, &"A".repeat(MAX_FRAME_B64 + 1));
    r.frame(&tk, "small");
    assert_eq!(r.next("tk_frame").await.unwrap()["data"], "small");
}

#[test]
fn the_ladder_drops_the_rate_first_and_climbs_back_slowly() {
    let t0 = Instant::now();
    let mut ladder = Ladder::new(t0);
    for _ in 0..3 {
        ladder.sample(Duration::from_millis(500), t0);
    }
    assert_eq!(ladder.step(), STEPS[1], "fewer frames before smaller ones");
    for _ in 0..10 {
        ladder.sample(Duration::from_millis(50), t0 + Duration::from_secs(1));
    }
    assert_eq!(ladder.step(), STEPS[1], "not up before the step has held 5 s");
    for _ in 0..10 {
        ladder.sample(Duration::from_millis(50), t0 + Duration::from_secs(7));
    }
    assert_eq!(ladder.step(), STEPS[0]);
    assert_eq!(STEPS[0].capped(Level::L2), Step { quality: 50, width: 960, fps: 4 });
    assert_eq!(STEPS[5].capped(Level::L1), STEPS[5], "a cap never raises");
    assert_eq!((STEPS[0].every_nth(), STEPS[2].every_nth()), (6, 30));
}

#[tokio::test]
async fn input_goes_with_the_window_it_was_meant_for_and_its_clock_and_only_so_much_of_it() {
    let r = rig();
    let tk = r.start().await;
    let st = now_millis();
    assert_eq!(r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 1, "y": 1}], "st": st})).await.unwrap_err().code, "bad_request", "no window: refused");
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 1, "y": 1}], "st": st, "w": 7})).await.unwrap();
    let sent = r.told_now("browser.takeover_input").await;
    assert_eq!((sent[0]["w"].as_u64(), sent[0]["st"].as_u64()), (Some(7), Some(st)), "the app checks both again");
    for _ in 0..(INPUT_PER_SECOND + 20) {
        r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis(), "w": 7})).await.unwrap();
    }
    assert!(r.told_now("browser.takeover_input").await.len() <= INPUT_PER_SECOND as usize + 1, "a flood is cut to a rate the page can take");
}

#[tokio::test]
async fn a_phone_that_stops_acknowledging_pauses_the_stream_without_spinning_and_its_ack_resumes_it() {
    let mut r = rig();
    let tk = r.start().await;
    r.frame(&tk, "one");
    let first = r.next("tk_frame").await.expect("a frame");
    // Not acknowledged: after PAUSE_AFTER the app is told to pause, and the heartbeat says so.
    tokio::time::sleep(PAUSE_AFTER + WATCH * 2).await;
    assert!(r.told("browser.takeover_set").iter().any(|s| s["paused"] == true), "{:?}", r.told("browser.takeover_set"));
    let mut paused_beat = false;
    for _ in 0..6 {
        if r.next("tk_fhb").await.expect("a heartbeat")["paused"] == true {
            paused_beat = true;
            break;
        }
    }
    assert!(paused_beat, "the heartbeat says it is paused");
    // A frame that comes now is not kept (the resume brings a fresh one), and the hold sleeps meanwhile instead of going round every millisecond.
    r.frame(&tk, "late");
    let hold = r.d.takeover.hold(&tk).unwrap();
    let before = hold.state.lock().wakes;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let woke = hold.state.lock().wakes - before;
    assert!(woke <= 6, "{woke} wakes in 500 ms while paused");
    let dropped = r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "tap", "x": 1, "y": 1}], "st": now_millis(), "w": 1})).await.unwrap();
    assert!(dropped.is_none() && r.told("browser.takeover_input").is_empty(), "no input while paused");
    // The acknowledgement resumes it with a fresh frame.
    r.verb("tk_ack", json!({"tk": tk, "seq": first["seq"]})).await.unwrap();
    let resumed = r.told_now("browser.takeover_set").await;
    assert!(resumed.last().is_some_and(|s| s["paused"] == false && s["fresh"] == true), "{resumed:?}");
    r.frame(&tk, "fresh");
    assert_eq!(r.next("tk_frame").await.expect("frames again")["data"], "fresh");
}

#[tokio::test]
async fn a_start_that_fails_tells_the_app_to_let_go() {
    let r = rig_with(Start::Fail);
    assert_eq!(r.verb("tk_start", json!({"pane": "browser-a"})).await.unwrap_err().code, "no_pane");
    let stops = r.told_now("browser.takeover_stop").await;
    assert_eq!(stops.len(), 1, "it may have started after all");
    assert_eq!(r.d.takeover.count(), 0);
    assert!(r.d.takeover.starting.lock().is_empty(), "nothing is left starting");
}

#[tokio::test]
async fn two_starts_at_once_for_one_pane_get_one_hold() {
    let r = rig_with(Start::Slow(300));
    let first = tokio::spawn({
        let (d, out) = (r.d.clone(), r.out.clone());
        async move {
            let phone = Phone { device: "phone", name: "Phone", conn: 1, out: &out };
            d.takeover.phone_verb(&d, phone, "tk_start", &json!({"pane": "browser-a"})).await.map(|v| v.is_some()).map_err(|e| e.code)
        }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (out2, _rx) = mpsc::channel(4);
    let tablet = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2 };
    assert_eq!(r.d.takeover.phone_verb(&r.d, tablet, "tk_start", &json!({"pane": "browser-a"})).await.unwrap_err().code, "tk_taken", "the pane is starting already");
    assert_eq!(r.verb("tk_start", json!({"pane": "browser-a"})).await.unwrap_err().code, "tk_taken", "and so is this device");
    assert_eq!(first.await.unwrap(), Ok(true));
    assert_eq!(r.d.takeover.count(), 1);
}

#[tokio::test]
async fn a_rebind_on_the_connection_that_holds_it_keeps_it() {
    let r = rig();
    let tk = r.start().await;
    r.verb("tk_rebind", json!({"tk": tk})).await.unwrap();
    assert_eq!(r.d.takeover.count(), 1);
}

#[tokio::test]
async fn a_lower_permission_ends_the_hold() {
    let mut r = rig();
    r.start().await;
    r.d.mobile.set_permission("phone", crate::mobile::Permission::Write).unwrap();
    assert_eq!(r.next("tk_end").await.expect("told")["reason"], "revoked");
    assert_eq!(r.d.takeover.count(), 0);
}

#[tokio::test]
async fn an_acknowledgement_under_an_older_number_while_paused_still_resumes_the_stream() {
    // The phone acknowledged frame 1, then got frames it never acknowledged (the same picture again, which the page does not load a second
    // time). Paused, it acknowledges 1 again, as the page does on a paused heartbeat: the stream must come back.
    let mut r = rig();
    let tk = r.start().await;
    r.frame(&tk, "one");
    let first = r.next("tk_frame").await.expect("a frame");
    r.verb("tk_ack", json!({"tk": tk, "seq": first["seq"]})).await.unwrap();
    for data in ["same", "same again"] {
        r.frame(&tk, data);
        r.next("tk_frame").await.expect("frames on credit");
    }
    tokio::time::sleep(PAUSE_AFTER + WATCH * 2).await;
    assert!(r.told("browser.takeover_set").iter().any(|s| s["paused"] == true));
    r.verb("tk_ack", json!({"tk": tk, "seq": first["seq"]})).await.unwrap();
    r.frame(&tk, "fresh");
    assert_eq!(r.next("tk_frame").await.expect("frames again")["data"], "fresh");
    tokio::time::sleep(PAUSE_AFTER / 2).await;
    assert!(!r.d.takeover.hold(&tk).unwrap().state.lock().paused, "and it does not pause again at once");
}

#[tokio::test]
async fn a_dropped_link_pauses_the_app_until_the_device_is_back() {
    let r = rig();
    let tk = r.start().await;
    r.d.takeover.link_closed(1);
    tokio::time::sleep(WATCH * 3).await;
    assert!(r.told_now("browser.takeover_set").await.iter().any(|s| s["paused"] == true), "no frames are made for nobody");
    let (out2, _rx2) = mpsc::channel(16);
    let back = Phone { device: "phone", name: "Phone", conn: 2, out: &out2 };
    r.d.takeover.phone_verb(&r.d, back, "tk_rebind", &json!({"tk": tk})).await.unwrap();
    let set = r.told_now("browser.takeover_set").await;
    assert!(set.last().is_some_and(|s| s["paused"] == false && s["fresh"] == true), "{set:?}");
}

#[tokio::test]
async fn a_release_goes_even_when_the_rest_of_its_message_is_dropped() {
    let r = rig();
    let tk = r.start().await;
    let old = now_millis() - 5000;
    r.verb("tk_input", json!({"tk": tk, "ops": [{"k": "move", "x": 1, "y": 1}, {"k": "up", "x": 2, "y": 2}], "st": old, "w": 1})).await.unwrap();
    let sent = r.told_now("browser.takeover_input").await;
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["ops"], json!([{"k": "up", "x": 2.0, "y": 2.0}]), "only the release: a button is never left pressed");
}

#[tokio::test]
async fn a_frame_that_finds_the_lane_full_waits_for_room_instead_of_being_lost() {
    let r = rig();
    let (small, mut lane) = mpsc::channel(1);
    let phone = Phone { device: "phone", name: "Phone", conn: 1, out: &small };
    let tk = r.d.takeover.phone_verb(&r.d, phone, "tk_start", &json!({"pane": "browser-a"})).await.unwrap().unwrap()["tk"].as_str().unwrap().to_string();
    small.try_send("something else".into()).unwrap();
    r.frame(&tk, "the change");
    tokio::time::sleep(WATCH * 2).await;
    assert_eq!(lane.recv().await.unwrap(), "something else");
    let got = loop {
        let m: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(2), lane.recv()).await.unwrap().unwrap()).unwrap();
        if m["type"] == "tk_frame" {
            break m;
        }
    };
    assert_eq!((got["data"].as_str(), got["seq"].as_u64()), (Some("the change"), Some(1)), "it went once there was room, under the next number");
}

#[tokio::test]
async fn notices_to_the_app_are_numbered_so_that_an_older_one_arriving_late_is_ignored() {
    let r = rig();
    let tk = r.start().await;
    r.d.takeover.link_closed(1);
    tokio::time::sleep(WATCH * 3).await;
    let (out2, _rx2) = mpsc::channel(16);
    r.d.takeover.phone_verb(&r.d, Phone { device: "phone", name: "Phone", conn: 2, out: &out2 }, "tk_rebind", &json!({"tk": tk})).await.unwrap();
    let set = r.told_now("browser.takeover_set").await;
    let versions: Vec<u64> = set.iter().map(|s| s["v"].as_u64().unwrap()).collect();
    assert!(versions.len() >= 2 && versions.windows(2).all(|w| w[0] < w[1]), "{versions:?}");
    assert_eq!(set.last().unwrap()["paused"], false, "the newest says resume");
}

#[tokio::test]
async fn the_phone_hears_at_once_that_the_computer_hides_the_pane() {
    let mut r = rig();
    let tk = r.start().await;
    assert_eq!(r.next("tk_fhb").await.expect("a heartbeat")["hidden"], false);
    r.d.takeover.on_event(&r.d, APP, &json!({"kind": "hidden", "tk": tk, "on": true}));
    let at = Instant::now();
    let beat = r.next("tk_fhb").await.expect("a heartbeat");
    assert!(beat["hidden"] == true && at.elapsed() < HEARTBEAT / 2, "said in the next pass, not the next second: {beat}");
    r.d.takeover.on_event(&r.d, 99, &json!({"kind": "hidden", "tk": tk, "on": false}));
    assert_eq!(r.next("tk_fhb").await.expect("a heartbeat")["hidden"], true, "only the hold's own app is heard");
    r.d.takeover.on_event(&r.d, APP, &json!({"kind": "hidden", "tk": tk, "on": false}));
    assert_eq!(r.next("tk_fhb").await.expect("a heartbeat")["hidden"], false);
}
