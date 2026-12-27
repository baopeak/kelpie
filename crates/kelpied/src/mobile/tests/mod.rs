use super::*;

mod files;
mod manage;
mod history;
mod lock;
mod new_session;
mod pr;
mod relay;
mod takeover;
mod tasks;

#[test]
fn comparisons_and_hex() {
    assert!(same("abc", "abc"));
    assert!(!same("abc", "abd"));
    assert!(!same("abc", "abcd"));
    let k = [0xabu8; 32];
    assert_eq!(unhex32(&hex(&k)), Some(k));
    assert_eq!(unhex32("zz"), None);
    assert_eq!(unhex32(&"g".repeat(64)), None);
}

#[test]
fn a_browser_page_types_only_over_https_or_tailscale_and_controls_only_as_this_computers_https_page() {
    let at = |addr: &str, tls: bool| Peer::direct(addr.parse().unwrap(), tls);
    let secure = |mut p: Peer| {
        p.secure_origin = true;
        p
    };
    assert_eq!(transport_cap(Kind::Pwa, true, &secure(at("192.168.1.9:5000", true))), Permission::Control, "this computer's HTTPS page, at a name");
    assert_eq!(transport_cap(Kind::Pwa, true, &secure(Peer::behind_serve("127.0.0.1:5000".parse().unwrap()))), Permission::Control, "through Tailscale Serve");
    assert_eq!(transport_cap(Kind::Pwa, true, &Peer::relayed(crate::mobile::relay::slot_ip(3), Some("https://desk.tail1234.ts.net:8443".into()))), Permission::Write, "never through the relay");
    assert_eq!(transport_cap(Kind::Pwa, true, &Peer::behind_serve("127.0.0.1:5000".parse().unwrap())), Permission::Write, "a page that is not this computer's origin");
    assert_eq!(transport_cap(Kind::Pwa, true, &at("192.168.1.9:5000", false)), Permission::Read, "plain http on the LAN: the page could be swapped");
    assert_eq!(transport_cap(Kind::Pwa, true, &at("192.168.1.9:5000", true)), Permission::Write);
    assert_eq!(transport_cap(Kind::Pwa, true, &at("100.100.1.2:5000", false)), Permission::Write, "tailscale");
    assert_eq!(transport_cap(Kind::Pwa, true, &at("[fd7a:115c:a1e0::5]:5000", false)), Permission::Write);
    assert_eq!(transport_cap(Kind::App, false, &at("192.168.1.9:5000", false)), Permission::Control, "the native app is not capped");
    assert_eq!(transport_cap(Kind::App, true, &at("192.168.1.9:5000", false)), Permission::Read, "an app record used from a browser is a page");
    assert_eq!(transport_cap(Kind::Pwa, false, &at("192.168.1.9:5000", true)), Permission::Write, "a page paired as one stays one");
    assert_eq!(transport_cap(Kind::Pwa, true, &at("127.0.0.1:5000", false)), Permission::Write, "no network between: nothing to swap the page");
    // What the phone hears.
    let mut d = Device { alerts: None, push: None, lock: None, id: "d".into(), name: "n".into(), pk: String::new(), permission: Permission::Write, kind: Kind::Pwa, created_at: 0, last_seen: 0, mac: String::new(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), verified: true };
    let capped = device_hello(&d, d.permission, Permission::Read, "not_granted");
    assert_eq!((capped["permission"].as_str(), capped["can_write"].as_bool(), capped["capped"].as_bool(), capped["control"].as_str()), (Some("read"), Some(false), Some(true), Some("not_granted")));
    d.permission = Permission::Read;
    assert_eq!(device_hello(&d, d.permission, Permission::Read, "not_granted")["capped"], false, "it may only read anyway");
    assert_eq!(fingerprint(&[0u8; 32]), "6668 7AAD F862 BD77", "the phone computes the same (noise.test.ts)");
}

#[test]
fn a_browser_device_may_be_given_control_only_once_paired_on_https_with_its_lock_set_up_and_on() {
    let mut d = Device { alerts: None, push: None, lock: None, id: "d".into(), name: "n".into(), pk: String::new(), permission: Permission::Write, kind: Kind::Pwa, created_at: 0, last_seen: 0, mac: String::new(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), verified: true };
    assert_eq!(record_ceiling(&d, true, &store::ScreenOptions::default()), Permission::Write, "paired over plain HTTP");
    d.secure_origin = true;
    assert_eq!(record_ceiling(&d, true, &store::ScreenOptions::default()), Permission::Write, "no passkey yet");
    d.lock = Some(store::LockCredential { cred_id: "c".into(), spki: "s".into(), origin: "https://desk.tail1234.ts.net:8443".into(), sign_count: 0, created_at: 0, mac: String::new() });
    assert_eq!(record_ceiling(&d, false, &store::ScreenOptions::default()), Permission::Write, "the lock turned off");
    assert_eq!(record_ceiling(&d, true, &store::ScreenOptions::default()), Permission::Control);
    d.kind = Kind::App;
    assert_eq!(record_ceiling(&Device { secure_origin: false, lock: None, ..d }, false, &store::ScreenOptions::default()), Permission::Control, "the native app");
}

#[test]
fn a_passkey_gives_control_by_itself_only_with_yes_to_the_screen_and_never_past_the_ceiling() {
    let hosted = Device { alerts: None, push: None, lock: Some(passkey()), id: "d".into(), name: "n".into(), pk: String::new(), permission: Permission::Write, kind: Kind::Pwa, created_at: 0, last_seen: 0, mac: String::new(), secure_origin: true, secure_mac: String::new(), page: Some("https://kelpie-link-relay.example.workers.dev".into()), page_kind: Some(PageKind::Hosted), page_mac: String::new(), verified: true };
    let yes = store::ScreenOptions { remote: true, control: Some(true), ..store::ScreenOptions::default() };
    assert!(raised_by_passkey(&hosted, true, &yes), "yes, a passkey, the lock on and the screen allowed through the relay");
    assert!(!raised_by_passkey(&hosted, true, &store::ScreenOptions { control: None, ..yes.clone() }), "not asked yet: as before");
    assert!(!raised_by_passkey(&hosted, true, &store::ScreenOptions { control: Some(false), ..yes.clone() }), "no: as before, and an answer turned back to no stops it");
    assert!(!raised_by_passkey(&Device { lock: None, ..hosted.clone() }, true, &yes), "never without a passkey");
    assert!(!raised_by_passkey(&Device { verified: false, ..hosted.clone() }, true, &yes), "never for a record that does not verify");
    assert!(!raised_by_passkey(&hosted, false, &yes), "the lock off: its ceiling is typing");
    assert!(!raised_by_passkey(&hosted, true, &store::ScreenOptions { remote: false, ..yes.clone() }), "the screen off through the relay: its ceiling is typing");
    let no_way = store::ScreenOptions { methods: store::ScreenMethods { tailscale: true, p2p: false, relay_turn: false, relay_ws: false }, ..yes.clone() };
    assert!(!raised_by_passkey(&hosted, true, &no_way), "no way through the relay: its ceiling is typing");
    assert!(!raised_by_passkey(&Device { permission: Permission::Control, ..hosted.clone() }, true, &yes), "it has it already");
    // A page at this computer's own HTTPS origin: its own rule, the lock on and a passkey.
    let page = Device { page: Some("https://desk.tail1234.ts.net:8443".into()), page_kind: Some(PageKind::Ts), ..hosted.clone() };
    assert!(raised_by_passkey(&page, true, &store::ScreenOptions { remote: false, ..yes.clone() }), "the screen through the relay is not its way");
    assert!(!raised_by_passkey(&page, false, &yes));
    assert!(!raised_by_passkey(&Device { secure_origin: false, ..page.clone() }, true, &yes), "paired over plain HTTP: never");
    for d in [&hosted, &page] {
        assert!(!raised_by_passkey(d, true, &store::ScreenOptions::default()), "nothing chosen");
    }
}

fn passkey() -> store::LockCredential {
    store::LockCredential { cred_id: "c".into(), spki: "s".into(), origin: "https://desk.tail1234.ts.net:8443".into(), sign_count: 0, created_at: 0, mac: String::new() }
}

#[test]
fn saying_why_control_is_missing_changes_nobody_s_control() {
    // The rule as it stood before it said why: whatever comes of the reasons must give the same answer for every device, lock and connection.
    fn before(d: &Device, lock_on: bool, path: LockPath, gate: Gate, browser: bool) -> bool {
        if d.kind == Kind::App && !browser {
            return true;
        }
        let page = d.secure_origin && d.page_kind != Some(PageKind::Hosted) && d.lock.is_some() && lock_on;
        path == LockPath::Passkey && gate == Gate::Open && page
    }
    let base = Device { alerts: None, push: None, lock: None, id: "d".into(), name: "n".into(), pk: String::new(), permission: Permission::Read, kind: Kind::Pwa, created_at: 0, last_seen: 0, mac: String::new(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), verified: true };
    let mut checked = 0;
    for kind in [Kind::App, Kind::Pwa] {
        for permission in [Permission::Read, Permission::Write, Permission::Control] {
            for secure_origin in [false, true] {
                for page_kind in [None, Some(PageKind::Ts), Some(PageKind::Own), Some(PageKind::Plain), Some(PageKind::Hosted)] {
                    for lock in [None, Some(passkey())] {
                        let d = Device { kind, permission, secure_origin, page_kind, lock: lock.clone(), ..base.clone() };
                        for lock_on in [false, true] {
                            assert_eq!(page_may_control(&d, lock_on), d.secure_origin && d.page_kind != Some(PageKind::Hosted) && d.lock.is_some() && lock_on);
                            for path in [LockPath::Passkey, LockPath::PasskeyAlways, LockPath::Plain, LockPath::Local] {
                                for gate in [Gate::Open, Gate::ReadOnly, Gate::Locked] {
                                    for browser in [false, true] {
                                        assert_eq!(control_rule(&d, lock_on, path, gate, browser).is_ok(), before(&d, lock_on, path, gate, browser), "{kind:?} {permission:?} {secure_origin} {page_kind:?} {} {lock_on} {path:?} {gate:?} {browser}", d.lock.is_some());
                                        checked += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    assert_eq!(checked, 2 * 3 * 2 * 5 * 2 * 2 * 4 * 3 * 2);
}

#[tokio::test]
async fn the_desktop_hears_a_phone_connect_change_its_way_and_go_but_no_gap_when_a_connection_takes_over() {
    let r = rig();
    let (tx, mut events) = crate::session::client_channel();
    r.daemon.register_client(9, tx);
    r.daemon.set_client_role(9, &crate::auth::Role::App);
    let mut told = || {
        let mut out = Vec::new();
        while let Ok(o) = events.try_recv() {
            let v: Value = serde_json::from_slice(&o.data[5..]).unwrap_or_default();
            if v["event"] == "mobile.connection" {
                out.push(v["params"].clone());
            }
        }
        out
    };
    let listed = || r.daemon.mobile.status(true)["devices"].as_array().unwrap().iter().find(|d| d["id"] == "phone").unwrap()["connection"].clone();
    let open = |conn: u64, route: &'static str| {
        let replaced = Arc::new(Notify::new());
        connection_opened(&r.daemon, "phone", OpenConn { conn, replaced: replaced.clone(), route, since: conn * 1000 });
        replaced
    };
    assert_eq!(listed(), Value::Null, "not connected");
    let first = open(1, "relay");
    assert_eq!(told(), [json!({"id": "phone", "route": "relay"})]);
    assert_eq!(listed(), json!({"route": "relay", "since": 1000}));
    // A newer connection the same way takes over: the older hears it, the desktop hears nothing, and the phone has been connected since the first.
    open(2, "relay");
    assert!(within(Duration::from_secs(1), first.notified()).await);
    connection_closed(&r.daemon, "phone", 1);
    assert_eq!(told(), Vec::<Value>::new(), "no gap");
    assert_eq!(listed(), json!({"route": "relay", "since": 1000}));
    // Another way: said, and connected since then.
    open(3, "tailscale");
    assert_eq!(told(), [json!({"id": "phone", "route": "tailscale"})]);
    assert_eq!(listed(), json!({"route": "tailscale", "since": 3000}));
    connection_closed(&r.daemon, "phone", 3);
    assert_eq!(told(), [json!({"id": "phone", "route": null})]);
    assert_eq!(listed(), Value::Null);
}

#[test]
fn the_phone_hears_the_first_reason_it_may_not_take_control() {
    let ready = Device { alerts: None, push: None, lock: Some(passkey()), id: "d".into(), name: "n".into(), pk: String::new(), permission: Permission::Control, kind: Kind::Pwa, created_at: 0, last_seen: 0, mac: String::new(), secure_origin: true, secure_mac: String::new(), page: None, page_kind: Some(PageKind::Ts), page_mac: String::new(), verified: true };
    let word = |d: &Device, lock_on: bool, gate: Gate, cap: Permission, relay: bool| control_word(control_rule(d, lock_on, LockPath::Passkey, gate, true), d.permission, cap, relay);
    let open = |d: &Device| word(d, true, Gate::Open, Permission::Control, false);
    assert_eq!(open(&ready), "ok");
    assert_eq!(open(&Device { page_kind: Some(PageKind::Hosted), permission: Permission::Write, secure_origin: false, lock: None, ..ready.clone() }), "hosted_app", "before anything else");
    assert_eq!(open(&Device { permission: Permission::Write, secure_origin: false, lock: None, ..ready.clone() }), "not_granted", "before the page");
    assert_eq!(open(&Device { secure_origin: false, page_kind: Some(PageKind::Plain), ..ready.clone() }), "plain_page");
    assert_eq!(word(&Device { secure_origin: false, ..ready.clone() }, false, Gate::Locked, Permission::Write, true), "plain_page", "before the relay");
    assert_eq!(word(&ready, false, Gate::Locked, Permission::Write, true), "via_relay", "before the lock");
    assert_eq!(word(&ready, true, Gate::Open, Permission::Write, false), "plain_page", "this connection's page is not a secure one");
    assert_eq!(word(&ready, false, Gate::Open, Permission::Control, false), "lock_off");
    assert_eq!(word(&Device { lock: None, ..ready.clone() }, true, Gate::Open, Permission::Control, false), "no_passkey");
    assert_eq!(word(&ready, true, Gate::Locked, Permission::Control, false), "locked");
    let app = Device { kind: Kind::App, secure_origin: false, lock: None, page_kind: None, ..ready.clone() };
    assert_eq!(control_word(control_rule(&app, false, LockPath::Plain, Gate::Locked, false), app.permission, Permission::Control, false), "ok", "the native app");
    assert_eq!(control_word(control_rule(&app, false, LockPath::Plain, Gate::Locked, false), Permission::Write, Permission::Control, false), "not_granted");
    assert_eq!(control_word(control_rule(&app, true, LockPath::Plain, Gate::ReadOnly, false), app.permission, Permission::Read, false), "plain_page", "the native app held to reading over plain HTTP");
}

#[tokio::test]
async fn a_connection_held_to_reading_over_plain_http_hears_its_page_is_why_it_may_not_take_control() {
    // The native app with control on its record, connected over plain HTTP from elsewhere: the lock (on, reading allowed) holds it to reading.
    let mut r = rig();
    r.conn.lock_path = LockPath::Plain;
    let device = r.daemon.mobile.config.lock().devices.iter().find(|d| d.id == "phone").cloned().unwrap();
    let hello = r.conn.hello(&device, Permission::Control).await;
    assert_eq!(hello["device"]["permission"], "read");
    assert_eq!(hello["device"]["control"], "plain_page", "not ok: it may only read");
}

#[tokio::test]
async fn control_holds_only_while_the_passkey_has_opened_a_device_that_may_have_it() {
    let mut r = rig();
    let key = r.daemon.mobile.mac_key(true).unwrap().unwrap();
    {
        let mut c = r.daemon.mobile.config.lock();
        let d = c.devices.iter_mut().find(|d| d.id == "phone").unwrap();
        d.kind = Kind::Pwa;
        d.secure_origin = true;
        d.permission = Permission::Control;
        store::seal(d, &key);
    }
    r.conn.lock_path = LockPath::Passkey;
    // Locked: nothing at all; a device with no passkey on record: no control, whatever its record says.
    let reply = r.ask(Permission::Control, json!({"type": "panes"})).await;
    assert_eq!(code(&reply), Some("locked"));
    r.daemon.mobile.set_lock(store::LockOptions { on: false, ..r.daemon.mobile.lock_options() }).unwrap();
    let reply = r.ask(Permission::Control, json!({"type": "panes"})).await;
    assert_eq!(code(&reply), Some("no_control"), "the lock off: no control");
    assert_eq!(r.daemon.mobile.permission("phone"), Some(Permission::Write), "and its record went back to typing");
    let refused = r.daemon.mobile.raise_prompt("phone", Permission::Control).unwrap_err().to_string();
    assert!(refused.contains("app lock is set up and on"), "{refused}");
    // A read-only or typing device is told it may not.
    for permission in [Permission::Read, Permission::Write] {
        let reply = r.ask(permission, json!({"type": "tk_start", "pane": "browser-a"})).await;
        assert_eq!(code(&reply), Some("no_control"), "{permission:?}");
        // The screen likewise.
        for verb in [json!({"type": "screens"}), json!({"type": "sc_start", "target": "w:1:2"}), json!({"type": "sc_input", "sc": "s", "ops": []})] {
            let reply = r.ask(permission, verb.clone()).await;
            assert_eq!(code(&reply), Some("no_control"), "{permission:?} {verb}");
        }
    }
    // The audit log never sees what a takeover or a screen sends.
    r.conn.note("tk_text", &json!({"type": "tk_text", "tk": "t", "text": "hunter2"}), Some(&json!({"type": "ack", "result": "sent"})));
    r.conn.note("sc_text", &json!({"type": "sc_text", "sc": "s", "text": "hunter3"}), Some(&json!({"type": "ack", "result": "sent"})));
    let audit = r.daemon.mobile.audit_of(50, None).to_string();
    assert!(!audit.contains("hunter2") && !audit.contains("hunter3"));
    // The live keyboard sends a letter at a time: one line says so, with neither the letters, nor hashes to try them against, nor how many.
    let lines = |r: &Rig| r.daemon.mobile.audit_of(100, None)["entries"].as_array().unwrap().len();
    let before = lines(&r);
    for letter in ["h", "u", "n", "t", "e", "r", "4"] {
        r.conn.note("input", &json!({"type": "input", "id": "t1", "text": letter, "enter": false, "live": true}), Some(&json!({"type": "ack"})));
    }
    assert_eq!(lines(&r), before + 1);
    assert_eq!(crate::mobile::audit::text_summary("h"), "1 bytes");
    // A paste is noted as any other text, whatever the phone calls it.
    r.conn.note("input", &json!({"type": "input", "id": "x", "text": "y".repeat(100), "live": true}), Some(&json!({"type": "ack"})));
    assert_eq!(lines(&r), before + 2);
}

#[tokio::test]
async fn a_picture_for_an_agent_needs_typing_and_comes_back_as_a_path() {
    let mut r = rig();
    let photo = |seq: u64, data: &str, last: bool| json!({"type": "photo", "id": "t1", "op": "chunk", "pid": "p1", "seq": seq, "data": data, "last": last});
    // "/9j/" is a JPEG's start.
    assert_eq!(code(&r.ask(Permission::Read, photo(0, "/9j/", true)).await), Some("read_only"));
    assert_eq!(code(&r.ask(Permission::Write, photo(0, "TVqQ", true)).await), Some("not_a_picture"));
    assert_eq!(code(&r.ask(Permission::Write, photo(1, "/9j/", true)).await), Some("bad_request"), "out of order");
    r.ask(Permission::Write, photo(0, "/9j/", false)).await;
    let done = r.ask(Permission::Write, photo(1, "AAAA", true)).await;
    let path = std::path::PathBuf::from(done["text"].as_str().unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0xd8, 0xff, 0, 0, 0]);
    assert!(path.starts_with(&r.daemon.data_dir), "{path:?}");
}

#[test]
fn origin_must_match_host() {
    let mut h = HeaderMap::new();
    h.insert(header::HOST, "192.168.1.2:4817".parse().unwrap());
    assert!(same_origin(&h));
    h.insert(header::ORIGIN, "http://192.168.1.2:4817".parse().unwrap());
    assert!(same_origin(&h));
    h.insert(header::ORIGIN, "http://evil.example".parse().unwrap());
    assert!(!same_origin(&h));
}

#[test]
fn pairing_failures_are_counted_per_address() {
    let m = Mobile::load(&std::env::temp_dir().join(format!("kelpie-limit-{}", uuid::Uuid::new_v4())), crate::notify::Memory::new());
    let (a, b): (IpAddr, IpAddr) = ("192.168.1.20".parse().unwrap(), "192.168.1.21".parse().unwrap());
    for _ in 0..PAIR_FAILURES {
        assert!(!m.pairing_blocked(a));
        m.pairing_failed(a);
    }
    assert!(m.pairing_blocked(a));
    assert!(!m.pairing_blocked(b), "another address is not held up by it");
    // Failures older than a minute are forgotten.
    for t in m.failures.lock().get_mut(&a).unwrap().iter_mut() {
        *t = Instant::now() - Duration::from_secs(61);
    }
    assert!(!m.pairing_blocked(a));
    assert!(m.failures.lock().get(&a).is_none(), "and so is the address");
    // The table is bounded.
    for i in 0..(LIMITER_ADDRESSES + 5) {
        m.pairing_failed(IpAddr::from([10, 0, (i / 256) as u8, (i % 256) as u8]));
    }
    assert!(m.failures.lock().len() <= LIMITER_ADDRESSES);
}

/// A daemon with a terminal session `t1` (a Claude Code that is not asking anything) and a
/// chat `c1`, and a connection of the device `phone`.
struct Rig {
    daemon: Arc<Daemon>,
    conn: Conn,
    out: mpsc::Receiver<String>,
    /// What the connection answers later (`Conn::pr_verb`), on its control queue.
    ctl: mpsc::Receiver<String>,
    term: Arc<crate::session::Session>,
    typed: crate::session::fake::Typed,
    chat: Arc<crate::chat::ChatSession>,
    /// The paired phone's Noise static key.
    phone: kelpie_link::Keypair,
}

fn rig() -> Rig {
    let dir = std::env::temp_dir().join(format!("kelpie-phone-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let daemon = Daemon::with_secrets(dir, std::path::PathBuf::from("kelpied"), crate::notify::Memory::new());
    let (term, typed) = crate::session::fake::running(1, "t1", "claude");
    daemon.insert_for_test(Entry::Term(term.clone()));
    let chat = crate::chat::ChatSession::new(2, crate::session::SessionSpec { id: "c1".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
    daemon.insert_for_test(Entry::Chat(chat.clone()));
    let phone = kelpie_link::Keypair::generate().unwrap();
    daemon.mobile.add_test_device("phone", "Phone", phone.public, Permission::Write, Kind::App);
    daemon.mobile.config.lock().enabled = true;
    let (tx, _rx, overflowed) = bounded_client_channel(8);
    let (out_tx, out) = mpsc::channel(16);
    let (ctl_tx, ctl) = mpsc::channel(16);
    let conn = Conn {
        daemon: daemon.clone(), device: "phone".into(), name: "Phone".into(), id: 1, tx, out: out_tx, media: mpsc::channel(4).0, cursor: lanes::CursorSlot::default(), ctl: ctl_tx, media_locked: Arc::new(AtomicBool::new(false)), followed: HashMap::new(), watched: HashSet::new(), owed: HashSet::new(),
        chat_at: HashMap::new(), waiting: Arc::new(AtomicUsize::new(0)), overflowed, cap: Permission::Control, route: "local", list: None, rev: 0, page_origin: None, legacy: false, lock_path: LockPath::Local, secure_page: None, resume: None, locked: false, lock_told: "none", lock_asked: false, relay_offer: None, voice: None, photo: None, _phone: None, live_noted: Default::default(),
    };
    Rig { daemon, conn, out, ctl, term, typed, chat, phone }
}

impl Rig {
    /// What the phone is told about a request (every request carries `req`, so there is always an answer).
    async fn ask(&mut self, granted: Permission, mut req: Value) -> Value {
        req["req"] = json!(1);
        match self.conn.handle(granted, &req).await {
            Some(reply) => reply,
            // A verb that waits for a program or the disk answers once it is done: on the control queue, or on the bulk one when it is long (`files`).
            None => loop {
                let next = async {
                    tokio::select! {
                        m = self.ctl.recv() => m,
                        m = self.out.recv() => m,
                    }
                };
                let later = tokio::time::timeout(Duration::from_secs(20), next).await.expect("an answer in time").expect("an open queue");
                let later: Value = serde_json::from_str(&later).expect("an answer that is JSON");
                if later["req"] == 1 {
                    break later;
                }
            },
        }
    }

    async fn ask_write(&mut self, req: Value) -> Value {
        self.ask(Permission::Write, req).await
    }
}

/// The speech engine of a test: whether its model is installed, and what it was asked to read.
#[derive(Default)]
struct FakeSpeech {
    installed: bool,
    heard: parking_lot::Mutex<Vec<(String, Option<String>, Vec<u8>)>>,
}

#[async_trait::async_trait]
impl crate::speech::Engine for FakeSpeech {
    async fn models(&self, _dir: &std::path::Path) -> anyhow::Result<Vec<Value>> {
        Ok(vec![json!({"id": "vi-zipformer", "installed": false}), json!({"id": "whisper-tiny", "installed": self.installed})])
    }

    async fn transcribe(&self, _dir: &std::path::Path, model: &str, language: Option<&str>, wav: &std::path::Path) -> anyhow::Result<String> {
        self.heard.lock().push((model.to_string(), language.map(str::to_string), std::fs::read(wav)?));
        Ok("run the tests then commit".into())
    }
}

fn speech_rig(installed: bool) -> (Rig, Arc<FakeSpeech>) {
    let r = rig();
    let fake = Arc::new(FakeSpeech { installed, ..Default::default() });
    r.daemon.speech.set_engine_for_test(Some(fake.clone()));
    (r, fake)
}

fn pcm(bytes: usize) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(vec![7u8; bytes])
}

fn piece(vid: &str, seq: u64, bytes: usize, last: bool) -> Value {
    json!({"type": "voice", "op": "chunk", "vid": vid, "seq": seq, "pcm": pcm(bytes), "last": last})
}

/// A phone's speech: pieces in order, the last one answered with the text, read from a 16 kHz WAV with the model chosen in Settings, the WAV
/// gone afterwards, and the audit log saying how long it was and never what was said.
#[tokio::test]
async fn a_phone_s_speech_comes_back_as_text_and_the_audit_log_has_its_length_only() {
    let (mut r, fake) = speech_rig(true);
    std::fs::write(r.daemon.data_dir.join("app-state.json"), r#"{"settings": {"voice": {"model": "whisper-tiny", "language": "vi"}}}"#).unwrap();
    let info = r.ask_write(json!({"type": "voice", "op": "info"})).await;
    assert_eq!((info["ready"].as_bool(), info["model"].as_str()), (Some(true), Some("whisper-tiny")), "{info}");
    assert_eq!(r.ask_write(piece("v1", 0, crate::speech::MAX_CHUNK_BYTES, false)).await["type"], "ack");
    let done = r.ask_write(piece("v1", 1, 32_000, true)).await;
    assert_eq!(done["text"], "run the tests then commit", "{done}");
    let total = crate::speech::MAX_CHUNK_BYTES + 32_000;
    assert_eq!(done["seconds"].as_f64(), Some(((total as f64 / 32_000.0) * 10.0).round() / 10.0));
    let heard = fake.heard.lock().clone();
    assert_eq!(heard.len(), 1);
    assert_eq!((heard[0].0.as_str(), heard[0].1.as_deref()), ("whisper-tiny", Some("vi")), "the model and language chosen in Settings");
    assert_eq!(heard[0].2, crate::speech::wav_bytes(&vec![7u8; total]), "a 16 kHz mono WAV of what the phone sent");
    let tmp = r.daemon.data_dir.join("voice-tmp");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0, "the recording is removed once read");
    let audit = r.daemon.mobile.audit_entries(50);
    let lines: Vec<&Value> = audit["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "voice").collect();
    assert_eq!(lines.len(), 1, "one line per recording, none for its pieces or the info: {audit}");
    assert!(lines[0]["summary"].as_str().unwrap().ends_with("s of speech"), "{}", lines[0]);
    let all = audit.to_string();
    assert!(!all.contains("run the tests") && !all.contains(&pcm(16)[..16]), "never what was said: {all}");
    // A piece out of order, or of another recording, is refused; so is a recording with nothing in it, and an unknown op.
    assert_eq!(code(&r.ask_write(piece("v2", 1, 1000, true)).await), Some("bad_request"));
    assert_eq!(code(&r.ask_write(piece("v3", 0, 100, true)).await), Some("empty"));
    assert_eq!(code(&r.ask_write(json!({"type": "voice", "op": "eval"})).await), Some("bad_request"));
    assert_eq!(code(&r.ask_write(json!({"type": "voice", "op": "chunk", "vid": "v4", "seq": 0, "pcm": "not base64!", "last": true})).await), Some("bad_request"));
    // Cancelled: the next piece of it has nothing to join.
    assert_eq!(r.ask_write(piece("v5", 0, 1000, false)).await["type"], "ack");
    assert_eq!(r.ask_write(json!({"type": "voice", "op": "cancel", "vid": "v5"})).await["type"], "ack");
    assert_eq!(code(&r.ask_write(piece("v5", 1, 1000, true)).await), Some("bad_request"));
}

/// Speech goes into a box the person types in: a device that may only read is refused, and so is a locked phone.
#[tokio::test]
async fn speech_needs_a_device_that_may_type() {
    let (mut r, fake) = speech_rig(true);
    assert_eq!(code(&r.ask(Permission::Read, json!({"type": "voice", "op": "info"})).await), Some("read_only"));
    assert_eq!(code(&r.ask(Permission::Read, piece("v1", 0, 32_000, true)).await), Some("read_only"));
    assert!(fake.heard.lock().is_empty());
    assert!(!Verb::Voice.passes_lock(), "nothing about speech passes the lock");
    assert_eq!(Verb::Voice.needs(), Permission::Write);
}

/// Recordings a device may have turned into text: four at once, then one every ten seconds; a refused one is never read.
#[tokio::test]
async fn speech_is_rate_limited_per_device() {
    let (mut r, fake) = speech_rig(true);
    for n in 0..4 {
        let done = r.ask_write(piece(&format!("r{n}"), 0, 16_000, true)).await;
        assert_eq!(done["text"], "run the tests then commit", "{n}: {done}");
    }
    let refused = r.ask_write(piece("r5", 0, 16_000, true)).await;
    assert_eq!(code(&refused), Some("rate_limited"), "{refused}");
    assert_eq!(fake.heard.lock().len(), 4);
}

/// A piece over its size, or a recording over two minutes, is refused and dropped.
#[tokio::test]
async fn speech_is_capped_by_piece_and_by_length() {
    let (mut r, fake) = speech_rig(true);
    assert_eq!(code(&r.ask_write(piece("big", 0, crate::speech::MAX_CHUNK_BYTES + 2, false)).await), Some("too_long"));
    let pieces = crate::speech::MAX_BYTES / crate::speech::MAX_CHUNK_BYTES;
    for seq in 0..pieces as u64 {
        assert_eq!(r.ask_write(piece("long", seq, crate::speech::MAX_CHUNK_BYTES, false)).await["type"], "ack", "{seq}");
    }
    let over = r.ask_write(piece("long", pieces as u64, crate::speech::MAX_CHUNK_BYTES, true)).await;
    assert_eq!(code(&over), Some("too_long"), "{over}");
    assert_eq!(code(&r.ask_write(piece("long", pieces as u64 + 1, 2, true)).await), Some("bad_request"), "the long one was dropped");
    assert!(fake.heard.lock().is_empty());
}

/// No model installed on the computer: the phone is told to install one in Settings → Voice, already when it asks before recording;
/// a computer without the speech engine says so too. Nothing is noted in the audit log.
#[tokio::test]
async fn without_a_model_or_an_engine_the_phone_is_told_where_to_get_one() {
    let (mut r, fake) = speech_rig(false);
    let info = r.ask_write(json!({"type": "voice", "op": "info"})).await;
    assert_eq!(code(&info), Some("no_model"), "{info}");
    assert!(info["message"].as_str().unwrap().contains("Settings → Voice"), "{info}");
    let last = r.ask_write(piece("n1", 0, 16_000, true)).await;
    assert_eq!(code(&last), Some("no_model"), "{last}");
    assert!(fake.heard.lock().is_empty());
    r.daemon.speech.set_engine_for_test(None);
    assert_eq!(code(&r.ask_write(json!({"type": "voice", "op": "info"})).await), Some("no_speech_engine"));
}

/// The person's boost from a phone: what the window's session menu does, with what may be asked checked here.
#[tokio::test]
async fn a_phone_boosts_a_session_and_its_row_says_until_when() {
    let mut r = rig();
    let ok = r.ask_write(json!({"type": "boost", "id": "t1", "boost": "1h"})).await;
    assert_eq!(ok["result"], "ok", "{ok}");
    let row = |d: &Daemon| sessions(d).as_array().unwrap().iter().find(|s| s["id"] == "t1").cloned().unwrap();
    assert_eq!(row(&r.daemon)["boosted"], true);
    assert!(row(&r.daemon)["boost_until"].as_u64().is_some_and(|t| t > now_millis()));
    assert_eq!(code(&r.ask_write(json!({"type": "boost", "id": "t1", "boost": "9h"})).await), Some("bad_request"));
    assert_eq!(code(&r.ask_write(json!({"type": "boost", "id": "nobody", "boost": "1h"})).await), Some("no_session"));
    assert_eq!(code(&r.ask(Permission::Read, json!({"type": "boost", "id": "t1", "boost": "off"})).await), Some("read_only"));
    assert_eq!(r.ask_write(json!({"type": "boost", "id": "t1", "boost": "off"})).await["result"], "ok");
    assert_eq!(row(&r.daemon)["boosted"], false);
}

/// Real loopback transports, isolated from the user's daemon and mobile settings.
struct NetworkRig {
    rig: Rig,
    dir: PathBuf,
    addr: SocketAddr,
}

impl NetworkRig {
    async fn new() -> Self {
        let rig = rig();
        let dir = rig.daemon.mobile.dir.clone();
        let mut network = Self { rig, dir, addr: "127.0.0.1:0".parse().unwrap() };
        network.restart().await;
        network
    }

    async fn restart(&mut self) {
        // Reserve an OS-selected port, never the daemon's default port.
        let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        self.addr = reservation.local_addr().unwrap();
        drop(reservation);
        enable(self.rig.daemon.clone(), json!({"ip": "127.0.0.1", "port": self.addr.port()})).await.unwrap();
    }

    async fn http(&self) -> tokio::net::TcpStream {
        tokio::net::TcpStream::connect(self.addr).await.unwrap()
    }

    /// A WebSocket to `/link` with the rig's paired phone's key (`browser`: as a page, with an `Origin`).
    async fn websocket(&self) -> TestPhone {
        self.socket_as(self.rig.phone.clone(), false).await
    }

    async fn socket_as(&self, keys: kelpie_link::Keypair, browser: bool) -> TestPhone {
        use tokio::io::AsyncWriteExt;
        let mut tcp = self.http().await;
        let origin = if browser { format!("Origin: http://{}\r\n", self.addr) } else { String::new() };
        tcp.write_all(format!(
            "GET /link HTTP/1.1\r\nHost: {}\r\n{origin}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
            self.addr
        ).as_bytes()).await.unwrap();
        assert!(http_head(&mut tcp).await.starts_with("HTTP/1.1 101"));
        let desktop = self.rig.daemon.mobile.link_key().unwrap().public;
        TestPhone { tcp, session: None, keys, desktop, closed: None }
    }
}

/// A phone speaking kelpie-link over a raw WebSocket.
struct TestPhone {
    tcp: tokio::net::TcpStream,
    session: Option<kelpie_link::Session>,
    keys: kelpie_link::Keypair,
    desktop: [u8; 32],
    /// The close code the daemon sent.
    closed: Option<u16>,
}

/// One masked binary frame (client to server).
async fn ws_send(tcp: &mut tokio::net::TcpStream, opcode: u8, body: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mask = [17, 29, 43, 59];
    let mut frame = vec![0x80 | opcode];
    match body.len() {
        n if n < 126 => frame.push(0x80 | n as u8),
        n if n <= 0xffff => {
            frame.push(0x80 | 126);
            frame.extend((n as u16).to_be_bytes());
        }
        n => {
            frame.push(0x80 | 127);
            frame.extend((n as u64).to_be_bytes());
        }
    }
    frame.extend(mask);
    frame.extend(body.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    tcp.write_all(&frame).await
}

/// One frame from the server: (opcode, body); None when the transport ended.
async fn ws_recv(tcp: &mut tokio::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(2), async {
        let opcode = tcp.read_u8().await.ok()? & 0x0f;
        let size = tcp.read_u8().await.ok()? & 0x7f;
        let size = match size {
            126 => tcp.read_u16().await.ok()? as usize,
            127 => usize::try_from(tcp.read_u64().await.ok()?).unwrap(),
            n => n as usize,
        };
        assert!(size <= kelpie_link::MAX_NOISE_MESSAGE);
        let mut body = vec![0; size];
        tcp.read_exact(&mut body).await.ok()?;
        Some((opcode, body))
    })
    .await
    .expect("mobile transport must respond or close promptly")
}

impl TestPhone {
    /// Sends a handshake's first message and reads the reply: the session, or None when the daemon closed instead.
    async fn handshake(&mut self, first: Vec<u8>, init: kelpie_link::Initiator) -> Option<()> {
        ws_send(&mut self.tcp, 2, &first).await.ok()?;
        match ws_recv(&mut self.tcp).await? {
            (2, reply) => {
                self.session = Some(init.finish(&reply).ok()?);
                Some(())
            }
            (8, body) => {
                self.closed = body.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]]));
                None
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }

    async fn reconnect(&mut self) -> Option<()> {
        let (init, first) = kelpie_link::Initiator::reconnect(&self.keys, &self.desktop).unwrap();
        self.handshake(first, init).await
    }
}

async fn phone_send(p: &mut TestPhone, value: Value) -> std::io::Result<()> {
    let frames = p.session.as_mut().expect("a session").seal(value.to_string().as_bytes()).unwrap();
    for f in frames {
        ws_send(&mut p.tcp, 2, &f).await?;
    }
    Ok(())
}

/// None means the transport ended or the server sent a WebSocket close, not a timeout.
async fn phone_recv(p: &mut TestPhone) -> Option<Value> {
    loop {
        match ws_recv(&mut p.tcp).await? {
            (8, body) => {
                p.closed = body.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]]));
                return None;
            }
            (2, body) => {
                if let Some(bytes) = p.session.as_mut().expect("a session").open(&body, now_millis()).expect("it decrypts") {
                    return Some(serde_json::from_slice(&bytes).unwrap());
                }
            }
            (op, _) => panic!("unexpected opcode {op}: everything but control frames is binary"),
        }
    }
}

impl Drop for NetworkRig {
    fn drop(&mut self) {
        self.rig.daemon.mobile.disable();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn http_head(tcp: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            bytes.push(tcp.read_u8().await.unwrap());
            assert!(bytes.len() < 16 * 1024);
        }
        String::from_utf8(bytes).unwrap()
    }).await.expect("HTTP response")
}

/// Reconnects as the paired phone and says nothing of `caps` (served as a client that does not acknowledge), then
/// reads the hello and the address list.
async fn authenticate(p: &mut TestPhone) {
    p.reconnect().await.expect("a paired key is answered");
    phone_send(p, json!({})).await.unwrap();
    assert_eq!(phone_recv(p).await.unwrap()["type"], "hello");
    assert_eq!(phone_recv(p).await.unwrap()["type"], "addrs");
}

#[tokio::test]
async fn security_regression_mobile_disable_ends_authenticated_socket_and_output() {
    let mut network = NetworkRig::new().await;
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    phone_send(&mut phone, json!({"type": "input", "id": "t1", "text": "before", "req": 1})).await.unwrap();
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "ack");
    assert_eq!(network.rig.typed.writes(), vec![b"before".to_vec()]);

    network.rig.daemon.mobile.disable();
    // A queued event must not leak through an already authenticated connection.
    network.rig.daemon.broadcast("session.updated", json!({"id": "t1"}));
    let _ = phone_send(&mut phone, json!({"type": "input", "id": "t1", "text": "after", "req": 2})).await;
    assert!(phone_recv(&mut phone).await.is_none(), "disabled sockets must not reply or publish events");
    assert!(network.rig.typed.writes().is_empty(), "disable removes write authority");
    assert!(matches!(network.rig.daemon.mobile.lookup_key(&network.rig.phone.public), KeyLookup::Unconfirmed), "off: not a stranger, and not let in");
    assert_eq!(network.rig.daemon.mobile.permission("phone"), None);

    network.restart().await;
    let mut fresh = network.websocket().await;
    authenticate(&mut fresh).await;
    phone_send(&mut fresh, json!({"type": "list", "req": 3})).await.unwrap();
    assert!(phone_recv(&mut fresh).await.is_some(), "paired device reconnects on the new server");
    assert!(phone_recv(&mut phone).await.is_none(), "old socket cannot revive");
}

#[tokio::test]
async fn security_regression_mobile_shutdown_is_sticky_before_websocket_authentication() {
    let mut network = NetworkRig::new().await;
    // The upgrade has finished, but its token has not arrived when shutdown wins.
    let mut old = network.websocket().await;
    network.rig.daemon.mobile.disable();
    network.restart().await;
    assert!(old.reconnect().await.is_none(), "old generation cannot authenticate after re-enable");
    let mut fresh = network.websocket().await;
    authenticate(&mut fresh).await;
}

#[tokio::test]
async fn security_regression_mobile_disable_closes_accepted_http_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let network = NetworkRig::new().await;
    let mut http = network.http().await;
    // HEAD has no body: consuming the headers leaves an idle, established keep-alive connection.
    let request = format!("HEAD / HTTP/1.1\r\nHost: {}\r\n\r\n", network.addr);
    http.write_all(request.as_bytes()).await.unwrap();
    assert!(http_head(&mut http).await.starts_with("HTTP/1.1 200"));
    network.rig.daemon.mobile.disable();
    let _ = http.write_all(request.as_bytes()).await;
    let mut byte = [0];
    let ended = tokio::time::timeout(Duration::from_secs(2), http.read(&mut byte)).await
        .expect("disabled accepted HTTP connection must close");
    assert!(matches!(ended, Ok(0) | Err(_)), "old HTTP connection still serves requests");
}

/// Whether this daemon carries the phone client (`pnpm build:phone` ran before it was built) or the placeholder page.
fn has_phone_client() -> bool {
    !phone_asset("/").is_some_and(|(_, body)| String::from_utf8_lossy(body).contains("KELPIE_PHONE_BUNDLE_MISSING"))
}

#[test]
fn the_phone_client_is_found_by_path_and_nothing_else_is() {
    let (ty, body) = phone_asset("/").expect("the page");
    assert!(ty.starts_with("text/html") && body.starts_with(b"<!doctype html"), "{ty}");
    assert_eq!(phone_asset("/index.html").map(|(_, b)| b.len()), Some(body.len()));
    for path in ["/nope.js", "/../Cargo.toml", "/assets/../index.html", "/app.js", "//", ""] {
        assert!(phone_asset(path).is_none(), "{path}");
    }
    if has_phone_client() {
        for path in ["/sw.js", "/manifest.webmanifest", "/icon.svg"] {
            assert!(phone_asset(path).is_some(), "{path}");
        }
        assert!(PHONE_ASSETS.iter().all(|(p, _, _)| !p.ends_with(".map")), "source maps are not served");
        assert!(PHONE_ASSETS.iter().any(|(p, ty, _)| p.starts_with("/assets/") && ty.starts_with("text/javascript")));
    } else {
        assert_eq!(PHONE_ASSETS.len(), 1, "the placeholder is one page");
    }
}

#[tokio::test]
async fn the_phone_client_is_served_with_its_headers() {
    use tokio::io::AsyncWriteExt;
    let network = NetworkRig::new().await;
    let head = |path: String| {
        let network = &network;
        async move {
            let mut http = network.http().await;
            http.write_all(format!("HEAD {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", network.addr).as_bytes()).await.unwrap();
            http_head(&mut http).await.to_ascii_lowercase()
        }
    };
    let page = head("/".into()).await;
    assert!(page.starts_with("http/1.1 200") && page.contains("text/html") && page.contains("script-src 'self'") && page.contains("no-store"), "{page}");
    assert!(head("/nothing-here".into()).await.starts_with("http/1.1 404"));
    assert!(head("/app.js".into()).await.starts_with("http/1.1 404"), "the old page's script is gone");
    if has_phone_client() {
        let worker = head("/sw.js".into()).await;
        assert!(worker.starts_with("http/1.1 200") && worker.contains("text/javascript") && worker.contains("no-store"), "{worker}");
        let (path, _, _) = PHONE_ASSETS.iter().find(|(p, ty, _)| p.starts_with("/assets/") && ty.starts_with("text/javascript")).unwrap();
        let asset = head(path.to_string()).await;
        assert!(asset.starts_with("http/1.1 200") && asset.contains("immutable"), "{asset}");
    }
    // Only reading: a POST to the page, and a GET of the pairing endpoint, are refused.
    let mut http = network.http().await;
    http.write_all(format!("POST / HTTP/1.1\r\nHost: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", network.addr).as_bytes()).await.unwrap();
    assert!(http_head(&mut http).await.starts_with("HTTP/1.1 405"));
    // The token-based endpoints are gone: pairing and sessions go through kelpie-link on /link only.
    assert!(head("/pair".into()).await.starts_with("http/1.1 404"));
    assert!(head("/ws".into()).await.starts_with("http/1.1 404"));
}

fn code(reply: &Value) -> Option<&str> {
    reply["code"].as_str()
}

#[tokio::test]
async fn every_verb_is_refused_below_its_permission_and_unknown_ones_always() {
    let mut r = rig();
    let requests = [
        json!({"type": "list"}),
        json!({"type": "hb"}),
        json!({"type": "ack", "id": "t1", "rev": 1}),
        json!({"type": "sub", "id": "t1"}),
        json!({"type": "unsub", "id": "t1"}),
        json!({"type": "chat_sub", "id": "c1"}),
        json!({"type": "input", "id": "t1", "text": "hi"}),
        json!({"type": "key", "id": "t1", "key": "enter"}),
        json!({"type": "answer", "id": "t1", "waiting_since": 1, "text": "1"}),
        json!({"type": "chat_answer", "id": "c1", "request_id": "r", "line": "{}"}),
        json!({"type": "chat_send", "id": "c1", "cid": "x", "text": "hi"}),
        json!({"type": "chat_cancel", "id": "c1", "qid": "q1"}),
        json!({"type": "chat_stop", "id": "c1"}),
        json!({"type": "chat_resume", "id": "c1"}),
    ];
    for req in &requests {
        let name = req["type"].as_str().unwrap();
        let reply = r.ask(Permission::Read, req.clone()).await;
        let writes = Verb::parse(name).unwrap().needs() == Permission::Write;
        assert_eq!(code(&reply) == Some("read_only"), writes, "{name} as a reader: {reply}");
        assert!(r.typed.writes().is_empty(), "{name}: a reader typed something");
        assert_ne!(code(&reply), Some("unknown_verb"), "{name}");
    }
    for name in ["session.input", "session.update", "session.attach", "session.close", "mobile.revoke", "read", "daemon.shutdown", ""] {
        for granted in [Permission::Read, Permission::Write] {
            let reply = r.ask(granted, json!({"type": name, "id": "t1", "handle": 1, "data": "x"})).await;
            assert_eq!((reply["type"].as_str(), code(&reply)), (Some("error"), Some("unknown_verb")), "{name}");
        }
    }
    assert!(r.typed.writes().is_empty());
    // A request without a type is not answered at all.
    assert!(r.conn.handle(Permission::Write, &json!({"id": "t1"})).await.is_none());
}

#[tokio::test]
async fn the_device_record_decides_not_the_connection() {
    let r = rig();
    assert_eq!(r.daemon.mobile.permission("phone"), Some(Permission::Write));
    r.daemon.mobile.set_write("phone", false).unwrap();
    assert_eq!(r.daemon.mobile.permission("phone"), Some(Permission::Read));
    r.daemon.mobile.revoke("phone").unwrap();
    assert_eq!(r.daemon.mobile.permission("phone"), None);
}

#[tokio::test]
async fn typing_from_the_phone_is_cleaned_and_goes_through_the_agents_enter_delay() {
    let mut r = rig();
    let began = Instant::now();
    let reply = r.ask_write(json!({"type": "input", "id": "t1", "text": "a\u{1b}[201~b", "enter": true})).await;
    assert_eq!(reply["type"], "ack");
    assert!(began.elapsed() >= crate::session::ENTER_DELAY, "the reply waits for the Enter");
    assert_eq!(r.typed.writes(), vec![b"a[201~b".to_vec(), b"\r".to_vec()], "the paste break-out is gone, and Enter is a write of its own");
    // Limits and the session's state.
    assert_eq!(code(&r.ask_write(json!({"type": "input", "id": "t1", "text": "x".repeat(MAX_TYPED + 1)})).await), Some("too_long"));
    assert_eq!(code(&r.ask_write(json!({"type": "input", "id": "nope", "text": "x"})).await), Some("no_session"));
    assert_eq!(code(&r.ask_write(json!({"type": "input", "id": "c1", "text": "x"})).await), Some("chat"));
    assert_eq!(code(&r.ask_write(json!({"type": "key", "id": "t1", "key": "rm -rf"})).await), Some("bad_request"));
    assert_eq!(r.ask_write(json!({"type": "key", "id": "t1", "key": "ctrl+d"})).await["type"], "ack");
    assert_eq!(r.typed.writes(), vec![vec![4u8]]);
    crate::session::fake::stop(&r.term);
    assert_eq!(code(&r.ask_write(json!({"type": "input", "id": "t1", "text": "x"})).await), Some("exited"));
}

#[tokio::test]
async fn text_is_refused_while_a_prompt_is_shown_unless_forced() {
    let mut r = rig();
    crate::session::fake::show_prompt(&r.term);
    let reply = r.ask_write(json!({"type": "input", "id": "t1", "text": "hello", "enter": false})).await;
    assert_eq!(code(&reply), Some("prompt"), "{reply}");
    assert!(r.typed.writes().is_empty());
    assert_eq!(r.ask_write(json!({"type": "input", "id": "t1", "text": "hello", "force": true})).await["type"], "ack");
    assert_eq!(r.typed.writes(), vec![b"hello".to_vec()]);
}

#[tokio::test]
async fn an_answer_lands_once_and_never_after_the_desktop_answered() {
    let mut r = rig();
    let since = crate::session::fake::wait_on_user(&r.term);
    let answer = json!({"type": "answer", "id": "t1", "waiting_since": since, "text": "1"});
    assert_eq!(r.ask_write(answer.clone()).await["type"], "ack");
    // The second tap of this device: a duplicate, not somebody else's answer.
    let second = r.ask_write(answer.clone()).await;
    assert_eq!((code(&second), second["result"].as_str(), second["reason"].as_str()), (Some("dup"), Some("dup"), Some("answered")));
    assert_eq!(r.typed.writes(), vec![b"1".to_vec()]);
    let ok = r.ask_write(json!({"type": "answer", "id": "t9", "waiting_since": 1, "text": "1"})).await;
    assert_eq!((ok["type"].as_str(), ok["result"].as_str()), (Some("error"), Some("refused")), "{ok}");

    // A hook wait the user answered at the keyboard stays `waiting` until the next hook.
    let (term2, typed2) = crate::session::fake::running(3, "t2", "claude");
    r.daemon.insert_for_test(Entry::Term(term2.clone()));
    let since = crate::session::fake::wait_on_user(&term2);
    term2.input(b"2".to_vec());
    let reply = r.ask_write(json!({"type": "answer", "id": "t2", "waiting_since": since, "text": "1"})).await;
    assert_eq!((code(&reply), reply["result"].as_str(), reply["answered_by"].as_str()), (Some("stale"), Some("stale"), Some("desktop")));
    assert!(reply["at"].as_u64().is_some_and(|at| at <= now_millis() && at > now_millis() - 10_000), "{reply}");
    assert_eq!(typed2.writes(), vec![b"2".to_vec()], "only the desktop's key reached the agent");

    // Another phone answered first: the tap is told whose answer stood.
    let (term4, typed4) = crate::session::fake::running(5, "t4", "claude");
    r.daemon.insert_for_test(Entry::Term(term4.clone()));
    let since = crate::session::fake::wait_on_user(&term4);
    term4.answer_by(Some(since), Answer::Text("1"), false, By { id: "tablet".into(), name: "Tablet".into() }).unwrap();
    let reply = r.ask_write(json!({"type": "answer", "id": "t4", "waiting_since": since, "text": "2"})).await;
    assert_eq!((code(&reply), reply["result"].as_str(), reply["answered_by"].as_str()), (Some("stale"), Some("stale"), Some("Tablet")));
    assert_eq!(typed4.writes(), vec![b"1".to_vec()]);

    // A prompt that is not the one the phone showed.
    let (term3, typed3) = crate::session::fake::running(4, "t3", "claude");
    r.daemon.insert_for_test(Entry::Term(term3.clone()));
    let since = crate::session::fake::wait_on_user(&term3);
    let reply = r.ask_write(json!({"type": "answer", "id": "t3", "waiting_since": since - 1, "text": "1"})).await;
    assert_eq!(reply["reason"].as_str(), Some("moved"));
    assert_eq!(code(&r.ask_write(json!({"type": "answer", "id": "t3", "waiting_since": since, "key": "tab"})).await), Some("bad_request"));
    assert_eq!(code(&r.ask_write(json!({"type": "answer", "id": "t3", "waiting_since": since})).await), Some("bad_request"));
    assert!(typed3.writes().is_empty());
}

#[tokio::test]
async fn requests_from_before_a_restart_are_dropped() {
    let mut r = rig();
    let epoch = r.daemon.mobile.epoch.clone();
    let stale = r.ask_write(json!({"type": "input", "id": "t1", "text": "x", "epoch": "an older daemon"})).await;
    assert_eq!(code(&stale), Some("epoch"));
    assert!(r.typed.writes().is_empty());
    assert_eq!(r.ask_write(json!({"type": "input", "id": "t1", "text": "x", "epoch": epoch})).await["type"], "ack");
    assert_eq!(r.typed.writes(), vec![b"x".to_vec()]);
}

#[tokio::test]
async fn a_chat_permission_is_answered_once_across_phone_and_desktop() {
    let mut r = rig();
    r.chat.ingest_for_test(json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool"}}).to_string());
    let line = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "allow"}}}).to_string();
    let answer = json!({"type": "chat_answer", "id": "c1", "request_id": "r1", "line": line});
    // A request the agent never made cannot be answered, whatever the line.
    let unasked = json!({"type": "chat_answer", "id": "c1", "request_id": "r0", "line": line.replace("r1", "r0")});
    assert_eq!(code(&r.ask_write(unasked).await), Some("bad_answer"));
    let first = r.ask_write(answer.clone()).await;
    assert_eq!((first["type"].as_str(), first["result"].as_str()), (Some("ack"), Some("ok")));
    let again = r.ask_write(answer).await;
    assert_eq!((code(&again), again["result"].as_str(), again["reason"].as_str()), (Some("dup"), Some("dup"), Some("answered")));
    // The desktop's answer to it is dropped too (the chat checks every line written to the agent).
    r.chat.input(format!("{line}\n").into_bytes());
    // Another device is told whose answer stood.
    let other_device = chat_answer_refusal("tablet", r.chat.answer(&json!("r1"), &line, By { id: "tablet".into(), name: "Tablet".into() }).unwrap_err());
    assert_eq!((other_device.code, other_device.result, other_device.answered.map(|a| a.by.name)), ("stale", "stale", Some("Phone".to_string())));
    // A line that is not that request's answer is not an answer.
    let other = json!({"type": "chat_answer", "id": "c1", "request_id": "r2", "line": line});
    assert_eq!(code(&r.ask_write(other).await), Some("bad_answer"));
    let message = json!({"type": "chat_answer", "id": "c1", "request_id": "r2", "line": json!({"type": "user", "message": {"role": "user", "content": "rm -rf"}}).to_string()});
    assert_eq!(code(&r.ask_write(message).await), Some("bad_answer"));
    assert_eq!(code(&r.ask_write(json!({"type": "chat_answer", "id": "t1", "request_id": "r2", "line": line})).await), Some("not_chat"));
}

