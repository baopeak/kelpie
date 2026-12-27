use super::*;
use crate::auth::Role;
use kelpie_screen::geom::Rect;
use kelpie_screen::wire::Video;

/// How the app answers a start.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    Ok,
    Fail,
    /// As the helper on a Mac without the Screen Recording permission.
    NoPermission,
    /// After this many milliseconds.
    Slow(u64),
    /// As the real helper does: a frame streamed under the new screen first, then the answer after this many milliseconds.
    StreamsFirst(u64),
}

struct Rig {
    d: Arc<Daemon>,
    out: mpsc::Sender<String>,
    media: mpsc::Sender<Vec<u8>>,
    cursor: CursorSlot,
    phone: mpsc::Receiver<String>,
    frames: mpsc::Receiver<Vec<u8>>,
    notes: Arc<Mutex<Vec<Value>>>,
    /// The text on the fake app's clipboard.
    copied: Arc<Mutex<String>>,
}

const APP: u64 = 901;

fn rig_with(lane: usize, start: Start) -> Rig {
    let dir = std::env::temp_dir().join(format!("kelpie-screen-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = Daemon::with_secrets(dir, std::path::PathBuf::from("kelpied"), crate::notify::Memory::new());
    // Devices given control, as the store has them: a hold rests on its record as well as on its grant.
    d.mobile.add_test_controller("phone");
    d.mobile.add_test_controller("tablet");
    let (tx, mut rx) = crate::session::client_channel();
    d.providers.register(APP, &Role::App, "screen", None, &tx).unwrap();
    let notes = Arc::new(Mutex::new(Vec::new()));
    let (app, kept) = (d.clone(), notes.clone());
    let copied = Arc::new(Mutex::new(String::from("line one\nline two")));
    let clip = copied.clone();
    tokio::spawn(async move {
        while let Some(o) = rx.recv().await {
            let m: Value = serde_json::from_slice(&o.data[5..]).unwrap();
            if let Some(id) = m["preq"].as_u64() {
                kept.lock().push(m.clone());
                let kept_copied = clip.clone();
                let (app, method) = (app.clone(), m["method"].as_str().unwrap_or_default().to_string());
                let typed = m["params"]["text"].as_str().unwrap_or_default().to_string();
                let sc = m["params"]["sc"].as_str().unwrap_or_default().to_string();
                tokio::spawn(async move {
                    let answer = match method.as_str() {
                        "screen.targets" => json!({"result": {"targets": [
                            {"id": r"m:\\.\DISPLAY1", "kind": "monitor", "title": "Screen 1", "w": 2560, "h": 1440, "primary": true},
                            {"id": "w:66:7", "kind": "window", "title": "main.rs \u{7}— kelpie", "app": "VS Code", "shortcut": "ide", "w": 1200, "h": 800},
                            {"id": "nonsense", "kind": "window", "title": "x"},
                            {"id": "w:1:2", "kind": "toaster", "title": "x"},
                        ]}}),
                        "screen.start" => {
                            let ok = json!({"result": {"kind": "window", "title": "main.rs — kelpie", "exe": "Code.exe", "w": 1200, "h": 800, "encoder": "hw"}});
                            match start {
                                Start::Ok => ok,
                                Start::Fail => json!({"error": {"message": "that window was closed"}}),
                                Start::NoPermission => json!({"error": {"message": "no_screen_permission: the helper's own words"}}),
                                Start::Slow(ms) => {
                                    tokio::time::sleep(Duration::from_millis(ms)).await;
                                    ok
                                }
                                Start::StreamsFirst(ms) => {
                                    let frame = base64::engine::general_purpose::STANDARD.encode(video(1, true, 100));
                                    app.screen.on_event(&app, APP, &json!({"sc": sc, "kind": "media", "data": frame}));
                                    tokio::time::sleep(Duration::from_millis(ms)).await;
                                    ok
                                }
                            }
                        }
                        "screen.copied" => match kept_copied.lock().clone().as_str() {
                            "secret" => json!({"error": {"message": "concealed: the app's own words"}}),
                            text => json!({"result": {"text": text}}),
                        },
                        // What the helper answers when the focus is elsewhere: by what is typed, so a test picks the case.
                        "screen.text" => match typed.as_str() {
                            "elsewhere" => json!({"error": {"message": "not_front: the shared window is not in front on the computer, so nothing was typed"}}),
                            "moved" => json!({"error": {"message": "not_front_partial: another window took the focus after 3 characters; the rest was not typed"}}),
                            "dialog" => json!({"error": {"message": "covered_dialog: a dialog of another program is in front of the shared window, so nothing was typed"}}),
                            "untrusted" => json!({"error": {"message": "no_accessibility: the helper's own words"}}),
                            // A long text: typed for a while.
                            "slow" => {
                                tokio::time::sleep(Duration::from_millis(400)).await;
                                json!({"result": true})
                            }
                            _ => json!({"result": true}),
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
    let (out, phone) = mpsc::channel(32);
    let (media, frames) = mpsc::channel(lane);
    Rig { d, out, media, cursor: CursorSlot::default(), phone, frames, notes, copied }
}

fn rig() -> Rig {
    rig_with(8, Start::Ok)
}

fn video(seq: u32, key: bool, size: usize) -> Vec<u8> {
    let mut au = vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }];
    au.resize(size.max(5), 0x11);
    wire::video(&Video { key, seq, capture_ms: 0, src: (1200, 800), coded: (1200, 800), unpaint: vec![], unpaint_all: false, part: None, hevc: false }, &au)
}

fn tile(seq: u32) -> Vec<u8> {
    wire::tile(seq, 1, Rect::new(0, 0, 64, 64), wire::FORMAT_PNG, b"\x89PNG...")
}

impl Rig {
    fn phone(&self) -> Phone<'_> {
        Phone { device: "phone", name: "Phone", conn: 1, out: &self.out, media: &self.media, cursor: &self.cursor, browser: false, relay: false }
    }

    async fn verb(&self, verb: &str, req: Value) -> Result<Option<Value>, Refused> {
        self.d.screen.phone_verb(&self.d, self.phone(), verb, &req).await
    }

    async fn start(&self) -> String {
        let reply = self.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap().unwrap();
        reply["sc"].as_str().unwrap().to_string()
    }

    fn send(&self, sc: &str, bytes: &[u8]) {
        self.d.screen.on_event(&self.d, APP, &json!({"sc": sc, "kind": "media", "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
    }

    async fn next(&mut self, kind: &str) -> Option<Value> {
        self.next_within(kind, Duration::from_secs(3)).await
    }

    async fn next_within(&mut self, kind: &str, within: Duration) -> Option<Value> {
        let end = Instant::now() + within;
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

    fn frames(&mut self) -> Vec<wire::Peek> {
        let mut out = Vec::new();
        while let Ok(f) = self.frames.try_recv() {
            out.push(wire::peek(&f).unwrap());
        }
        out
    }

    async fn told_now(&self, method: &str) -> Vec<Value> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.told(method)
    }

    fn told(&self, method: &str) -> Vec<Value> {
        self.notes.lock().iter().filter(|n| n["pnote"] == method).map(|n| n["params"].clone()).collect()
    }

    /// What the app was asked (requests, not notices).
    fn asked(&self, method: &str) -> Vec<Value> {
        self.notes.lock().iter().filter(|n| n["preq"].is_u64() && n["method"] == method).map(|n| n["params"].clone()).collect()
    }
}

#[tokio::test]
async fn the_clipboards_text_comes_when_asked_cut_to_a_size_and_never_a_secret() {
    let r = rig();
    assert_eq!(r.verb("sc_copied", json!({"sc": "nope"})).await.unwrap_err().code, "sc_gone");
    let sc = r.start().await;
    let got = r.verb("sc_copied", json!({"sc": sc})).await.unwrap().unwrap();
    assert_eq!((got["text"].as_str(), got["cut"].as_bool()), (Some("line one\nline two"), Some(false)));
    *r.copied.lock() = "ệ".repeat(MAX_COPIED + 1);
    let got = r.verb("sc_copied", json!({"sc": sc})).await.unwrap().unwrap();
    assert_eq!((got["text"].as_str().unwrap().chars().count(), got["cut"].as_bool()), (MAX_COPIED, Some(true)));
    *r.copied.lock() = "secret".into();
    let no = r.verb("sc_copied", json!({"sc": sc})).await.unwrap_err();
    assert_eq!((no.code, no.message.contains("app's own")), ("not_copied", false), "said in the daemon's words");
}

#[tokio::test]
async fn targets_come_from_the_app_checked_and_the_stream_goes_on_the_media_lane() {
    let mut r = rig();
    let listed = r.verb("screens", json!({})).await.unwrap().unwrap();
    let rows = listed["targets"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "unknown ids and kinds are left out: {rows:?}");
    assert_eq!((rows[1]["title"].as_str(), rows[1]["shortcut"].as_str()), (Some("main.rs — kelpie"), Some("ide")));
    assert_eq!(listed["os"], HOST_OS, "the picker knows which computer it is");
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 2000));
    r.send(&sc, &video(2, false, 500));
    r.send(&sc, &tile(2));
    r.send(&sc, &wire::cursor(wire::Shape::Arrow, true, 5, 5));
    let got = r.frames();
    assert_eq!(got.iter().map(|p| (p.kind, p.seq)).collect::<Vec<_>>(), [(KIND_VIDEO, 1), (KIND_VIDEO, 2), (KIND_TILE, 2)]);
    assert_eq!(r.cursor.take(), Some(wire::cursor(wire::Shape::Arrow, true, 5, 5)), "the cursor in its own slot, ahead of the media lane");
    // The acknowledgement goes to the helper with its round trip and what the wire took.
    r.verb("sc_ack", json!({"sc": sc, "seq": 2})).await.unwrap();
    let flow = r.told_now("screen.flow").await;
    let last = flow.last().unwrap();
    assert_eq!(last["acked"], 2);
    assert!(last["wire"].as_u64().unwrap() > last["raw"].as_u64().unwrap(), "the link pads: {last}");
    assert!(r.next("sc_fhb").await.is_some(), "a heartbeat, frames or not");
    // State and stats pass through, with only what the phone knows.
    r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "state", "state": "elevated"}));
    assert_eq!(r.next("sc_state").await.unwrap()["state"], "elevated");
    r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "state", "state": "<script>"}));
    r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "stats", "stats": {"fps": 15, "w": 1280, "h": 720, "reason": "load", "degraded": true, "crisp": false, "secret": "x", "stages": {"capture_to_send_ms_p95": 41.26, "top_off": 3, "convert_ms_p95": "a lot", "secret": 7, "link_cuts_window": 1, "last_cut_link_full_ms": 1020}, "cuts": [{"rule": "window", "from_kbps": 1500, "to_kbps": 1275, "link_full_ms": 1020, "inflight": 3}, {"rule": "<b>"}]}}));
    let stats = r.next("sc_stats").await.unwrap();
    assert_eq!((stats["fps"].as_f64(), stats["reason"].as_str(), stats.get("secret")), (Some(15.0), Some("load"), None));
    assert_eq!(stats["crisp"], false, "crisp text off for now: the phone says so");
    let stages = &stats["stages"];
    assert_eq!((stages["capture_to_send_ms_p95"].as_f64(), stages["top_off"].as_f64(), &stages["convert_ms_p95"], stages.get("secret")), (Some(41.3), Some(3.0), &json!(null), None), "the stages' timings: known numbers only");
    assert_eq!((stages["link_cuts_window"].as_f64(), stages["last_cut_link_full_ms"].as_f64()), (Some(1.0), Some(1020.0)), "which rule cut, and what it saw");
    assert!(stats.get("cuts").is_none(), "the cuts themselves go to the daemon's log");
    // Input goes to the app with the computer's clock; stop from the phone tells the app; the audit log has the start, the end, nothing typed.
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 10, "y": 20}], "st": now_millis()})).await.unwrap();
    let input = r.told_now("screen.input").await;
    assert_eq!(input[0]["ops"][0]["b"], "left");
    r.verb("sc_stop", json!({"sc": sc})).await.unwrap();
    assert_eq!(r.next("sc_end").await.unwrap()["reason"], "phone");
    assert_eq!(r.told_now("screen.stop").await.len(), 1);
    let audit = r.d.mobile.audit_of(20, None).to_string();
    assert!(audit.contains("screen_start") && audit.contains("window: Code.exe") && audit.contains("screen_stop") && !audit.contains("\"x\""), "{audit}");
    assert!(!audit.contains("main.rs"), "never the window's title: {audit}");
}