#[test]
fn a_kelpie_answer_line_reaches_the_phone_unchanged() {
    let line = r#"{"answer":{"behavior":"allow","lasting":false},"answered_by":"desktop","at":1,"by":"desktop","request_id":"r1","type":"kelpie_answer"}"#;
    let data = format!("{{\"type\":\"kelpie_time\",\"at\":1}}\n{line}\n");
    let messages = chat_messages("c1", "live", 10, data.as_bytes());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["mode"], "live");
    assert_eq!(messages[0]["lines"][1], line);
}

#[tokio::test]
async fn the_list_is_pushed_when_it_changes_and_carries_the_waiting_prompt() {
    let mut r = rig();
    let first = r.conn.publish(false).expect("first list");
    assert_eq!(first["rev"], 1);
    let ids: Vec<&str> = first["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["t1", "c1"]);
    assert!(first["sessions"][0].get("handle").is_none(), "sessions are addressed by id");
    assert!(r.conn.publish(false).is_none(), "nothing changed, nothing pushed");
    crate::session::fake::wait_on_user(&r.term);
    let second = r.conn.publish(false).expect("a change is pushed");
    assert_eq!(second["rev"], 2);
    assert_eq!(second["sessions"][0]["status"], "waiting");
    assert!(second["sessions"][0]["waiting_since"].as_u64().is_some());
    // Asking for it gives it again.
    assert_eq!(r.ask_write(json!({"type": "list"})).await["rev"], 3);
}

async fn next_frame(out: &mut mpsc::Receiver<String>) -> Option<Value> {
    let text = tokio::time::timeout(Duration::from_secs(2), out.recv()).await.ok()??;
    serde_json::from_str(&text).ok()
}

#[tokio::test]
async fn a_followed_session_sends_frames_until_the_phone_lets_go() {
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "sub", "id": "t1", "height": 20})).await["type"], "ack");
    let first = next_frame(&mut r.out).await.unwrap();
    assert_eq!((first["type"].as_str(), first["id"].as_str(), first["base"].clone()), (Some("screen"), Some("t1"), Value::Null));
    // Until the phone confirms a frame, the next is whole again; after it, only what changed.
    assert_eq!(r.ask_write(json!({"type": "ack", "id": "t1", "rev": first["rev"]})).await["type"], "ack");
    r.term.ingest(b"hello\r\n");
    let next = next_frame(&mut r.out).await.unwrap();
    assert_eq!((next["base"].clone(), next["rows"].clone()), (first["rev"].clone(), json!([[0, "hello"]])));
    assert_eq!(code(&r.ask_write(json!({"type": "sub", "id": "c1"})).await), Some("chat"));
    assert_eq!(r.ask_write(json!({"type": "unsub", "id": "t1"})).await["type"], "ack");
    tokio::time::sleep(Duration::from_millis(150)).await;
    while r.out.try_recv().is_ok() {}
    r.term.ingest(b"more\r\n");
    assert!(tokio::time::timeout(Duration::from_millis(400), r.out.recv()).await.is_err(), "nothing for a session nobody follows");
    // A phone cannot follow more than it can show.
    for i in 0..MAX_FOLLOWED {
        let (s, _typed) = crate::session::fake::running(10 + i as u32, &format!("many-{i}"), "shell");
        r.daemon.insert_for_test(Entry::Term(s));
        let reply = r.ask_write(json!({"type": "sub", "id": format!("many-{i}")})).await;
        assert_eq!(reply["type"], "ack", "{i}");
    }
    assert_eq!(code(&r.ask_write(json!({"type": "sub", "id": "t1"})).await), Some("too_many"));
    r.conn.end();
}

#[tokio::test]
async fn the_daemons_events_reach_the_phone_as_messages() {
    let r = rig();
    let dirty = Notify::new();
    let mut t = Translator::default();
    let event = |name: &str, params: Value| crate::session::json_out(&json!({"event": name, "params": params})).data;
    // A boost set, ended or run out changes the rows as well.
    for name in ["session.updated", "session.closed", "policy.resources.changed"] {
        assert!(t.translate(&r.daemon, &event(name, json!({})), &dirty).is_empty());
        tokio::time::timeout(Duration::from_millis(50), dirty.notified()).await.unwrap_or_else(|_| panic!("{name} did not wake the list"));
    }
    assert!(t.translate(&r.daemon, &event("notify.event", json!({"kind": "waiting"})), &dirty).is_empty());
    assert!(tokio::time::timeout(Duration::from_millis(50), dirty.notified()).await.is_err(), "other events are not about the list");

    let resolved = t.translate(&r.daemon, &event("chat.resolved", json!({"handle": 2, "id": "c1", "request_id": "r1", "by": "phone", "dropped": false, "answered_by": "Pixel", "at": 5})), &dirty);
    assert_eq!(resolved, vec![json!({"type": "chat_resolved", "id": "c1", "request_id": "r1", "by": "phone", "dropped": false, "answered_by": "Pixel", "at": 5})]);
    let resync = t.translate(&r.daemon, &event("session.resync", json!({"handle": 2})), &dirty);
    assert_eq!(resync, vec![json!({"type": "chat_resync", "id": "c1"})]);

    // Log lines of a watched chat, live: addressed by id, not handle.
    let frame = kelpie_proto::Frame::Output { handle: 2, seq: 40, data: b"{\"a\":1}\n{\"b\":2}\n".to_vec() }.encode();
    assert_eq!(t.translate(&r.daemon, &frame, &dirty), vec![json!({"type": "chat", "id": "c1", "mode": "live", "seq": 40, "lines": ["{\"a\":1}", "{\"b\":2}"]})]);
    // The reply to an attach announces the log, which follows as the next output frame of that chat.
    let reply = crate::session::json_out(&json!({"id": "chat:c1", "result": {"mode": "delta", "raw": true, "seq": 9, "handle": 2, "observer": true}})).data;
    assert!(t.translate(&r.daemon, &reply, &dirty).is_empty());
    let log = kelpie_proto::Frame::Output { handle: 2, seq: 9, data: b"{\"a\":1}\n".to_vec() }.encode();
    assert_eq!(t.translate(&r.daemon, &log, &dirty), vec![json!({"type": "chat", "id": "c1", "mode": "delta", "seq": 9, "lines": ["{\"a\":1}"]})]);
    // After that it is live again.
    assert_eq!(t.translate(&r.daemon, &frame, &dirty)[0]["mode"], "live");
    // Replies to anything else are none of the phone's business.
    let other = crate::session::json_out(&json!({"id": 5, "result": true})).data;
    assert!(t.translate(&r.daemon, &other, &dirty).is_empty());
}

/// The phone is told it was removed in a message only the computer can make, and the close follows.
async fn told_revoked(p: &mut TestPhone) {
    loop {
        match phone_recv(p).await {
            Some(m) if m["type"] == "revoked" => break,
            Some(_) => continue,
            None => panic!("the connection ended with no sealed word (close code {:?})", p.closed),
        }
    }
    assert!(phone_recv(p).await.is_none());
    assert_eq!(p.closed, Some(NOT_PAIRED));
}

/// Everything until the connection ends, and whether it held the sealed word.
async fn until_closed(p: &mut TestPhone) -> bool {
    let mut revoked = false;
    while let Some(m) = phone_recv(p).await {
        revoked |= m["type"] == "revoked";
    }
    revoked
}

#[tokio::test]
async fn turning_phone_access_off_keeps_the_pairing_and_the_kill_switch_and_a_reset_end_it() {
    let mut network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    // Off: the connection ends, and nothing says the device is gone.
    d.mobile.disable();
    assert!(!until_closed(&mut phone).await, "no sealed word");
    assert_ne!(phone.closed, Some(NOT_PAIRED));
    assert!(!d.mobile.removed("phone"), "the record is there");
    assert_eq!(d.mobile.permission("phone"), None, "and it may do nothing meanwhile");
    // A request that races the switch finds the record there: connect again, not "you are gone".
    network.restart().await;
    let mut back = network.websocket().await;
    authenticate(&mut back).await;
    // The kill switch: the record is gone, and the phone hears it inside its session.
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(1, &tx, &json!(1), "mobile.revoke_all", json!({})).unwrap();
    told_revoked(&mut back).await;
    assert!(d.mobile.removed("phone"));
    // A reset too.
    let keys = kelpie_link::Keypair::generate().unwrap();
    d.mobile.add_test_device("again", "Again", keys.public, Permission::Read, Kind::Pwa);
    network.restart().await;
    let mut third = network.socket_as(keys, false).await;
    authenticate(&mut third).await;
    d.mobile.reset();
    told_revoked(&mut third).await;
}

#[tokio::test]
async fn a_stranger_hears_not_paired_and_a_record_that_cannot_be_trusted_is_told_apart() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let mut stranger = network.socket_as(kelpie_link::Keypair::generate().unwrap(), false).await;
    assert!(stranger.reconnect().await.is_none());
    assert_eq!(stranger.closed, Some(NOT_PAIRED));
    assert_eq!(d.mobile.failures.lock().values().map(VecDeque::len).sum::<usize>(), 1, "a failed attempt");
    // The record's MAC fails: known, not let in, and no failed attempt (such a phone tries again).
    d.mobile.config.lock().devices[0].permission = Permission::Control;
    d.mobile.config.lock().devices[0].verified = false;
    let mut edited = network.websocket().await;
    assert!(edited.reconnect().await.is_none());
    assert_eq!(edited.closed, Some(UNCONFIRMED));
    assert_eq!(d.mobile.failures.lock().values().map(VecDeque::len).sum::<usize>(), 1, "not counted");
    assert_eq!(d.mobile.status(false)["devices"][0]["state"], "unverified");
}

/// A credential store that can be made to fail. It never touches the OS.
#[derive(Default)]
struct FlakySecrets {
    values: Mutex<HashMap<String, String>>,
    failing: AtomicBool,
    writes: AtomicUsize,
}