#[test]
fn the_audit_log_names_a_program_by_its_file_name_only() {
    assert_eq!(program(Some(&json!("Code.exe"))), "Code.exe");
    assert_eq!(program(Some(&json!(r"C:\Users\me\AppData\Local\Programs\Code.exe"))), "Code.exe", "no path");
    assert_eq!(program(Some(&json!("evil\u{7}<b>.exe"))), "evilb.exe");
    assert_eq!(program(Some(&json!(""))), "unknown program");
    assert_eq!(program(None), "unknown program");
}

#[test]
fn what_a_message_takes_on_the_padded_link() {
    assert_eq!(wire_len(0), 256 + 16);
    assert_eq!(wire_len(200), 256 + 16);
    assert_eq!(wire_len(5_000), 16_384 + 16, "a 5 KB frame goes as 16 KB");
    let chunk = kelpie_link::MAX_CHUNK;
    assert_eq!(wire_len(chunk), chunk + 1 + 16, "one full chunk, no padded rest");
    assert!(wire_len(chunk + 10) > wire_len(chunk));
}

#[tokio::test]
async fn video_waits_for_its_first_keyframe_and_the_helper_hears_what_was_dropped() {
    let mut r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, false, 100));
    assert!(r.frames().is_empty(), "a decoder cannot start from a P-frame");
    assert_eq!(r.told_now("screen.keyframe").await.len(), 1, "a keyframe is asked for");
    r.send(&sc, &video(2, false, 100));
    assert_eq!(r.told_now("screen.keyframe").await.len(), 1, "at most one a second");
    // The next flow says the helper will hear nothing for frames 1 and 2, and that the tiles must be painted again.
    r.verb("sc_ack", json!({"sc": sc, "seq": 0})).await.unwrap();
    let flow = r.told_now("screen.flow").await;
    assert_eq!((flow.last().unwrap()["dropped_through"].as_u64(), flow.last().unwrap()["lost_tiles"].as_bool()), (Some(2), Some(true)));
    r.send(&sc, &video(3, true, 100));
    r.send(&sc, &video(4, false, 100));
    assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [3, 4]);
}

#[tokio::test]
async fn a_full_lane_drops_video_up_to_the_next_keyframe_and_tiles_never_take_video_s_room() {
    let mut r = rig_with(4, Start::Ok);
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.send(&sc, &tile(1));
    assert_eq!(r.frames().len(), 2, "room to spare: the tile goes");
    r.send(&sc, &video(2, false, 100));
    r.send(&sc, &video(3, false, 100));
    r.send(&sc, &tile(3));
    assert_eq!(r.frames().iter().map(|p| (p.kind, p.seq)).collect::<Vec<_>>(), [(KIND_VIDEO, 2), (KIND_VIDEO, 3)], "two places free: no tile");
    for seq in 4..=8 {
        r.send(&sc, &video(seq, false, 100));
    }
    assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [4, 5, 6, 7], "the lane held four");
    r.send(&sc, &video(9, false, 100));
    assert!(r.frames().is_empty(), "after a drop, nothing until a keyframe");
    r.send(&sc, &video(10, true, 100));
    assert_eq!(r.frames().iter().map(|p| (p.seq, p.key)).collect::<Vec<_>>(), [(10, true)]);
    assert!(!r.told_now("screen.keyframe").await.is_empty());
}

#[tokio::test]
async fn no_more_than_half_a_megabyte_waits_for_the_phone() {
    let mut r = rig_with(64, Start::Ok);
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 300 * 1024));
    r.send(&sc, &video(2, false, 300 * 1024));
    assert_eq!(r.frames().len(), 1, "the second would pass the bound");
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    r.send(&sc, &video(3, true, 300 * 1024));
    assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [3]);
}

#[tokio::test]
async fn a_revoke_stops_input_at_once_and_ends_the_screen_within_a_second() {
    let mut r = rig();
    let sc = r.start().await;
    let at = std::time::Instant::now();
    let _ = r.d.mobile.revoke("phone");
    let late = r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 1, "y": 1}], "st": now_millis()})).await;
    assert_eq!(late.unwrap_err().code, "sc_gone", "the grant is checked on every input");
    assert_eq!(r.next("sc_end").await.expect("told")["reason"], "revoked");
    assert!(at.elapsed() < Duration::from_secs(1), "{:?}", at.elapsed());
    assert!(r.told_now("screen.input").await.is_empty());
    assert_eq!(r.told("screen.stop").len(), 1, "the helper stops");
    assert_eq!(r.d.screen.count(), 0);
}

#[tokio::test]
async fn the_phone_locking_ends_the_screen_through_its_task() {
    let mut r = rig();
    let sc = r.start().await;
    r.d.mobile.lock_now_for_test("phone");
    assert_eq!(r.next("sc_end").await.expect("told")["reason"], "revoked");
    assert_eq!(r.d.screen.count(), 0);
    assert!(r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 1, "y": 1}], "st": now_millis()})).await.is_err());
}

#[tokio::test]
async fn a_screen_nobody_touches_ends_after_ten_minutes() {
    let mut r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    {
        let hold = r.d.screen.hold(&sc).unwrap();
        hold.state.lock().idle = Duration::from_millis(1200);
        hold.wake.notify_one();
    }
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
        r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis()})).await.unwrap();
    }
    assert_eq!(r.d.screen.count(), 1, "input starts the time over");
    assert_eq!(r.next("sc_end").await.expect("told")["reason"], "idle");
}