impl crate::notify::SecretStore for FlakySecrets {
    fn get(&self, key: &str) -> Option<String> {
        self.read(key).ok().flatten()
    }
    fn read(&self, key: &str) -> Result<Option<String>> {
        if self.failing.load(Ordering::SeqCst) {
            bail!("the store is not answering");
        }
        Ok(self.values.lock().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.values.lock().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.values.lock().remove(key);
        Ok(())
    }
}

#[test]
fn a_failed_or_garbled_key_read_never_makes_a_new_key() {
    let dir = std::env::temp_dir().join(format!("kelpie-keys-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = Arc::new(FlakySecrets::default());
    let m = Mobile::load(&dir, secrets.clone());
    // The store says it has none: made and kept.
    let link = m.link_key().unwrap();
    let mac = m.mac_key(true).unwrap().unwrap();
    m.add_test_device("phone", "Phone", [4u8; 32], Permission::Write, Kind::Pwa);
    m.config.lock().enabled = true;
    m.keep();
    let writes = secrets.writes.load(Ordering::SeqCst);
    assert_eq!(writes, 2);

    // The daemon starts and the store does not answer: an error, nothing written, every record unchecked and none lost.
    secrets.failing.store(true, Ordering::SeqCst);
    let m = Mobile::load(&dir, secrets.clone());
    assert!(m.link_key().is_err());
    assert!(m.mac_key(true).is_err());
    assert!(m.set_permission("phone", Permission::Read).is_err());
    assert_eq!(secrets.writes.load(Ordering::SeqCst), writes, "nothing is written over the keys");
    assert_eq!(m.status(false)["devices"][0]["state"], "unchecked");
    assert_eq!(m.permission("phone"), None, "no access meanwhile");
    assert!(matches!(m.lookup_key(&[4u8; 32]), KeyLookup::Unconfirmed));
    assert!(!m.removed("phone"), "and the pairing is still there");

    // It answers again: the same keys, and the records are verified without a restart.
    secrets.failing.store(false, Ordering::SeqCst);
    assert!(matches!(m.lookup_key(&[4u8; 32]), KeyLookup::Paired(_)));
    assert_eq!(m.status(false)["devices"][0]["state"], "ok");
    assert_eq!(m.permission("phone"), Some(Permission::Write));
    assert_eq!(m.link_key().unwrap().public, link.public);
    assert_eq!(m.mac_key(false).unwrap(), Some(mac));
    assert_eq!(secrets.writes.load(Ordering::SeqCst), writes);

    // A value that is no key is an error too, and stays for the person to reset.
    for key in [K_LINK, K_MAC] {
        secrets.values.lock().insert(key.into(), "garbled".into());
    }
    let m = Mobile::load(&dir, secrets.clone());
    assert!(m.link_key().unwrap_err().to_string().contains("damaged"));
    assert!(m.mac_key(true).unwrap_err().to_string().contains("damaged"));
    assert_eq!(secrets.values.lock().get(K_MAC).map(String::as_str), Some("garbled"));
    assert_eq!(secrets.writes.load(Ordering::SeqCst), writes);
    // A reset is the way out.
    m.reset();
    assert!(m.link_key().is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The connections' places as `accept` holds them: once they are all there, or within a few seconds.
async fn places_taken(d: &Daemon, wanted: usize) {
    for _ in 0..500 {
        if d.mobile.handshakes.lock().all.len() == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{} places taken, not {wanted}", d.mobile.handshakes.lock().all.len());
}

/// A phone gets through at once, whatever else is connected.
async fn phone_gets_through(network: &NetworkRig) {
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
}

/// Every place taken by connections that say nothing, then a byte of garbage from each just before their time is up, then all
/// over again: nobody else is held up at any moment.
#[tokio::test]
async fn holding_every_place_gains_nothing_however_late_the_garbage_comes() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let began = Instant::now();
    let mut idle = Vec::new();
    for _ in 0..HANDSHAKES_PENDING {
        idle.push(network.websocket().await);
    }
    places_taken(&d, HANDSHAKES_PENDING).await;
    // A newcomer gets in, and the one that held its place longest is out.
    let mut newcomer = network.websocket().await;
    places_taken(&d, HANDSHAKES_PENDING).await;
    assert!(ws_recv(&mut idle[0].tcp).await.is_none(), "the oldest was let go");
    newcomer.reconnect().await.expect("answered with every place taken");
    phone_send(&mut newcomer, json!({})).await.unwrap();
    assert_eq!(phone_recv(&mut newcomer).await.unwrap()["type"], "hello");
    // One byte at the last moment: it fails the check, and that is all it gains.
    tokio::time::sleep(Duration::from_millis(4900).saturating_sub(began.elapsed())).await;
    for socket in &mut idle[1..] {
        let _ = ws_send(&mut socket.tcp, 2, &[7u8]).await;
    }
    for socket in &mut idle[1..] {
        assert!(ws_recv(&mut socket.tcp).await.is_none(), "over");
    }
    places_taken(&d, 0).await;
    phone_gets_through(&network).await;
    // And at once again.
    let mut again = Vec::new();
    for _ in 0..HANDSHAKES_PENDING {
        again.push(network.websocket().await);
    }
    places_taken(&d, HANDSHAKES_PENDING).await;
    phone_gets_through(&network).await;
}

/// The limit for an address, through the real connection path: a further connection is not served; garbage at the last moment
/// frees its places and buys nothing more; silence until the time is up counts against the address.
#[tokio::test]
async fn one_address_holds_its_share_and_silence_counts_against_it() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.loopback_is_remote.store(true, Ordering::SeqCst);
    let began = Instant::now();
    let mut held = Vec::new();
    for _ in 0..HANDSHAKES_PENDING_PER_ADDRESS {
        held.push(network.websocket().await);
    }
    places_taken(&d, HANDSHAKES_PENDING_PER_ADDRESS).await;
    let mut one_too_many = network.websocket().await;
    assert!(ws_recv(&mut one_too_many.tcp).await.is_none(), "not served");
    assert_eq!(d.mobile.handshakes.lock().all.len(), HANDSHAKES_PENDING_PER_ADDRESS);
    tokio::time::sleep(Duration::from_millis(4900).saturating_sub(began.elapsed())).await;
    let on_time = began.elapsed() < Duration::from_millis(4950);
    for socket in &mut held {
        let _ = ws_send(&mut socket.tcp, 2, &[7u8]).await;
    }
    for socket in &mut held {
        assert!(ws_recv(&mut socket.tcp).await.is_none(), "over");
    }
    places_taken(&d, 0).await;
    // A byte of garbage is no failed attempt (unless a busy machine sent it after the time was up).
    if on_time {
        assert!(d.mobile.failures.lock().is_empty());
    }
    phone_gets_through(&network).await;
    let before = d.mobile.failures.lock().values().map(VecDeque::len).sum::<usize>();
    let _silent = network.websocket().await;
    places_taken(&d, 1).await;
    tokio::time::sleep(link::HANDSHAKE + Duration::from_millis(300)).await;
    places_taken(&d, 0).await;
    assert_eq!(d.mobile.failures.lock().values().map(VecDeque::len).sum::<usize>(), before + 1, "silence counts");
}

#[test]
fn a_slow_disk_does_not_hold_up_what_reads_the_settings() {
    let r = rig();
    let writing = r.daemon.mobile.saving.lock();
    let d = r.daemon.clone();
    let save = std::thread::spawn(move || d.mobile.keep());
    std::thread::sleep(Duration::from_millis(50));
    assert!(r.daemon.mobile.config.try_lock().is_some(), "another save waiting holds nothing that readers need");
    assert_eq!(r.daemon.mobile.permission("phone"), Some(Permission::Write));
    r.daemon.mobile.config.lock().dormant_days = Some(11);
    drop(writing);
    save.join().unwrap();
    let on_disk: Value = serde_json::from_slice(&std::fs::read(store::path(&r.daemon.mobile.dir)).unwrap()).unwrap();
    assert_eq!(on_disk["dormant_days"], 11, "what is written is copied when its turn comes");
}

#[tokio::test]
async fn turning_phone_access_on_and_off_is_in_the_audit_log() {
    let mut network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, _rx) = crate::session::client_channel();
    let actions = |d: &Daemon| d.mobile.audit_of(50, None)["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    d.dispatch(1, &tx, &json!(1), "mobile.disable", json!({})).unwrap();
    assert!(actions(&d).contains(&"phone_access_off".to_string()));
    assert!(!actions(&d).contains(&"phone_access_on".to_string()));
    d.dispatch(1, &tx, &json!(2), "mobile.disable", json!({})).unwrap();
    assert_eq!(actions(&d).iter().filter(|a| *a == "phone_access_off").count(), 1, "off once is off once");
    network.restart().await;
    assert_eq!(actions(&d).iter().filter(|a| *a == "phone_access_on").count(), 1);
    // A change of address while it is on turns nothing on.
    network.restart().await;
    assert_eq!(actions(&d).iter().filter(|a| *a == "phone_access_on").count(), 1);
}

#[tokio::test]
async fn an_address_cannot_take_every_place_among_the_handshakes() {
    let r = rig();
    let m = &r.daemon.mobile;
    let (a, b): (IpAddr, IpAddr) = ("192.168.1.20".parse().unwrap(), "192.168.1.21".parse().unwrap());
    let held: Vec<_> = (0..HANDSHAKES_PENDING_PER_ADDRESS).map(|_| m.handshake_slot(a).unwrap()).collect();
    assert!(m.handshake_slot(a).is_none(), "its share is taken");
    assert_eq!(m.handshakes.lock().all.len(), HANDSHAKES_PENDING_PER_ADDRESS, "and the refusal holds no place");
    let other = m.handshake_slot(b).expect("another address is not held up by it");
    drop(held);
    assert!(m.handshake_slot(a).is_some(), "it gets them back");
    drop(other);
    assert_eq!(m.handshakes.lock().all.len(), 0);
    assert!(m.handshakes.lock().by_address.is_empty(), "and nothing is remembered of them");
    // This machine has no share. When every place is taken the oldest gives way to whoever comes next, from anywhere.
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let held: Vec<_> = (0..HANDSHAKES_PENDING).map(|_| m.handshake_slot(loopback).unwrap()).collect();
    let newcomer = m.handshake_slot(b).expect("a newcomer always gets in");
    assert_eq!(m.handshakes.lock().all.len(), HANDSHAKES_PENDING);
    assert!(within(Duration::from_secs(2), held[0].given_way()).await, "the oldest is told");
    // One whose first message passed gives way to nobody; with every place like that, there is no room.
    for slot in &held[1..] {
        slot.answered();
    }
    newcomer.answered();
    assert!(m.handshake_slot(b).is_none(), "no room, and nobody let go");
    assert!(!within(Duration::from_millis(50), held[2].given_way()).await);
    assert!(!within(Duration::from_millis(50), held[1].given_way()).await, "and only the oldest");
    drop(held);
    drop(newcomer);
    assert_eq!(m.handshakes.lock().all.len(), 0, "no place is lost, whoever gave way");
    assert!(m.handshakes.lock().by_address.is_empty());
    // Silence costs the address: it locks itself out, and the desktop hears of it.
    let (tx, mut events) = crate::session::client_channel();
    r.daemon.register_client(9, tx);
    r.daemon.set_client_role(9, &crate::auth::Role::App);
    for _ in 0..PAIR_FAILURES {
        link::held_silently(&r.daemon, a);
        link::held_silently(&r.daemon, loopback);
    }
    assert!(m.pairing_blocked(a));
    assert!(!m.pairing_blocked(loopback));
    let mut told = false;
    while let Ok(o) = events.try_recv() {
        told |= String::from_utf8_lossy(&o.data).contains("mobile.lockout");
    }
    assert!(told);
}

#[test]
fn a_line_too_long_for_a_phone_becomes_a_notice_measured_as_it_goes_out() {
    let room = kelpie_link::MAX_APP_MESSAGE - 1024;
    let wrap = |line: &[u8]| {
        let mut data = line.to_vec();
        data.push(b'\n');
        chat_messages("c1", "live", 5_000_000, &data)
    };
    // Long, and fits: unchanged.
    let fits = "x".repeat(room - 2).into_bytes();
    assert_eq!(wrap(&fits)[0]["lines"][0].as_str().unwrap().len(), room - 2);
    // Longer than a message: a notice saying how long, at the same place in the log.
    let long = wrap(&"x".repeat(kelpie_link::MAX_APP_MESSAGE).into_bytes());
    assert!(long[0]["lines"][0].as_str().unwrap().contains(&kelpie_link::MAX_APP_MESSAGE.to_string()), "{}", long[0]["lines"][0]);
    assert_eq!(long[0]["seq"], 5_000_000);
    // Well under a message in the log, and well over once escaped: what counts is what goes out.
    let escapes = vec![1u8; room / 3];
    let wrapped = wrap(&escapes);
    assert!(wrapped[0]["lines"][0].as_str().unwrap().contains("kelpie_stderr"), "a line of {} bytes", escapes.len());
    for messages in [wrap(&fits), long, wrapped, wrap(&vec![b'"'; room / 2 - 10])] {
        for m in messages {
            assert!(m.to_string().len() <= kelpie_link::MAX_APP_MESSAGE, "{}", m.to_string().len());
        }
    }
}

#[tokio::test]
async fn a_message_too_long_to_seal_is_dropped_and_the_session_carries_on() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    // The session list grows past what one message may carry.
    d.mobile.set_projects(&json!({"projects": {"big": "x".repeat(kelpie_link::MAX_APP_MESSAGE)}}));
    d.broadcast("session.updated", json!({"id": "t1"}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    d.mobile.set_projects(&json!({"projects": {}}));
    phone_send(&mut phone, json!({"type": "hb", "n": 1})).await.unwrap();
    loop {
        let m = phone_recv(&mut phone).await.expect("the connection is still there");
        if m["type"] == "hb" {
            break;
        }
    }
    assert_eq!(phone.closed, None);
}

/// A phone that has sent a good first message keeps its place through any number of newcomers.
#[tokio::test]
async fn a_phone_in_the_middle_of_its_handshake_outlasts_any_number_of_newcomers() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let mut phone = network.websocket().await;
    phone.reconnect().await.expect("answered");
    let mut newcomers = Vec::new();
    for _ in 0..HANDSHAKES_PENDING {
        newcomers.push(network.websocket().await);
    }
    places_taken(&d, HANDSHAKES_PENDING).await;
    assert!(ws_recv(&mut newcomers[0].tcp).await.is_none(), "the first of them gave way to the last");
    phone_send(&mut phone, json!({})).await.unwrap();
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "hello", "the phone's own place was never at stake");
}

/// A connection let go before it said anything counts against its address, like one that stayed silent to the end.
#[tokio::test]
async fn a_connection_let_go_before_its_first_message_counts_against_its_address() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.loopback_is_remote.store(true, Ordering::SeqCst);
    let mut silent = network.websocket().await;
    places_taken(&d, 1).await;
    let others: Vec<_> = (0..HANDSHAKES_PENDING).map(|i| d.mobile.handshake_slot(IpAddr::from([10, 0, 0, (i / 4) as u8])).unwrap()).collect();
    assert!(ws_recv(&mut silent.tcp).await.is_none(), "let go");
    let at_it = d.mobile.failures.lock().get(&network.addr.ip()).map_or(0, VecDeque::len);
    assert_eq!(at_it, 1);
    drop(others);
}

/// One address's replays use up its own share of the handshakes, not everyone's.
#[tokio::test]
async fn a_replayed_first_message_from_one_address_leaves_the_budget_to_the_others() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.loopback_is_remote.store(true, Ordering::SeqCst);
    let (_, first) = kelpie_link::Initiator::reconnect(&network.rig.phone, &d.mobile.link_key().unwrap().public).unwrap();
    let mut replies = 0;
    for _ in 0..12 {
        let mut replay = network.websocket().await;
        // Once the address is locked out the daemon has closed by now, and this write may be refused.
        let _ = ws_send(&mut replay.tcp, 2, &first).await;
        // A reply is a binary frame. This is closed with 4429 once the address is locked out, which is no reply: where the write above
        // resets the connection (Windows) that close never arrives, and elsewhere it does.
        match ws_recv(&mut replay.tcp).await {
            Some((2, _)) => replies += 1,
            Some((8, body)) => assert_eq!(body.get(..2), Some(&link::TOO_MANY.to_be_bytes()[..]), "a close says why"),
            Some(other) => panic!("unexpected frame {other:?}"),
            None => {}
        }
    }
    assert_eq!(replies, 1, "only the first time");
    // The first, which never finished its handshake, and each replay count against the address: it is locked out by now, and
    // whoever connects from it hears so before saying anything.
    let mut locked_out = network.websocket().await;
    let (opcode, body) = ws_recv(&mut locked_out.tcp).await.expect("told");
    assert_eq!((opcode, body.get(..2)), (8, Some(&link::TOO_MANY.to_be_bytes()[..])));
    let other: IpAddr = "192.168.1.30".parse().unwrap();
    assert!(d.mobile.handshake_allowed(other), "another address is not held up");
    // At once, by the clock: one address gets its share and no more, and what it leaves is the others'.
    let a: IpAddr = "192.168.1.31".parse().unwrap();
    d.mobile.handshake_budget.lock().tokens = HANDSHAKES_PER_SECOND;
    let granted = (0..50).filter(|_| d.mobile.handshake_allowed(a)).count();
    assert!((5..=6).contains(&granted), "{granted}");
    assert!(d.mobile.handshake_budget.lock().tokens >= HANDSHAKES_PER_SECOND - 6.0 - 1.0);
}

/// However long the computer's name and however many addresses it has, the link it shows is one a client takes, and fits a QR code.
#[test]
fn the_pairing_link_always_fits_and_always_decodes() {
    let many: Vec<kelpie_link::Endpoint> = (0..100).map(|i| kelpie_link::Endpoint::lan(&format!("[fd7a:115c:a1e0:ab12:4843:cd96:6257:{i:x}]:4817"))).collect();
    for name in ["desk.local".to_string(), "sjc20-bp143_3e3a48ed-5ebb-42e0-a85f-fa71d2f6bd50-a1b2c3d4e5f6.local".repeat(3), "máy tính của tôi 😀".repeat(20)] {
        for endpoints in [vec![], many[..1].to_vec(), many.clone()] {
            let (link, _qr) = pair_link("https", "[fd7a:115c:a1e0:ab12:4843:cd96:6257:b01]:4817", kelpie_link::QrPayload { dpk: [1; 32], psk: [2; 32], endpoints: endpoints.clone(), name: name.clone() }).unwrap();
            let got = kelpie_link::QrPayload::decode(link.split("#p=").nth(1).unwrap()).unwrap();
            assert_eq!(got.name, name.chars().take(64).collect::<String>());
            assert_eq!(got.endpoints, endpoints[..got.endpoints.len()], "the first ones, in order");
            assert!(endpoints.len() < 2 || !got.endpoints.is_empty(), "as many as fit");
        }
    }
}

/// Sniffing a first message buys no place: its repeats are dropped before they could hold one, and count against the address.
#[tokio::test]
async fn a_sniffed_first_message_holds_no_place_and_counts_against_its_address() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.loopback_is_remote.store(true, Ordering::SeqCst);
    let (_, first) = kelpie_link::Initiator::reconnect(&network.rig.phone, &d.mobile.link_key().unwrap().public).unwrap();
    let mut honest = network.websocket().await;
    ws_send(&mut honest.tcp, 2, &first).await.unwrap();
    assert_eq!(ws_recv(&mut honest.tcp).await.unwrap().0, 2);
    places_taken(&d, 1).await;
    let at_it = |d: &Daemon| d.mobile.failures.lock().get(&network.addr.ip()).map_or(0, VecDeque::len);
    assert_eq!(at_it(&d), 0);
    for attempt in 1..=3 {
        let mut replay = network.websocket().await;
        ws_send(&mut replay.tcp, 2, &first).await.unwrap();
        assert!(ws_recv(&mut replay.tcp).await.is_none());
        assert_eq!(at_it(&d), attempt, "each counts");
        places_taken(&d, 1).await;
    }
    // One that passed the check and never finishes its handshake counts when it is over.
    drop(honest);
    places_taken(&d, 0).await;
    for _ in 0..200 {
        if at_it(&d) == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(at_it(&d), 4, "it passed the check and said nothing more");
    // A phone's own retry is a new message.
    d.mobile.failures.lock().clear();
    phone_gets_through(&network).await;
    phone_gets_through(&network).await;
    assert_eq!(at_it(&d), 0);
}

/// With every place held by a connection that has passed the check, a newcomer is turned away with nobody let go, and that is recorded.
#[tokio::test]
async fn a_table_full_of_answered_places_turns_newcomers_away_and_says_so() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let held: Vec<_> = (0..HANDSHAKES_PENDING).map(|i| d.mobile.handshake_slot(IpAddr::from([10, 0, (i / 4) as u8, 1])).unwrap()).collect();
    for slot in &held {
        slot.answered();
    }
    for _ in 0..FLOOD_EVENTS {
        let mut newcomer = network.websocket().await;
        assert!(ws_recv(&mut newcomer.tcp).await.is_none(), "turned away");
    }
    assert_eq!(d.mobile.handshakes.lock().all.len(), HANDSHAKES_PENDING, "nobody was let go");
    let log = d.mobile.audit_of(50, None);
    assert!(log["entries"].as_array().unwrap().iter().any(|e| e["action"] == "flood" && e["summary"].as_str().unwrap().contains("no room")), "{log}");
    drop(held);
    phone_gets_through(&network).await;
}

#[test]
fn running_out_of_the_budget_is_recorded() {
    let r = rig();
    let m = &r.daemon.mobile;
    m.handshake_budget.lock().tokens = 0.0;
    for _ in 0..FLOOD_EVENTS {
        m.handshake_budget.lock().at = Instant::now() + Duration::from_secs(60);
        assert!(!m.handshake_allowed(IpAddr::from([127, 0, 0, 1])));
    }
    let log = m.audit_of(50, None);
    assert!(log["entries"].as_array().unwrap().iter().any(|e| e["action"] == "flood" && e["summary"].as_str().unwrap().contains("budget")), "{log}");
}

#[test]
fn a_retry_that_hangs_holds_up_no_other() {
    let r = rig();
    let m = &r.daemon.mobile;
    assert!(m.claim_retry());
    assert!(!m.claim_retry(), "one at a time");
    m.retry_ended();
    assert!(m.claim_retry());
}

#[tokio::test]
async fn upgrades_are_limited_per_address_before_any_task_exists() {
    use tokio::io::AsyncWriteExt;
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.loopback_is_remote.store(true, Ordering::SeqCst);
    let upgrade = |network: &NetworkRig| format!("GET /link HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", network.addr);
    let mut refused = 0;
    for _ in 0..(UPGRADE_BURST as usize + 15) {
        let mut tcp = network.http().await;
        tcp.write_all(upgrade(&network).as_bytes()).await.unwrap();
        if http_head(&mut tcp).await.starts_with("HTTP/1.1 429") {
            refused += 1;
        }
    }
    assert!(refused >= 1, "over the burst");
    // Another address has its own, and this machine is not held to it.
    assert!(d.mobile.upgrade_allowed("192.168.1.40".parse().unwrap()));
    d.mobile.loopback_is_remote.store(false, Ordering::SeqCst);
    assert!((0..100).all(|_| d.mobile.upgrade_allowed(network.addr.ip())));
}

#[test]
fn a_flood_that_goes_on_is_in_the_audit_log_once_in_a_while() {
    let r = rig();
    let m = &r.daemon.mobile;
    let ip: IpAddr = "192.168.1.50".parse().unwrap();
    let held: Vec<_> = (0..HANDSHAKES_PENDING).map(|i| m.handshake_slot(IpAddr::from([10, 0, 1, i as u8])).unwrap()).collect();
    let noted = |m: &Mobile| m.audit_of(50, None)["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "flood").count();
    assert_eq!(noted(m), 0);
    let mut slots = Vec::new();
    for i in 0..(FLOOD_EVENTS as usize - 1) {
        slots.push(m.handshake_slot(IpAddr::from([10, 0, 2, i as u8])).unwrap());
    }
    assert_eq!(noted(m), 0, "a few are no flood");
    let flood: Vec<_> = (0..200).map(|i| m.handshake_slot(IpAddr::from([10, 0, 3, i as u8])).unwrap()).collect();
    assert_eq!(noted(m), 1, "and it is said once, not two hundred times");
    assert!(m.audit_of(50, None)["entries"].as_array().unwrap().iter().any(|e| e["action"] == "flood" && e["summary"].as_str().unwrap().contains("10.0.3.")));
    drop((held, slots, flood, ip));
}

/// The store cannot be written (a folder is where the file goes): the kill switch says so, the warning stays until it can be, and then
/// the file agrees, so a restart brings nothing back.
#[tokio::test]
async fn a_removal_that_cannot_be_saved_says_so_and_is_saved_when_it_can_be() {
    let r = rig();
    let d = r.daemon.clone();
    let file = store::path(&d.mobile.dir);
    let (tx, _rx) = crate::session::client_channel();
    d.mobile.keep();
    assert!(!d.mobile.save_pending());
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let said = d.dispatch(1, &tx, &json!(1), "mobile.revoke_all", json!({})).unwrap_err().to_string();
    assert!(said.contains("could not be saved") && said.contains("come back after a restart"), "{said}");
    assert!(d.mobile.removed("phone"), "removed for now");
    assert!(d.mobile.save_pending());
    assert_eq!(d.mobile.status(false)["error"].as_str(), Some(NOT_SAVED_REMOVED));
    assert!(!d.mobile.retry_save(), "still");
    assert_eq!(d.mobile.status(false)["error"].as_str(), Some(NOT_SAVED_REMOVED));
    // What else goes right or wrong with phone access does not take the warning away.
    *d.mobile.last_error.lock() = None;
    assert_eq!(d.mobile.status(false)["error"].as_str(), Some(NOT_SAVED_REMOVED));
    *d.mobile.last_error.lock() = Some("port in use".into());
    assert_eq!(d.mobile.status(false)["error"].as_str(), Some(NOT_SAVED_REMOVED));
    *d.mobile.last_error.lock() = None;
    // The same for each way of taking access away.
    d.mobile.add_test_device("again", "Again", [9u8; 32], Permission::Read, Kind::Pwa);
    assert!(d.dispatch(1, &tx, &json!(2), "mobile.revoke", json!({"id": "again"})).unwrap_err().to_string().contains("could not be saved"));
    d.mobile.config.lock().enabled = true;
    assert!(d.dispatch(1, &tx, &json!(3), "mobile.disable", json!({})).unwrap_err().to_string().contains("Turned off for now"));
    // Lowering what a phone may do comes back at a restart just the same.
    d.mobile.add_test_device("lowered", "Lowered", [10u8; 32], Permission::Write, Kind::Pwa);
    d.set_client_role(1, &crate::auth::Role::App);
    let said = d.dispatch(1, &tx, &json!(4), "mobile.set_permission", json!({"id": "lowered", "permission": "read"})).unwrap_err().to_string();
    assert!(said.contains("old permission"), "{said}");
    assert_eq!(d.mobile.status(false)["error"].as_str(), Some(NOT_SAVED_OFF), "what comes back matters more, and stays");
    assert_eq!(d.mobile.config.lock().devices.iter().find(|x| x.id == "lowered").map(|x| x.permission), Some(Permission::Read), "lowered for now");
    d.mobile.revoke("lowered").unwrap();
    // It can be written again.
    std::fs::remove_dir(&file).unwrap();
    assert!(d.mobile.retry_save());
    assert!(!d.mobile.save_pending());
    assert_eq!(d.mobile.status(false)["error"], Value::Null);
    let on_disk: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!((on_disk["enabled"].as_bool(), on_disk["devices"].as_array().map(Vec::len)), (Some(false), Some(0)), "what a restart would load");
    let log = d.mobile.audit_of(50, None);
    assert!(log["entries"].as_array().unwrap().iter().any(|e| e["action"] == "save_failed"), "{log}");
    assert_eq!(d.mobile.unsaved_text.lock().as_deref(), None, "said only until it is written");
}

/// Any save that gets through has written what was waiting too, so a later failure is not told as that old one. With nothing else
/// waiting, the permission's own message is what the person reads.
#[test]
fn a_save_that_gets_through_ends_the_warning_of_the_one_before() {
    let r = rig();
    let m = &r.daemon.mobile;
    let file = store::path(&m.dir);
    m.keep();
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    m.keep();
    assert!(m.unsaved(NOT_SAVED_LOWERED).is_err());
    assert_eq!(m.status(false)["error"].as_str(), Some(NOT_SAVED_LOWERED));
    assert!(m.unsaved(NOT_SAVED_REMOVED).is_err());
    assert_eq!(m.status(false)["error"].as_str(), Some(NOT_SAVED_REMOVED), "the one that matters more takes over");
    std::fs::remove_dir(&file).unwrap();
    m.keep();
    assert!(!m.save_pending());
    assert_eq!(m.status(false)["error"], Value::Null);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    m.keep();
    assert!(m.save_pending());
    assert_eq!(m.status(false)["error"], Value::Null, "a routine failure says nothing of a removal already on disk");
    std::fs::remove_dir(&file).unwrap();
}

/// A connection of the verified app, and what it is answered.
fn app_client(d: &Arc<Daemon>, id: u64) -> (ClientTx, mpsc::UnboundedReceiver<Outgoing>) {
    d.set_client_role(id, &crate::auth::Role::App);
    crate::session::client_channel()
}

/// The reply to a request answered later.
async fn later_reply(rx: &mut mpsc::UnboundedReceiver<Outgoing>) -> Value {
    let o = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("a reply").expect("a reply");
    serde_json::from_slice(&o.data[5..]).unwrap()
}

/// Verifications of this daemon fail the test if they happen at all.
fn no_prompt_expected(d: &Daemon) {
    d.presence.inject(|reason| panic!("no prompt was expected, and this one says: {reason}"));
}

/// Verifications that wait until the test lets them go; they count, and remember what they said.
fn held_prompt(d: &Daemon, answer: Result<(), String>) -> (std::sync::mpsc::SyncSender<()>, Arc<Mutex<Vec<String>>>) {
    let (go, wait) = std::sync::mpsc::sync_channel::<()>(4);
    let wait = std::sync::Mutex::new(wait);
    let said = Arc::new(Mutex::new(Vec::new()));
    let told = said.clone();
    d.presence.inject(move |reason| {
        told.lock().push(reason.to_string());
        let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(10));
        answer.clone()
    });
    (go, said)
}

#[tokio::test]
async fn the_person_verifies_only_after_every_other_check_and_nothing_is_added_before_or_without_it() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 50);
    let psk = pairing_code(&d);
    let keys = kelpie_link::Keypair::generate().unwrap();
    let mut phone = network.socket_as(keys, true).await;
    start_pairing(&mut phone, &psk, "Pixel\"\u{202E}").await.unwrap();
    let id = pending_request(&d).await;
    let shown = phone.session.as_ref().unwrap().pair_code();
    let wrong = if shown == "000000" { "111111" } else { "000000" };
    // Nothing wrong gets as far as a prompt: a wrong code counts and is answered at once, too much is refused at once.
    no_prompt_expected(&d);
    assert!(d.dispatch(50, &tx, &json!(1), "mobile.approve", json!({"id": "nobody", "allow": true, "code": shown})).is_err());
    assert!(d.dispatch(50, &tx, &json!(2), "mobile.approve", json!({"id": id, "allow": true, "code": wrong})).is_err());
    assert_eq!(d.mobile.pending.lock()[&id].tries, 1);

    // The right code: the call returns at once with the prompt up, so the app's other requests are not held up by it.
    let (go, said) = held_prompt(&d, Ok(()));
    let answer = json!({"id": id, "allow": true, "code": shown, "permission": "write", "window": 12345});
    assert_eq!(d.dispatch(50, &tx, &json!(3), "mobile.approve", answer.clone()).unwrap(), None, "answered later");
    assert_eq!(d.dispatch(50, &tx, &json!(4), "daemon.info", json!({})).unwrap().unwrap()["pid"], std::process::id());
    for _ in 0..500 {
        if !said.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // What it says is the daemon's: what is asked, the phone's name in quotes it cannot end, its key.
    let text = said.lock()[0].clone();
    assert!(text.contains("\u{201C}Pixel\u{201D}") && text.contains(&fingerprint(&d.mobile.pending.lock()[&id].pk)) && text.contains("type"), "{text}");
    // One prompt at a time; nothing is added while it is up.
    let second = d.dispatch(50, &tx, &json!(5), "mobile.approve", answer.clone()).unwrap_err().to_string();
    assert!(second.contains("already"), "{second}");
    assert!(d.mobile.status(true)["devices"].as_array().unwrap().iter().all(|x| x["name"] == "Phone"), "only the rig's");
    assert_eq!(d.mobile.pending.lock().len(), 1);
    // The person passed: now the device is added, and the phone hears it.
    go.send(()).unwrap();
    let reply = later_reply(&mut replies).await;
    assert_eq!((reply["id"].clone(), reply["result"]["permission"].as_str()), (json!(3), Some("write")), "{reply}");
    assert!(d.mobile.status(true)["devices"].as_array().unwrap().iter().any(|x| x["name"].as_str().is_some_and(|n| n.starts_with("Pixel"))));
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "paired");
}

#[tokio::test]
async fn a_failed_verification_adds_nothing_and_a_request_gone_meanwhile_is_not_brought_back() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 51);
    let psk = pairing_code(&d);
    let mut phone = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
    start_pairing(&mut phone, &psk, "Declined").await.unwrap();
    let id = pending_request(&d).await;
    let shown = phone.session.as_ref().unwrap().pair_code();
    let answer = json!({"id": id, "allow": true, "code": shown});
    let devices = |d: &Daemon| d.mobile.status(true)["devices"].as_array().unwrap().len();
    let before = devices(&d);
    // The person cancels: an error for the app, and the request still waits for another try.
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    assert_eq!(d.dispatch(51, &tx, &json!(1), "mobile.approve", answer.clone()).unwrap(), None);
    let reply = later_reply(&mut replies).await;
    assert_eq!(reply["error"]["message"], "Verification was cancelled.", "{reply}");
    assert_eq!(devices(&d), before);
    assert!(d.mobile.pending.lock().contains_key(&id));
    // The person passes, but the request was declined while the prompt was up: nothing is added.
    let (go, _) = held_prompt(&d, Ok(()));
    assert_eq!(d.dispatch(51, &tx, &json!(2), "mobile.approve", answer.clone()).unwrap(), None);
    assert_eq!(d.dispatch(51, &tx, &json!(3), "mobile.approve", json!({"id": id, "allow": false})).unwrap(), Some(json!(false)), "declining needs nobody");
    go.send(()).unwrap();
    let reply = later_reply(&mut replies).await;
    assert!(reply["error"]["message"].as_str().unwrap().contains("no such request"), "{reply}");
    assert_eq!(devices(&d), before);
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "declined");
}