#[tokio::test]
async fn a_dropped_link_pauses_the_helper_and_keeps_the_screen_for_the_same_device() {
    let mut r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.frames();
    // The same connection asking again (a hello after an unlock) keeps the screen; the picture starts again from a keyframe.
    r.verb("sc_rebind", json!({"sc": sc})).await.unwrap();
    r.d.screen.link_closed(&r.d, 1);
    assert_eq!(r.told_now("screen.pause").await[0]["paused"], true);
    let (out2, mut phone2) = mpsc::channel(8);
    let (media2, mut frames2) = mpsc::channel(8);
    let other = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
    assert_eq!(r.d.screen.phone_verb(&r.d, other, "sc_rebind", &json!({"sc": sc})).await.unwrap_err().code, "sc_gone", "another device cannot take it");
    let back = Phone { device: "phone", name: "Phone", conn: 3, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
    r.d.screen.phone_verb(&r.d, back, "sc_rebind", &json!({"sc": sc})).await.unwrap();
    assert_eq!(r.told_now("screen.pause").await.last().unwrap()["paused"], false);
    // Never a frame from before the gap: a P-frame waits for the keyframe the helper sends first.
    r.send(&sc, &video(2, false, 100));
    r.send(&sc, &video(3, true, 100));
    assert_eq!(wire::peek(&frames2.try_recv().unwrap()).unwrap().seq, 3);
    assert!(tokio::time::timeout(Duration::from_secs(2), phone2.recv()).await.is_ok(), "the heartbeat goes to the new connection");
    // Gone for longer than the window: ended.
    {
        let hold = r.d.screen.hold(&sc).unwrap();
        hold.state.lock().rebind = Duration::from_millis(600);
    }
    r.d.screen.link_closed(&r.d, 3);
    tokio::time::sleep(Duration::from_millis(600) + WATCH * 3).await;
    assert_eq!(r.d.screen.count(), 0);
}

#[tokio::test]
async fn a_link_that_closes_during_a_start_leaves_a_screen_waiting_for_the_device() {
    let r = rig_with(8, Start::Slow(300));
    let (out, out_rx) = mpsc::channel(8);
    let (media, media_rx) = mpsc::channel(8);
    let dying = Phone { device: "phone", name: "Phone", conn: 5, out: &out, media: &media, cursor: &CursorSlot::default(), browser: false, relay: false };
    let d = r.d.clone();
    let req = json!({"target": "w:66:7"});
    let starting = d.screen.phone_verb(&d, dying, "sc_start", &req);
    let closing = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(out_rx);
        drop(media_rx);
    };
    let (started, ()) = tokio::join!(starting, closing);
    let sc = started.unwrap().unwrap()["sc"].as_str().unwrap().to_string();
    assert!(r.told_now("screen.pause").await.iter().any(|p| p["sc"] == sc.as_str() && p["paused"] == true), "the helper waits too");
    // The device's next connection takes it, as after any dropped link.
    r.d.screen.phone_verb(&r.d, r.phone(), "sc_rebind", &json!({"sc": sc})).await.unwrap();
}

#[tokio::test]
async fn a_failed_start_tells_the_app_to_let_go() {
    let r = rig_with(8, Start::Fail);
    assert_eq!(r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err().code, "no_screen");
    let stops = r.told_now("screen.stop").await;
    assert_eq!(stops.len(), 1, "a start the app may still finish is stopped");
    assert_eq!(stops[0]["reason"], "failed");
    assert_eq!(r.d.screen.count(), 0);
    // The reservation went with it: a new start may come.
    assert!(!*r.d.screen.starting.lock());
}

#[tokio::test]
async fn two_starts_at_once_the_first_keeps_the_screen_and_the_second_is_told_it_is_in_use() {
    let r = rig_with(8, Start::Slow(300));
    let (out2, _rx2) = mpsc::channel(8);
    let (media2, _m2) = mpsc::channel(8);
    let tablet = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
    let d = r.d.clone();
    let first = r.verb("sc_start", json!({"target": "w:66:7"}));
    let second = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        d.screen.phone_verb(&d, tablet, "sc_start", &json!({"target": "w:66:7"})).await
    };
    let (first, second) = tokio::join!(first, second);
    assert!(first.unwrap().is_some());
    assert_eq!(second.unwrap_err().code, "sc_taken");
    assert_eq!(r.d.screen.count(), 1);
    // The same device starting twice at once: the second is refused too, never two holds.
    let again = r.verb("sc_start", json!({"target": "w:66:7"}));
    let twice = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        r.d.screen.phone_verb(&r.d, Phone { device: "phone", name: "Phone", conn: 9, out: &r.out, media: &r.media, cursor: &r.cursor, browser: false, relay: false }, "sc_start", &json!({"target": "w:66:7"})).await
    };
    let (again, twice) = tokio::join!(again, twice);
    assert!(again.is_ok());
    assert_eq!(twice.unwrap_err().code, "sc_taken");
    assert_eq!(r.d.screen.count(), 1);
}

#[tokio::test]
async fn late_stale_or_flooding_input_is_dropped_and_only_input_a_screen_takes_goes() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    let old = now_millis() - 1500;
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 5, "y": 5}], "st": old})).await.unwrap();
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 5, "y": 5}]})).await.unwrap();
    assert!(r.told_now("screen.input").await.is_empty(), "a click after a gap never clicks");
    assert_eq!(r.verb("sc_text", json!({"sc": sc, "text": "hunter2", "st": old})).await.unwrap_err().code, "not_sent");
    for bad in [json!([]), json!([{"k": "eval"}]), json!([{"k": "key", "key": "LWin"}]), json!([{"k": "move", "x": -1, "y": 0}])] {
        assert_eq!(r.verb("sc_input", json!({"sc": sc, "ops": bad, "st": now_millis()})).await.unwrap_err().code, "bad_request", "{bad}");
    }
    let sent = r.verb("sc_text", json!({"sc": sc, "text": "hunter2", "st": now_millis()})).await.unwrap().unwrap();
    assert_eq!(sent["result"], "sent");
    // How new lines are typed and whether Enter follows (API 62) go to the app as the phone said, and nothing when it said nothing.
    let plain = r.asked("screen.text").pop().unwrap();
    assert!(plain.get("nl").is_none() && plain.get("enter").is_none(), "{plain}");
    r.verb("sc_text", json!({"sc": sc, "text": "one\ntwo", "nl": "shift_enter", "enter": true, "st": now_millis()})).await.unwrap().unwrap();
    let asked = r.asked("screen.text").pop().unwrap();
    assert_eq!((asked["text"].as_str(), asked["nl"].as_str(), asked["enter"].as_bool()), (Some("one\ntwo"), Some("shift_enter"), Some(true)), "{asked}");
    r.verb("sc_text", json!({"sc": sc, "text": "x", "nl": "eval", "enter": "yes", "st": now_millis()})).await.unwrap().unwrap();
    let odd = r.asked("screen.text").pop().unwrap();
    assert!(odd.get("nl").is_none() && odd.get("enter").is_none(), "only the two known words pass: {odd}");
    for _ in 0..(INPUT_PER_SECOND + 20) {
        r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis()})).await.unwrap();
    }
    assert!(r.told_now("screen.input").await.len() <= INPUT_PER_SECOND as usize + 1, "a flood is cut");
    let other = Phone { device: "phone", name: "Phone", conn: 9, out: &r.out, media: &r.media, cursor: &r.cursor, browser: false, relay: false };
    assert_eq!(r.d.screen.phone_verb(&r.d, other, "sc_input", &json!({"sc": sc, "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis()})).await.unwrap_err().code, "sc_elsewhere");
}

#[tokio::test]
async fn input_onto_a_picture_that_stopped_is_not_sent() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    let hold = r.d.screen.hold(&sc).unwrap();
    // A frame waited two seconds for its acknowledgement.
    hold.state.lock().sent.front_mut().unwrap().1 = Instant::now() - STALE_AFTER;
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 5, "y": 5}], "st": now_millis()})).await.unwrap();
    assert!(r.told_now("screen.input").await.is_empty());
    // Everything delivered was acknowledged, but a keyframe has been owed for two seconds (the frames after it were dropped): still stale.
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    {
        let mut st = hold.state.lock();
        st.need_key = true;
        st.need_key_since = Instant::now() - STALE_AFTER;
    }
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "click", "x": 5, "y": 5}], "st": now_millis()})).await.unwrap();
    assert!(r.told_now("screen.input").await.is_empty());
}

#[tokio::test]
async fn an_overloaded_computer_starts_no_screen_one_device_at_a_time_and_none_without_the_app() {
    let r = rig();
    r.d.mobile.load.set_for_test(Level::L3);
    assert_eq!(r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err().code, "host_busy");
    r.d.mobile.load.set_for_test(Level::L0);
    assert_eq!(r.verb("sc_start", json!({"target": "C:\\Windows"})).await.unwrap_err().code, "bad_request");
    let first = r.start().await;
    let (out2, _rx) = mpsc::channel(4);
    let (media2, _frames) = mpsc::channel(4);
    let tablet = Phone { device: "tablet", name: "Tablet", conn: 2, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
    assert_eq!(r.d.screen.phone_verb(&r.d, tablet, "sc_start", &json!({"target": "w:66:7"})).await.unwrap_err().code, "sc_taken");
    let second = r.start().await;
    assert_ne!(first, second);
    assert_eq!(r.d.screen.count(), 1, "the same device's new screen replaces its old one");
    r.d.screen.provider_gone(&r.d, APP);
    assert_eq!(r.d.screen.count(), 0, "the app went: its screens end");
    r.d.providers.client_gone(APP);
    assert_eq!(r.verb("screens", json!({})).await.unwrap_err().code, "no_app");
    assert_eq!(r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err().code, "no_app");
}

#[tokio::test]
async fn only_the_hold_s_own_provider_is_heard_and_what_it_ends_is_ended() {
    let mut r = rig();
    let sc = r.start().await;
    r.d.screen.on_event(&r.d, APP + 1, &json!({"sc": sc, "kind": "ended", "reason": "hotkey"}));
    assert_eq!(r.d.screen.count(), 1, "another connection cannot end it");
    r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "state", "state": "not_front"}));
    assert_eq!(r.next("sc_state").await.unwrap()["state"], "not_front");
    r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "ended", "reason": "hotkey"}));
    assert_eq!(r.next("sc_end").await.unwrap()["reason"], "hotkey");
    assert!(r.told_now("screen.stop").await.is_empty(), "the helper ended it itself");
    assert!(Broker::owns_event(&json!({"sc": "x"})) && !Broker::owns_event(&json!({"tk": "x"})));
}

#[tokio::test]
async fn a_press_is_let_go_when_its_late_up_is_dropped_but_the_pointer_does_not_move() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    // A drag starts on the picture as it is.
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "down", "x": 10, "y": 10, "b": "left"}], "st": now_millis()})).await.unwrap();
    assert_eq!(r.told_now("screen.input").await.len(), 1);
    // Its end comes too late: dropped, but the button is let go where the pointer is.
    let old = now_millis() - 1500;
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "move", "x": 1, "y": 1}, {"k": "up", "x": 2, "y": 2, "b": "left"}], "st": old})).await.unwrap();
    let sent = r.told_now("screen.input").await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["ops"], json!([{"k": "release"}]), "a release with no place: a stale picture never says where the pointer goes");
    // Nothing is held now: another late up sends nothing.
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "up", "x": 2, "y": 2}], "st": old})).await.unwrap();
    assert_eq!(r.told_now("screen.input").await.len(), 2);
}

#[tokio::test]
async fn a_flood_of_late_ups_is_one_release_at_most_and_none_without_a_press() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    let old = now_millis() - 1500;
    let ups: Vec<Value> = (0..32).map(|i| json!({"k": "up", "x": i, "y": i})).collect();
    for _ in 0..50 {
        r.verb("sc_input", json!({"sc": sc, "ops": ups, "st": old})).await.unwrap();
    }
    assert!(r.told_now("screen.input").await.is_empty(), "no press outstanding: nothing at all");
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "down", "x": 10, "y": 10}], "st": now_millis()})).await.unwrap();
    for _ in 0..50 {
        r.verb("sc_input", json!({"sc": sc, "ops": ups, "st": old})).await.unwrap();
    }
    let sent = r.told_now("screen.input").await;
    assert_eq!(sent.len(), 2, "the press, then one release: {sent:?}");
    assert_eq!(sent[1]["ops"], json!([{"k": "release"}]));
    assert!(sent[1]["ops"][0].get("x").is_none() && sent[1]["ops"][0].get("y").is_none());
}

#[tokio::test]
async fn pauses_and_resumes_are_numbered_so_that_an_older_one_arriving_late_is_ignored() {
    let r = rig();
    let sc = r.start().await;
    r.d.screen.link_closed(&r.d, 1);
    r.d.screen.phone_verb(&r.d, r.phone(), "sc_rebind", &json!({"sc": sc})).await.unwrap();
    r.d.screen.link_closed(&r.d, 1);
    let told = r.told_now("screen.pause").await;
    let versions: Vec<u64> = told.iter().map(|p| p["v"].as_u64().unwrap()).collect();
    assert_eq!(versions, [1, 2, 3], "{told:?}");
    assert_eq!(told.last().unwrap()["paused"], true, "the newest says pause");
}
#[tokio::test]
async fn typing_the_focus_refused_says_why_to_the_phone() {
    let r = rig();
    let sc = r.start().await;
    let refusal = |text: &'static str| {
        let (d, sc) = (r.d.clone(), sc.clone());
        let (out, media) = (r.out.clone(), r.media.clone());
        async move {
            let phone = Phone { device: "phone", name: "Phone", conn: 1, out: &out, media: &media, cursor: &CursorSlot::default(), browser: false, relay: false };
            d.screen.phone_verb(&d, phone, "sc_text", &json!({"sc": sc, "text": text, "st": now_millis()})).await.unwrap_err()
        }
    };
    let e = refusal("elsewhere").await;
    assert_eq!(e.code, "not_front");
    assert!(e.message.starts_with("Not typed"), "{}", e.message);
    let e = refusal("moved").await;
    assert_eq!(e.code, "not_front");
    assert!(e.message.starts_with("Stopped partway"), "part of it went: the phone does not say nothing was typed ({})", e.message);
    let e = refusal("dialog").await;
    assert_eq!(e.code, "covered");
    assert!(e.message.contains("Share the whole monitor to type into this dialog"), "{}", e.message);
    let e = refusal("untrusted").await;
    assert_eq!(e.code, "no_accessibility", "a Mac that has not allowed Kelpie to control it");
    assert!(e.message.contains("Privacy & Security → Accessibility") && !e.message.contains("helper"), "the daemon's plain words: {}", e.message);
    assert_eq!(r.verb("sc_text", json!({"sc": sc, "text": "fine", "st": now_millis()})).await.unwrap().unwrap()["result"], "sent");
}

#[tokio::test]
async fn a_mac_without_screen_recording_refuses_the_start_with_the_plain_reason() {
    let r = rig_with(8, Start::NoPermission);
    let e = r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err();
    assert_eq!(e.code, "no_screen_permission");
    assert!(e.message.contains("Privacy & Security → Screen Recording") && !e.message.contains("helper"), "the daemon's plain words: {}", e.message);
    assert_eq!(r.told_now("screen.stop").await.len(), 1, "the app is still told to let go");
    assert_eq!(r.d.screen.count(), 0);
}

#[tokio::test]
async fn the_phone_is_told_which_computer_this_is() {
    assert_eq!(HOST_OS, if cfg!(target_os = "macos") { "mac" } else { "windows" });
    let mut r = rig();
    let started = r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap().unwrap();
    assert_eq!(started["os"], HOST_OS, "the key bar shows the computer's own modifiers");
    // A password field holding a Mac's keyboard reaches the phone.
    r.d.screen.on_event(&r.d, APP, &json!({"sc": started["sc"], "kind": "state", "state": "secure_input"}));
    assert_eq!(r.next("sc_state").await.unwrap()["state"], "secure_input");
    // Screen Recording taken back on the Mac ends it in those words.
    r.d.screen.on_event(&r.d, APP, &json!({"sc": started["sc"], "kind": "ended", "reason": "no_screen_permission"}));
    assert_eq!(r.next("sc_end").await.unwrap()["reason"], "no_screen_permission");
}

#[tokio::test]
async fn an_acknowledgement_is_never_taken_past_the_frames_sent() {
    let mut r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.frames();
    // A number from a stream before this one (its frames were still on their way while this one started).
    r.verb("sc_ack", json!({"sc": sc, "seq": 999})).await.unwrap();
    let flow = r.told_now("screen.flow").await;
    assert_eq!(flow.last().unwrap()["acked"], 1, "{flow:?}");
}

/// The window the helper's controller cuts for is the link's, counted here from a frame leaving for the phone to its acknowledgement
/// arriving: frames the helper is still getting to the daemon, or acknowledgements on their way back to a busy helper, are not in it.
#[tokio::test]
async fn the_helper_hears_how_long_the_link_s_window_has_been_full_as_counted_here() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.send(&sc, &video(2, false, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 2})).await.unwrap();
    assert_eq!(r.told_now("screen.flow").await.last().unwrap()["link_full_ms"], 0, "every frame answered: not full");
    for seq in 3..=5 {
        r.send(&sc, &video(seq, false, 100));
    }
    // Three wait for the phone: with no acknowledgement to bring a flow, the hold's task says how long at each look.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let full = r.told("screen.flow").last().unwrap()["link_full_ms"].as_u64().unwrap();
    assert!((250..=1000).contains(&full), "{full} ms");
    r.verb("sc_ack", json!({"sc": sc, "seq": 3})).await.unwrap();
    assert_eq!(r.told_now("screen.flow").await.last().unwrap()["link_full_ms"], 0, "one answered: the window has room again");
}

#[tokio::test]
async fn frames_that_come_before_the_hold_exists_bring_a_keyframe_request_once_it_does() {
    // The helper streams as soon as it starts: its first frame reaches the daemon while the app's answer is still on its way, and is dropped.
    let r = rig_with(8, Start::StreamsFirst(200));
    let sc = r.start().await;
    let asked = r.told_now("screen.keyframe").await;
    assert_eq!(asked.len(), 1, "a keyframe asked for as soon as the hold exists: {asked:?}");
    assert_eq!(asked[0]["sc"], sc.as_str());
    // A start that streamed nothing first asks for nothing.
    let quiet = rig();
    quiet.start().await;
    assert!(quiet.told_now("screen.keyframe").await.is_empty());
}

#[tokio::test]
async fn the_helper_s_window_sizes_the_link_s_full_mark_and_the_bytes_that_may_wait_within_bounds() {
    let mut r = rig_with(64, Start::Ok);
    let sc = r.start().await;
    let window = |r: &Rig, frames: u64, bytes: u64| r.d.screen.on_event(&r.d, APP, &json!({"sc": sc, "kind": "window", "frames": frames, "bytes": bytes}));
    // The flow says this daemon takes a window.
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    assert_eq!(r.told_now("screen.flow").await.last().unwrap()["win"], true);
    window(&r, 6, 400 * 1024);
    for seq in 2..=6 {
        r.send(&sc, &video(seq, false, 100));
    }
    assert!(r.d.screen.hold(&sc).unwrap().state.lock().full_since.is_none(), "five of six: not full");
    r.send(&sc, &video(7, false, 100));
    assert!(r.d.screen.hold(&sc).unwrap().state.lock().full_since.is_some(), "six: full");
    // Bytes: a frame goes while fewer than the window's 400 KiB wait, whatever its size (as the helper sends it); once they wait, the next does not.
    r.verb("sc_ack", json!({"sc": sc, "seq": 7})).await.unwrap();
    r.frames();
    r.send(&sc, &video(8, false, 300 * 1024));
    r.send(&sc, &video(9, false, 150 * 1024));
    r.send(&sc, &video(10, false, 10 * 1024));
    assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [8, 9]);
    // Whatever the helper says, within 3..=12 frames and 192 KiB..=2 MiB.
    window(&r, 100, 100 * 1024 * 1024);
    assert_eq!(r.d.screen.hold(&sc).unwrap().state.lock().window, (MAX_WINDOW, MAX_WINDOW_BYTES));
    window(&r, 0, 0);
    assert_eq!(r.d.screen.hold(&sc).unwrap().state.lock().window, (MIN_WINDOW, MIN_WINDOW_BYTES));
}