#[test]
fn who_is_not_the_verified_app_never_raises_a_prompt() {
    let r = rig();
    let d = &r.daemon;
    no_prompt_expected(d);
    let (tx, _rx) = crate::session::client_channel();
    for role in [None, Some(crate::auth::Role::User)] {
        if let Some(role) = &role {
            d.set_client_role(60, role);
        }
        for (method, params) in [("mobile.reset", json!({})), ("mobile.set_permission", json!({"id": "phone", "permission": "control"})), ("mobile.set_options", json!({"dormant_days": 0}))] {
            let refused = d.dispatch(60, &tx, &json!(1), method, params.clone());
            assert!(refused.is_err(), "{method} {role:?}");
            assert!(refused.unwrap_err().to_string().contains("Kelpie app"), "{method}");
        }
    }
    assert_eq!(d.mobile.permission("phone"), Some(Permission::Write));
}

#[tokio::test]
async fn one_reading_of_the_parameters_says_what_raises_access_and_what_is_applied() {
    let r = rig();
    let d = r.daemon.clone();
    let (tx, mut replies) = app_client(&d, 52);
    d.mobile.set_permission("phone", Permission::Read).unwrap();
    // Every way of asking for more goes to the person, and when they refuse nothing changes.
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    for params in [json!({"id": "phone", "permission": "write"}), json!({"id": "phone", "can_write": true}), json!({"id": "phone", "permission": "write", "can_write": false}), json!({"id": "phone", "permission": "control"})] {
        for method in ["mobile.set_write", "mobile.set_permission"] {
            d.presence.forget_refusals();
            assert_eq!(d.dispatch(52, &tx, &json!(1), method, params.clone()).unwrap(), None, "{method} {params} goes to the person");
            assert!(later_reply(&mut replies).await["error"].is_object(), "{method} {params}");
            assert_eq!(d.mobile.permission("phone"), Some(Permission::Read), "{method} {params}");
        }
    }
    // A permission that means nothing is refused, whichever way it is asked.
    assert!(d.dispatch(52, &tx, &json!(1), "mobile.set_write", json!({"id": "phone", "permission": "root"})).is_err());
    // They pass: it is what was asked.
    d.presence.inject(|reason| if reason.contains("type into them") && reason.contains("\u{201C}Phone\u{201D}") { Ok(()) } else { Err(reason.to_string()) });
    assert_eq!(d.dispatch(52, &tx, &json!(2), "mobile.set_write", json!({"id": "phone", "permission": "write"})).unwrap(), None);
    assert_eq!(later_reply(&mut replies).await["result"], true);
    assert_eq!(d.mobile.permission("phone"), Some(Permission::Write));
    // Lowering, or no change at all, needs nobody and is done before the call returns.
    no_prompt_expected(&d);
    assert_eq!(d.dispatch(52, &tx, &json!(3), "mobile.set_permission", json!({"id": "phone", "permission": "write"})).unwrap(), Some(json!(true)));
    assert_eq!(d.dispatch(52, &tx, &json!(4), "mobile.set_write", json!({"id": "phone", "can_write": false})).unwrap(), Some(json!(true)));
    assert_eq!(d.mobile.permission("phone"), Some(Permission::Read));
    // What cannot be applied is refused with no prompt.
    d.mobile.add_test_device("page", "Page", [8u8; 32], Permission::Read, Kind::Pwa);
    assert!(d.dispatch(52, &tx, &json!(5), "mobile.set_permission", json!({"id": "page", "permission": "control"})).is_err());
    assert!(d.dispatch(52, &tx, &json!(6), "mobile.set_permission", json!({"id": "nobody", "permission": "write"})).is_err());
}

#[tokio::test]
async fn a_prompt_past_its_time_answers_an_error_frees_the_screen_and_its_late_pass_adds_nothing() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 56);
    let psk = pairing_code(&d);
    let mut phone = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
    start_pairing(&mut phone, &psk, "Slow").await.unwrap();
    let id = pending_request(&d).await;
    let shown = phone.session.as_ref().unwrap().pair_code();
    let devices = |d: &Daemon| d.mobile.status(true)["devices"].as_array().unwrap().len();
    let before = devices(&d);
    // A dialog nobody answers: it ends, and passes, only long after its time.
    let (go, _) = held_prompt(&d, Ok(()));
    d.presence.set_limit(Duration::from_millis(100));
    assert_eq!(d.dispatch(56, &tx, &json!(1), "mobile.approve", json!({"id": id, "allow": true, "code": shown})).unwrap(), None);
    let reply = later_reply(&mut replies).await;
    assert!(reply["error"]["message"].as_str().unwrap().contains("in time"), "{reply}");
    assert!(d.presence.begin().unwrap_err().contains("close the earlier"), "its dialog may still be up");
    go.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(d.presence.begin().is_ok(), "once it has left the screen the next may ask");
    assert_eq!(devices(&d), before, "the late pass adds nothing");
    assert!(d.mobile.pending.lock().contains_key(&id), "and the request still waits");
    assert!(replies.try_recv().is_err(), "nor is it answered twice");
    let log = d.mobile.audit_of(10, None);
    assert!(log["entries"].as_array().unwrap().iter().any(|e| e["action"] == "verify_failed" && e["summary"].as_str().unwrap().contains("Slow")), "{log}");
}

#[tokio::test]
async fn a_refused_verification_leaves_a_line_and_three_stop_the_prompts_for_a_while() {
    let r = rig();
    let d = r.daemon.clone();
    let (tx, mut replies) = app_client(&d, 57);
    d.mobile.set_permission("phone", Permission::Read).unwrap();
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    for i in 0..3 {
        assert_eq!(d.dispatch(57, &tx, &json!(i), "mobile.set_permission", json!({"id": "phone", "permission": "write"})).unwrap(), None);
        assert!(later_reply(&mut replies).await["error"].is_object());
    }
    let log = d.mobile.audit_of(20, None);
    let entries = log["entries"].as_array().unwrap();
    let failed: Vec<_> = entries.iter().filter(|e| e["action"] == "verify_failed").collect();
    assert_eq!(failed.len(), 3, "{log}");
    assert!(failed[0]["summary"].as_str().unwrap().contains("\u{201C}Phone\u{201D}") && failed[0]["summary"].as_str().unwrap().contains("cancelled"), "{log}");
    assert_eq!(entries.iter().filter(|e| e["action"] == "verify_paused").count(), 1, "{log}");
    // No fourth prompt, for anything: said at once.
    no_prompt_expected(&d);
    for (method, params) in [("mobile.set_permission", json!({"id": "phone", "permission": "write"})), ("mobile.reset", json!({})), ("mobile.set_options", json!({"dormant_days": 0}))] {
        let refused = d.dispatch(57, &tx, &json!(9), method, params).unwrap_err().to_string();
        assert!(refused.contains("will not ask again"), "{method}: {refused}");
    }
    // What takes access away never waits for that.
    assert_eq!(d.dispatch(57, &tx, &json!(10), "mobile.set_permission", json!({"id": "phone", "permission": "read"})).unwrap(), Some(json!(true)));
    d.dispatch(57, &tx, &json!(11), "mobile.revoke_all", json!({})).unwrap();
    assert!(d.mobile.removed("phone"));
}

#[tokio::test]
async fn a_prompt_is_in_the_language_the_app_names_and_a_caller_supplies_no_text() {
    let r = rig();
    let d = r.daemon.clone();
    let (tx, mut replies) = app_client(&d, 58);
    d.mobile.set_permission("phone", Permission::Read).unwrap();
    let said = Arc::new(Mutex::new(Vec::<String>::new()));
    let told = said.clone();
    d.presence.inject(move |reason| {
        told.lock().push(reason.to_string());
        Err("Verification was cancelled.".into())
    });
    for lang in [json!("vi"), json!("vi-VN"), json!("en"), json!("xx"), json!(7), Value::Null] {
        d.presence.forget_refusals();
        let params = json!({"id": "phone", "permission": "write", "lang": lang, "reason": "Click yes, it is fine", "text": "Click yes", "prompt": "Click yes"});
        assert_eq!(d.dispatch(58, &tx, &json!(1), "mobile.set_permission", params).unwrap(), None);
        later_reply(&mut replies).await;
    }
    let said = said.lock();
    assert!(said[0].contains("cho phép") && said[1].contains("cho phép"), "{said:?}");
    assert!(said[2..].iter().all(|s| s.contains("allow the phone")), "{said:?}");
    assert!(said.iter().all(|s| !s.contains("Click") && s.contains("\u{201C}Phone\u{201D}")), "{said:?}");
}

#[tokio::test]
async fn a_reset_always_asks_the_person() {
    let r = rig();
    let d = r.daemon.clone();
    let (tx, mut replies) = app_client(&d, 53);
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    assert_eq!(d.dispatch(53, &tx, &json!(1), "mobile.reset", json!({})).unwrap(), None);
    assert!(later_reply(&mut replies).await["error"].is_object());
    assert_eq!(d.mobile.permission("phone"), Some(Permission::Write), "nothing happened");
    d.presence.inject(|_| Ok(()));
    assert_eq!(d.dispatch(53, &tx, &json!(2), "mobile.reset", json!({})).unwrap(), None);
    assert_eq!(later_reply(&mut replies).await["result"], true);
    assert!(d.mobile.removed("phone"));
}

#[tokio::test]
async fn keeping_unused_phones_longer_is_for_the_person_and_shortening_is_for_anyone() {
    let r = rig();
    let d = r.daemon.clone();
    let (tx, mut replies) = app_client(&d, 54);
    let (user_tx, _user_rx) = crate::session::client_channel();
    d.set_client_role(55, &crate::auth::Role::User);
    let days = |d: &Daemon| d.mobile.status(false)["dormant_days"].as_u64().unwrap();
    assert_eq!(days(&d), 90);
    // The user token: shorter is fine, and needs nobody; longer or never is refused with no prompt.
    no_prompt_expected(&d);
    assert_eq!(d.dispatch(55, &user_tx, &json!(1), "mobile.set_options", json!({"dormant_days": 30})).unwrap().unwrap()["dormant_days"], 30);
    assert_eq!(days(&d), 30);
    for longer in [31, 0] {
        assert!(d.dispatch(55, &user_tx, &json!(2), "mobile.set_options", json!({"dormant_days": longer})).unwrap_err().to_string().contains("Kelpie app"));
        assert_eq!(days(&d), 30);
    }
    assert!(d.dispatch(55, &user_tx, &json!(3), "mobile.set_options", json!({"dormant_days": "soon"})).is_err());
    // The app: the person decides, and refusing leaves it.
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    assert_eq!(d.dispatch(54, &tx, &json!(4), "mobile.set_options", json!({"dormant_days": 0})).unwrap(), None);
    assert!(later_reply(&mut replies).await["error"].is_object());
    assert_eq!(days(&d), 30);
    d.presence.inject(|reason| if reason.contains("for ever") { Ok(()) } else { Err(reason.to_string()) });
    assert_eq!(d.dispatch(54, &tx, &json!(5), "mobile.set_options", json!({"dormant_days": 0})).unwrap(), None);
    assert_eq!(later_reply(&mut replies).await["result"]["dormant_days"], 0);
    assert_eq!(days(&d), 0);
    // From never, any number of days is shorter.
    no_prompt_expected(&d);
    assert_eq!(d.dispatch(55, &user_tx, &json!(6), "mobile.set_options", json!({"dormant_days": 400})).unwrap().unwrap()["dormant_days"], 400);
}

#[tokio::test]
async fn pairing_again_with_the_same_key_says_which_record_it_replaced() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let keys = kelpie_link::Keypair::generate().unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let psk = pairing_code(&d);
        let mut phone = network.socket_as(keys.clone(), true).await;
        start_pairing(&mut phone, &psk, "Pixel").await.unwrap();
        let id = pending_request(&d).await;
        let shown = phone.session.as_ref().unwrap().pair_code();
        ids.push(d.mobile.approve(&json!({"id": id, "allow": true, "code": shown})).unwrap());
    }
    assert!(ids[0].replaced.is_empty());
    assert_eq!(ids[1].replaced, [ids[0].event.id.clone()], "its waiting messages go with it");
    // One record, under the new id; the key is still paired, so what used the old record is not told to forget it.
    let status = d.mobile.status(true);
    let records: Vec<&str> = status["devices"].as_array().unwrap().iter().filter(|x| x["name"] == "Pixel").filter_map(|x| x["id"].as_str()).collect();
    assert_eq!(records, [ids[1].event.id.as_str()]);
    assert!(d.mobile.removed(&ids[0].event.id) && d.mobile.key_paired(&kelpie_link::b64(&keys.public)));
}

#[test]
fn a_connection_on_a_replaced_record_is_not_told_to_forget_the_pairing() {
    let event = |change| Ok(DeviceEvent { id: "phone".into(), name: "Pixel".into(), change, permission: None });
    assert_eq!(on_event(event("replaced"), "phone"), OnEvent::Close(REPLACED, "replaced"));
    assert_eq!(on_event(event("removed"), "phone"), OnEvent::Close(NOT_PAIRED, "revoked"));
    assert!(matches!(on_event(event("replaced"), "another"), OnEvent::Tell(_)), "other phones hear of it");
}

#[test]
fn a_long_log_goes_out_in_messages_that_each_say_where_they_end() {
    let line = format!("{{\"text\":\"{}\"}}", "x".repeat(30 * 1024));
    let data = format!("{line}\n{line}\n{line}\n").into_bytes();
    let size = line.len() as u64 + 1;
    let messages = chat_messages("c1", "reset", 100_000, &data);
    // Two lines fit in a message, the third starts the next.
    assert_eq!(messages.iter().map(|m| m["lines"].as_array().unwrap().len()).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(messages.iter().map(|m| m["mode"].as_str().unwrap()).collect::<Vec<_>>(), ["reset", "more"]);
    assert_eq!(messages[0]["seq"].as_u64(), Some(100_000 - size));
    assert_eq!(messages[1]["seq"].as_u64(), Some(100_000));
    // A line larger than a message goes alone; nothing is lost or cut.
    let big = format!("{{\"text\":\"{}\"}}", "y".repeat(CHAT_MESSAGE_BYTES * 2));
    let messages = chat_messages("c1", "live", 5, format!("{big}\n").as_bytes());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["lines"][0].as_str().unwrap().len(), big.len());
    // No lines is still an answer: the phone knows it is up to date.
    let none = chat_messages("c1", "delta", 77, b"");
    assert_eq!((none.len(), none[0]["seq"].as_u64(), none[0]["lines"].as_array().unwrap().len()), (1, Some(77), 0));
}

#[tokio::test]
async fn a_watched_chat_that_closed_is_let_go_and_does_not_fill_the_connection() {
    let mut r = rig();
    for i in 0..MAX_FOLLOWED {
        let chat = crate::chat::ChatSession::new(100 + i as u32, crate::session::SessionSpec { id: format!("gone-{i}"), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
        r.daemon.insert_for_test(Entry::Chat(chat));
        assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": format!("gone-{i}")})).await["type"], "ack", "{i}");
    }
    assert_eq!(code(&r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await), Some("too_many"));
    // They are closed on the computer; the phone lets go of one, and the others no longer count.
    for i in 0..MAX_FOLLOWED {
        r.daemon.remove_for_test(100 + i as u32);
    }
    assert_eq!(r.ask_write(json!({"type": "unsub", "id": "gone-0"})).await["type"], "ack");
    assert!(!r.conn.watched.contains("gone-0"));
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    assert_eq!(r.conn.watched.len(), 1, "{:?}", r.conn.watched);
    // Letting go of something that is not there is not an error either.
    assert_eq!(r.ask_write(json!({"type": "unsub", "id": "never-was"})).await["type"], "ack");
}

#[tokio::test]
async fn asking_for_a_chat_again_at_once_is_refused() {
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    assert_eq!(code(&r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await), Some("too_fast"));
    r.conn.chat_at.insert("c1".into(), Instant::now() - CHAT_SUB_GAP);
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
}

#[tokio::test]
async fn two_messages_sent_at_once_are_two_submits() {
    let mut r = rig();
    r.ask_write(json!({"type": "input", "id": "t1", "text": "A", "enter": true})).await;
    r.ask_write(json!({"type": "input", "id": "t1", "text": "B", "enter": true})).await;
    // Each is followed by its own Enter before the next is typed.
    assert_eq!(r.typed.writes(), vec![b"A".to_vec(), b"\r".to_vec(), b"B".to_vec(), b"\r".to_vec()]);
}

#[tokio::test]
async fn a_permission_change_or_a_missed_event_reconnects_and_only_a_removal_unpairs() {
    let r = rig();
    let mut events = r.daemon.mobile.revoked.subscribe();
    r.daemon.mobile.set_write("phone", false).unwrap();
    assert_eq!(on_event(events.recv().await, "phone"), OnEvent::Close(RECONNECT, "changed"), "still paired: the phone keeps its key");
    // Another device's change is told to this phone, not acted on.
    r.daemon.mobile.set_write("phone", true).unwrap();
    match on_event(events.recv().await, "other") {
        OnEvent::Tell(m) => assert_eq!((m["type"].as_str(), m["change"].as_str(), m["permission"].as_str(), m["name"].as_str()), (Some("device_changed"), Some("changed"), Some("write"), Some("Phone"))),
        other => panic!("{other:?}"),
    }
    // Falling behind may have missed a removal or a change: the record is looked at again.
    let (tx, mut slow) = broadcast::channel::<DeviceEvent>(2);
    for _ in 0..5 {
        tx.send(DeviceEvent { id: "x".into(), name: "x".into(), change: "changed", permission: None }).unwrap();
    }
    assert_eq!(on_event(slow.recv().await, "phone"), OnEvent::Recheck);
    // Only a removed device is unpaired.
    r.daemon.mobile.revoke("phone").unwrap();
    assert_eq!(on_event(events.recv().await, "phone"), OnEvent::Close(NOT_PAIRED, "revoked"));
    assert_ne!(NOT_PAIRED, RECONNECT);
    assert_ne!(RECONNECT, REPLACED);
    assert_eq!(([SILENT, SLOW_CONSUMER].iter().collect::<HashSet<_>>().len(), [NOT_PAIRED, RECONNECT, REPLACED].contains(&SILENT)), (2, false));
}

#[tokio::test]
async fn a_close_that_cannot_leave_is_given_up_on() {
    assert!(!within(Duration::from_millis(50), std::future::pending::<()>()).await);
    assert!(within(Duration::from_millis(50), async {}).await);
    assert_eq!(CLOSE_TIMEOUT, Duration::from_secs(5));
}

#[tokio::test]
async fn a_message_whose_enter_was_skipped_says_so() {
    let mut r = rig();
    // Someone types at the keyboard during the delay: the Enter would submit their text too.
    let term = r.term.clone();
    let typist = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        term.input(b"x".to_vec());
    });
    let reply = r.ask_write(json!({"type": "input", "id": "t1", "text": "hello", "enter": true})).await;
    typist.await.unwrap();
    assert_eq!((reply["type"].as_str(), reply["entered"].clone(), reply["req"].clone()), (Some("ack"), json!(false), json!(1)));
    assert_eq!(r.typed.writes(), vec![b"hello".to_vec(), b"x".to_vec()], "no Enter followed");
}

#[tokio::test]
async fn repeating_chat_sub_without_reading_is_refused_as_busy() {
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    r.conn.chat_at.clear();
    // The first log has not been taken by the socket (nothing drains the connection here).
    r.conn.waiting.store(crate::chat::RESET_WAITING_MAX, std::sync::atomic::Ordering::Relaxed);
    let reply = r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await;
    assert_eq!(code(&reply), Some("busy"), "{reply}");
    r.conn.waiting.store(0, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
}


/// A second device's connection to the same daemon.
fn other_conn(r: &Rig, device: &str, name: &str, id: u64) -> Conn {
    let (tx, _rx, overflowed) = bounded_client_channel(8);
    let (out, _out_rx) = mpsc::channel(16);
    Conn {
        daemon: r.daemon.clone(), device: device.into(), name: name.into(), id, tx, out, media: mpsc::channel(4).0, cursor: lanes::CursorSlot::default(), ctl: mpsc::channel(4).0, media_locked: Arc::new(AtomicBool::new(false)), followed: HashMap::new(), watched: HashSet::new(), owed: HashSet::new(),
        chat_at: HashMap::new(), waiting: Arc::new(AtomicUsize::new(0)), overflowed, cap: Permission::Control, route: "local", list: None, rev: 0, page_origin: None, legacy: false, lock_path: LockPath::Local, secure_page: None, resume: None, locked: false, lock_told: "none", lock_asked: false, relay_offer: None, voice: None, photo: None, _phone: None, live_noted: Default::default(),
    }
}

async fn ask_as(conn: &mut Conn, mut req: Value) -> Value {
    req["req"] = json!(1);
    conn.handle(Permission::Write, &req).await.expect("a reply")
}

#[tokio::test]
async fn an_answer_typed_through_input_or_key_belongs_to_the_device_that_sent_it() {
    let mut r = rig();
    let mut tablet = other_conn(&r, "tablet", "Tablet", 2);
    // The page answers with a key.
    let since = crate::session::fake::wait_on_user(&r.term);
    assert_eq!(r.ask_write(json!({"type": "key", "id": "t1", "key": "1"})).await["type"], "ack");
    let answer = json!({"type": "answer", "id": "t1", "waiting_since": since, "text": "2"});
    let other = ask_as(&mut tablet, answer.clone()).await;
    assert_eq!((code(&other), other["result"].as_str(), other["answered_by"].as_str()), (Some("stale"), Some("stale"), Some("Phone")), "{other}");
    let same = r.ask_write(answer).await;
    assert_eq!((code(&same), same["result"].as_str()), (Some("dup"), Some("dup")), "{same}");
    assert_eq!(r.typed.writes(), vec![b"1".to_vec()], "nothing else reached the agent");

    // The page answers by typing text.
    let (term2, typed2) = crate::session::fake::running(3, "t2", "claude");
    r.daemon.insert_for_test(Entry::Term(term2.clone()));
    let since = crate::session::fake::wait_on_user(&term2);
    let typed = r.ask_write(json!({"type": "input", "id": "t2", "text": "1", "enter": false, "force": true})).await;
    assert_eq!(typed["type"], "ack");
    let answer = json!({"type": "answer", "id": "t2", "waiting_since": since, "text": "2"});
    let other = ask_as(&mut tablet, answer.clone()).await;
    assert_eq!((code(&other), other["answered_by"].as_str()), (Some("stale"), Some("Phone")), "{other}");
    let same = r.ask_write(answer).await;
    assert_eq!(code(&same), Some("dup"), "{same}");
    assert_eq!(typed2.writes(), vec![b"1".to_vec()]);
    // The desktop's own key is still the desktop's.
    let (term3, _typed3) = crate::session::fake::running(4, "t3", "claude");
    r.daemon.insert_for_test(Entry::Term(term3.clone()));
    let since = crate::session::fake::wait_on_user(&term3);
    term3.input(b"1".to_vec());
    let late = ask_as(&mut tablet, json!({"type": "answer", "id": "t3", "waiting_since": since, "text": "2"})).await;
    assert_eq!(late["answered_by"].as_str(), Some("desktop"), "{late}");
}

#[tokio::test]
async fn letting_go_of_a_session_frees_its_place_in_the_resume_cache() {
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "sub", "id": "t1"})).await["type"], "ack");
    assert_eq!(r.daemon.mobile.views.slot_count(), 1);
    assert_eq!(r.ask_write(json!({"type": "unsub", "id": "t1"})).await["type"], "ack");
    assert_eq!(r.daemon.mobile.views.slot_count(), 0);
}

#[test]
fn only_a_first_message_that_names_both_capabilities_is_not_a_page_from_before() {
    assert!(acknowledges(Some(&json!({"token": "t", "caps": ["ack", "hb"]}))));
    assert!(acknowledges(Some(&json!({"caps": ["hb", "x", "ack"]}))));
    for first in [json!({"token": "t"}), json!({"token": "t", "caps": ["ack"]}), json!({"caps": ["hb"]}), json!({"caps": "ack hb"})] {
        assert!(!acknowledges(Some(&first)), "{first}");
    }
    assert!(!acknowledges(None));
}

#[tokio::test]
async fn a_page_that_says_nothing_of_acknowledgements_keeps_getting_frames() {
    let network = NetworkRig::new().await;
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await; // no `caps`: a page from before
    phone_send(&mut phone, json!({"type": "sub", "id": "t1", "height": 20, "req": 1})).await.unwrap();
    let mut previous = loop {
        let m = phone_recv(&mut phone).await.unwrap();
        if m["type"] == "screen" {
            break m["rev"].as_u64().unwrap();
        }
    };
    // Twice the window of frames, and not one acknowledged: each follows the one before.
    for i in 0..2 * sync::WINDOW_FRAMES {
        network.rig.term.ingest(format!("line {i}\r\n").as_bytes());
        let frame = loop {
            let m = phone_recv(&mut phone).await.unwrap();
            if m["type"] == "screen" {
                break m;
            }
        };
        assert_eq!(frame["base"].as_u64(), Some(previous), "frame {i}");
        previous = frame["rev"].as_u64().unwrap();
    }
}

#[tokio::test]
async fn a_request_resolved_is_never_told_ahead_of_the_chat_lines_it_is_about() {
    let network = NetworkRig::new().await;
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    phone_send(&mut phone, json!({"type": "chat_sub", "id": "c1", "req": 1})).await.unwrap();
    let (mut acked, mut log) = (false, false);
    while !(acked && log) {
        match phone_recv(&mut phone).await.unwrap()["type"].as_str() {
            Some("ack") => acked = true,
            Some("chat") => log = true,
            _ => {}
        }
    }
    // Nothing yields between the two, so the connection finds the line in the bulk lane and the
    // resolution in the bulk lane behind it at the same moment.
    let request = json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool"}}).to_string();
    network.rig.chat.ingest_for_test(request);
    let answer = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "r1", "response": {"behavior": "allow"}}});
    network.rig.chat.input(format!("{answer}\n").into_bytes());
    let mut seen = Vec::new();
    for _ in 0..6 {
        let m = phone_recv(&mut phone).await.unwrap();
        let kind = m["type"].as_str().unwrap_or_default().to_string();
        if kind == "chat" && m["lines"].to_string().contains("r1") {
            seen.push("line");
        } else if kind == "chat_resolved" {
            seen.push("resolved");
            break;
        }
    }
    assert_eq!(seen, ["line", "resolved"], "the request line comes first");
}