#[tokio::test]
async fn the_cursor_never_waits_behind_video_and_only_its_latest_place_is_kept() {
    let mut r = rig_with(2, Start::Ok);
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.send(&sc, &video(2, false, 100));
    // The lane is full: a cursor still goes, to its own slot.
    r.send(&sc, &wire::cursor(wire::Shape::Arrow, true, 10, 20));
    r.send(&sc, &wire::cursor(wire::Shape::Arrow, true, 30, 40));
    assert_eq!(r.frames().len(), 2, "the video only on the media lane");
    assert_eq!(r.cursor.take(), Some(wire::cursor(wire::Shape::Arrow, true, 30, 40)));
    assert_eq!(r.cursor.take(), None);
}

#[tokio::test]
async fn input_that_comes_while_text_is_typed_goes_after_it_and_acknowledgements_do_not_wait() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    let typing = r.d.screen.text_begin(&r.d, r.phone(), &json!({"sc": sc, "text": "slow", "st": now_millis()})).unwrap();
    assert_eq!(r.told_now("screen.text").await.len(), 0, "a request, not a notice");
    // While it is typed: an acknowledgement is taken at once, and Enter waits.
    let at = std::time::Instant::now();
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "key", "key": "Enter", "mods": []}], "st": now_millis()})).await.unwrap();
    assert!(at.elapsed() < Duration::from_millis(200), "{:?}", at.elapsed());
    assert!(r.told_now("screen.input").await.is_empty(), "Enter waits for the text");
    assert_eq!(r.d.screen.text_begin(&r.d, r.phone(), &json!({"sc": sc, "text": "again", "st": now_millis()})).err().map(|e| e.code), Some("not_sent"), "one text at a time");
    assert_eq!(typing.await.unwrap()["result"], "sent");
    let input = r.told_now("screen.input").await;
    assert_eq!(input.len(), 1, "then it goes");
    assert_eq!(input[0]["ops"][0]["key"], "Enter");
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis()})).await.unwrap();
    assert_eq!(r.told_now("screen.input").await.len(), 2, "and input goes at once again");
}

#[tokio::test]
async fn sharpen_goes_to_the_helper_at_most_every_three_seconds_and_needs_a_part_of_the_picture() {
    let r = rig();
    let sc = r.start().await;
    let rect = json!({"x": 0, "y": 0, "w": 600, "h": 400});
    r.verb("sc_sharpen", json!({"sc": sc, "rect": rect})).await.unwrap();
    r.verb("sc_sharpen", json!({"sc": sc, "rect": rect})).await.unwrap();
    let told = r.told_now("screen.sharpen").await;
    assert_eq!(told.len(), 1, "once in three seconds");
    assert_eq!(told[0]["rect"], rect);
    for bad in [json!({"x": 0, "y": 0, "w": 0, "h": 4}), json!({"x": 0, "y": 0, "w": 70000, "h": 4}), json!(null)] {
        assert_eq!(r.verb("sc_sharpen", json!({"sc": sc, "rect": bad})).await.unwrap_err().code, "bad_request");
    }
}

#[tokio::test]
async fn the_part_the_phone_shows_goes_to_the_helper_and_none_is_the_whole_picture() {
    let r = rig();
    let sc = r.start().await;
    let rect = json!({"x": 10, "y": 0, "w": 600, "h": 400});
    r.verb("sc_view", json!({"sc": sc, "rect": rect, "hevc": true})).await.unwrap();
    r.verb("sc_view", json!({"sc": sc, "rect": null})).await.unwrap();
    let told = r.told_now("screen.view").await;
    assert_eq!(told.iter().map(|t| (t["rect"].clone(), t["hevc"].clone())).collect::<Vec<_>>(), [(rect, json!(true)), (json!(null), json!(false))]);
    for bad in [json!({"x": 0, "y": 0, "w": 0, "h": 4}), json!({"x": 0, "y": 0, "w": 70000, "h": 4}), json!("all")] {
        assert_eq!(r.verb("sc_view", json!({"sc": sc, "rect": bad})).await.unwrap_err().code, "bad_request");
    }
}

#[tokio::test]
async fn the_start_says_the_stream_s_clock_and_a_dropped_link_keeps_the_screen_forty_five_seconds() {
    let r = rig();
    let reply = r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap().unwrap();
    assert!(reply.as_object().unwrap().contains_key("t0"), "null from an app that does not say it");
    let sc = reply["sc"].as_str().unwrap();
    assert_eq!(r.d.screen.hold(sc).unwrap().state.lock().rebind, SCREEN_REBIND_WINDOW);
    assert_eq!(SCREEN_REBIND_WINDOW, Duration::from_secs(45));
    assert!(crate::takeover::REBIND_WINDOW < SCREEN_REBIND_WINDOW, "a pane's takeover keeps its own");
}

#[tokio::test]
async fn input_that_waited_too_long_behind_a_text_is_dropped_and_a_press_in_it_let_go() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    let typing = r.d.screen.text_begin(&r.d, r.phone(), &json!({"sc": sc, "text": "slow", "st": now_millis()})).unwrap();
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "down", "x": 1, "y": 1, "b": "left"}], "st": now_millis()})).await.unwrap();
    // As if it had waited over a second.
    r.d.screen.hold(&sc).unwrap().state.lock().after_text[0].0 -= Duration::from_millis(1500);
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "move", "x": 2, "y": 2}], "st": now_millis()})).await.unwrap();
    typing.await.unwrap();
    let sent: Vec<Value> = r.told_now("screen.input").await.iter().map(|n| n["ops"][0]["k"].clone()).collect();
    assert_eq!(sent, [json!("move"), json!("release")], "the old press dropped and let go; the recent move goes");
    assert!(!r.d.screen.hold(&sc).unwrap().state.lock().held);
}

#[tokio::test]
async fn while_text_is_typed_a_late_up_never_overtakes_its_press_and_a_full_queue_changes_nothing() {
    let r = rig();
    let sc = r.start().await;
    r.send(&sc, &video(1, true, 100));
    r.verb("sc_ack", json!({"sc": sc, "seq": 1})).await.unwrap();
    let typing = r.d.screen.text_begin(&r.d, r.phone(), &json!({"sc": sc, "text": "slow", "st": now_millis()})).unwrap();
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "down", "x": 1, "y": 1, "b": "left"}], "st": now_millis()})).await.unwrap();
    // A late `up`: its release waits behind the press.
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "up", "x": 1, "y": 1, "b": "left"}], "st": now_millis() - 5000})).await.unwrap();
    assert!(r.told_now("screen.input").await.is_empty());
    {
        let hold = r.d.screen.hold(&sc).unwrap();
        let mut st = hold.state.lock();
        while st.after_text.len() < MAX_AFTER_TEXT {
            st.after_text.push((Instant::now(), vec![json!({"k": "move", "x": 3, "y": 3})]));
        }
    }
    r.verb("sc_input", json!({"sc": sc, "ops": [{"k": "down", "x": 1, "y": 1, "b": "left"}], "st": now_millis()})).await.unwrap();
    assert!(!r.d.screen.hold(&sc).unwrap().state.lock().held, "a press past the queue's bound is dropped whole");
    typing.await.unwrap();
    let kinds: Vec<Value> = r.told_now("screen.input").await.iter().map(|n| n["ops"][0]["k"].clone()).collect();
    assert_eq!(&kinds[..2], [json!("down"), json!("release")]);
    assert_eq!(kinds.len(), MAX_AFTER_TEXT);
}