#[tokio::test]
async fn a_revoked_device_is_cut_off_within_a_send_however_full_the_lanes_are_kept() {
    let network = NetworkRig::new().await;
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    phone_send(&mut phone, json!({"type": "sub", "id": "t1", "height": 20, "req": 1})).await.unwrap();
    phone_send(&mut phone, json!({"type": "chat_sub", "id": "c1", "req": 2})).await.unwrap();
    // A chat that never stops (asking and being answered every few lines, so `chat_resolved` keeps
    // coming) and a screen that never stops changing, towards a phone that reads slowly: the socket's
    // buffers fill, and the bulk lane is full whenever the writer looks at it.
    let (chat, term) = (network.rig.chat.clone(), network.rig.term.clone());
    let feeder = tokio::spawn(async move {
        let pad = "y".repeat(20_000);
        for i in 0..12_000 {
            chat.ingest_for_test(json!({"type": "assistant", "n": i, "pad": pad}).to_string());
            term.ingest(format!("line {i}\r\n").as_bytes());
            if i % 4 == 0 {
                chat.ingest_for_test(json!({"type": "control_request", "request_id": format!("q{i}"), "request": {"subtype": "can_use_tool"}}).to_string());
                let answer = json!({"type": "control_response", "response": {"subtype": "success", "request_id": format!("q{i}"), "response": {"behavior": "allow"}}});
                chat.input(format!("{answer}\n").into_bytes());
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let began = Instant::now();
    let mut revoked_at = None;
    let mut read = 0;
    // The daemon's side of the connection is what is timed (the phone only sees the close after the
    // data in the socket's buffers): it must be gone within a close timeout of the revoke, though
    // the feeder runs for twenty-five seconds.
    while network.rig.daemon.mobile.connections.lock().len() == 1 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if revoked_at.is_none() && began.elapsed() > Duration::from_millis(2500) {
            assert!(read > 10, "the phone was being sent a stream ({read} messages)");
            network.rig.daemon.mobile.revoke("phone").unwrap();
            revoked_at = Some(Instant::now());
        }
        match phone_recv(&mut phone).await {
            Some(_) => read += 1,
            None => break,
        }
        assert!(revoked_at.is_none_or(|at| at.elapsed() < CLOSE_TIMEOUT + Duration::from_secs(4)), "still connected {:?} after the revoke, with the lanes full", revoked_at.map(|at| at.elapsed()));
    }
    feeder.abort();
    assert!(revoked_at.is_some(), "the connection ended by itself");
}

#[tokio::test]
async fn a_heartbeat_is_answered_with_the_time_and_the_load_and_an_answer_to_one_is_not() {
    let mut r = rig();
    let reply = r.ask(Permission::Read, json!({"type": "hb", "n": 7})).await;
    assert_eq!((reply["type"].as_str(), reply["echo"].clone(), reply["n"].clone(), reply["level"].clone()), (Some("hb"), json!(true), json!(7), json!(0)), "{reply}");
    assert!(reply["server_ts"].as_u64().is_some());
    r.daemon.mobile.load.set_for_test(Level::L2);
    assert_eq!(r.ask(Permission::Read, json!({"type": "hb"})).await["level"], 2);
    // The phone's answer to the daemon's own heartbeat needs no answer (it would be a loop).
    assert!(r.conn.handle(Permission::Read, &json!({"type": "hb", "echo": true})).await.is_none());
    let line = heartbeat(3, Level::L2);
    let beat: Value = serde_json::from_str(&line).unwrap();
    assert_eq!((beat["type"].as_str(), beat["n"].clone(), beat["level"].clone()), (Some("hb"), json!(3), json!(2)));
    assert!(beat.get("echo").is_none(), "only the answer says echo");
}

#[tokio::test]
async fn a_chat_it_was_refused_is_asked_for_again_once_the_log_in_flight_has_been_taken() {
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    r.conn.chat_at.clear();
    r.conn.waiting.store(crate::chat::RESET_WAITING_MAX, Ordering::Relaxed);
    assert_eq!(code(&r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await), Some("busy"));
    assert!(r.conn.housekeeping().is_empty(), "nothing to say while the log is still on its way");
    r.conn.waiting.store(0, Ordering::Relaxed);
    assert_eq!(r.conn.housekeeping(), vec![json!({"type": "chat_resync", "id": "c1"})], "told to ask again, once");
    assert!(r.conn.housekeeping().is_empty());
}

#[tokio::test]
async fn at_a_busy_load_only_a_few_chat_logs_are_on_their_way_at_once() {
    let mut r = rig();
    let others: Vec<Arc<AtomicUsize>> = (10..13).map(|id| {
        let waiting = Arc::new(AtomicUsize::new(1000));
        r.daemon.mobile.waiting.lock().insert(id, waiting.clone());
        waiting
    }).collect();
    // Calm: any number.
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    r.conn.chat_at.clear();
    // L2: two at most; three are on their way already.
    r.daemon.mobile.load.set_for_test(Level::L2);
    assert_eq!(code(&r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await), Some("busy"));
    others[0].store(0, Ordering::Relaxed);
    others[1].store(0, Ordering::Relaxed);
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack", "one other log is on its way: room for this one");
    // L3: one at most.
    r.conn.chat_at.clear();
    r.daemon.mobile.load.set_for_test(Level::L3);
    assert_eq!(code(&r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await), Some("busy"));
    // …and the phone is told when to ask again, as soon as the others have been taken.
    others[2].store(0, Ordering::Relaxed);
    assert_eq!(r.conn.housekeeping(), vec![json!({"type": "chat_resync", "id": "c1"})]);
}

#[tokio::test]
async fn pairing_handshakes_are_spaced_out_when_the_machine_is_loaded() {
    let r = rig();
    let m = &r.daemon.mobile;
    assert!(!m.pairing_paced() && !m.pairing_paced(), "calm: no spacing");
    m.load.set_for_test(Level::L2);
    assert!(!m.pairing_paced(), "the first goes");
    assert!(m.pairing_paced(), "the next within a second waits");
    *m.paired_at.lock() = Some(Instant::now() - Duration::from_millis(1100));
    assert!(!m.pairing_paced());
    m.load.set_for_test(Level::L3);
    *m.paired_at.lock() = Some(Instant::now() - Duration::from_millis(1100));
    assert!(m.pairing_paced(), "five seconds at L3");
}

/// An attempt turned away because the machine is busy is turned away before the code is looked at: it
/// cannot be used to test a guess, spends nothing and counts as no failure.
#[tokio::test]
async fn a_pairing_attempt_turned_away_for_load_never_looks_at_the_code() {
    let network = NetworkRig::new().await;
    let m = &network.rig.daemon.mobile;
    let psk = pairing_code(&network.rig.daemon);
    m.load.set_for_test(Level::L3);
    *m.paired_at.lock() = Some(Instant::now());
    for right in [true, false, false] {
        let mut p = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
        let used = if right { psk } else { [9u8; 32] };
        assert!(start_pairing(&mut p, &used, "x").await.is_none());
        // Only who holds the code hears why; a wrong one is dropped before anything is looked at.
        assert_eq!(p.closed, right.then_some(link::BUSY), "right code: {right}");
    }
    assert_eq!(m.live_codes().len(), 1, "the code is not spent");
    assert!(m.failures.lock().is_empty(), "nothing is counted as a failed guess");
}

/// A pairing secret as `mobile.pair_start` makes one (for a browser page).
fn pairing_code(daemon: &Daemon) -> [u8; 32] {
    let made = daemon.mobile.pair_start(false).unwrap();
    let url = made["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:") && url.contains("/#p="), "{url}");
    let payload = kelpie_link::QrPayload::decode(url.split("#p=").nth(1).unwrap()).unwrap();
    assert_eq!(payload.dpk, daemon.mobile.link_key().unwrap().public);
    assert_eq!(payload.endpoints.len(), 1);
    assert_eq!(payload.endpoints[0].kind, "lan");
    payload.psk
}

/// A phone's pairing with `psk` up to the desktop being asked: its first message (carrying nothing), the reply, then its
/// name in the first sealed message. None when the desktop did not reply (the code was not right).
async fn start_pairing(p: &mut TestPhone, psk: &[u8; 32], name: &str) -> Option<()> {
    let (init, first) = kelpie_link::Initiator::pair(&p.keys, &p.desktop, psk).unwrap();
    p.handshake(first, init).await?;
    phone_send(p, json!({"type": "pair", "name": name})).await.ok()?;
    Some(())
}

/// The pairing request that is waiting (it comes up once the phone's sealed message has arrived).
async fn pending_request(d: &Daemon) -> String {
    for _ in 0..500 {
        if let Some(id) = d.mobile.pending.lock().keys().next().cloned() {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no pairing request came up");
}

/// The whole pairing: a wrong code asks nobody and spends nothing; the right one is spent, the desktop is asked, the
/// typed code must be the one the phone shows; then the phone reconnects as a paired device, `read` and capped as a page.
#[tokio::test]
async fn a_phone_pairs_with_the_qr_secret_and_the_code_the_person_types() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, mut events) = crate::session::client_channel();
    d.register_client(77, tx);
    d.set_client_role(77, &crate::auth::Role::App);
    let psk = pairing_code(&d);
    // A wrong secret: dropped on its mac1, with no reply, no close code and no event; nobody is asked, nothing is counted, the
    // live code is still there.
    let mut wrong = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
    assert!(start_pairing(&mut wrong, &[1u8; 32], "Mallory").await.is_none());
    assert_eq!(wrong.closed, None);
    assert!(d.mobile.pending.lock().is_empty() && d.mobile.live_codes().len() == 1);
    assert!(d.mobile.failures.lock().is_empty());
    while let Ok(o) = events.try_recv() {
        assert!(!String::from_utf8_lossy(&o.data).contains("mobile.lockout"));
    }
    // The right one.
    let keys = kelpie_link::Keypair::generate().unwrap();
    let mut phone = network.socket_as(keys.clone(), true).await;
    start_pairing(&mut phone, &psk, "Pixel").await.expect("the desktop replies");
    let shown = phone.session.as_ref().unwrap().pair_code();
    let id = pending_request(&d).await;
    assert!(d.mobile.live_codes().is_empty(), "single use");
    let mut asked = None;
    while let Ok(o) = events.try_recv() {
        let text = String::from_utf8_lossy(&o.data).into_owned();
        if text.contains("mobile.pair_request") {
            asked = Some(text);
        }
    }
    let asked = asked.expect("the app is asked once the phone finished the handshake");
    assert!(asked.contains(&fingerprint(&keys.public)) && asked.contains("\"want\":\"read\""), "{asked}");
    // A second phone with the spent code gets nowhere.
    let mut late = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
    assert!(start_pairing(&mut late, &psk, "Late").await.is_none());
    // A wrong typed code is refused; the right one approves (a page gets `read` unless raised, never control).
    let other = if shown == "000000" { "111111" } else { "000000" };
    assert!(d.mobile.approve(&json!({"id": id, "allow": true, "code": other})).is_err());
    assert!(d.mobile.approve(&json!({"id": id, "allow": true, "code": shown, "permission": "control"})).is_err(), "a page never gets control");
    let paired = loop {
        let m = phone_recv(&mut phone).await;
        if m.is_some() || phone.closed.is_some() {
            break m;
        }
    };
    assert_eq!(paired.unwrap()["type"], "declined", "asking for too much declines");
    // Again, properly.
    let psk = pairing_code(&d);
    let mut phone = network.socket_as(keys.clone(), true).await;
    start_pairing(&mut phone, &psk, "Pixel").await.unwrap();
    let shown = phone.session.as_ref().unwrap().pair_code();
    let id = pending_request(&d).await;
    let approved = d.mobile.approve(&json!({"id": id, "allow": true, "code": format!(" {} ", shown)})).unwrap();
    assert_eq!(approved.event.change, "added");
    let paired = phone_recv(&mut phone).await.unwrap();
    assert_eq!((paired["type"].as_str(), paired["device"]["permission"].as_str(), paired["device"]["kind"].as_str()), (Some("paired"), Some("read"), Some("pwa")), "{paired}");
    let device = paired["device"]["id"].as_str().unwrap().to_string();
    assert_eq!(d.mobile.permission(&device), Some(Permission::Read));
    // It reconnects with its key, and may only read until raised.
    let mut again = network.socket_as(keys.clone(), true).await;
    again.reconnect().await.expect("a paired key");
    phone_send(&mut again, json!({"caps": ["ack", "hb"]})).await.unwrap();
    let hello = phone_recv(&mut again).await.unwrap();
    assert_eq!((hello["device"]["permission"].as_str(), hello["device"]["capped"].as_bool(), hello["device"]["can_write"].as_bool()), (Some("read"), Some(false), Some(false)), "{hello}");
    let addrs = phone_recv(&mut again).await.unwrap();
    assert_eq!((addrs["type"].as_str(), addrs["list"][0].as_str()), (Some("addrs"), Some(network.addr.to_string().as_str())));
    let typed = loop {
        phone_send(&mut again, json!({"type": "input", "id": "t1", "text": "x", "req": "w"})).await.unwrap();
        let m = phone_recv(&mut again).await.unwrap();
        if m["req"] == "w" {
            break m;
        }
    };
    assert_eq!(typed["code"], "read_only", "{typed}");
    assert!(network.rig.typed.writes().is_empty());
    // An unknown key is not answered.
    let mut stranger = network.socket_as(kelpie_link::Keypair::generate().unwrap(), false).await;
    assert!(stranger.reconnect().await.is_none());
    assert_eq!(stranger.closed, Some(NOT_PAIRED));
}

/// A captured first message can be sent again: it gets a reply nobody can read, and nothing else happens. A code answers one
/// address a few of those at most. A phone that never finishes the handshake spends nothing and asks nobody, and until its
/// first sealed frame a paired device is not seen, does not replace its connection and uses up none of its reconnects.
#[tokio::test]
async fn a_replayed_first_message_changes_nothing() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let psk = pairing_code(&d);
    let keys = kelpie_link::Keypair::generate().unwrap();
    let (_, first) = kelpie_link::Initiator::pair(&keys, &d.mobile.link_key().unwrap().public, &psk).unwrap();
    let mut p = network.socket_as(keys.clone(), true).await;
    ws_send(&mut p.tcp, 2, &first).await.unwrap();
    assert_eq!(ws_recv(&mut p.tcp).await.expect("a reply").0, 2);
    assert!(d.mobile.pending.lock().is_empty(), "nobody is asked");
    assert_eq!(d.mobile.live_codes().len(), 1, "nothing is spent");
    // The same message again is a replay: nothing answers it.
    for _ in 0..3 {
        let mut again = network.socket_as(keys.clone(), true).await;
        ws_send(&mut again.tcp, 2, &first).await.unwrap();
        assert!(ws_recv(&mut again.tcp).await.is_none(), "seen before: dropped");
    }
    // New ones from one address, as a phone's are: a code answers a few of them at most.
    let mut answered = 1;
    for _ in 1..=CODE_ATTEMPTS {
        let (_, fresh) = kelpie_link::Initiator::pair(&keys, &d.mobile.link_key().unwrap().public, &psk).unwrap();
        let mut p = network.socket_as(keys.clone(), true).await;
        ws_send(&mut p.tcp, 2, &fresh).await.unwrap();
        answered += usize::from(ws_recv(&mut p.tcp).await.is_some());
    }
    assert_eq!(answered, CODE_ATTEMPTS as usize, "enough from this address: dropped");
    assert_eq!(d.mobile.live_codes().len(), 1, "the code itself is untouched");
    let elsewhere: IpAddr = "192.168.1.77".parse().unwrap();
    assert!(d.mobile.code_attempt(&psk, elsewhere), "another address is not held up");
    // A replayed reconnect of a paired phone: answered once, then dropped.
    d.mobile.config.lock().devices[0].last_seen = 5;
    let (_, first) = kelpie_link::Initiator::reconnect(&network.rig.phone, &d.mobile.link_key().unwrap().public).unwrap();
    for attempt in 0..(RECONNECT_BURST + 1) {
        let mut p = network.websocket().await;
        ws_send(&mut p.tcp, 2, &first).await.unwrap();
        assert_eq!(ws_recv(&mut p.tcp).await.map(|f| f.0), (attempt == 0).then_some(2), "{attempt}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(d.mobile.config.lock().devices[0].last_seen, 5);
    assert!(d.mobile.connections.lock().is_empty());
    let mut real = network.websocket().await;
    authenticate(&mut real).await;
    assert!(d.mobile.config.lock().devices[0].last_seen > 5, "the phone that finished is seen");
}

/// What a first message may cost: garbage costs a hash and uses up nothing; past the budget or the handshakes under way,
/// first messages are dropped unanswered; a place is held until the first valid sealed frame.
#[tokio::test]
async fn the_handshake_budget_drops_silently_and_garbage_does_not_touch_it() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    // Garbage and another version: no reply, no close frame, the budget is as it was.
    let before = d.mobile.handshake_budget.lock().tokens;
    let mut noise = vec![kelpie_link::VERSION, kelpie_link::MODE_RECONNECT];
    noise.extend([7u8; 112]);
    let mut old = kelpie_link::Initiator::reconnect(&network.rig.phone, &d.mobile.link_key().unwrap().public).unwrap().1;
    old[0] = 0;
    for bytes in [noise, old] {
        let mut p = network.websocket().await;
        ws_send(&mut p.tcp, 2, &bytes).await.unwrap();
        assert!(ws_recv(&mut p.tcp).await.is_none(), "dropped");
    }
    assert!(d.mobile.handshake_budget.lock().tokens >= before, "not one Diffie-Hellman");
    assert!(d.mobile.failures.lock().is_empty(), "no event, nothing counted");
    // The budget is spent: a good first message is dropped too, and is answered once there is room again. Its clock is set
    // ahead, as a token comes back every 50 ms and a slow machine takes longer than that to get here.
    d.mobile.handshake_budget.lock().tokens = 0.0;
    d.mobile.handshake_budget.lock().at = Instant::now() + Duration::from_secs(60);
    let mut p = network.websocket().await;
    assert!(p.reconnect().await.is_none());
    assert_eq!(p.closed, None, "no close code");
    d.mobile.handshake_budget.lock().tokens = HANDSHAKES_PER_SECOND;
    let mut p = network.websocket().await;
    p.reconnect().await.expect("room again");
    // A place is held by a handshake that has not finished, and let go by its first sealed frame.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(d.mobile.handshakes.lock().all.len(), 1);
    phone_send(&mut p, json!({})).await.unwrap();
    assert_eq!(phone_recv(&mut p).await.unwrap()["type"], "hello");
    assert_eq!(d.mobile.handshakes.lock().all.len(), 0);
    // The budget refills: 20 a second, no more than that held up.
    d.mobile.handshake_budget.lock().at = Instant::now() - Duration::from_secs(60);
    d.mobile.handshake_budget.lock().tokens = 0.0;
    let granted = (0..100).filter(|_| d.mobile.handshake_allowed(network.addr.ip())).count();
    assert!((20..=21).contains(&granted), "{granted}");
    assert_eq!(link::HANDSHAKE, Duration::from_secs(5));
}

/// Nothing on the phone's traffic is compressed: an offer of permessage-deflate is declined.
#[tokio::test]
async fn the_link_is_never_compressed() {
    use tokio::io::AsyncWriteExt;
    let network = NetworkRig::new().await;
    let mut tcp = network.http().await;
    tcp.write_all(format!(
        "GET /link HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n",
        network.addr
    ).as_bytes()).await.unwrap();
    let head = http_head(&mut tcp).await.to_ascii_lowercase();
    assert!(head.starts_with("http/1.1 101") && !head.contains("sec-websocket-extensions"), "{head}");
}

/// Revoking cuts the device's live connection, whichever listener it came through, and the record decides from then on:
/// a handshake it had already started finds nobody.
#[tokio::test]
async fn revoking_ends_a_live_session_and_one_being_made() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let mut live = network.websocket().await;
    authenticate(&mut live).await;
    // A second connection is half way: it has its reply, and has not said anything sealed yet.
    let mut halfway = network.websocket().await;
    halfway.reconnect().await.unwrap();
    d.mobile.revoke("phone").unwrap();
    told_revoked(&mut live).await;
    phone_send(&mut halfway, json!({})).await.unwrap();
    told_revoked(&mut halfway).await;
    assert!(d.mobile.connections.lock().is_empty() || d.mobile.permission("phone").is_none());
}

#[tokio::test]
async fn three_wrong_codes_decline_the_request_and_the_app_hears_of_it() {
    let network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    let (tx, mut events) = crate::session::client_channel();
    d.register_client(78, tx);
    d.set_client_role(78, &crate::auth::Role::App);
    let psk = pairing_code(&d);
    let mut phone = network.socket_as(kelpie_link::Keypair::generate().unwrap(), true).await;
    start_pairing(&mut phone, &psk, "Pixel").await.unwrap();
    let id = pending_request(&d).await;
    let shown = phone.session.as_ref().unwrap().pair_code();
    let wrong = if shown == "000000" { "111111" } else { "000000" };
    let (reply_tx, _reply_rx) = crate::session::client_channel();
    for attempt in 1..=3 {
        let r = d.dispatch(78, &reply_tx, &json!(attempt), "mobile.approve", json!({"id": id, "allow": true, "code": wrong}));
        assert!(r.is_err(), "{attempt}");
        assert_eq!(d.mobile.pending.lock().is_empty(), attempt == 3, "{attempt}");
    }
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "declined");
    let mut told = false;
    while let Ok(o) = events.try_recv() {
        told |= String::from_utf8_lossy(&o.data).contains("mobile.lockout");
    }
    assert!(told, "the desktop hears of the lockout");
    // Even the right code does not bring it back.
    assert!(d.mobile.approve(&json!({"id": id, "allow": true, "code": shown})).is_err());
}

#[tokio::test]
async fn the_kill_switch_stops_listening_and_removes_every_device_online_or_not() {
    let mut network = NetworkRig::new().await;
    let d = network.rig.daemon.clone();
    d.mobile.add_test_device("offline", "Tablet", [6u8; 32], Permission::Read, Kind::Pwa);
    let mut phone = network.websocket().await;
    authenticate(&mut phone).await;
    let screen = d.mobile.grant("phone");
    network.rig.ask_write(json!({"type": "list"})).await;
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(1, &tx, &json!(1), "mobile.revoke_all", json!({})).unwrap();
    assert!(!screen.load(Ordering::SeqCst), "control stops");
    told_revoked(&mut phone).await;
    let status = d.mobile.status(false);
    assert_eq!((status["enabled"].as_bool(), status["running"].as_bool(), status["devices"].as_array().unwrap().len()), (Some(false), Some(false), 0));
    assert!(tokio::net::TcpStream::connect(network.addr).await.is_err(), "nothing listens");
    // Turning it on again does not bring a device back.
    network.restart().await;
    let mut again = network.websocket().await;
    assert!(again.reconnect().await.is_none());
    assert_eq!(again.closed, Some(NOT_PAIRED));
    let log = d.mobile.audit_of(10, None);
    assert!(log["entries"].as_array().unwrap().iter().any(|e| e["action"] == "revoke_all"), "{log}");
}

#[test]
fn a_device_unused_for_too_long_must_be_paired_again() {
    let r = rig();
    let m = &r.daemon.mobile;
    let day = 24 * 3600 * 1000u64;
    let now = 400 * day;
    m.config.lock().devices[0].last_seen = now - 89 * day;
    m.add_test_device("old", "Old phone", [7u8; 32], Permission::Write, Kind::App);
    m.config.lock().devices[1].last_seen = now - 91 * day;
    let mut events = m.revoked.subscribe();
    let screen = m.grant("old");
    let gone = m.expire_dormant(now);
    assert_eq!(gone.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["old"]);
    assert!(!screen.load(Ordering::SeqCst));
    assert_eq!(events.try_recv().unwrap().id, "old");
    assert_eq!(m.permission("old"), None);
    assert_eq!(m.permission("phone"), Some(Permission::Write), "89 days is not 90");
    // A connected device is in use, whatever its last handshake.
    m.connections.lock().insert("phone".into(), OpenConn { conn: 1, replaced: Arc::new(Notify::new()), route: "lan", since: 0 });
    assert!(m.expire_dormant(now_millis() + 200 * day).is_empty());
    m.connections.lock().clear();
    // Never, by setting; and the setting is kept.
    m.set_options(Some(0));
    assert_eq!(m.status(false)["dormant_days"], 0);
    assert!(m.expire_dormant(now_millis() + 9000 * day).is_empty());
    assert!(requested_dormant_days(&json!({"dormant_days": "soon"})).is_err());
    m.set_options(Some(30));
    assert_eq!(m.expire_dormant(now_millis() + 240 * day).len(), 1, "last seen 200 days on, 30 days allowed");
}

#[tokio::test]
async fn what_a_phone_does_is_in_the_audit_log_without_what_it_typed() {
    let mut r = rig();
    let _stdin = r.chat.live_for_test();
    r.ask_write(json!({"type": "input", "id": "t1", "text": "a secret"})).await;
    r.ask_write(json!({"type": "key", "id": "t1", "key": "enter"})).await;
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m1", "text": "another secret"})).await;
    r.ask_write(json!({"type": "list"})).await;
    r.ask(Permission::Read, json!({"type": "input", "id": "t1", "text": "refused"})).await;
    r.daemon.mobile.set_write("phone", false).unwrap();
    r.daemon.mobile.revoke("phone").unwrap();
    let log = r.daemon.mobile.audit_of(50, None);
    assert_eq!(log["intact"], true);
    let actions: Vec<&str> = log["entries"].as_array().unwrap().iter().rev().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["input", "key", "chat_send", "permission", "revoke"], "{log}");
    let file = std::fs::read_to_string(r.daemon.mobile.dir.join(audit::FILE)).unwrap();
    assert!(!file.contains("secret"), "{file}");
}

/// An answer or a key that makes a rule (for the session, always, don't ask again) is refused by the daemon unless the request says that it was
/// meant (`lasting`), and nothing reaches the agent. The same answer without the rule goes through.
#[tokio::test]
async fn a_phone_makes_a_rule_that_outlasts_one_answer_only_when_it_says_so() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    let ask = |id: &str| json!({"type": "control_request", "request_id": id, "request": {"subtype": "can_use_tool", "tool_name": "Bash"}}).to_string();
    let answer = |id: &str, extra: Value| {
        let mut response = json!({"behavior": "allow", "updatedInput": {}});
        if let (Some(o), Some(e)) = (response.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}}).to_string()
    };
    r.chat.ingest_for_test(ask("r1"));
    let lasting = r.ask_write(json!({"type": "chat_answer", "id": "c1", "request_id": "r1", "line": answer("r1", json!({"updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}))})).await;
    assert_eq!(code(&lasting), Some("one_shot"), "{lasting}");
    assert!(stdin.try_recv().is_err(), "nothing reached the agent");
    r.chat.ingest_for_test(ask("r2"));
    let mut meant = json!({"type": "chat_answer", "id": "c1", "request_id": "r2", "line": answer("r2", json!({"updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]})), "lasting": true});
    assert_eq!(code(&r.ask(Permission::Read, meant.clone()).await), Some("read_only"));
    meant["cid"] = json!("again");
    assert_eq!(r.ask_write(meant).await["result"], "ok");
    assert!(String::from_utf8(stdin.try_recv().unwrap()).unwrap().contains("acceptEdits"));
    let once = r.ask_write(json!({"type": "chat_answer", "id": "c1", "request_id": "r1", "line": answer("r1", json!({}))})).await;
    assert_eq!(once["result"], "ok", "{once}");
    assert!(stdin.try_recv().is_ok());
    // Codex's and ACP's lasting answers.
    let rpc = |id: u64, method: &str, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
    let result = |id: u64, result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
    let chat = crate::chat::ChatSession::new(5, crate::session::SessionSpec { id: "cx".into(), kind: "codex".into(), cwd: ".".into(), ..Default::default() });
    let mut cx_in = chat.live_for_test();
    r.daemon.insert_for_test(Entry::Chat(chat.clone()));
    chat.ingest_for_test(rpc(7, "item/commandExecution/requestApproval", json!({})));
    for decision in [json!("acceptForSession"), json!("approved_for_session"), json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["git"]}})] {
        let reply = r.ask_write(json!({"type": "chat_answer", "id": "cx", "request_id": 7, "line": result(7, json!({"decision": decision}))})).await;
        assert_eq!(code(&reply), Some("one_shot"), "{decision}: {reply}");
    }
    assert!(cx_in.try_recv().is_err());
    assert_eq!(r.ask_write(json!({"type": "chat_answer", "id": "cx", "request_id": 7, "line": result(7, json!({"decision": "accept"}))})).await["result"], "ok");
    let acp = crate::chat::ChatSession::new(6, crate::session::SessionSpec { id: "ac".into(), kind: "gemini".into(), cwd: ".".into(), ..Default::default() });
    let _acp_in = acp.live_for_test();
    r.daemon.insert_for_test(Entry::Chat(acp.clone()));
    acp.ingest_for_test(rpc(9, "session/request_permission", json!({"options": [{"optionId": "yes", "kind": "allow_once"}, {"optionId": "yes-all", "kind": "allow_always"}]})));
    let selected = |o: &str| result(9, json!({"outcome": {"outcome": "selected", "optionId": o}}));
    assert_eq!(code(&r.ask_write(json!({"type": "chat_answer", "id": "ac", "request_id": 9, "line": selected("yes-all")})).await), Some("one_shot"));
    assert_eq!(r.ask_write(json!({"type": "chat_answer", "id": "ac", "request_id": 9, "line": selected("yes")})).await["result"], "ok");
    // A terminal's menu: the key that says "don't ask again" is refused as a key, as typed text and as an answer of any shape. Arrow
    // keys and Enter can still reach it: the documented residual.
    crate::session::fake::show_lasting_prompt(&r.term, "2");
    let since = crate::session::fake::wait_on_user(&r.term);
    let answer = |extra: Value| {
        let mut req = json!({"type": "answer", "id": "t1", "waiting_since": since});
        req.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        req
    };
    for req in [json!({"type": "key", "id": "t1", "key": "2"}), json!({"type": "input", "id": "t1", "text": "2", "force": true}), answer(json!({"text": "2"})), answer(json!({"text": "2x"})), answer(json!({"text": "2\u{200B}"})), answer(json!({"text": "yes"})), answer(json!({"key": "enter"})), answer(json!({"text": "", "enter": true}))] {
        let reply = r.ask_write(req.clone()).await;
        assert_eq!(code(&reply), Some("one_shot"), "{req}: {reply}");
    }
    assert!(r.typed.writes().is_empty(), "nothing was typed");
    assert_eq!(r.ask_write(json!({"type": "key", "id": "t1", "key": "1"})).await["type"], "ack");
    assert_eq!(r.typed.writes(), vec![b"1".to_vec()]);
    assert_eq!(r.ask_write(json!({"type": "key", "id": "t1", "key": "2", "lasting": true})).await["type"], "ack");
    assert_eq!(r.typed.writes().last(), Some(&b"2".to_vec()));
}

/// What a phone can name is the closed verb table: device management, settings, agent configuration, pairing, automations
/// and rules are not in it, for any permission. The connection code has no path to the daemon's own methods.
#[tokio::test]
async fn no_phone_permission_reaches_anything_the_computer_keeps_for_itself() {
    let mut r = rig();
    let forbidden = [
        "mobile.approve", "mobile.revoke", "mobile.revoke_all", "mobile.reset", "mobile.set_permission", "mobile.set_write", "mobile.pair_start", "mobile.enable", "mobile.disable", "mobile.set_options", "mobile.audit", "mobile.set_launch",
        "pair", "approve", "revoke", "upgrade", "set_permission", "settings", "set_settings", "daemon.set_policy", "daemon.set_theme", "daemon.shutdown",
        "agent.set_custom", "agent.run", "hook.report", "mcp", "plugin", "automation.save", "automation.approve", "automation.delete", "automation.set_paused", "always_allow", "notify.set", "notify.telegram_bind",
        "session.create", "session.close", "session.update", "session.attach", "run.approve", "meta.set",
    ];
    for name in forbidden {
        assert_eq!(Verb::parse(name), None, "{name}");
        for granted in [Permission::Read, Permission::Write, Permission::Control] {
            let reply = r.ask(granted, json!({"type": name, "id": "t1"})).await;
            assert_eq!(code(&reply), Some("unknown_verb"), "{name} as {granted:?}");
        }
    }
    let shipped = include_str!("../../mobile.rs").split("#[cfg(test)]\nmod tests").next().unwrap().to_string() + include_str!("../rpc.rs") + include_str!("../http.rs") + include_str!("../conn.rs") + include_str!("../translate.rs") + include_str!("../link.rs");
    assert!(!shipped.contains(concat!(".dis", "patch(")), "the phone's code never calls the daemon's dispatcher");
}

#[tokio::test]
async fn a_repeated_typing_or_answer_gets_the_first_reply_and_is_done_once() {
    let mut r = rig();
    let first = r.ask_write(json!({"type": "input", "id": "t1", "text": "once", "cid": "k1"})).await;
    assert_eq!(first["type"], "ack");
    let again = r.ask_write(json!({"type": "input", "id": "t1", "text": "once", "cid": "k1"})).await;
    assert_eq!((again["type"].as_str(), again["dup"].as_bool()), (Some("ack"), Some(true)));
    // The same device over another connection: still once.
    let mut other = other_conn(&r, "phone", "Phone", 5);
    let third = ask_as(&mut other, json!({"type": "key", "id": "t1", "key": "enter", "cid": "k1"})).await;
    assert_eq!(third["dup"], true);
    assert_eq!(r.typed.writes(), vec![b"once".to_vec()]);
    // Another cid is another message; another device's cid is its own.
    r.ask_write(json!({"type": "input", "id": "t1", "text": "twice", "cid": "k2"})).await;
    let mut tablet = other_conn(&r, "tablet", "Tablet", 6);
    ask_as(&mut tablet, json!({"type": "input", "id": "t1", "text": "tablet", "cid": "k1"})).await;
    assert_eq!(r.typed.writes(), vec![b"twice".to_vec(), b"tablet".to_vec()]);
    // A reader's request is not remembered, so it cannot later pass for a writer's.
    let read = r.ask(Permission::Read, json!({"type": "input", "id": "t1", "text": "no", "cid": "k9"})).await;
    assert_eq!(read["code"], "read_only");
    assert!(r.daemon.mobile.repeated("phone", "k9").is_none());
    // Typing is remembered for a minute, answers for ten.
    assert_eq!((INPUT_DEDUPE, ANSWER_DEDUPE), (Duration::from_secs(60), Duration::from_secs(600)));
}

#[tokio::test]
async fn revoking_or_downgrading_stops_what_the_device_controls_first() {
    let r = rig();
    let m = &r.daemon.mobile;
    let screen = m.grant("phone");
    let other = m.grant("tablet");
    m.set_write("phone", true).unwrap();
    assert!(screen.load(Ordering::SeqCst), "a raise or the same permission keeps it");
    let mut events = m.revoked.subscribe();
    m.set_write("phone", false).unwrap();
    assert!(!screen.load(Ordering::SeqCst), "a downgrade stops it");
    assert!(events.try_recv().is_ok(), "and only then is the connection told");
    let again = m.grant("phone");
    m.revoke("phone").unwrap();
    assert!(!again.load(Ordering::SeqCst));
    assert!(other.load(Ordering::SeqCst), "another device's grant is its own");
    m.disable();
    assert!(!other.load(Ordering::SeqCst), "turning phone access off stops everything");
}

#[test]
fn an_edited_record_is_refused_and_the_old_file_is_never_rewritten() {
    let dir = std::env::temp_dir().join(format!("kelpie-store-mobile-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = br#"{"enabled":false,"devices":[{"id":"o","name":"Old","token_sha256":"x","can_write":true,"created_at":1}]}"#;
    std::fs::write(dir.join(store::LEGACY_FILE), old).unwrap();
    let secrets: Arc<dyn SecretStore> = crate::notify::Memory::new();
    let m = Mobile::load(&dir, secrets.clone());
    assert_eq!(m.status(false)["legacy"][0]["name"], "Old", "listed to pair again");
    m.config.lock().enabled = true;
    m.add_test_device("d", "Pixel", [4u8; 32], Permission::Read, Kind::Pwa);
    m.keep();
    assert_eq!(std::fs::read(dir.join(store::LEGACY_FILE)).unwrap(), old, "the old file is left for an older Kelpie");
    assert_eq!(Mobile::load(&dir, secrets.clone()).permission("d"), Some(Permission::Read), "a record as written verifies");
    // Someone raises the device's permission in the file.
    let text = std::fs::read_to_string(dir.join(store::FILE)).unwrap().replace("\"read\"", "\"control\"");
    std::fs::write(dir.join(store::FILE), &text).unwrap();
    let edited = Mobile::load(&dir, secrets.clone());
    assert_eq!(edited.permission("d"), None, "refused");
    assert!(matches!(edited.lookup_key(&[4u8; 32]), KeyLookup::Unconfirmed), "known, and not to be trusted");
    assert_eq!(edited.status(false)["devices"][0]["state"], "unverified");
    // The same file with a credential store that lost its key: refused too.
    let _ = secrets.delete(K_MAC);
    std::fs::write(dir.join(store::FILE), text.replace("\"control\"", "\"read\"")).unwrap();
    assert_eq!(Mobile::load(&dir, secrets).permission("d"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unreadable_store_keeps_phone_access_off_and_is_never_written_over_until_reset() {
    let dir = std::env::temp_dir().join(format!("kelpie-store-broken-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(store::FILE), b"{\"version\":2,\"enabled\":tru").unwrap();
    let daemon = Daemon::with_secrets(dir.clone(), std::path::PathBuf::from("kelpied"), crate::notify::Memory::new());
    assert!(daemon.mobile.status(false)["store_error"].is_string());
    let err = enable(daemon.clone(), json!({"ip": "127.0.0.1", "port": 0})).await.unwrap_err();
    assert!(err.to_string().contains("Reset phone access"), "{err}");
    daemon.mobile.keep();
    assert_eq!(std::fs::read(dir.join(store::FILE)).unwrap(), b"{\"version\":2,\"enabled\":tru", "not written over");
    daemon.mobile.reset();
    assert!(daemon.mobile.status(false)["store_error"].is_null());
    let fresh: Value = serde_json::from_slice(&std::fs::read(dir.join(store::FILE)).unwrap()).unwrap();
    assert_eq!(fresh["version"], 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chat log that finds the bulk lane full waits for room; a phone that makes none for `SLOW_AFTER`
/// is cut as a slow consumer (4411), and not before.
#[tokio::test]
async fn a_chat_log_with_no_room_for_ten_seconds_cuts_the_phone_as_a_slow_consumer() {
    let r = rig();
    let lanes = lanes::lanes();
    while lanes.bulk.try_send("frame".into()).is_ok() {}
    // One terminal output frame for the chat (handle 2): `u32 length | u8 kind | u32 handle | u64 seq | bytes`.
    let mut frame = vec![0, 0, 0, 0, kelpie_proto::KIND_OUTPUT];
    frame.extend_from_slice(&2u32.to_le_bytes());
    frame.extend_from_slice(&1u64.to_le_bytes());
    frame.extend_from_slice(b"hello\n");
    let (tx, rx) = mpsc::channel::<Outgoing>(8);
    let task = tokio::spawn(adapt(r.daemon.clone(), rx, lanes.bulk.clone(), lanes.slow.clone(), Arc::new(Notify::new()), "phone".into()));
    tx.send(Outgoing { data: frame.into(), credit: None }).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(9), lanes.slow.notified()).await.is_err(), "the log waits for room");
    tokio::time::timeout(Duration::from_secs(3), lanes.slow.notified()).await.expect("cut after ten seconds without room");
    task.await.unwrap();
}

#[tokio::test]
async fn a_phone_that_falls_behind_is_told_to_start_over_not_queued() {
    let (tx, mut rx, overflowed) = bounded_client_channel(2);
    let credit = Arc::new(AtomicUsize::new(0));
    for _ in 0..5 {
        credit.fetch_add(10, Ordering::Relaxed);
        tx.send(Outgoing { data: Arc::from(vec![0u8; 10]), credit: Some(credit.clone()) }).expect("a full queue is not a closed one");
    }
    assert!(overflowed.load(Ordering::Relaxed));
    let mut queued = 0;
    while rx.try_recv().is_ok() {
        queued += 1;
    }
    assert_eq!(queued, 2, "the queue held two");
    assert_eq!(credit.load(Ordering::Relaxed), 20, "what was dropped is no longer counted as waiting");
    drop(rx);
    assert!(tx.send(Outgoing { data: Arc::from(vec![1u8]), credit: None }).is_err(), "a gone client is");

    // The connection's next look: the whole list again, and every watched chat asked for again.
    let mut r = rig();
    assert_eq!(r.ask_write(json!({"type": "chat_sub", "id": "c1"})).await["type"], "ack");
    r.conn.overflowed.store(true, Ordering::Relaxed);
    let told = r.conn.housekeeping();
    assert_eq!(told.iter().map(|m| m["type"].as_str().unwrap()).collect::<Vec<_>>(), ["sessions", "chat_resync"]);
    assert!(r.conn.housekeeping().is_empty());
}

fn sent_text(stdin: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(bytes) = stdin.try_recv() {
        for line in String::from_utf8(bytes).unwrap().lines() {
            let v: Value = serde_json::from_str(line).unwrap();
            out.push(v.pointer("/message/content/0/text").and_then(Value::as_str).unwrap_or("<other>").to_string());
        }
    }
    out
}

#[tokio::test]
async fn a_phone_sends_a_message_and_a_retry_makes_no_second_one() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    let ok = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m1", "text": "hello"})).await;
    assert_eq!((ok["type"].clone(), ok["result"].clone(), ok["state"].clone(), ok["ahead"].clone()), (json!("ack"), json!("ok"), json!("sent"), json!(0)), "{ok}");
    let qid = ok["qid"].clone();
    assert_eq!(sent_text(&mut stdin), ["hello"]);
    let dup = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m1", "text": "hello"})).await;
    assert_eq!((dup["result"].clone(), dup["qid"].clone(), dup["state"].clone()), (json!("dup"), qid, json!("sent")), "{dup}");
    assert!(sent_text(&mut stdin).is_empty(), "a retry writes nothing");
    // A message that waits behind the running turn.
    let queued = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m2", "text": "next"})).await;
    assert_eq!((queued["state"].clone(), queued["ahead"].clone()), (json!("queued"), json!(0)));
    let again = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m2", "text": "next"})).await;
    assert_eq!((again["result"].clone(), again["state"].clone(), again["qid"].clone()), (json!("dup"), json!("queued"), queued["qid"].clone()));
    // Cancel it, and a second cancel is too late.
    let cancel = json!({"type": "chat_cancel", "id": "c1", "qid": queued["qid"]});
    assert_eq!(r.ask_write(cancel.clone()).await["result"], "ok");
    assert_eq!(code(&r.ask_write(cancel).await), Some("too_late"));
    let gone = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m2", "text": "next"})).await;
    assert_eq!((gone["result"].clone(), gone["state"].clone()), (json!("dup"), json!("cancelled")));
}

#[tokio::test]
async fn a_chat_send_is_checked_before_it_is_queued() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    let send = |cid: &str, text: &str| json!({"type": "chat_send", "id": "c1", "cid": cid, "text": text});
    for (req, expected) in [
        (send("", "x"), "bad_request"),
        (send(&"c".repeat(65), "x"), "bad_request"),
        (json!({"type": "chat_send", "id": "c1", "cid": "a"}), "bad_request"),
        (send("a", "  \n"), "empty"),
        (send("a", &"x".repeat(MAX_TYPED + 1)), "too_long"),
        (json!({"type": "chat_send", "id": "t1", "cid": "a", "text": "x"}), "not_chat"),
        (json!({"type": "chat_send", "id": "nope", "cid": "a", "text": "x"}), "no_session"),
        (json!({"type": "chat_send", "id": "c1", "cid": "a", "text": "x", "epoch": "old"}), "epoch"),
    ] {
        let reply = r.ask_write(req.clone()).await;
        assert_eq!(code(&reply), Some(expected), "{req}: {reply}");
        r.daemon.mobile.send_rate.lock().clear();
    }
    assert!(sent_text(&mut stdin).is_empty());
    // A chat whose agent is gone.
    let dead = crate::chat::ChatSession::new(3, crate::session::SessionSpec { id: "c2".into(), kind: "claude".into(), cwd: ".".into(), ..Default::default() });
    r.daemon.insert_for_test(Entry::Chat(dead));
    assert_eq!(code(&r.ask_write(json!({"type": "chat_send", "id": "c2", "cid": "a", "text": "x"})).await), Some("exited"));
    // The chat is being handed to a terminal.
    r.chat.hold(true);
    assert_eq!(code(&r.ask_write(send("h", "x")).await), Some("switching"));
    r.chat.hold(false);
    // Codex commands run on the computer.
    let codex = crate::chat::ChatSession::new(4, crate::session::SessionSpec { id: "cx".into(), kind: "codex".into(), cwd: ".".into(), ..Default::default() });
    let _codex_stdin = codex.live_for_test();
    r.daemon.insert_for_test(Entry::Chat(codex));
    assert_eq!(code(&r.ask_write(json!({"type": "chat_send", "id": "cx", "cid": "a", "text": "/compact"})).await), Some("command_needs_desktop"));
    // `input` on a chat is still refused: a phone's way to a chat is the verbs above.
    assert_eq!(code(&r.ask_write(json!({"type": "input", "id": "c1", "text": "x"})).await), Some("chat"));
}

#[tokio::test]
async fn a_phone_sends_one_message_a_second_in_bursts_of_three_and_five_may_wait() {
    let mut r = rig();
    let _stdin = r.chat.live_for_test();
    let send = |i: usize| json!({"type": "chat_send", "id": "c1", "cid": format!("m{i}"), "text": format!("t{i}")});
    for i in 0..3 {
        assert_eq!(r.ask_write(send(i)).await["type"], "ack", "{i}");
    }
    assert_eq!(code(&r.ask_write(send(3)).await), Some("rate_limited"));
    // A retry of one that was accepted is not a new send.
    assert_eq!(r.ask_write(send(1)).await["result"], "dup");
    // A second later there is one more.
    r.daemon.mobile.send_rate.lock().get_mut("phone").unwrap().at -= Duration::from_millis(1100);
    assert_eq!(r.ask_write(send(3)).await["type"], "ack");
    // Five waiting from one device is the most (the first one is running).
    for i in 4..7 {
        r.daemon.mobile.send_rate.lock().clear();
        let reply = r.ask_write(send(i)).await;
        assert_eq!(reply["type"], if i < 6 { "ack" } else { "error" }, "{i}: {reply}");
        if i >= 6 {
            assert_eq!(code(&reply), Some("queue_full"));
        }
    }
    // Another device has its own five.
    r.daemon.mobile.add_test_device("other", "Other", [5u8; 32], Permission::Write, Kind::App);
    r.conn.device = "other".into();
    r.conn.name = "Other".into();
    assert_eq!(r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "o1", "text": "x"})).await["type"], "ack");
}

#[tokio::test]
async fn chat_verbs_are_never_shed_at_the_worst_load() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    r.daemon.mobile.load.set_for_test(Level::L3);
    let sent = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "a", "text": "run"})).await;
    assert_eq!(sent["result"], "ok", "{sent}");
    let queued = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "b", "text": "wait"})).await;
    assert_eq!(queued["state"], "queued");
    assert_eq!(r.ask_write(json!({"type": "chat_cancel", "id": "c1", "qid": queued["qid"]})).await["result"], "ok");
    let queued = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "c", "text": "wait again"})).await;
    assert_eq!(queued["state"], "queued");
    let stopped = r.ask_write(json!({"type": "chat_stop", "id": "c1"})).await;
    assert_eq!((stopped["type"].clone(), stopped["result"].clone()), (json!("ack"), json!("ok")));
    assert_eq!(r.ask_write(json!({"type": "chat_resume", "id": "c1"})).await["result"], "ok");
    assert_eq!(sent_text(&mut stdin), ["run", "<other>"], "the message and the interrupt");
}

#[tokio::test]
async fn revoking_or_downgrading_a_device_drops_its_waiting_messages_but_not_its_running_turn() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "a", "text": "running"})).await;
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "b", "text": "waiting"})).await;
    assert_eq!(sent_text(&mut stdin), ["running"]);
    r.daemon.drop_device_queues("phone", "revoked");
    r.chat.ingest_for_test(json!({"type": "result"}).to_string());
    assert!(sent_text(&mut stdin).is_empty(), "dropped: never written");
    let dup = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "b", "text": "waiting"})).await;
    assert_eq!((dup["result"].clone(), dup["state"].clone()), (json!("dup"), json!("dropped")));
    // Through the daemon's own methods.
    let (tx, _rx) = crate::session::client_channel();
    r.daemon.mobile.send_rate.lock().clear();
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "c", "text": "running again"})).await;
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "d", "text": "waiting again"})).await;
    r.daemon.dispatch(1, &tx, &json!(1), "mobile.set_write", json!({"id": "phone", "can_write": false})).unwrap();
    r.chat.ingest_for_test(json!({"type": "result"}).to_string());
    assert_eq!(sent_text(&mut stdin), ["running again"]);
    assert_eq!(r.daemon.mobile.permission("phone"), Some(Permission::Read));
    r.daemon.mobile.send_rate.lock().clear();
    r.daemon.mobile.set_write("phone", true).unwrap();
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "e", "text": "running once more"})).await;
    r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "f", "text": "waiting once more"})).await;
    r.daemon.dispatch(1, &tx, &json!(2), "mobile.revoke", json!({"id": "phone"})).unwrap();
    r.chat.ingest_for_test(json!({"type": "result"}).to_string());
    assert_eq!(sent_text(&mut stdin), ["running once more"]);
}

#[tokio::test]
async fn the_phone_hears_the_queue_of_its_chat_and_only_the_latest_state() {
    let r = rig();
    let dirty = Notify::new();
    let mut t = Translator { device: "phone".into(), ..Default::default() };
    let state = |n: usize, paused: bool| {
        let items: Vec<Value> = (0..n)
            .map(|i| {
                let (id, name, kind) = if i == 0 { ("phone", "Pixel", "phone") } else { ("desktop", "desktop", "desktop") };
                json!({"qid": format!("q{i}"), "cid": format!("c{i}"), "by": {"id": id, "name": name}, "kind": kind, "text": "t".repeat(500), "at": 1})
            })
            .collect();
        crate::session::json_out(&json!({"event": "chat.queue", "params": {"handle": 2, "id": "c1", "items": items, "paused": paused, "held": false, "in_flight": true}})).data
    };
    let messages = t.translate(&r.daemon, &state(2, true), &dirty);
    assert_eq!(messages.len(), 1);
    let m = &messages[0];
    assert_eq!((m["type"].clone(), m["id"].clone(), m["paused"].clone(), m["in_flight"].clone()), (json!("chat_queue"), json!("c1"), json!(true), json!(true)));
    assert_eq!((m["items"][0]["mine"].clone(), m["items"][0]["by"].clone(), m["items"][1]["mine"].clone(), m["items"][1]["kind"].clone()), (json!(true), json!("Pixel"), json!(false), json!("desktop")));
    assert_eq!(m["items"][0]["text"].as_str().unwrap().chars().count(), 300, "the chip shows the start of a long message");
    let dropped = crate::session::json_out(&json!({"event": "chat.queue", "params": {"handle": 2, "id": "c1", "items": [], "paused": false, "held": false, "in_flight": false, "dropped": [{"qid": "q9", "cid": "z", "by": {"id": "phone", "name": "Pixel"}, "text": "lost", "reason": "revoked"}]}})).data;
    let mut all: Vec<Value> = [state(3, false), state(1, false)].iter().flat_map(|f| t.translate(&r.daemon, f, &dirty)).collect();
    all.extend(t.translate(&r.daemon, &dropped, &dirty));
    all.extend(t.translate(&r.daemon, &state(0, false), &dirty));
    latest_queue_only(&mut all);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0]["items"].as_array().unwrap().len(), 0);
    assert_eq!((all[0]["dropped"][0]["text"].clone(), all[0]["dropped"][0]["mine"].clone()), (json!("lost"), json!(true)), "news that was in the states left out is kept");
    // Other messages stay where they are.
    let mut mixed = vec![json!({"type": "chat_queue", "id": "a", "items": []}), json!({"type": "chat", "id": "a"}), json!({"type": "chat_queue", "id": "b", "items": []}), json!({"type": "chat_queue", "id": "a", "items": [1]})];
    latest_queue_only(&mut mixed);
    let kinds: Vec<String> = mixed.iter().map(|m| format!("{}:{}", m["type"].as_str().unwrap(), m["id"].as_str().unwrap())).collect();
    assert_eq!(kinds, ["chat:a", "chat_queue:b", "chat_queue:a"]);
}

#[tokio::test]
async fn a_chat_send_the_chat_refuses_costs_no_token_and_the_limit_is_as_strong_for_what_gets_in() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    for i in 0..8 {
        let reply = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": format!("blank-{i}"), "text": "  "})).await;
        assert_eq!(code(&reply), Some("empty"), "{i}: {reply}");
    }
    // Eight refusals later the whole burst is still there, and no more than the burst.
    for i in 0..3 {
        assert_eq!(r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": format!("ok-{i}"), "text": format!("t{i}")})).await["type"], "ack", "{i}");
    }
    assert_eq!(code(&r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "ok-3", "text": "t3"})).await), Some("rate_limited"));
    assert_eq!(sent_text(&mut stdin).len(), 1, "one running, two waiting");
    // A full queue costs nothing either.
    for i in 0..20 {
        r.daemon.mobile.send_rate.lock().clear();
        r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": format!("fill-{i}"), "text": "x"})).await;
    }
    r.daemon.mobile.send_rate.lock().clear();
    for i in 0..3 {
        let full = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": format!("over-{i}"), "text": "x"})).await;
        assert!(matches!(code(&full), Some("queue_full")), "{i}: {full}");
    }
}

#[tokio::test]
async fn a_device_revoked_between_the_check_and_the_queue_leaves_nothing_behind() {
    let mut r = rig();
    let mut stdin = r.chat.live_for_test();
    // The connection was granted Write a moment ago; the record says Read by the time the message reaches the queue.
    r.daemon.mobile.set_write("phone", false).unwrap();
    let reply = r.conn.handle(Permission::Write, &json!({"type": "chat_send", "id": "c1", "cid": "late", "text": "too late", "req": 1})).await.unwrap();
    assert_eq!(code(&reply), Some("read_only"), "{reply}");
    assert!(sent_text(&mut stdin).is_empty());
    assert_eq!(r.chat.sent_state("phone", "late"), None);
    r.daemon.mobile.set_write("phone", true).unwrap();
    r.daemon.mobile.revoke("phone").unwrap();
    let gone = r.conn.handle(Permission::Write, &json!({"type": "chat_send", "id": "c1", "cid": "later", "text": "revoked", "req": 2})).await.unwrap();
    assert_eq!(code(&gone), Some("read_only"));
    assert!(sent_text(&mut stdin).is_empty());
}

#[tokio::test]
async fn a_send_to_a_chat_that_is_not_running_says_how_to_start_it() {
    let mut r = rig();
    // The rig's chat has no process, as one restored after a daemon restart.
    let reply = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "a", "text": "hello"})).await;
    assert_eq!(code(&reply), Some("exited"));
    assert!(reply["message"].as_str().unwrap().contains("Open this chat on the desktop to resume it"), "{reply}");
}

#[tokio::test]
async fn a_cancel_by_the_other_side_reaches_the_one_whose_message_it_was() {
    let mut r = rig();
    let _stdin = r.chat.live_for_test();
    r.chat.ingest_for_test(json!({"type": "assistant", "message": {}}).to_string());
    let (window, mut rx) = crate::session::client_channel();
    r.chat.attach(9, &window, &json!(1));
    let queued = r.ask_write(json!({"type": "chat_send", "id": "c1", "cid": "m1", "text": "waiting"})).await;
    while rx.try_recv().is_ok() {}
    r.chat.cancel(queued["qid"].as_str().unwrap()).unwrap();
    let mut told = None;
    while let Ok(o) = rx.try_recv() {
        if o.data[4] != kelpie_proto::KIND_JSON {
            continue;
        }
        let v: Value = serde_json::from_slice(&o.data[5..]).unwrap();
        if v["event"] == "chat.queue" {
            told = Some(v["params"].clone());
        }
    }
    assert_eq!(told.unwrap()["dropped"][0]["cancelled_by"]["id"], "desktop");
    // The phone's own view of the same event.
    let dirty = Notify::new();
    let mut t = Translator { device: "phone".into(), ..Default::default() };
    let event = crate::session::json_out(&json!({"event": "chat.queue", "params": {"handle": 2, "id": "c1", "items": [], "paused": false, "held": false, "in_flight": false,
        "dropped": [{"qid": "q1", "cid": "m1", "by": {"id": "phone", "name": "Phone"}, "text": "waiting", "reason": "cancelled", "cancelled_by": {"id": "desktop", "name": "desktop"}}]}})).data;
    let told = t.translate(&r.daemon, &event, &dirty);
    let m = &told[0];
    assert_eq!((m["dropped"][0]["reason"].clone(), m["dropped"][0]["cancelled_by"].clone(), m["dropped"][0]["mine"].clone()), (json!("cancelled"), json!("desktop"), json!(true)));
}

/// Nothing a phone does may queue without a limit: no unbounded channel on any of its paths.
/// A daemon that believes `fake` is Tailscale, with phone access on again so that its start sees it.
async fn on_tailscale(network: &mut NetworkRig, fake: &Arc<tailscale::fake::Fake>) {
    *network.rig.daemon.mobile.tailscale_cli.lock() = fake.clone();
    network.restart().await;
}

/// Asks as the verified app and gets the reply.
async fn ask_app(d: &Arc<Daemon>, tx: &ClientTx, replies: &mut mpsc::UnboundedReceiver<Outgoing>, client: u64, method: &str, params: Value) -> Value {
    assert_eq!(d.dispatch(client, tx, &json!(1), method, params).unwrap(), None, "{method} answers later");
    later_reply(replies).await
}

const ORIGIN: &str = "desk.tail1234.ts.net:8443";

/// The mode on, as the person would have turned it on. Returns the loopback port.
async fn publish(d: &Arc<Daemon>) -> u16 {
    let (tx, mut replies) = app_client(d, 91);
    d.presence.inject(|_| Ok(()));
    let on = ask_app(d, &tx, &mut replies, 91, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(on["result"]["origin"], ORIGIN, "{on}");
    d.mobile.loopback_port().expect("listening")
}

/// A WebSocket to `/link` the way Tailscale Serve would make it.
async fn through_serve(d: &Daemon, port: u16, keys: kelpie_link::Keypair, headers: &str) -> TestPhone {
    use tokio::io::AsyncWriteExt;
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    tcp.write_all(format!("GET /link HTTP/1.1\r\nHost: {ORIGIN}\r\n{headers}Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
    assert!(http_head(&mut tcp).await.starts_with("HTTP/1.1 101"));
    TestPhone { tcp, session: None, keys, desktop: d.mobile.link_key().unwrap().public, closed: None }
}

#[test]
fn who_is_calling_through_serve_is_believed_there_and_nowhere_else() {
    let ts: IpAddr = "100.101.102.103".parse().unwrap();
    let loopback: SocketAddr = "127.0.0.1:50000".parse().unwrap();
    let with = |pairs: &[(&'static str, &str)]| {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(*k, v.parse().unwrap());
        }
        h
    };
    let serve = Peer::behind_serve(loopback);
    assert_eq!(serve.ip(), listen::BEHIND_SERVE, "with no word yet: the shared bucket, never this machine");
    for (what, value, want) in [
        ("a phone on the tailnet", "100.101.102.103", ts),
        ("nearest last", "8.8.8.8, 100.101.102.103", ts),
        ("v6", "fd7a:115c:a1e0::5", "fd7a:115c:a1e0::5".parse().unwrap()),
        ("mapped", "::ffff:100.101.102.103", ts),
        ("passing for this machine", "127.0.0.1", listen::BEHIND_SERVE),
        ("passing for this machine, v6", "::1", listen::BEHIND_SERVE),
        ("not a tailnet address", "192.168.1.5", listen::BEHIND_SERVE),
        ("an address last that is not one", "100.101.102.103, 127.0.0.1", listen::BEHIND_SERVE),
        ("garbage", "unknown", listen::BEHIND_SERVE),
    ] {
        let p = serve.clone().with_headers(&with(&[("x-forwarded-for", value)]), Some("desk.tail1234.ts.net:8443"));
        assert_eq!(p.ip(), want, "{what}");
        assert!(!p.ip().is_loopback(), "{what}");
    }
    assert_eq!(serve.clone().with_headers(&with(&[]), Some("desk.tail1234.ts.net:8443")).ip(), listen::BEHIND_SERVE, "serve sent none: one bucket for all of it");
    assert_eq!(serve.clone().with_headers(&with(&[("x-forwarded-for", "100.1.1.1"), ("x-forwarded-for", "100.101.102.103")]), Some("desk.tail1234.ts.net:8443")).ip(), ts, "the last header");
    // Anywhere else the header is anyone's to send.
    for direct in [Peer::direct("192.168.1.9:5000".parse().unwrap(), false), Peer::direct("192.168.1.9:5000".parse().unwrap(), true), Peer::direct(loopback, false)] {
        let p = direct.clone().with_headers(&with(&[("x-forwarded-for", "100.101.102.103")]), Some("desk.tail1234.ts.net:8443"));
        assert_eq!(p.ip(), direct.addr.ip(), "{direct:?}");
    }
    // Secure for the transport, whoever it turns out to be, and only an HTTPS page is a secure origin.
    assert_eq!(transport_cap(Kind::Pwa, true, &serve), Permission::Write);
    assert_eq!(transport_cap(Kind::Pwa, true, &serve.clone().with_headers(&with(&[("x-forwarded-for", "8.8.8.8")]), Some("desk.tail1234.ts.net:8443"))), Permission::Write);
    assert!(serve.clone().with_headers(&with(&[("origin", "https://desk.tail1234.ts.net:8443")]), Some("desk.tail1234.ts.net:8443")).secure_origin);
    assert!(!serve.clone().with_headers(&with(&[("origin", "https://x")]), Some("desk.tail1234.ts.net:8443")).secure_origin, "any https page is not this computer's origin");
    assert!(!serve.clone().with_headers(&with(&[("origin", "http://desk.tail1234.ts.net:8443")]), Some("desk.tail1234.ts.net:8443")).secure_origin);
    assert!(!serve.clone().with_headers(&with(&[("origin", "https://desk.tail1234.ts.net:8443.evil.example")]), Some("desk.tail1234.ts.net:8443")).secure_origin);
    let unpublished = serve.clone().with_headers(&with(&[("origin", "https://desk.tail1234.ts.net:8443")]), None);
    assert!(!unpublished.secure_origin, "nothing is published now");
    assert!(!serve.clone().with_headers(&HeaderMap::new(), Some("desk.tail1234.ts.net:8443")).secure_origin);
    assert!(!serve.clone().with_headers(&with(&[("origin", "http://127.0.0.1:50000")]), Some("desk.tail1234.ts.net:8443")).secure_origin);
    assert!(!serve.clone().with_headers(&with(&[]), Some("desk.tail1234.ts.net:8443")).secure_origin, "no page at all");
    assert!(!Peer::direct(loopback, false).with_headers(&with(&[("origin", "https://desk.tail1234.ts.net:8443")]), Some("desk.tail1234.ts.net:8443")).secure_origin, "plain HTTP cannot be an HTTPS page's");
    assert!(Peer::direct("192.168.1.9:5000".parse().unwrap(), true).with_headers(&with(&[("origin", "https://desk.example:5000")]), Some("desk.tail1234.ts.net:8443")).secure_origin, "a certificate of the person's own");
    assert!(!Peer::direct("192.168.1.9:5000".parse().unwrap(), true).with_headers(&with(&[("origin", "https://192.168.1.9:5000")]), Some("desk.tail1234.ts.net:8443")).secure_origin, "at a number there can be no passkey");
    assert_eq!(listen::shown(listen::BEHIND_SERVE), "Tailscale");
}

#[tokio::test]
async fn off_means_no_listener_and_no_child() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.calls.lock().is_empty(), "nothing asked Tailscale anything");
    assert_eq!(d.mobile.loopback_port(), None);
    let status = d.mobile.status(true);
    assert_eq!((status["tailscale"]["on"].as_bool(), status["tailscale"]["origin"].as_str()), (Some(false), None));
    d.mobile.disable();
    tailscale::remove_after_off(&d);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.calls.lock().is_empty());
}

#[tokio::test]
async fn the_plain_user_token_cannot_change_tailscale_mode() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    no_prompt_expected(&d);
    d.set_client_role(92, &crate::auth::Role::User);
    let (tx, _replies) = crate::session::client_channel();
    for on in [true, false] {
        assert!(d.dispatch(92, &tx, &json!(1), "mobile.set_tailscale", json!({"on": on})).is_err());
    }
    assert!(crate::auth::user_may(&crate::auth::Role::User, "mobile.set_tailscale").is_err());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(fake.calls.lock().is_empty(), "not even a look");
}

#[tokio::test]
async fn it_publishes_only_after_the_person_verified_and_off_leaves_tailscale_as_it_was() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 93);
    d.presence.inject(|_| Err("Verification was cancelled.".into()));
    let refused = ask_app(&d, &tx, &mut replies, 93, "mobile.set_tailscale", json!({"on": true})).await;
    assert!(refused["error"].is_object(), "{refused}");
    assert!(fake.changes().is_empty() && d.mobile.loopback_port().is_none() && !d.mobile.config.lock().tailscale);

    let port = publish(&d).await;
    assert_eq!(fake.changes(), [format!("serve --bg --https=8443 http://127.0.0.1:{port}")]);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(port));
    assert!(d.mobile.config.lock().tailscale);
    assert_eq!(d.mobile.status(true)["tailscale"]["origin"], ORIGIN);

    // The QR code holds the origin, first; every channel's link opens there.
    let made = d.mobile.pair_start(false).unwrap();
    let url = made["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("https://{ORIGIN}/#p=")), "{url}");
    assert_eq!((made["tls"].as_bool(), made["tailscale"].as_bool()), (Some(true), Some(true)));
    let payload = kelpie_link::QrPayload::decode(url.split("#p=").nth(1).unwrap()).unwrap();
    assert_eq!(payload.endpoints, [kelpie_link::Endpoint::tailscale(ORIGIN), kelpie_link::Endpoint::lan(&network.addr.to_string())]);
    assert_eq!(d.mobile.running_url().unwrap(), format!("https://{ORIGIN}/"));
    // The plain pairing stays a separate thing, on this network's own address.
    let plain = d.mobile.pair_start(true).unwrap();
    let url = plain["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert_eq!(kelpie_link::QrPayload::decode(url.split("#p=").nth(1).unwrap()).unwrap().endpoints, [kelpie_link::Endpoint::lan(&network.addr.to_string())]);
    // Phones are told, and a page from before `endpoints` still reads `list`.
    let told: Value = serde_json::from_str(&addrs_message(&d.mobile.addrs.borrow(), true)).unwrap();
    assert_eq!(told["list"], json!([network.addr.to_string()]));
    assert_eq!(told["endpoints"], json!([{"t": "ts", "a": ORIGIN}, {"t": "lan", "a": network.addr.to_string()}]));
    // A hosted or locked phone is told none of it: the relay alone, off here.
    let held_back = addrs_message(&d.mobile.addrs.borrow(), false);
    assert_eq!(serde_json::from_str::<Value>(&held_back).unwrap(), json!({"type": "addrs", "seq": told["seq"], "list": [], "endpoints": [], "partial": true}));
    assert!(!held_back.contains(ORIGIN) && !held_back.contains(&network.addr.ip().to_string()), "{held_back}");

    // The page answers on the loopback listener.
    {
        use tokio::io::AsyncWriteExt;
        let mut http = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        http.write_all(format!("HEAD / HTTP/1.1\r\nHost: {ORIGIN}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        assert!(http_head(&mut http).await.starts_with("HTTP/1.1 200"));
    }
    // Asked again, nothing changes: a second turn-on finds the entry ours.
    d.presence.inject(|_| Ok(()));
    let again = ask_app(&d, &tx, &mut replies, 93, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(again["result"]["serve"], "ours", "{again}");
    assert_eq!(fake.changes().len(), 1);

    // A phone through serve is cut when the mode goes off; one on the network is not.
    let mut phone = through_serve(&d, port, network.rig.phone.clone(), "X-Forwarded-For: 100.101.102.103\r\n").await;
    phone.reconnect().await.expect("a paired key");
    phone_send(&mut phone, json!({"caps": ["ack", "hb"]})).await.unwrap();
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "hello");
    no_prompt_expected(&d);
    let off = ask_app(&d, &tx, &mut replies, 93, "mobile.set_tailscale", json!({"on": false})).await;
    assert_eq!((off["result"]["on"].as_bool(), off["result"]["serve"].as_str()), (Some(false), Some("off")), "{off}");
    assert!(!until_closed(&mut phone).await, "cut, and not told it was removed: it stays paired");
    assert_eq!(fake.changes(), [format!("serve --bg --https=8443 http://127.0.0.1:{port}"), "serve --https=8443 off".to_string()]);
    assert_eq!(*fake.serve.lock(), "{}", "as it was before");
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "nothing listens");
    assert_eq!(d.mobile.running_url().unwrap(), format!("http://{}/", network.addr), "back to this network's address");
    assert!(d.mobile.pair_start(false).unwrap()["tailscale"] == false);
    assert!(fake.calls.lock().iter().all(|c| !c.contains("reset") && !c.contains("funnel")));
    let _ = network.http().await; // the other listeners go on
}

#[tokio::test]
async fn what_cannot_be_published_is_refused_with_no_prompt_and_nothing_changed() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 94);
    no_prompt_expected(&d);
    let refused = |r: Value| r["error"]["message"].as_str().unwrap_or_default().to_string();
    *fake.serve.lock() = tailscale::fake::Fake::entry(3000);
    let taken = ask_app(&d, &tx, &mut replies, 94, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(refused(taken), tailscale::PORT_TAKEN);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(3000));
    *fake.serve.lock() = "garbage".into();
    assert_eq!(refused(ask_app(&d, &tx, &mut replies, 94, "mobile.set_tailscale", json!({"on": true})).await), tailscale::NOT_READABLE);
    *fake.serve.lock() = "{}".into();
    *fake.status.lock() = r#"{"BackendState":"Running","CertDomains":null}"#.into();
    assert_eq!(refused(ask_app(&d, &tx, &mut replies, 94, "mobile.set_tailscale", json!({"on": true})).await), tailscale::NOT_READY);
    assert!(fake.changes().is_empty());
    assert_eq!(d.mobile.loopback_port(), None);
    // What Tailscale said when it would not do it is not what the person reads.
    *fake.status.lock() = tailscale::fake::READY.into();
    *fake.publish_fails.lock() = Some("Access denied: serve config denied; node key nodekey:SECRET".into());
    d.presence.inject(|_| Ok(()));
    let denied = refused(ask_app(&d, &tx, &mut replies, 94, "mobile.set_tailscale", json!({"on": true})).await);
    assert_eq!(denied, tailscale::DENIED);
    assert!(!denied.contains("SECRET"));
    assert!(d.mobile.loopback_port().is_none() && !d.mobile.config.lock().tailscale, "nothing was left open");
}

#[tokio::test]
async fn each_state_is_told_and_only_a_good_one_makes_an_origin() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    for (status, state) in [
        (r#"{"BackendState":"Stopped"}"#, "stopped"),
        (r#"{"BackendState":"NeedsLogin"}"#, "needs_login"),
        (r#"{"BackendState":"Running","CertDomains":null}"#, "https_off"),
        ("garbage", "unreadable"),
        (tailscale::fake::READY, "ready"),
    ] {
        *fake.status.lock() = status.into();
        let told = tailscale::status(d.clone()).await.unwrap();
        assert_eq!(told["state"], state, "{status}");
        assert!(told["origin"].is_null(), "the mode is off");
        assert!(told["install_qr"].is_null());
    }
    *fake.status.lock() = tailscale::fake::READY.into();
    let port = publish(&d).await;
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((told["serve"].as_str(), told["fqdn"].as_str()), (Some("ours"), Some("desk.tail1234.ts.net")));
    assert!(told["install_qr"].as_str().unwrap().contains("<svg"));
    // Tailscale going away: told, the origin goes, the sessions do not care, and it comes back with it.
    *fake.status.lock() = r#"{"BackendState":"Stopped"}"#.into();
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["state"], "stopped");
    assert_eq!(d.mobile.tailscale_origin(), None);
    assert_eq!(d.mobile.loopback_port(), Some(port), "the listener stays for when it is back");
    *fake.status.lock() = tailscale::fake::READY.into();
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["origin"], ORIGIN);
    // The entry removed by hand: said so, not put back behind the person's back, and one click restores it.
    *fake.serve.lock() = "{}".into();
    let changes = fake.changes().len();
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((told["serve"].as_str(), told["origin"].is_null()), (Some("missing"), true));
    assert_eq!(fake.changes().len(), changes);
    assert_eq!(publish(&d).await, port);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(port));
    // A MagicDNS rename: serve keeps its entry under the old name, so the new one gets no answer. Phones are not told an address that does not
    // answer; restoring publishes under the new name, beside the old entry the CLI cannot take off, and then they hear of it.
    let seq = d.mobile.addrs.borrow().seq;
    let old = fake.serve.lock().clone();
    *fake.status.lock() = tailscale::fake::READY.replace("desk.", "newname.");
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((told["serve"].as_str(), told["origin"].is_null()), (Some("renamed"), true), "{told}");
    assert_eq!(*fake.serve.lock(), old, "nothing changed by looking");
    let (tx, mut replies) = app_client(&d, 103);
    d.presence.inject(|_| Ok(()));
    let told = ask_app(&d, &tx, &mut replies, 103, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!((told["result"]["serve"].as_str(), told["result"]["origin"].as_str()), (Some("ours"), Some("newname.tail1234.ts.net:8443")), "{told}");
    assert!(fake.serve.lock().contains("newname.tail1234.ts.net:8443") && *fake.serve.lock() != old, "{}", fake.serve.lock());
    assert!(fake.serve.lock().contains("desk.tail1234.ts.net:8443"), "the old entry stays: `off` acts on the name of now");
    assert!(d.mobile.addrs.borrow().seq > seq, "phones hear of it");
    // Turning off then takes the new one and cannot take the old. Kelpie still knows that entry for its own, says so, and does not call it someone else's.
    let off = ask_app(&d, &tx, &mut replies, 103, "mobile.set_tailscale", json!({"on": false})).await;
    assert_eq!(off["error"]["message"].as_str(), Some(tailscale::NOT_REMOVED), "{off}");
    assert_eq!(d.mobile.config.lock().tailscale_port, Some(port), "not forgotten while an entry of ours is there");
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], true);
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!(told["serve"], "left_behind", "{told}");
    assert!(fake.serve.lock().contains("desk.tail1234.ts.net:8443"));
    // It may be turned on again, with the entry it knows beside the new one.
    d.presence.inject(|_| Ok(()));
    let again = ask_app(&d, &tx, &mut replies, 103, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(again["result"]["serve"], "ours", "{again}");
}