#[tokio::test]
async fn a_newer_connection_of_the_device_takes_the_screen_over_at_once() {
    let r = rig();
    let sc = r.start().await;
    crate::mobile::connection_opened_for_test(&r.d, "phone", 1);
    // The device connects again while its older connection is not closed yet (a stalled socket): the older one's hold waits for it at once.
    crate::mobile::connection_opened_for_test(&r.d, "phone", 3);
    assert_eq!(r.told_now("screen.pause").await[0]["paused"], true);
    let (out2, _phone2) = mpsc::channel(8);
    let (media2, _frames2) = mpsc::channel(8);
    let back = Phone { device: "phone", name: "Phone", conn: 3, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
    r.d.screen.phone_verb(&r.d, back, "sc_rebind", &json!({"sc": sc})).await.unwrap();
    // The older connection ending later changes nothing for it.
    r.d.screen.link_closed(&r.d, 1);
    assert_eq!(r.d.screen.hold(&sc).unwrap().state.lock().conn.as_ref().map(|l| l.conn), Some(3));
}

#[tokio::test]
async fn a_screen_whose_phone_comes_back_another_way_ends_and_is_started_again() {
    let r = rig();
    let sc = r.start().await;
    r.d.screen.link_closed(&r.d, 1);
    let (out2, _phone2) = mpsc::channel(8);
    let (media2, _frames2) = mpsc::channel(8);
    // Started over a direct link; back through the relay: not the same rule, rate and count, so not the same screen.
    let through_relay = Phone { device: "phone", name: "Phone", conn: 3, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: true };
    let err = r.d.screen.phone_verb(&r.d, through_relay, "sc_rebind", &json!({"sc": sc})).await.unwrap_err();
    assert_eq!(err.code, "route_changed", "the phone says why");
    assert_eq!(r.d.screen.count(), 0, "ended");
    assert_eq!(r.told_now("screen.stop").await.last().map(|s| s["reason"].clone()), Some(json!("route_changed")));
}

/// The screen peer to peer, against a test phone (a str0m offerer with the phone's channels, on 127.0.0.1).
#[cfg(windows)]
mod p2p {
    use super::*;
    use kelpie_rtc::test_phone::{self, TestPhone};

    /// The daemon's peers on the loopback, as the test phone is, and no STUN.
    fn local_peers() {
        std::env::set_var("KELPIE_RTC_STUN", "off");
        std::env::set_var("KELPIE_RTC_TEST_HOST", "127.0.0.1");
    }

    /// Offers from the test phone, and says the hello with the answer's nonce (`hello: false` says a wrong one).
    async fn connect(r: &Rig, sc: &str, hello: bool) -> TestPhone {
        local_peers();
        let (offering, offer) = test_phone::offer().await;
        let ack = r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": offer})).await.unwrap().unwrap();
        assert!(ack["ice_servers"][0]["urls"][0].as_str().unwrap().starts_with("stun:"), "{ack}");
        let mut phone = offering.accept(ack["sdp"].as_str().unwrap());
        tokio::time::timeout(Duration::from_secs(10), phone.opened.wait_for(|o| *o)).await.expect("the channels open").unwrap();
        let nonce = if hello { ack["nonce"].as_str().unwrap().to_string() } else { "not-it".to_string() };
        phone.sent_i.send(json!({"type": "rtc_hello", "sc": sc, "nonce": nonce}).to_string().into_bytes()).unwrap();
        phone
    }

    async fn path(r: &mut Rig) -> Value {
        r.next("sc_path").await.expect("an sc_path")
    }

    async fn media_of(phone: &mut TestPhone) -> wire::Peek {
        let m = tokio::time::timeout(Duration::from_secs(5), phone.media.recv()).await.expect("media peer to peer").unwrap();
        wire::peek(&m).unwrap()
    }

    #[tokio::test]
    async fn the_picture_moves_peer_to_peer_and_acknowledgements_and_input_come_back_on_it() {
        let mut r = rig();
        let sc = r.start().await;
        r.send(&sc, &video(1, true, 500));
        assert_eq!(r.frames().len(), 1, "on the link first");
        let mut phone = connect(&r, &sc, true).await;
        let p = path(&mut r).await;
        assert_eq!((p["path"].as_str(), p["state"].as_str()), (Some("p2p"), Some("live")));
        // The helper starts again from a keyframe, as after a rebind; the way's cap is told (none peer to peer).
        let pauses = r.told_now("screen.pause").await;
        assert_eq!(pauses.last().unwrap()["paused"], false);
        assert_eq!(r.told("screen.cap").last().unwrap()["max_kbps"], json!(null));
        r.send(&sc, &video(2, false, 500));
        r.send(&sc, &video(3, true, 40_000));
        r.send(&sc, &wire::cursor(wire::Shape::Arrow, true, 7, 8));
        let got = media_of(&mut phone).await;
        assert_eq!((got.kind, got.seq, got.key), (KIND_VIDEO, 3, true), "a keyframe first: the frame before it was dropped");
        assert!(r.frames().is_empty(), "nothing more on the link");
        let c = tokio::time::timeout(Duration::from_secs(5), phone.cursor.recv()).await.unwrap().unwrap();
        assert_eq!(c, wire::cursor(wire::Shape::Arrow, true, 7, 8));
        // An acknowledgement and input on "i" go as the link's would.
        phone.sent_i.send(json!({"type": "sc_ack", "seq": 3}).to_string().into_bytes()).unwrap();
        phone.sent_i.send(json!({"type": "sc_input", "ops": [{"k": "move", "x": 5, "y": 6}], "st": now_millis()}).to_string().into_bytes()).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while (r.told("screen.input").is_empty() || !r.told("screen.flow").iter().any(|f| f["acked"] == 3)) && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(r.told("screen.input").last().unwrap()["ops"][0]["k"], "move");
        assert!(r.told("screen.flow").iter().any(|f| f["acked"] == 3), "the acknowledgement reached the helper");
        // Back to the link by choice: the peer goes, the picture comes back on the link from a keyframe.
        let stop = r.d.screen.hold(&sc).unwrap().state.lock().rtc.as_ref().unwrap().stop.clone();
        r.verb("sc_via", json!({"sc": sc, "via": "tailscale"})).await.unwrap();
        let p = path(&mut r).await;
        assert_eq!((p["path"].as_str(), p["why"].as_str()), (Some("tailscale"), Some("chosen")));
        r.send(&sc, &video(4, true, 500));
        assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [4]);
        let end = Instant::now() + Duration::from_secs(3);
        while Arc::strong_count(&stop) > 1 && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(Arc::strong_count(&stop), 1, "the peer's task let go");
    }

    #[tokio::test]
    async fn a_hello_with_another_nonce_closes_the_peer_and_the_picture_stays_on_the_link() {
        let mut r = rig();
        let sc = r.start().await;
        let _phone = connect(&r, &sc, false).await;
        let p = path(&mut r).await;
        assert_eq!((p["state"].as_str(), p["why"].as_str(), p["path"].as_str()), (Some("failed"), Some("bad_hello"), Some("tailscale")));
        r.send(&sc, &video(1, true, 500));
        assert_eq!(r.frames().len(), 1, "still on the link");
        assert!(r.d.screen.hold(&sc).unwrap().state.lock().rtc_next.is_none());
    }

    #[tokio::test]
    async fn a_peer_that_goes_away_gives_the_picture_back_to_the_link() {
        let mut r = rig();
        let sc = r.start().await;
        let phone = connect(&r, &sc, true).await;
        assert_eq!(path(&mut r).await["path"], "p2p");
        drop(phone);
        let end = Instant::now() + Duration::from_secs(30);
        let mut seen = Vec::new();
        while Instant::now() < end && !seen.iter().any(|p: &Value| p["state"] == "live" && p["path"] == "tailscale") {
            if let Some(p) = r.next("sc_path").await {
                seen.push(p);
            }
        }
        assert!(seen.iter().any(|p| p["state"] == "failed" && p["path"] == "p2p"), "{seen:?}");
        assert!(seen.iter().any(|p| p["state"] == "live" && p["path"] == "tailscale"), "{seen:?}");
        r.send(&sc, &video(9, true, 500));
        assert_eq!(r.frames().iter().map(|p| p.seq).collect::<Vec<_>>(), [9], "the picture on the link again");
        assert_eq!(r.d.screen.count(), 1, "the screen goes on");
    }

    #[tokio::test]
    async fn peer_to_peer_only_waits_paused_and_ends_when_its_peer_fails() {
        let mut r = rig();
        let reply = r.verb("sc_start", json!({"target": "w:66:7", "via": "p2p"})).await.unwrap().unwrap();
        assert_eq!(reply["via"], "p2p");
        let sc = reply["sc"].as_str().unwrap().to_string();
        assert_eq!(r.told_now("screen.pause").await.last().unwrap()["paused"], true, "nothing is encoded for nobody");
        r.send(&sc, &video(1, true, 500));
        assert!(r.frames().is_empty(), "nothing on the link");
        // An offer whose phone never answers: not open within the limit, and peer to peer only ends the screen.
        local_peers();
        let (_offering, offer) = test_phone::offer().await;
        r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": offer})).await.unwrap();
        let end = r.next_within("sc_end", Duration::from_secs(20)).await.expect("the screen ends");
        assert_eq!(end["reason"], "p2p_failed");
    }

    #[tokio::test]
    async fn an_offer_is_refused_when_peer_to_peer_is_turned_off_or_malformed() {
        let r = rig();
        let sc = r.start().await;
        assert_eq!(r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": "v=0 nonsense"})).await.unwrap_err().code, "p2p_failed");
        assert_eq!(r.verb("sc_rtc_offer", json!({"sc": sc})).await.unwrap_err().code, "bad_request");
        assert_eq!(r.verb("sc_rtc_ice", json!({"sc": sc, "cand": "<script>"})).await.unwrap_err().code, "bad_request");
        assert_eq!(r.verb("sc_via", json!({"sc": sc, "via": "relay"})).await.unwrap_err().code, "not_on_relay");
        let off = r.d.mobile.requested_screen(&json!({"methods": {"p2p": false}})).unwrap();
        r.d.mobile.set_screen(off).unwrap();
        let (_o, offer) = test_phone::offer().await;
        assert_eq!(r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": offer})).await.unwrap_err().code, "method_off");
        assert_eq!(r.verb("sc_via", json!({"sc": sc, "via": "p2p"})).await.unwrap_err().code, "method_off");
    }

    #[tokio::test]
    async fn a_link_that_drops_keeps_the_peer_and_the_picture_stays_on_it_after_the_rebind() {
        let mut r = rig();
        let sc = r.start().await;
        let mut phone = connect(&r, &sc, true).await;
        assert_eq!(path(&mut r).await["path"], "p2p");
        r.d.screen.link_closed(&r.d, 1);
        // While the link is away nothing goes on the peer, and input on it is refused.
        r.send(&sc, &video(5, true, 500));
        phone.sent_i.send(json!({"type": "sc_input", "ops": [{"k": "move", "x": 1, "y": 1}], "st": now_millis()}).to_string().into_bytes()).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(r.told("screen.input").is_empty(), "no input without the link");
        assert!(tokio::time::timeout(Duration::from_millis(200), phone.media.recv()).await.is_err(), "no picture without the link");
        // The same device comes back: the picture stays peer to peer (nothing changed while it was away, so nothing is said again).
        let (out2, mut json2) = mpsc::channel(8);
        let (media2, _frames2) = mpsc::channel(8);
        let back = Phone { device: "phone", name: "Phone", conn: 2, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
        r.d.screen.phone_verb(&r.d, back, "sc_rebind", &json!({"sc": sc})).await.unwrap();
        assert!(json2.try_recv().is_err(), "no stale sc_path that would make the phone switch to a peer it is still opening");
        r.send(&sc, &video(6, true, 500));
        assert_eq!(media_of(&mut phone).await.seq, 6);
        phone.sent_i.send(json!({"type": "sc_input", "ops": [{"k": "move", "x": 2, "y": 2}], "st": now_millis()}).to_string().into_bytes()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        while r.told("screen.input").is_empty() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(r.told("screen.input").len(), 1, "input on the peer again, once the link is back");
    }
    #[tokio::test]
    async fn a_fallback_while_the_link_was_away_is_said_on_the_next_connection() {
        let mut r = rig();
        let sc = r.start().await;
        let phone = connect(&r, &sc, true).await;
        assert_eq!(path(&mut r).await["path"], "p2p");
        r.d.screen.link_closed(&r.d, 1);
        drop(phone);
        // The peer goes while the link is away: the picture is the link's again, said to nobody yet.
        let hold = r.d.screen.hold(&sc).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        while hold.state.lock().on_p2p && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!hold.state.lock().on_p2p, "back on the link");
        let (out2, mut json2) = mpsc::channel(8);
        let (media2, _frames2) = mpsc::channel(8);
        let back = Phone { device: "phone", name: "Phone", conn: 2, out: &out2, media: &media2, cursor: &CursorSlot::default(), browser: false, relay: false };
        r.d.screen.phone_verb(&r.d, back, "sc_rebind", &json!({"sc": sc})).await.unwrap();
        let said: Value = serde_json::from_str(&json2.try_recv().expect("where the picture went")).unwrap();
        assert_eq!((said["path"].as_str(), said["state"].as_str()), (Some("tailscale"), Some("live")));
    }

    #[tokio::test]
    async fn turn_servers_are_asked_only_through_the_relay_and_say_why_there_are_none() {
        let mut r = rig();
        let sc = r.start().await;
        let direct = r.verb("sc_rtc_servers", json!({"sc": sc})).await.unwrap().unwrap();
        assert_eq!(direct["turn"], "no_turn_direct", "a direct link needs no TURN");
        assert!(direct["ice_servers"][0]["urls"][0].as_str().unwrap().starts_with("stun:"));
        r.verb("sc_stop", json!({"sc": sc})).await.unwrap();
        let _ = r.next("sc_end").await;
        // Through the relay (the native app: no Face ID), with the relay off on this computer: said, and not kept against the way.
        let (out2, _json2) = mpsc::channel(8);
        let (media2, _frames2) = mpsc::channel(8);
        let relay = || Phone { device: "phone", name: "Phone", conn: 5, out: &out2, media: &media2, cursor: &r.cursor, browser: false, relay: true };
        let sc = r.d.screen.phone_verb(&r.d, relay(), "sc_start", &json!({"target": "w:66:7"})).await.unwrap().unwrap()["sc"].as_str().unwrap().to_string();
        let through = r.d.screen.phone_verb(&r.d, relay(), "sc_rtc_servers", &json!({"sc": sc})).await.unwrap().unwrap();
        assert_eq!(through["turn"], "relay_off");
        assert!(r.d.mobile.turn_refused().is_none());
    }

    #[tokio::test]
    async fn bytes_through_turn_are_counted_and_past_the_screens_allowance_the_picture_goes_back_to_the_link() {
        let mut r = rig();
        let sc = r.start().await;
        let _phone = connect(&r, &sc, true).await;
        assert_eq!(path(&mut r).await["path"], "p2p");
        let hold = r.d.screen.hold(&sc).unwrap();
        let id = hold.state.lock().rtc.as_ref().unwrap().id;
        let turn = |bytes: u64| kelpie_rtc::stats::Stats { local: "host", remote: "relay", rtt_ms: Some(40), bytes_tx: bytes, bytes_rx: 0, media_buffered: 0, media_full_ms: 0 };
        r.d.screen.rtc_stats(&r.d, &hold, id, &turn(1_000));
        r.d.screen.rtc_stats(&r.d, &hold, id, &turn(301_000));
        {
            let st = hold.state.lock();
            assert!(st.turn_path == Some(true) && st.turn_bytes == 300_000 && st.turn_unsaved == 300_000, "from the peer's own count, while its pair goes through TURN");
        }
        assert!(!r.d.screen.turn_look(&r.d, &hold), "within the allowance");
        assert_eq!(r.d.mobile.turn_used().0, 300_000, "counted for the day");
        assert_eq!(hold.state.lock().turn_unsaved, 0);
        // Past the screen's allowance (1 GB): the picture goes back to the link, and no new credential comes for this screen.
        hold.state.lock().turn_bytes = 1024 * 1024 * 1024;
        r.d.screen.rtc_stats(&r.d, &hold, id, &turn(302_000));
        assert!(!r.d.screen.turn_look(&r.d, &hold), "the link takes it: the screen goes on");
        let p = path(&mut r).await;
        assert_eq!((p["path"].as_str(), p["why"].as_str()), (Some("tailscale"), Some("turn_budget_spent")));
        assert!(hold.state.lock().turn_capped && !hold.state.lock().on_p2p);
    }

    #[tokio::test]
    async fn a_peer_through_turn_alone_rests_on_turns_switch_not_peer_to_peers() {
        let mut r = rig();
        let sc = r.start().await;
        let off = r.d.mobile.requested_screen(&json!({"methods": {"p2p": false}})).unwrap();
        r.d.mobile.set_screen(off).unwrap();
        local_peers();
        let (offering, offer) = test_phone::offer().await;
        assert_eq!(r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": offer})).await.unwrap_err().code, "method_off", "peer to peer is off");
        let ack = r.verb("sc_rtc_offer", json!({"sc": sc, "sdp": offer, "relay_only": true})).await.unwrap().unwrap();
        let mut phone = offering.accept(ack["sdp"].as_str().unwrap());
        tokio::time::timeout(Duration::from_secs(10), phone.opened.wait_for(|o| *o)).await.unwrap().unwrap();
        phone.sent_i.send(json!({"type": "rtc_hello", "sc": sc, "nonce": ack["nonce"]}).to_string().into_bytes()).unwrap();
        assert_eq!(path(&mut r).await["path"], "p2p");
        // Before its first stats it is held to TURN's rule, as offered (the hold's task looks every 250 ms, sooner than any stats).
        let hold = r.d.screen.hold(&sc).unwrap();
        {
            let mut st = hold.state.lock();
            st.turn_path = None;
            assert_eq!(rtc::way_now(&hold, &st), Via::Turn);
        }
        r.send(&sc, &video(7, true, 500));
        assert_eq!(media_of(&mut phone).await.seq, 7);
        // Its stats say the pair is direct (an offer that said TURN alone and was not): peer to peer's rule, which is off, ends it.
        let id = hold.state.lock().rtc.as_ref().unwrap().id;
        let direct = kelpie_rtc::stats::Stats { local: "host", remote: "host", rtt_ms: Some(1), bytes_tx: 1, bytes_rx: 1, media_buffered: 0, media_full_ms: 0 };
        r.d.screen.rtc_stats(&r.d, &hold, id, &direct);
        let end = r.next_within("sc_end", Duration::from_secs(3)).await.expect("ended");
        assert_eq!(end["reason"], "revoked");
    }

    #[tokio::test]
    async fn ending_the_screen_ends_its_peer() {
        let mut r = rig();
        let sc = r.start().await;
        let _phone = connect(&r, &sc, true).await;
        assert_eq!(path(&mut r).await["path"], "p2p");
        let stop = r.d.screen.hold(&sc).unwrap().state.lock().rtc.as_ref().unwrap().stop.clone();
        r.verb("sc_stop", json!({"sc": sc})).await.unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        while Arc::strong_count(&stop) > 1 && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(Arc::strong_count(&stop), 1, "no peer outlives its screen");
    }
}

fn measured(free_pct: f64, free_mb: u64, cpu: f64, lag: f64) -> crate::load::Sample {
    crate::load::Sample { lag_p95_ms: lag, reading: crate::load::Reading { cpu: Some(cpu), memory_free: Some(free_pct), memory_free_mb: Some(free_mb), ..Default::default() } }
}

fn status(level: Level, reasons: &[&str]) -> crate::load::Status {
    crate::load::Status { level, reasons: reasons.iter().map(|r| r.to_string()).collect(), since: 0 }
}

#[test]
fn a_screen_is_gated_by_the_memory_it_needs_not_by_a_share_of_all_memory() {
    // The owner's 8 GB computer in ordinary use: 11 % free is L2 for memory, and 800 MB is more than a stream needs. It starts, low.
    assert_eq!(admit(&status(Level::L2, &["memory"]), Some(&measured(11.0, 800, 30.0, 5.0))), Admit::Low);
    assert_eq!(admit(&status(Level::L1, &["cpu"]), Some(&measured(40.0, 3000, 88.0, 5.0))), Admit::Start);
    assert_eq!(admit(&status(Level::L0, &[]), Some(&measured(25.0, 2000, 10.0, 1.0))), Admit::Start);
    assert_eq!(admit(&status(Level::L2, &["cpu"]), Some(&measured(40.0, 3000, 97.0, 5.0))), Admit::Low, "a pegged CPU is L2: low");
    // Under the floor, whatever the level: memory, with the numbers.
    let Admit::Busy(r) = admit(&status(Level::L1, &["cpu"]), Some(&measured(14.0, MIN_FREE_MB - 1, 50.0, 5.0))) else { panic!("refused under the floor") };
    assert_eq!((r.code, r.reason), ("host_busy", Some("memory")));
    let busy = r.busy.expect("the numbers");
    assert_eq!((busy["memory_free"].as_u64(), busy["memory_free_mb"].as_u64(), busy["min_free_mb"].as_u64(), busy["level"].as_u64()), (Some(14), Some(MIN_FREE_MB - 1), Some(MIN_FREE_MB), Some(1)));
    assert!(r.message.contains("Only 14 %") && r.message.contains(&format!("({} MB)", MIN_FREE_MB - 1)), "{}", r.message);
    // Exactly the floor is enough.
    assert_eq!(admit(&status(Level::L0, &[]), Some(&measured(30.0, MIN_FREE_MB, 10.0, 1.0))), Admit::Start);
    // L3 refuses, and names what overloads it first.
    let Admit::Busy(r) = admit(&status(Level::L3, &["lag", "cpu"]), Some(&measured(40.0, 3000, 99.0, 250.0))) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("lag"));
    assert_eq!((r.busy.as_ref().unwrap()["lag_ms"].as_u64(), r.busy.as_ref().unwrap()["cpu"].as_u64()), (Some(250), Some(99)));
    // The reasons come in the order they were measured (lag, CPU, memory): memory, which is what raised it to L3 here and is under the
    // floor, is named.
    let Admit::Busy(r) = admit(&status(Level::L3, &["cpu", "memory"]), Some(&measured(6.0, 500, 99.0, 20.0))) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("memory"));
    // With the floor free, a pegged CPU asks for L2 only: memory is what causes L3, and the screen starts low.
    assert_eq!(admit(&status(Level::L3, &["cpu", "memory"]), Some(&measured(6.0, 1200, 99.0, 20.0))), Admit::Low);
    // The owner's computer held at L2 for memory (11 % free, above the floor), overloaded by a build's lag: refused for the lag.
    let Admit::Busy(r) = admit(&status(Level::L3, &["lag", "memory"]), Some(&measured(11.0, 900, 60.0, 250.0))) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("lag"));
    let Admit::Busy(r) = admit(&status(Level::L3, &["cpu"]), Some(&measured(40.0, 3000, 99.4, 20.0))) else { panic!("L3 refuses") };
    assert!(r.message.contains("(99 %)"), "{}", r.message);
    let Admit::Busy(r) = admit(&status(Level::L3, &["thermal"]), Some(&measured(40.0, 3000, 20.0, 5.0))) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("thermal"));
    // A 16 GB computer at 7 % free has 1.1 GB free: L3 for memory alone, and more than a stream needs. It starts, low, as at L2.
    assert_eq!(admit(&status(Level::L3, &["memory"]), Some(&measured(7.0, 1150, 30.0, 5.0))), Admit::Low);
    assert_eq!(admit(&status(Level::L3, &["memory"]), Some(&measured(4.0, MIN_FREE_MB, 30.0, 5.0))), Admit::Low, "exactly the floor is enough");
    // Under the floor it is refused for memory, with the numbers.
    let Admit::Busy(r) = admit(&status(Level::L3, &["memory"]), Some(&measured(5.0, MIN_FREE_MB - 1, 30.0, 5.0))) else { panic!("under the floor") };
    assert_eq!((r.code, r.reason), ("host_busy", Some("memory")));
    assert!(r.message.contains("Only 5 %") && r.message.contains(&format!("({} MB)", MIN_FREE_MB - 1)), "{}", r.message);
    // Free memory a platform cannot tell in MB is not known to be enough: refused for memory.
    let unknown = crate::load::Sample { lag_p95_ms: 5.0, reading: crate::load::Reading { cpu: Some(30.0), memory_free: Some(6.0), memory_free_mb: None, ..Default::default() } };
    let Admit::Busy(r) = admit(&status(Level::L3, &["memory"]), Some(&unknown)) else { panic!("unknown MB refuses") };
    assert_eq!(r.reason, Some("memory"));
    // Reasons that ask for less than L3 do not stop it: some lag (40 ms is L1), heat (L2).
    assert_eq!(admit(&status(Level::L3, &["lag", "memory"]), Some(&measured(6.0, 1300, 30.0, 40.0))), Admit::Low);
    assert_eq!(admit(&status(Level::L3, &["memory", "thermal"]), Some(&measured(6.0, 1300, 30.0, 5.0))), Admit::Low);
    // Lag that asks for L3 on its own still refuses with memory to spare, and is named, not memory.
    let Admit::Busy(r) = admit(&status(Level::L3, &["lag", "memory"]), Some(&measured(6.0, 1300, 30.0, 250.0))) else { panic!("lag refuses") };
    assert_eq!(r.reason, Some("lag"));
    // Even in the second before the level takes the lag in.
    let Admit::Busy(r) = admit(&status(Level::L3, &["memory"]), Some(&measured(6.0, 1300, 30.0, 250.0))) else { panic!("lag refuses") };
    assert_eq!(r.reason, Some("lag"));
    // An L3 the lag caused, held a moment after it fell, is not memory's: refused, for the lag.
    let Admit::Busy(r) = admit(&status(Level::L3, &["lag"]), Some(&measured(6.0, 1300, 30.0, 40.0))) else { panic!("held L3 refuses") };
    assert_eq!(r.reason, Some("lag"));
    // Battery saver asks for L1 only: memory is what causes L3, and the screen starts low.
    let mut saver = measured(7.0, 1150, 30.0, 5.0);
    saver.reading.battery_saver = true;
    assert_eq!(admit(&status(Level::L3, &["memory", "battery_saver"]), Some(&saver)), Admit::Low);
    // The test hook pins the level and stands for everything measured: no floor, no numbers, the hook's reason.
    assert_eq!(admit(&status(Level::L2, &["memory"]), None), Admit::Low);
    let Admit::Busy(r) = admit(&status(Level::L3, &["memory"]), None) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("memory"));
    assert!(r.busy.as_ref().unwrap()["memory_free_mb"].is_null());
    assert!(r.message.contains("short of memory"), "{}", r.message);
    let Admit::Busy(r) = admit(&status(Level::L3, &["forced"]), None) else { panic!("L3 refuses") };
    assert_eq!(r.reason, Some("load"), "a reason the phone does not know is said as load");
}