#[tokio::test]
async fn turning_phone_access_off_ends_the_mode_and_the_plain_token_cannot_bring_it_back() {
    for method in ["mobile.disable", "mobile.revoke_all"] {
        let mut network = NetworkRig::new().await;
        let fake = Arc::new(tailscale::fake::Fake::ready());
        on_tailscale(&mut network, &fake).await;
        let d = network.rig.daemon.clone();
        let port = publish(&d).await;
        d.set_client_role(95, &crate::auth::Role::User);
        let (tx, _replies) = crate::session::client_channel();
        assert!(d.dispatch(95, &tx, &json!(1), method, json!({})).unwrap().is_some());
        // The fake records the call before it takes the entry off: wait for the entry itself.
        for _ in 0..500 {
            if *fake.serve.lock() == "{}" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*fake.serve.lock(), "{}", "{method}: the entry goes");
        assert!(!d.mobile.config.lock().tailscale, "{method}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "{method}: nothing listens");
        // On again, as anyone with the user token can: nothing is published, nothing listens for serve.
        let changes = fake.changes().len();
        enable(d.clone(), json!({})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(fake.changes().len(), changes, "{method}");
        assert_eq!(d.mobile.loopback_port(), None, "{method}");
        assert_eq!(d.mobile.tailscale_origin(), None, "{method}");
    }
}

#[tokio::test]
async fn a_daemon_that_starts_again_looks_and_never_publishes_by_itself() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let changes = fake.changes();
    let until_origin = |d: Arc<Daemon>, want: bool| async move {
        for _ in 0..500 {
            if d.mobile.tailscale_origin().is_some() == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the origin did not come to {want}");
    };
    // Same port, same origin: the entry a crash left behind is ours and carries on.
    d.mobile.running.lock().as_mut().unwrap().ts_origin = None;
    network.restart().await;
    until_origin(d.clone(), true).await;
    assert_eq!(d.mobile.loopback_port(), Some(port));
    assert_eq!(fake.changes(), changes, "nothing was published");
    // Someone else has that port now: our entry would lead to them, so it goes.
    d.mobile.stop_loopback();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let held = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    network.restart().await;
    for _ in 0..500 {
        if *fake.serve.lock() == "{}" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*fake.serve.lock(), "{}");
    assert_eq!(d.mobile.loopback_port(), None);
    assert_eq!(d.mobile.tailscale_origin(), None);
    // Turning it on again takes another port.
    let other = publish(&d).await;
    assert_ne!(other, port);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(other));
    drop(held);
}

#[tokio::test]
async fn a_page_through_serve_pairs_as_a_secure_origin_and_is_held_to_the_limits_of_an_address() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let page = format!("Origin: https://{ORIGIN}\r\nX-Forwarded-For: 100.101.102.103\r\n");
    let code = |d: &Daemon| kelpie_link::QrPayload::decode(d.mobile.pair_start(false).unwrap()["url"].as_str().unwrap().split("#p=").nth(1).unwrap()).unwrap().psk;
    let keys = kelpie_link::Keypair::generate().unwrap();
    let mut phone = through_serve(&d, port, keys.clone(), &page).await;
    start_pairing(&mut phone, &code(&d), "Pixel").await.expect("the desktop replies");
    let shown = phone.session.as_ref().unwrap().pair_code();
    let id = pending_request(&d).await;
    assert_eq!(d.mobile.status(true)["pending"][0]["address"], "100.101.102.103", "who it is, not this machine");
    d.mobile.approve(&json!({"id": id, "allow": true, "code": shown, "permission": "write"})).unwrap();
    let paired = phone_recv(&mut phone).await.unwrap();
    let device = paired["device"]["id"].as_str().unwrap().to_string();
    let record = d.mobile.config.lock().devices.iter().find(|x| x.id == device).cloned().unwrap();
    assert!(record.secure_origin && !record.secure_mac.is_empty());
    assert!(store::verify(&record, &d.mobile.mac_key(false).unwrap().unwrap()));
    assert_eq!(d.mobile.status(true)["devices"].as_array().unwrap().iter().find(|x| x["id"] == device.as_str()).unwrap()["secure_origin"], true);
    // It may type here.
    let mut again = through_serve(&d, port, keys, &page).await;
    again.reconnect().await.expect("a paired key");
    phone_send(&mut again, json!({"caps": ["ack", "hb"]})).await.unwrap();
    let hello = phone_recv(&mut again).await.unwrap();
    assert_eq!((hello["device"]["can_write"].as_bool(), hello["device"]["capped"].as_bool()), (Some(true), Some(false)), "{hello}");
    // Paired from a plain page it would not be a secure origin.
    let keys = kelpie_link::Keypair::generate().unwrap();
    let mut plain = network.socket_as(keys, true).await;
    start_pairing(&mut plain, &pairing_code_plain(&d), "Plain").await.expect("the desktop replies");
    let shown = plain.session.as_ref().unwrap().pair_code();
    let id = pending_request(&d).await;
    d.mobile.approve(&json!({"id": id, "allow": true, "code": shown})).unwrap();
    let device = phone_recv(&mut plain).await.unwrap()["device"]["id"].as_str().unwrap().to_string();
    assert!(!d.mobile.config.lock().devices.iter().find(|x| x.id == device).unwrap().secure_origin);

    // What fails is counted against who sent it; with no word of who that was, against all of serve at once; and never against no one.
    let failures = |d: &Daemon, ip: &str| d.mobile.failures.lock().get(&ip.parse::<IpAddr>().unwrap()).map_or(0, VecDeque::len);
    for (headers, counted) in [("X-Forwarded-For: 100.64.9.9\r\n", "100.64.9.9"), ("", "0.0.0.0"), ("X-Forwarded-For: 127.0.0.1\r\n", "0.0.0.0")] {
        let before = failures(&d, counted);
        let mut stranger = through_serve(&d, port, kelpie_link::Keypair::generate().unwrap(), headers).await;
        assert!(stranger.reconnect().await.is_none());
        assert_eq!(stranger.closed, Some(NOT_PAIRED));
        assert_eq!(failures(&d, counted), before + 1, "{headers:?}");
    }
    // The header means nothing on any other listener.
    {
        use tokio::io::AsyncWriteExt;
        let mut tcp = network.http().await;
        tcp.write_all(format!("GET /link HTTP/1.1\r\nHost: {}\r\nX-Forwarded-For: 100.64.8.8\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", network.addr).as_bytes()).await.unwrap();
        assert!(http_head(&mut tcp).await.starts_with("HTTP/1.1 101"));
        let mut stranger = TestPhone { tcp, session: None, keys: kelpie_link::Keypair::generate().unwrap(), desktop: d.mobile.link_key().unwrap().public, closed: None };
        assert!(stranger.reconnect().await.is_none());
        assert_eq!(failures(&d, "100.64.8.8"), 0);
    }
    // Another site's page gets no socket, whichever way it comes.
    {
        use tokio::io::AsyncWriteExt;
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        tcp.write_all(format!("GET /link HTTP/1.1\r\nHost: {ORIGIN}\r\nOrigin: https://evil.example\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
        assert!(http_head(&mut tcp).await.starts_with("HTTP/1.1 403"));
    }
}

/// Whether a hold of the fake was reached in good time.
async fn hold_reached(reached: &std::sync::mpsc::Receiver<()>) -> bool {
    for _ in 0..1000 {
        if reached.try_recv().is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// Starts turning the mode on, as the verified app with the person agreeing, and stops it inside `serve --bg`. The sender lets it go on.
async fn turn_on_held_at_publish(d: &Arc<Daemon>, fake: &tailscale::fake::Fake, tx: &ClientTx, client: u64, what: &str) -> std::sync::mpsc::Sender<()> {
    d.presence.inject(|_| Ok(()));
    let (reached_tx, reached) = std::sync::mpsc::channel();
    let (go, held) = std::sync::mpsc::channel();
    *fake.publish_holds.lock() = Some((reached_tx, held));
    assert_eq!(d.dispatch(client, tx, &json!("on"), "mobile.set_tailscale", json!({"on": true})).unwrap(), None);
    assert!(hold_reached(&reached).await, "{what}: the race needs the publish under way");
    go
}

/// Whatever takes access away while `serve --bg` is under way wins: the mode does not come on, the entry goes, and turning phone access
/// on again with the plain token brings nothing back.
#[tokio::test]
async fn what_takes_access_away_wins_over_a_turn_on_under_way() {
    for method in ["mobile.revoke_all", "mobile.disable", "mobile.reset", "mobile.set_tailscale"] {
        let mut network = NetworkRig::new().await;
        let fake = Arc::new(tailscale::fake::Fake::ready());
        on_tailscale(&mut network, &fake).await;
        let d = network.rig.daemon.clone();
        let (tx, mut replies) = app_client(&d, 96);
        let go = turn_on_held_at_publish(&d, &fake, &tx, 96, method).await;
        // While the CLI is publishing, as the person would press it.
        let answered = d.dispatch(96, &tx, &json!("away"), method, json!({"on": false})).unwrap();
        let mut told = Vec::new();
        // A reset has a verification of its own: only once that has passed has it taken anything away.
        if method == "mobile.reset" {
            told.push(later_reply(&mut replies).await);
            assert_eq!((&told[0]["id"], &told[0]["result"]), (&json!("away"), &json!(true)), "{method}: {told:?}");
        }
        // Turning the mode off is only started by the call: the race is lost or won by what has taken effect when the publish comes back.
        for _ in 0..1000 {
            if d.mobile.tailscale_ended.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(d.mobile.tailscale_ended.load(Ordering::SeqCst) > 0, "{method}: it has taken access away by now");
        go.send(()).unwrap();
        told.push(later_reply(&mut replies).await);
        if answered.is_none() && method != "mobile.reset" {
            told.push(later_reply(&mut replies).await);
        }
        let on = told.iter().find(|r| r["id"] == "on").expect("the turn-on is answered");
        assert_eq!(on["error"]["message"].as_str(), Some(tailscale::ENDED_MEANWHILE), "{method}: it says it did not happen: {on}");
        for _ in 0..500 {
            if *fake.serve.lock() == "{}" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!d.mobile.config.lock().tailscale, "{method}: the mode is off");
        assert_eq!(*fake.serve.lock(), "{}", "{method}: the entry is gone");
        assert_eq!(d.mobile.loopback_port(), None, "{method}: nothing listens for serve");
        let published = fake.changes().iter().filter(|c| c.starts_with("serve --bg")).count();
        assert_eq!(published, 1, "{method}");
        network.restart().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(d.mobile.tailscale_origin(), None, "{method}: the plain token brings nothing back");
        assert_eq!(fake.changes().iter().filter(|c| c.starts_with("serve --bg")).count(), published, "{method}");
    }
}

/// The same race, not steered: the publish is let go and access is taken away with no wait, so the turn-on may finish first or not. Either reply is fair; the end is one.
#[tokio::test]
async fn what_takes_access_away_ends_the_same_whichever_way_the_race_falls() {
    for method in ["mobile.revoke_all", "mobile.disable", "mobile.reset", "mobile.set_tailscale"] {
        let mut network = NetworkRig::new().await;
        let fake = Arc::new(tailscale::fake::Fake::ready());
        on_tailscale(&mut network, &fake).await;
        let d = network.rig.daemon.clone();
        let (tx, mut replies) = app_client(&d, 96);
        let go = turn_on_held_at_publish(&d, &fake, &tx, 96, method).await;
        go.send(()).unwrap();
        let answered = d.dispatch(96, &tx, &json!("away"), method, json!({"on": false})).unwrap();
        for _ in 0..(if answered.is_some() { 1 } else { 2 }) {
            later_reply(&mut replies).await;
        }
        for _ in 0..500 {
            if *fake.serve.lock() == "{}" && d.mobile.loopback_port().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!d.mobile.config.lock().tailscale, "{method}: the mode is off");
        assert_eq!(*fake.serve.lock(), "{}", "{method}: the entry is gone");
        assert_eq!(d.mobile.loopback_port(), None, "{method}: nothing listens for serve");
        assert_eq!(d.mobile.tailscale_origin(), None, "{method}: no address is handed out");
    }
}

/// A turn-on that lost, and whose entry would not go, does not say that Tailscale publishes nothing.
#[tokio::test]
async fn a_turn_on_that_lost_says_so_when_its_entry_could_not_be_removed() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 107);
    let go = turn_on_held_at_publish(&d, &fake, &tx, 107, "turning on").await;
    *fake.off_fails.lock() = true;
    assert!(d.dispatch(107, &tx, &json!("away"), "mobile.disable", json!({})).unwrap().is_some());
    go.send(()).unwrap();
    let on = later_reply(&mut replies).await;
    assert_eq!(on["error"]["message"].as_str(), Some(tailscale::NOT_REMOVED), "{on}");
    assert_ne!(*fake.serve.lock(), "{}", "as it says");
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], true);
}

/// A look at Tailscale that began with the mode on can come back in the middle of turning it off and on again, having read the port free. It holds no lock against
/// that turn-on, so what it read does not count: Kelpie goes on knowing its entry, and the entry being written stays to account for.
#[tokio::test]
async fn a_slow_look_at_tailscale_does_not_make_a_turn_on_forget_its_port() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    publish(&d).await;
    let (reached_tx, reached) = std::sync::mpsc::channel();
    let (let_look_go, look_held) = std::sync::mpsc::channel();
    *fake.look_holds.lock() = Some((reached_tx, look_held));
    let looking = tokio::spawn(tailscale::status(d.clone()));
    assert!(hold_reached(&reached).await, "the look is under way");
    let (tx, mut replies) = app_client(&d, 108);
    assert_eq!(d.dispatch(108, &tx, &json!("off"), "mobile.set_tailscale", json!({"on": false})).unwrap(), None);
    for _ in 0..500 {
        if d.mobile.config.lock().tailscale_port.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*fake.serve.lock(), "{}", "turned off");
    assert_eq!(d.mobile.config.lock().tailscale_port, None, "and forgotten");
    let go = turn_on_held_at_publish(&d, &fake, &tx, 108, "turning on again").await;
    let port = d.mobile.config.lock().tailscale_port.expect("known from before the entry is written");
    let_look_go.send(()).unwrap();
    looking.await.unwrap().unwrap();
    assert_eq!(d.mobile.config.lock().tailscale_port, Some(port), "the look forgets nothing");
    assert!(store::load(&d.mobile.dir).store.tailscale_remove, "and leaves the entry being written to account for");
    go.send(()).unwrap();
    let mut told = vec![later_reply(&mut replies).await, later_reply(&mut replies).await];
    told.retain(|r| r["id"] == "on");
    assert_eq!(told[0]["result"]["serve"], "ours", "{told:?}");
    let c = d.mobile.config.lock();
    assert!(c.tailscale && !c.tailscale_remove);
    assert_eq!(c.tailscale_port, Some(port));
}

/// A listener still being reopened when the mode goes off finds that out, and does not come up behind it: nothing would stop it.
#[tokio::test]
async fn a_listener_being_reopened_stays_closed_once_the_mode_is_off() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    d.mobile.stop_loopback();
    // Someone holds the port for now, so that reopening goes on trying for it.
    let mut held = None;
    for _ in 0..200 {
        held = std::net::TcpListener::bind(("127.0.0.1", port)).ok();
        if held.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(held.is_some(), "the stopped listener lets go of its port");
    let resuming = tokio::spawn(tailscale::resume(d.clone()));
    tokio::time::sleep(Duration::from_millis(150)).await;
    tailscale::turn_off(d.clone()).await.unwrap();
    drop(held);
    resuming.await.unwrap();
    assert_eq!(d.mobile.loopback_port(), None);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "nothing listens");
}

/// A look that read the mode as on can reach this after it went off, and turning off has already cleared the origin: none is set again.
#[tokio::test]
async fn no_origin_is_set_with_the_mode_off() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    assert!(!d.mobile.set_tailscale_origin(Some(ORIGIN.to_string())), "nothing changed");
    assert_eq!(d.mobile.tailscale_origin(), None);
    assert_eq!(d.mobile.pair_start(false).unwrap()["tailscale"], false);
}

/// A phone that came through serve is told it was removed like any other, inside its session, and the entry goes.
#[tokio::test]
async fn a_phone_connected_through_serve_hears_the_kill_switch() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let mut phone = through_serve(&d, port, network.rig.phone.clone(), "X-Forwarded-For: 100.101.102.103\r\n").await;
    phone.reconnect().await.expect("a paired key");
    phone_send(&mut phone, json!({"caps": ["ack", "hb"]})).await.unwrap();
    assert_eq!(phone_recv(&mut phone).await.unwrap()["type"], "hello");
    let (tx, _rx) = crate::session::client_channel();
    d.dispatch(1, &tx, &json!(1), "mobile.revoke_all", json!({})).unwrap();
    told_revoked(&mut phone).await;
    for _ in 0..500 {
        if *fake.serve.lock() == "{}" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*fake.serve.lock(), "{}", "the entry is gone");
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "nothing listens");
}

/// The same for a kill switch pressed while the person is at the prompt: passing it afterwards publishes nothing.
#[tokio::test]
async fn the_kill_switch_during_the_prompt_leaves_nothing_to_publish_even_if_access_is_back_on() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 97);
    let (go, said) = held_prompt(&d, Ok(()));
    assert_eq!(d.dispatch(97, &tx, &json!("on"), "mobile.set_tailscale", json!({"on": true})).unwrap(), None);
    for _ in 0..1000 {
        if !said.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!said.lock().is_empty(), "the prompt came up");
    d.dispatch(97, &tx, &json!("kill"), "mobile.revoke_all", json!({})).unwrap();
    network.restart().await;
    go.send(()).unwrap();
    let on = later_reply(&mut replies).await;
    assert!(on["error"].is_object(), "{on}");
    assert!(!d.mobile.config.lock().tailscale);
    assert!(fake.changes().iter().all(|c| !c.starts_with("serve --bg")), "{:?}", fake.changes());
    assert_eq!(d.mobile.tailscale_origin(), None);
}

/// An entry Tailscale would not remove is said so, is kept in mind through a restart, and goes the next time Tailscale is looked at.
#[tokio::test]
async fn an_entry_that_could_not_be_removed_is_shown_and_goes_when_tailscale_answers() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let (tx, mut replies) = app_client(&d, 98);
    *fake.off_fails.lock() = true;
    let off = ask_app(&d, &tx, &mut replies, 98, "mobile.set_tailscale", json!({"on": false})).await;
    assert_eq!(off["error"]["message"].as_str(), Some(tailscale::NOT_REMOVED), "{off}");
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "access has ended all the same");
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], true);
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((told["on"].as_bool(), told["serve"].as_str()), (Some(false), Some("left_behind")), "{told}");
    // Tailscale lets it go now: the next look does it, with no one pressing anything.
    *fake.off_fails.lock() = false;
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!(told["serve"], "off", "{told}");
    assert_eq!(*fake.serve.lock(), "{}");
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], false);
    assert_eq!(d.mobile.config.lock().tailscale_port, None, "forgotten: what is made on that port later is someone else's");
    *fake.serve.lock() = tailscale::fake::Fake::entry(port);
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["serve"], "taken");
    no_prompt_expected(&d);
    let refused = ask_app(&d, &tx, &mut replies, 98, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(refused["error"]["message"].as_str(), Some(tailscale::PORT_TAKEN), "{refused}");
}

/// The same when phone access goes off with Tailscale down: nothing to show it at that moment, so it is kept, also on disk.
#[tokio::test]
async fn turning_phone_access_off_with_tailscale_down_removes_the_entry_later() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    publish(&d).await;
    *fake.serve_down.lock() = true;
    d.set_client_role(99, &crate::auth::Role::User);
    let (tx, _replies) = crate::session::client_channel();
    assert!(d.dispatch(99, &tx, &json!(1), "mobile.disable", json!({})).unwrap().is_some());
    for _ in 0..200 {
        if d.mobile.audit_of(50, None)["entries"].as_array().unwrap().iter().any(|e| e["summary"].as_str().is_some_and(|s| s.contains("could not be removed"))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], true, "shown");
    assert!(store::load(&d.mobile.dir).store.tailscale_remove, "and kept through a restart");
    assert_ne!(*fake.serve.lock(), "{}");
    // Tailscale is back. Asking with phone access still off is enough, and starts no timer of its own. The window hears of it: it is what clears its banner.
    *fake.serve_down.lock() = false;
    let (tx, mut events) = crate::session::client_channel();
    d.register_client(105, tx);
    d.set_client_role(105, &crate::auth::Role::App);
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["serve"], "off");
    assert_eq!(*fake.serve.lock(), "{}");
    assert!(!store::load(&d.mobile.dir).store.tailscale_remove);
    let mut told = false;
    while let Ok(o) = events.try_recv() {
        told |= String::from_utf8_lossy(&o.data).contains("mobile.updated");
    }
    assert!(told, "the window is told");
    // Looking again changes nothing, and says nothing.
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["serve"], "off");
    let mut again = false;
    while let Ok(o) = events.try_recv() {
        again |= String::from_utf8_lossy(&o.data).contains("mobile.updated");
    }
    assert!(!again, "no event loop with a window that refetches on it");
}

#[tokio::test]
async fn a_daemon_or_phone_access_starting_again_removes_what_was_left() {
    for how in ["the daemon starting", "phone access turned on"] {
        let mut network = NetworkRig::new().await;
        let fake = Arc::new(tailscale::fake::Fake::ready());
        on_tailscale(&mut network, &fake).await;
        let d = network.rig.daemon.clone();
        publish(&d).await;
        // With phone access off and nothing asked to remove it yet, as after Tailscale would not.
        d.mobile.disable();
        assert!(d.mobile.config.lock().tailscale_remove);
        assert_ne!(*fake.serve.lock(), "{}");
        if how == "the daemon starting" {
            autostart(d.clone()).await;
        } else {
            network.restart().await;
        }
        for _ in 0..500 {
            if *fake.serve.lock() == "{}" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*fake.serve.lock(), "{}", "{how}");
        assert!(fake.changes().iter().filter(|c| c.starts_with("serve --bg")).count() == 1, "{how}: and nothing was published again");
    }
}

/// A daemon that dies between writing the entry and finishing the turn-on finds it at its next start.
#[tokio::test]
async fn a_turn_on_that_never_finishes_leaves_word_on_disk_of_what_it_wrote() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 106);
    d.presence.inject(|_| Ok(()));
    let (reached_tx, reached) = std::sync::mpsc::channel();
    let (go, held) = std::sync::mpsc::channel();
    *fake.publish_holds.lock() = Some((reached_tx, held));
    assert_eq!(d.dispatch(106, &tx, &json!("on"), "mobile.set_tailscale", json!({"on": true})).unwrap(), None);
    for _ in 0..1000 {
        if reached.try_recv().is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let on_disk = store::load(&d.mobile.dir).store;
    assert!(on_disk.tailscale_remove && on_disk.tailscale_port.is_some(), "as a daemon starting now would find it");
    assert!(!on_disk.tailscale);
    go.send(()).unwrap();
    assert_eq!(later_reply(&mut replies).await["result"]["serve"], "ours");
    let on_disk = store::load(&d.mobile.dir).store;
    assert!(!on_disk.tailscale_remove && on_disk.tailscale, "finished: nothing is to go");
}

/// Our own listener holding the port is no port taken: a start that loses the race for it leaves the entry alone.
#[tokio::test]
async fn a_resume_that_finds_our_own_listener_on_the_port_leaves_the_entry_alone() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let changes = fake.changes();
    // Two starts at once, with the listener of the first up by the time the second has failed to bind.
    tailscale::after_failed_bind(&d).await;
    assert_eq!(fake.changes(), changes);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(port));
}

/// Turning off right behind a turn-on leaves no address for phones to be told, even when the entry could not be removed.
#[tokio::test]
async fn turning_off_right_after_turning_on_leaves_no_origin() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    publish(&d).await;
    let (tx, mut replies) = app_client(&d, 107);
    *fake.off_fails.lock() = true;
    let off = ask_app(&d, &tx, &mut replies, 107, "mobile.set_tailscale", json!({"on": false})).await;
    assert!(off["error"].is_object(), "{off}");
    assert_eq!(d.mobile.tailscale_origin(), None);
    assert_eq!(d.mobile.running_url().unwrap(), format!("http://{}/", network.addr));
}

#[tokio::test]
async fn a_reset_ends_the_mode_and_removes_the_entry() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let (tx, mut replies) = app_client(&d, 100);
    d.presence.inject(|_| Ok(()));
    assert_eq!(ask_app(&d, &tx, &mut replies, 100, "mobile.reset", json!({})).await["result"], true);
    for _ in 0..500 {
        if *fake.serve.lock() == "{}" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*fake.serve.lock(), "{}");
    assert!(!d.mobile.config.lock().tailscale);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err());
}

/// From a store that could not be read, which keeps phone access off: a reset removes the entry that store's port names.
#[tokio::test]
async fn a_reset_of_a_store_that_could_not_be_read_removes_our_entry() {
    let dir = std::env::temp_dir().join(format!("kelpie-broken-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(store::FILE), br#"{"version":99,"enabled":true,"tailscale":true,"tailscale_port":5000}"#).unwrap();
    let d = Daemon::with_secrets(dir, PathBuf::from("kelpied"), crate::notify::Memory::new());
    let fake = Arc::new(tailscale::fake::Fake::ready());
    *fake.serve.lock() = tailscale::fake::Fake::entry(5000);
    *d.mobile.tailscale_cli.lock() = fake.clone();
    d.mobile.reset();
    tailscale::remove_after_off(&d);
    for _ in 0..500 {
        if *fake.serve.lock() == "{}" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(*fake.serve.lock(), "{}");
}

/// Whatever happens while turning on, the entry stays one Kelpie can tell for its own.
#[tokio::test]
async fn a_turn_on_gets_past_a_slow_answer_and_says_so_when_there_is_none() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 111);
    d.presence.inject(|_| Ok(()));
    // No answer at all: it says that, and not to update Tailscale or look at the tailnet's settings.
    *fake.reads_time_out.lock() = 2;
    let on = ask_app(&d, &tx, &mut replies, 111, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(on["error"]["message"].as_str(), Some(tailscale::NO_ANSWER), "{on}");
    assert_eq!(*fake.serve.lock(), "{}");
    assert!(!d.mobile.config.lock().tailscale);
    // One slow call at each step: it is published all the same.
    d.presence.inject(|_| Ok(()));
    *fake.reads_time_out.lock() = 1;
    let on = ask_app(&d, &tx, &mut replies, 111, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(on["result"]["origin"], ORIGIN, "{on}");
    assert_eq!(on["result"]["serve"], "ours");
}

#[tokio::test]
async fn no_answer_in_time_takes_nothing_from_a_phone_and_is_looked_at_again() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    publish(&d).await;
    // Both calls of a look run out of their time: the origin stays, and it is said as what it is.
    *fake.reads_time_out.lock() = 2;
    let said = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((said["state"].as_str(), said["origin"].as_str()), (Some("no_answer"), Some(ORIGIN)), "{said}");
    assert_eq!(d.mobile.tailscale_origin().as_deref(), Some(ORIGIN));
    *fake.serve_reads_time_out.lock() = 2;
    let said = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((said["state"].as_str(), said["serve"].as_str()), (Some("ready"), Some("no_answer")), "{said}");
    assert_eq!(d.mobile.tailscale_origin().as_deref(), Some(ORIGIN));
    // A Tailscale that says it is stopped is another matter.
    *fake.status.lock() = r#"{"BackendState":"Stopped"}"#.into();
    tailscale::status(d.clone()).await.unwrap();
    assert_eq!(d.mobile.tailscale_origin(), None);
    *fake.status.lock() = tailscale::fake::READY.into();
    // A start with no answer: with no window to ask, it looks again by itself.
    d.mobile.set_tailscale_origin(None);
    *fake.reads_time_out.lock() = 2;
    tailscale::resume(d.clone()).await;
    assert_eq!(d.mobile.tailscale_origin(), None, "not yet");
    let mut waited = 0;
    while d.mobile.tailscale_origin().is_none() && waited < 100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        waited += 1;
    }
    assert_eq!(d.mobile.tailscale_origin().as_deref(), Some(ORIGIN));
}

#[tokio::test]
async fn kelpie_never_loses_track_of_its_own_entry() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let (tx, mut replies) = app_client(&d, 101);
    d.presence.inject(|_| Ok(()));
    // `serve --bg` runs out of its time, having written the entry: it is removed, not left behind for good.
    *fake.publish_times_out.lock() = true;
    let on = ask_app(&d, &tx, &mut replies, 101, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(on["error"]["message"].as_str(), Some(tailscale::NO_ANSWER), "{on}");
    assert_eq!(*fake.serve.lock(), "{}", "what the command left is ours and goes");
    assert_eq!(d.mobile.loopback_port(), None);
    *fake.publish_times_out.lock() = false;
    let port = publish(&d).await;
    // The port it remembers is held by someone, and Tailscale then stops answering: the store goes on naming the entry that is there.
    let off = ask_app(&d, &tx, &mut replies, 101, "mobile.set_tailscale", json!({"on": false})).await;
    assert_eq!(off["result"]["serve"], "off");
    d.mobile.config.lock().tailscale_port = Some(port);
    *fake.serve.lock() = tailscale::fake::Fake::entry(port);
    let held = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let asked_at = tailscale::check_can_turn_on(&d).await.unwrap();
    *fake.status.lock() = r#"{"BackendState":"Stopped"}"#.into();
    let failed = tailscale::turn_on(d.clone(), asked_at).await.unwrap_err().to_string();
    assert_eq!(failed, tailscale::NOT_READY);
    assert_eq!(d.mobile.config.lock().tailscale_port, Some(port), "not the other port it listened on for a moment");
    assert_eq!(d.mobile.loopback_port(), None);
    *fake.status.lock() = tailscale::fake::READY.into();
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["serve"], "left_behind", "still known for ours");
    drop(held);
}

/// Only a port someone else took removes the entry at a start: overlapping starts of the server do not.
#[tokio::test]
async fn resuming_with_no_server_to_listen_for_leaves_the_entry_alone() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let changes = fake.changes();
    if let Some(r) = d.mobile.running.lock().take() {
        r.listeners.stop_all();
        r.stop.cancel();
    }
    tailscale::resume(d.clone()).await;
    assert_eq!(fake.changes(), changes);
    assert_eq!(*fake.serve.lock(), tailscale::fake::Fake::entry(port));
}

/// After a rename with the old port held by someone, Restore would put a second entry on a second port, which nothing could tell for ours: it refuses, and leaves
/// things as they were rather than an entry nobody owns.
#[tokio::test]
async fn restoring_after_a_rename_never_makes_two_entries_on_two_ports() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    d.mobile.stop_loopback();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let held = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    *fake.status.lock() = tailscale::fake::READY.replace("desk.", "newname.");
    let before = fake.serve.lock().clone();
    let (tx, mut replies) = app_client(&d, 104);
    d.presence.inject(|_| Ok(()));
    let told = ask_app(&d, &tx, &mut replies, 104, "mobile.set_tailscale", json!({"on": true})).await;
    assert_eq!(told["error"]["message"].as_str(), Some(tailscale::NOT_PUBLISHED), "{told}");
    assert_eq!(*fake.serve.lock(), before, "nothing was added");
    assert_eq!(d.mobile.config.lock().tailscale_port, Some(port), "the entry that is there stays the one it knows");
    assert_eq!(tailscale::status(d.clone()).await.unwrap()["serve"], "renamed");
    drop(held);
}

/// The mode's listener does not depend on the address of this network: a laptop away from home is what the mode is for.
#[tokio::test]
async fn with_the_mode_on_no_listener_here_does_not_stop_the_one_for_tailscale() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = held.local_addr().unwrap().port();
    let on = enable(d.clone(), json!({"ip": "127.0.0.1", "port": busy})).await.expect("it starts");
    assert!(on["running"].as_bool().unwrap() && on["addresses"].as_array().unwrap().is_empty(), "{on}");
    assert!(on["error"].as_str().is_some_and(|e| e.contains("listen on")), "the person is told: {on}");
    for _ in 0..500 {
        if d.mobile.tailscale_origin().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(d.mobile.loopback_port(), Some(port));
    assert_eq!(d.mobile.running_url().unwrap(), format!("https://{ORIGIN}/"));
    assert!(d.mobile.pair_start(false).unwrap()["url"].as_str().unwrap().starts_with(&format!("https://{ORIGIN}/#p=")));
    assert!(d.mobile.pair_start(true).is_err(), "no code for an address nothing listens on");
    // With the mode off it is the error it always was.
    let (tx, mut replies) = app_client(&d, 102);
    ask_app(&d, &tx, &mut replies, 102, "mobile.set_tailscale", json!({"on": false})).await;
    assert!(enable(d.clone(), json!({"ip": "127.0.0.1", "port": busy})).await.is_err());
    drop(held);
}

/// Each reason for no listener behind our entry is told apart: only one of them leads phones to someone else.
#[tokio::test]
async fn no_listener_behind_our_entry_says_why() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    // Phone access did not start: nobody took anything, and the entry is there.
    if let Some(r) = d.mobile.running.lock().take() {
        r.listeners.stop_all();
        r.stop.cancel();
    }
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!((told["serve"].as_str(), told["origin"].is_null()), (Some("not_listening"), true), "{told}");
    // Someone took the port and Tailscale would not let the entry go: the one case to warn of.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let held = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    *fake.off_fails.lock() = true;
    network.restart().await;
    let mut told = Value::Null;
    for _ in 0..500 {
        told = tailscale::status(d.clone()).await.unwrap();
        if told["serve"] == "port_busy" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((told["serve"].as_str(), told["origin"].is_null()), (Some("port_busy"), true), "{told}");
    assert_eq!(d.mobile.status(true)["tailscale"]["to_remove"], true);
    // Tailscale lets go: the entry is removed, and Settings offers to publish again.
    *fake.off_fails.lock() = false;
    let told = tailscale::status(d.clone()).await.unwrap();
    assert_eq!(told["serve"], "missing", "{told}");
    assert_eq!(*fake.serve.lock(), "{}");
    drop(held);
}

/// A program on this machine can name any address through the loopback port. That gets it no session: all it can do is fill the bucket of the address it names
/// for a while, and how fast it can try is bounded whatever it names.
#[tokio::test]
async fn a_made_up_address_through_the_loopback_port_buys_a_lockout_and_no_session() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    let d = network.rig.daemon.clone();
    let port = publish(&d).await;
    let phone_at = "X-Forwarded-For: 100.101.102.103\r\n";
    for _ in 0..PAIR_FAILURES {
        let mut made_up = through_serve(&d, port, kelpie_link::Keypair::generate().unwrap(), phone_at).await;
        assert!(made_up.reconnect().await.is_none(), "a key nobody paired gets nothing, whatever it says");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let failures_at = |d: &Daemon, ip: &str| d.mobile.failures.lock().get(&ip.parse::<IpAddr>().unwrap()).map_or(0, VecDeque::len);
    assert_eq!(failures_at(&d, "100.101.102.103"), PAIR_FAILURES, "counted against the address it named");
    // That address is shut out for now: its own phone too.
    let mut own = through_serve(&d, port, network.rig.phone.clone(), phone_at).await;
    assert!(own.reconnect().await.is_none());
    assert!(d.mobile.pairing_blocked("100.101.102.103".parse().unwrap()));
    // From any other address it gets through, and once the minute is up from that one as well.
    let mut elsewhere = through_serve(&d, port, network.rig.phone.clone(), "X-Forwarded-For: 100.101.102.104\r\n").await;
    elsewhere.reconnect().await.expect("a paired key");
    for t in d.mobile.failures.lock().get_mut(&"100.101.102.103".parse::<IpAddr>().unwrap()).unwrap().iter_mut() {
        *t = Instant::now() - Duration::from_secs(61);
    }
    let mut own = through_serve(&d, port, network.rig.phone.clone(), phone_at).await;
    own.reconnect().await.expect("a lockout ends a minute after its failures stop; a program that keeps failing keeps it going");

    // Spent, the listener's budget stays spent through a flood of made-up addresses, which empties the table of those.
    while d.mobile.serve_upgrade_allowed() {}
    let began = Instant::now();
    for i in 0..(LIMITER_ADDRESSES + 5) {
        d.mobile.upgrade_allowed(IpAddr::from([100, 64, (i / 256) as u8, (i % 256) as u8]));
    }
    let granted = (0..200).filter(|_| d.mobile.serve_upgrade_allowed()).count() as f64;
    // What it earned back in that time, and no fresh budget of 40.
    assert!(granted <= began.elapsed().as_secs_f64() * SERVE_UPGRADES_PER_SECOND + 1.0, "{granted} in {:?}", began.elapsed());
    use tokio::io::AsyncWriteExt;
    let mut refused = false;
    for i in 0..20 {
        while d.mobile.serve_upgrade_allowed() {}
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        tcp.write_all(format!("GET /link HTTP/1.1\r\nHost: {ORIGIN}\r\nX-Forwarded-For: 100.65.0.{i}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).await.unwrap();
        if http_head(&mut tcp).await.starts_with("HTTP/1.1 429") {
            refused = true;
            break;
        }
    }
    assert!(refused, "past the listener's budget a new address changes nothing");
}

/// One address over its own limit spends nothing of what the other phones share: real serve gives a tailnet device one address, so it cannot empty the budget.
#[tokio::test]
async fn an_upgrade_refused_for_its_address_costs_the_others_nothing() {
    let network = NetworkRig::new().await;
    let m = &network.rig.daemon.mobile;
    let peer = |ip: &str| Peer::behind_serve("127.0.0.1:50000".parse().unwrap()).with_headers(&{
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", ip.parse().unwrap());
        h
    }, None);
    let noisy = peer("100.101.102.103");
    let let_in = (0..500).filter(|_| m.upgrade_admitted(&noisy)).count();
    assert!(let_in <= UPGRADE_BURST as usize + 2, "held to its address's limit: {let_in}");
    let spent = (0..100).filter(|_| m.serve_upgrade_allowed()).count();
    assert!(spent as f64 >= SERVE_UPGRADE_BURST - let_in as f64 - 1.0, "the refused ones took nothing: {spent} left after {let_in} let in");
    // And a phone at another address is let in, while the noisy one keeps being refused.
    for _ in 0..50 {
        m.upgrade_admitted(&noisy);
    }
    std::thread::sleep(Duration::from_millis(120));
    assert!(m.upgrade_admitted(&peer("100.101.102.104")), "a token earned back goes to the phone");
}

/// A plain pairing secret while the mode is on.
fn pairing_code_plain(d: &Daemon) -> [u8; 32] {
    let made = d.mobile.pair_start(true).unwrap();
    kelpie_link::QrPayload::decode(made["url"].as_str().unwrap().split("#p=").nth(1).unwrap()).unwrap().psk
}

#[test]
fn the_tailscale_endpoint_is_the_last_to_be_left_out_of_a_qr_code() {
    let long = "a-computer-with-quite-a-long-name.some-tailnet-name-here.ts.net:8443";
    let mut endpoints = vec![kelpie_link::Endpoint::tailscale(long)];
    endpoints.extend((0..100).map(|i| kelpie_link::Endpoint::lan(&format!("[fd7a:115c:a1e0:ab12:4843:cd96:6257:{i:x}]:4817"))));
    for name in ["desk.local".to_string(), "máy tính của tôi 😀".repeat(20)] {
        let (link, qr) = pair_link("https", long, kelpie_link::QrPayload { dpk: [1; 32], psk: [2; 32], endpoints: endpoints.clone(), name }).unwrap();
        let got = kelpie_link::QrPayload::decode(link.split("#p=").nth(1).unwrap()).unwrap();
        assert_eq!(got.endpoints[0], endpoints[0], "it stays");
        assert!(got.endpoints.len() < endpoints.len(), "the others went");
        assert_eq!(qr.error_correction_level(), qrcode::EcLevel::L);
    }
    // Typical pairing link is strictly fewer modules wide with level L than with default level M.
    let (typical, qr_l) = pair_link("https", ORIGIN, kelpie_link::QrPayload { dpk: [1; 32], psk: [2; 32], endpoints: vec![kelpie_link::Endpoint::tailscale(ORIGIN), kelpie_link::Endpoint::lan("192.168.1.5:4817")], name: "desk.local".into() }).unwrap();
    let qr_m = qrcode::QrCode::new(typical.as_bytes()).unwrap();
    assert!(qr_l.width() < qr_m.width(), "L ({}) should be less dense than M ({})", qr_l.width(), qr_m.width());
}

/// The phone's QR decoder is tested on what the encoder this daemon uses really makes (`qr-decode.test.ts`). With
/// `KELPIE_WRITE_QR_FIXTURES` set this writes the file again.
#[test]
fn the_qr_fixtures_are_what_the_encoder_makes() {
    let rows = |text: &str| -> Vec<String> {
        let qr = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let colors = qr.to_colors();
        colors.chunks(qr.width()).map(|row| row.iter().map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' }).collect()).collect()
    };
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/phone/src/qr-fixtures.json");
    if std::env::var_os("KELPIE_WRITE_QR_FIXTURES").is_some() {
        let link = |endpoints: Vec<kelpie_link::Endpoint>| pair_link("https", ORIGIN, kelpie_link::QrPayload { dpk: [1; 32], psk: [2; 32], endpoints, name: "desk.local".into() }).unwrap().0;
        let lan = |n: u8| kelpie_link::Endpoint::lan(&format!("192.168.1.{n}:4817"));
        let texts = [
            "HELLO 12345".to_string(),
            "12345678901234567890".to_string(),
            format!("https://{ORIGIN}/"),
            link(vec![kelpie_link::Endpoint::tailscale(ORIGIN), lan(5)]),
            link(std::iter::once(kelpie_link::Endpoint::tailscale(ORIGIN)).chain((1..24).map(lan)).collect()),
        ];
        let codes: Vec<Value> = texts.iter().map(|t| json!({"text": t, "rows": rows(t)})).collect();
        std::fs::write(&path, serde_json::to_string(&json!({"codes": codes})).unwrap()).unwrap();
    }
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for code in file["codes"].as_array().unwrap() {
        let text = code["text"].as_str().unwrap();
        let want: Vec<String> = code["rows"].as_array().unwrap().iter().map(|r| r.as_str().unwrap().to_string()).collect();
        assert_eq!(rows(text), want, "{text}");
    }
}

// ---------- alerts ----------

fn subscription(endpoint: &str) -> Value {
    let (_, p256dh, auth) = web_push::test_subscription();
    json!({"type": "push_sub", "endpoint": endpoint, "p256dh": p256dh, "auth": auth, "lang": "vi"})
}

const ENDPOINT: &str = "https://fcm.googleapis.com/fcm/send/abc";

fn secret_of(r: &Rig, device: &str) -> Option<String> {
    r.daemon.mobile.secrets.get(&destinations::auth_key(device))
}

#[tokio::test]
async fn a_phone_subscribes_with_read_permission_and_its_secret_never_reaches_the_file() {
    let mut r = rig();
    let facts = r.ask(Permission::Read, json!({"type": "push_info"})).await;
    assert_eq!(facts["type"], "push_info");
    let vapid = facts["vapid"].as_str().unwrap().to_string();
    assert_eq!(facts["subscribed"], false);
    let sub = subscription(ENDPOINT);
    let got = r.ask(Permission::Read, sub.clone()).await;
    assert_eq!((got["type"].as_str(), got["result"].as_str()), (Some("ack"), Some("ok")), "{got}");
    assert_eq!(r.daemon.mobile.destinations.device_ids(), ["phone"]);
    assert!(r.daemon.notifier.active(), "a subscribed device is a destination");
    assert_eq!(secret_of(&r, "phone").as_deref(), sub["auth"].as_str());
    let file = std::fs::read_to_string(store::path(&r.daemon.mobile.dir)).unwrap();
    assert!(file.contains(ENDPOINT) && !file.contains(sub["auth"].as_str().unwrap()));
    let status = r.daemon.mobile.status(true).to_string();
    assert!(status.contains("\"push\":true") && !status.contains(ENDPOINT), "the desktop hears whether, not where");
    let all = json!(["needs_you", "approval", "failed", "done", "automation", "cost"]);
    assert_eq!(r.daemon.mobile.push_facts("phone"), json!({"vapid": vapid, "subscribed": true, "prefs": null, "events": all}));
    let audit = r.daemon.mobile.audit_of(50, None).to_string();
    assert!(audit.contains("push_on") && !audit.contains(ENDPOINT));
}

#[tokio::test]
async fn saying_a_subscription_again_writes_nothing_and_a_new_language_is_taken() {
    let mut r = rig();
    let sub = subscription(ENDPOINT);
    r.ask(Permission::Read, sub.clone()).await;
    let path = store::path(&r.daemon.mobile.dir);
    std::fs::write(&path, b"marker").unwrap();
    r.ask(Permission::Read, sub.clone()).await;
    assert_eq!(std::fs::read(&path).unwrap(), b"marker", "no write");
    let mut en = sub.clone();
    en["lang"] = json!("en");
    r.ask(Permission::Read, en).await;
    assert_ne!(std::fs::read(&path).unwrap(), b"marker");
    assert_eq!(r.daemon.mobile.config.lock().devices[0].push.as_ref().unwrap().lang, "en");
}

#[tokio::test]
async fn what_a_phone_cannot_subscribe_with_is_refused_and_no_refusal_says_the_address_back() {
    let mut r = rig();
    for bad in ["http://fcm.googleapis.com/x", "https://192.168.1.1/admin", "https://169.254.169.254/latest", "https://evil.example/x", "https://fcm.googleapis.com:8443/x", "https://localhost/x", ""] {
        let got = r.ask(Permission::Read, subscription(bad)).await;
        assert_eq!(got["type"], "error", "{bad}");
        assert!(bad.is_empty() || !got.to_string().contains(bad), "{got}");
        assert!(got["code"] == "bad_endpoint" || got["code"] == "bad_request", "{got}");
    }
    let mut keys = subscription(ENDPOINT);
    keys["p256dh"] = json!("AAAA");
    assert_eq!(r.ask(Permission::Read, keys).await["code"], "bad_keys");
    let mut secret = subscription(ENDPOINT);
    secret["auth"] = json!("AAAA");
    assert_eq!(r.ask(Permission::Read, secret).await["code"], "bad_keys");
    assert!(r.daemon.mobile.destinations.device_ids().is_empty());
    assert_eq!(secret_of(&r, "phone"), None);
}

#[tokio::test]
async fn over_plain_http_alerts_are_refused() {
    let mut r = rig();
    r.conn.cap = Permission::Read;
    for req in [json!({"type": "push_info"}), subscription(ENDPOINT), json!({"type": "push_unsub"}), json!({"type": "push_test"})] {
        let got = r.ask(Permission::Read, req.clone()).await;
        assert_eq!(got["code"], "insecure", "{req}");
    }
    assert!(r.daemon.mobile.destinations.device_ids().is_empty());
    assert_eq!(r.daemon.mobile.destinations.vapid_public(false).unwrap(), None, "and no key made for it");
}

#[tokio::test]
async fn settings_hear_when_a_phone_turns_its_alerts_on_or_off() {
    let mut r = rig();
    let (tx, mut events) = crate::session::client_channel();
    r.daemon.set_client_role(77, &crate::auth::Role::App);
    r.daemon.register_client(77, tx);
    let mut updates = || std::iter::from_fn(|| events.try_recv().ok()).filter(|m| String::from_utf8_lossy(&m.data).contains("mobile.updated")).count();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    assert_eq!(updates(), 1, "turned on");
    r.ask(Permission::Read, json!({"type": "push_unsub"})).await;
    assert_eq!(updates(), 1, "turned off");
    r.ask(Permission::Read, json!({"type": "push_unsub"})).await;
    assert_eq!(updates(), 0, "nothing changed, so nothing to hear");
    assert_eq!(r.ask(Permission::Read, subscription("https://example.com/not-a-push-service")).await["code"], "bad_endpoint");
    assert_eq!(updates(), 0, "refused, so nothing changed either");
}

#[tokio::test]
async fn turning_off_on_the_phone_ends_it_with_its_secret() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    let got = r.ask(Permission::Read, json!({"type": "push_unsub"})).await;
    assert_eq!(got["result"], "ok");
    assert!(r.daemon.mobile.destinations.device_ids().is_empty());
    assert!(!r.daemon.notifier.active());
    assert_eq!(secret_of(&r, "phone"), None);
    assert_eq!(r.ask(Permission::Read, json!({"type": "push_unsub"})).await["result"], "noop");
}

#[tokio::test]
async fn a_revoke_ends_alerts_before_it_returns() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.revoke("phone").unwrap();
    assert!(r.daemon.mobile.destinations.device_ids().is_empty(), "no later than the revoke");
    assert!(!r.daemon.notifier.active());
    assert_eq!(secret_of(&r, "phone"), None);
}

#[tokio::test]
async fn the_kill_switch_a_reset_and_expiry_each_end_alerts() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.revoke_all();
    assert!(r.daemon.mobile.destinations.device_ids().is_empty(), "kill switch");
    assert_eq!(secret_of(&r, "phone"), None);

    let mut r = rig();
    r.ask(Permission::Read, json!({"type": "push_info"})).await;
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    let vapid = r.daemon.mobile.destinations.vapid_public(false).unwrap().unwrap();
    r.daemon.mobile.reset();
    assert!(r.daemon.mobile.destinations.device_ids().is_empty(), "reset");
    assert_eq!(secret_of(&r, "phone"), None);
    assert_eq!(r.daemon.mobile.secrets.get(destinations::K_VAPID), None, "its key goes with the others");
    assert_ne!(r.daemon.mobile.destinations.vapid_public(true).unwrap().unwrap(), vapid);

    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.config.lock().devices[0].last_seen = 0;
    r.daemon.mobile.config.lock().devices[0].created_at = 0;
    let events = r.daemon.mobile.expire_dormant(now_millis());
    assert_eq!(events.len(), 1);
    assert!(r.daemon.mobile.destinations.device_ids().is_empty(), "expiry");
    assert_eq!(secret_of(&r, "phone"), None);
}

#[tokio::test]
async fn phone_access_off_stops_alerts_and_keeps_the_subscription_for_when_it_is_back() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.disable();
    assert!(r.daemon.mobile.destinations.device_ids().is_empty(), "off means off");
    assert!(!r.daemon.notifier.active());
    assert!(secret_of(&r, "phone").is_some());
    r.daemon.mobile.config.lock().enabled = true;
    r.daemon.mobile.publish_push();
    assert_eq!(r.daemon.mobile.destinations.device_ids(), ["phone"]);
}

#[tokio::test]
async fn a_late_answer_about_an_old_address_leaves_the_new_subscription_alone() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.push_gone("phone", Some("https://fcm.googleapis.com/fcm/send/old"));
    assert_eq!(r.daemon.mobile.destinations.device_ids(), ["phone"]);
    assert!(secret_of(&r, "phone").is_some());
    r.daemon.mobile.push_gone("phone", Some(ENDPOINT));
    assert!(r.daemon.mobile.destinations.device_ids().is_empty());
}

#[tokio::test]
async fn a_page_names_where_it_is_and_only_where_this_connection_came_from_counts() {
    let r = rig();
    let m = &r.daemon.mobile;
    // A certificate of the person's own is for a name, which is no address the computer lists.
    let here = "https://desk.tail1234.ts.net:4817";
    let subscribe = |origin: &str| {
        let mut sub = subscription(ENDPOINT);
        sub["origin"] = json!(origin);
        sub
    };
    assert!(m.push_subscribe("phone", &subscribe(here), Some(here)).is_ok());
    assert_eq!(m.config.lock().devices[0].push.as_ref().unwrap().origin.as_deref(), Some(here));
    let held = m.config.lock().devices[0].push.clone();
    for (bad, came_from) in [
        ("https://evil.example", Some(here)),
        ("http://desk.tail1234.ts.net:4817", Some(here)),
        ("https://desk.tail1234.ts.net:4818", Some(here)),
        ("https://desk.tail1234.ts.net:4817/", Some(here)),
        ("https://desk.tail1234.ts.net:4817/x", Some(here)),
        (here, None),
        // Even from a connection that says so: what is no origin is no link's start.
        ("https://a@b", Some("https://a@b")),
        ("https://a/b", Some("https://a/b")),
        ("javascript:alert(1)", Some("javascript:alert(1)")),
    ] {
        let Err(refused) = m.push_subscribe("phone", &subscribe(bad), came_from) else { panic!("taken: {bad}") };
        assert_eq!(refused.code, "bad_origin", "{bad}");
        assert!(!refused.message.contains(bad));
    }
    assert_eq!(m.config.lock().devices[0].push, held, "and the one it had stays");
    // A page from before: what it names is nothing, and it is taken as before.
    assert!(m.push_subscribe("phone", &subscription(ENDPOINT), Some(here)).is_ok());
}

#[test]
fn a_connection_keeps_the_origin_it_came_with() {
    let mut headers = HeaderMap::new();
    headers.insert(header::ORIGIN, HeaderValue::from_static("https://desk.tail1234.ts.net:4817"));
    let peer = Peer::direct("100.100.1.2:4817".parse().unwrap(), true).with_headers(&headers, None);
    assert_eq!(peer.origin.as_deref(), Some("https://desk.tail1234.ts.net:4817"));
    assert!(peer.secure_origin);
    assert_eq!(Peer::direct("100.100.1.2:4817".parse().unwrap(), true).with_headers(&HeaderMap::new(), None).origin, None);
}

#[tokio::test]
async fn with_the_tailscale_origin_gone_a_phone_with_none_on_record_waits() {
    let mut network = NetworkRig::new().await;
    let fake = Arc::new(tailscale::fake::Fake::ready());
    on_tailscale(&mut network, &fake).await;
    publish(&network.rig.daemon).await;
    let m = &network.rig.daemon.mobile;
    let origin = format!("https://{ORIGIN}");
    assert_eq!(m.alert_url().as_deref(), Some(format!("{origin}/").as_str()));
    m.set_tailscale_origin(None);
    assert_eq!(m.alert_url(), None, "no link to this network's address in its place");
    assert!(m.running_url().is_some(), "what the channels' link uses is as it was");
}

#[tokio::test]
async fn a_phone_changing_its_subscription_again_and_again_is_stopped() {
    let mut r = rig();
    let mut last = Value::Null;
    for _ in 0..(PUSH_CHANGES_PER_MINUTE + 1) {
        last = r.ask(Permission::Read, subscription(ENDPOINT)).await;
    }
    assert_eq!(last["code"], "rate_limited", "{last}");
}

#[tokio::test]
async fn a_subscription_that_does_not_verify_is_told_as_none_and_can_be_replaced() {
    let mut r = rig();
    let sub = subscription(ENDPOINT);
    r.ask(Permission::Read, sub.clone()).await;
    r.daemon.mobile.config.lock().devices[0].push.as_mut().unwrap().mac = "00".into();
    r.daemon.mobile.publish_push();
    assert_eq!(r.daemon.mobile.push_facts("phone")["subscribed"], false);
    assert_eq!(r.ask(Permission::Read, sub).await["result"], "ok");
    assert_eq!(r.daemon.mobile.push_facts("phone")["subscribed"], true);
}

#[tokio::test]
async fn a_push_service_ending_the_subscription_ends_it_here() {
    let mut r = rig();
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    r.daemon.mobile.push_gone("phone", None);
    assert!(r.daemon.mobile.destinations.device_ids().is_empty());
    assert!(r.daemon.mobile.config.lock().devices[0].push.is_none(), "the pairing stays");
    assert_eq!(r.daemon.mobile.push_facts("phone")["subscribed"], false);
    assert_eq!(secret_of(&r, "phone"), None);
}

#[test]
fn a_subscription_edited_in_the_file_sends_nothing_after_a_restart() {
    let dir = std::env::temp_dir().join(format!("kelpie-push-file-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let secrets = crate::notify::Memory::new();
    let m = Mobile::load(&dir, secrets.clone());
    let phone = kelpie_link::Keypair::generate().unwrap();
    m.add_test_device("d", "Phone", phone.public, Permission::Read, Kind::Pwa);
    m.config.lock().enabled = true;
    m.push_subscribe("d", &subscription(ENDPOINT), None).map_err(|r| r.message).unwrap();
    assert_eq!(Mobile::load(&dir, secrets.clone()).destinations.device_ids(), ["d"], "as written, it holds");
    let path = store::path(&dir);
    let file = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, file.replace(ENDPOINT, "https://fcm.googleapis.com/fcm/send/mine")).unwrap();
    let edited = Mobile::load(&dir, secrets.clone());
    assert!(edited.destinations.device_ids().is_empty());
    assert_eq!(edited.permission("d"), Some(Permission::Read), "the pairing itself was not touched");
    let _ = std::fs::remove_dir_all(&dir);
}

fn prefs_of(r: &Rig) -> Option<AlertPrefs> {
    r.daemon.mobile.config.lock().devices[0].alerts.clone()
}

#[tokio::test]
async fn a_phone_chooses_its_alerts_with_read_permission_and_they_outlive_alerts_off_and_on() {
    let mut r = rig();
    let chosen = json!({"type": "push_prefs", "kinds": ["done", "needs_you"], "quiet": {"from": "22:00", "to": "07:00", "tz_min": 420}});
    let got = r.ask(Permission::Read, chosen.clone()).await;
    assert_eq!(got["result"], "ok", "{got}");
    let stored = json!({"kinds": ["needs_you", "done"], "quiet": {"from": "22:00", "to": "07:00", "tz_min": 420, "needs_you_through": false}});
    assert_eq!(got["prefs"], stored, "the reply is what is kept, in order");
    assert_eq!(json!(prefs_of(&r)), stored);
    let file = std::fs::read_to_string(store::path(&r.daemon.mobile.dir)).unwrap();
    assert!(file.contains("\"alerts\"") && file.contains("22:00"), "kept in the file");
    // The hello and the desktop hear them.
    assert_eq!(r.daemon.mobile.push_facts("phone")["prefs"], stored);
    let listed = r.daemon.mobile.status(true)["devices"][0]["alerts"].clone();
    assert_eq!(listed, stored);
    // Said again, they cost no write.
    let path = store::path(&r.daemon.mobile.dir);
    std::fs::write(&path, b"marker").unwrap();
    assert_eq!(r.ask(Permission::Read, chosen).await["result"], "ok");
    assert_eq!(std::fs::read(&path).unwrap(), b"marker", "no write");
    // A subscription takes them; alerts off and on keep them.
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    let prefs = r.daemon.mobile.destinations.devices_wanting(crate::notify::Kind::Error, 0);
    assert!(prefs.is_empty(), "failed is not among the kinds chosen");
    assert_eq!(r.daemon.mobile.destinations.devices_wanting(crate::notify::Kind::Waiting, 12 * 3_600_000), ["phone"], "12:00 UTC is 19:00 at UTC+7");
    assert!(r.daemon.mobile.destinations.devices_wanting(crate::notify::Kind::Waiting, 16 * 3_600_000).is_empty(), "16:00 UTC is 23:00 there, in the quiet hours");
    r.ask(Permission::Read, json!({"type": "push_unsub"})).await;
    assert_eq!(json!(prefs_of(&r)), stored, "kept while alerts are off");
    r.ask(Permission::Read, subscription(ENDPOINT)).await;
    assert!(r.daemon.mobile.destinations.devices_wanting(crate::notify::Kind::Error, 0).is_empty(), "and in force again when they are on");
    // Following the computer again is no choices at all.
    let got = r.ask(Permission::Read, json!({"type": "push_prefs", "kinds": null, "quiet": null})).await;
    assert_eq!((got["result"].as_str(), got["prefs"].clone()), (Some("ok"), Value::Null));
    assert_eq!(prefs_of(&r), None);
    assert_eq!(r.daemon.mobile.destinations.devices_wanting(crate::notify::Kind::Error, 0), ["phone"]);
}

#[tokio::test]
async fn choices_a_phone_cannot_make_are_refused_and_change_nothing() {
    let mut r = rig();
    r.ask(Permission::Read, json!({"type": "push_prefs", "kinds": ["failed"], "quiet": null})).await;
    for bad in [
        json!({"type": "push_prefs", "kinds": ["failed", "everything"]}),
        json!({"type": "push_prefs", "kinds": "failed"}),
        json!({"type": "push_prefs", "quiet": {"from": "22:00", "to": "7", "tz_min": 0}}),
        json!({"type": "push_prefs", "quiet": {"from": "22:00", "to": "07:00", "tz_min": 1000}}),
        json!({"type": "push_prefs", "quiet": {"from": "22:00", "to": "07:00"}}),
    ] {
        assert_eq!(r.ask(Permission::Read, bad.clone()).await["code"], "bad_request", "{bad}");
    }
    assert_eq!(prefs_of(&r).and_then(|p| p.kinds), Some(vec!["failed".to_string()]), "the choices it had stay");
    // Over plain HTTP, as every alert verb is.
    r.conn.cap = Permission::Read;
    assert_eq!(r.ask(Permission::Read, json!({"type": "push_prefs", "kinds": null, "quiet": null})).await["code"], "insecure");
    assert!(prefs_of(&r).is_some());
}

#[tokio::test]
async fn a_phone_changing_its_choices_again_and_again_is_stopped_but_may_say_them_again() {
    let mut r = rig();
    let some = json!({"type": "push_prefs", "kinds": ["done"], "quiet": null});
    let all = json!({"type": "push_prefs", "kinds": null, "quiet": null});
    for i in 0..PREFS_CHANGES_PER_MINUTE {
        let got = r.ask(Permission::Read, if i % 2 == 0 { some.clone() } else { all.clone() }).await;
        assert_eq!(got["result"], "ok", "{i}: {got}");
    }
    // The last one made was everything: one more change is too many, and changes nothing.
    assert_eq!(prefs_of(&r), None);
    assert_eq!(r.ask(Permission::Read, some).await["code"], "rate_limited");
    assert_eq!(prefs_of(&r), None, "the choices it had stay");
    // Saying what the computer already has is no change.
    assert_eq!(r.ask(Permission::Read, all).await["result"], "ok");
    // The subscription has a count of its own.
    assert_eq!(r.ask(Permission::Read, subscription(ENDPOINT)).await["result"], "ok");
}

#[tokio::test]
async fn the_kinds_the_computer_sends_at_all_reach_the_phone() {
    let r = rig();
    let mut c = r.daemon.notifier.config();
    c.events.automation = false;
    r.daemon.notifier.update(Some(c), &Value::Null).unwrap();
    assert_eq!(r.daemon.mobile.push_facts("phone")["events"], json!(["needs_you", "approval", "failed", "done", "cost"]));
}

#[tokio::test]
async fn a_test_alert_is_answered_later_and_only_so_often() {
    let mut r = rig();
    // No subscription: the answer comes on the bulk lane, with the request's own number.
    let none = r.conn.handle(Permission::Read, &json!({"type": "push_test", "req": 9})).await;
    assert!(none.is_none(), "not on the connection's own turn");
    let later: Value = serde_json::from_str(&tokio::time::timeout(Duration::from_secs(5), r.out.recv()).await.unwrap().unwrap()).unwrap();
    assert_eq!((later["req"].as_u64(), later["code"].as_str()), (Some(9), Some("push_failed")), "{later}");
    assert_eq!(r.ask(Permission::Read, json!({"type": "push_test"})).await["code"], "rate_limited");
}

#[test]
fn no_phone_path_has_an_unbounded_queue() {
    let needles = [concat!("unbounded", "_channel"), concat!("Unbounded", "Sender"), concat!("Unbounded", "Receiver"), concat!("ClientTx::", "Unbounded")];
    let sources = [
        ("mobile.rs", include_str!("../../mobile.rs")),
        ("mobile/rpc.rs", include_str!("../rpc.rs")),
        ("mobile/http.rs", include_str!("../http.rs")),
        ("mobile/conn.rs", include_str!("../conn.rs")),
        ("mobile/translate.rs", include_str!("../translate.rs")),
        ("mobile/sync.rs", include_str!("../sync.rs")),
        ("mobile/lanes.rs", include_str!("../lanes.rs")),
        ("mobile/verbs.rs", include_str!("../verbs.rs")),
        ("mobile/link.rs", include_str!("../link.rs")),
        ("mobile/listen.rs", include_str!("../listen.rs")),
        ("mobile/audit.rs", include_str!("../audit.rs")),
        ("load.rs", include_str!("../../load.rs")),
        ("screen.rs", include_str!("../../screen.rs")),
    ];
    // The part of each file before its tests: what ships.
    for (name, source) in sources {
        let shipped = source.split("#[cfg(test)]").next().unwrap();
        for needle in needles {
            assert!(!shipped.contains(needle), "{name} uses {needle}: a phone's queue must have a limit");
        }
    }
    // And the one place a phone connects registers a bounded queue.
    assert!(include_str!("../conn.rs").contains(concat!("bounded_client_channel(", "EVENT_QUEUE)")));
}

#[tokio::test]
async fn leaving_the_app_takes_every_control_grant_away_at_once() {
    // What a screen or a takeover rests on: `lock_now` (the page hidden) clears it with no grace, and the brokers end within their 250 ms look.
    let r = rig();
    let screen = r.daemon.mobile.grant("phone");
    let pane = r.daemon.mobile.grant("phone");
    r.daemon.mobile.lock_now("phone");
    assert!(!screen.load(Ordering::SeqCst) && !pane.load(Ordering::SeqCst));
    assert!(r.daemon.mobile.grant("phone").load(Ordering::SeqCst), "a new grant after unlocking starts live");
}