#[tokio::test]
async fn a_loaded_computer_starts_the_screen_low_and_an_overloaded_one_says_why() {
    let r = rig();
    // L2 for memory alone starts the screen, at full quality: memory never lowers the picture (the helper hears L0).
    r.d.mobile.load.set_reasons_for_test(Level::L2, &["memory"]);
    r.d.mobile.load.set_sample_for_test(measured(11.0, 800, 30.0, 5.0));
    r.start().await;
    let asked = r.asked("screen.start");
    assert_eq!(asked.last().map(|p| p["level"].clone()), Some(json!(0)), "memory alone: the helper hears L0: {asked:?}");
    // Too little memory free for a stream: refused with the reason and the numbers, and nothing is asked of the app.
    r.d.mobile.load.set_sample_for_test(measured(6.0, 450, 30.0, 5.0));
    let refusal = r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err();
    assert_eq!((refusal.code, refusal.reason), ("host_busy", Some("memory")));
    assert_eq!(refusal.busy.as_ref().unwrap()["memory_free_mb"], 450);
    assert_eq!(r.asked("screen.start").len(), 1);
    r.d.mobile.load.set_reasons_for_test(Level::L3, &["cpu"]);
    r.d.mobile.load.set_sample_for_test(measured(40.0, 3000, 99.0, 20.0));
    let refusal = r.verb("sc_start", json!({"target": "w:66:7"})).await.unwrap_err();
    assert_eq!(refusal.reason, Some("cpu"));
}

#[tokio::test]
async fn a_large_computer_at_l3_for_memory_alone_starts_the_screen_at_full_quality() {
    // 7 % free of 16 GB is L3 for memory, with 1.1 GB free: the screen starts, and the helper hears L0, since memory alone never lowers the
    // picture (nor pauses it).
    let r = rig();
    r.d.mobile.load.set_reasons_for_test(Level::L3, &["memory"]);
    r.d.mobile.load.set_sample_for_test(measured(7.0, 1150, 30.0, 5.0));
    r.start().await;
    let asked = r.asked("screen.start");
    assert_eq!(asked.last().map(|p| p["level"].clone()), Some(json!(0)), "{asked:?}");
}
