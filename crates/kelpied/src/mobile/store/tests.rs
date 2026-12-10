use super::*;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kelpie-store-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn device(key: &[u8; 32]) -> Device {
    let mut d = Device { id: "d1".into(), name: "Phone".into(), pk: "AAAA".into(), permission: Permission::Read, kind: Kind::Pwa, created_at: 7, last_seen: 0, mac: String::new(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), push: None, lock: None, alerts: None, verified: false };
    seal(&mut d, key);
    d
}

const HOSTED: &str = "https://kelpie-link-relay.example.workers.dev";

fn hosted_device(key: &[u8; 32]) -> Device {
    let mut d = device(key);
    d.secure_origin = true;
    d.page = Some(HOSTED.into());
    d.page_kind = Some(PageKind::Hosted);
    seal(&mut d, key);
    d
}

#[test]
fn a_page_is_kept_with_its_own_tag_and_cannot_be_edited_in_the_file() {
    let key = [3u8; 32];
    let d = hosted_device(&key);
    assert!(verify(&d, &key));
    assert!(!d.page_mac.is_empty());
    let back: Device = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
    assert_eq!((back.page.as_deref(), back.page_kind), (Some(HOSTED), Some(PageKind::Hosted)));
    assert!(verify(&back, &key), "read back, it still verifies");
    let json = serde_json::to_value(&d).unwrap();
    assert_eq!(json["page_kind"], "hosted");

    let edits: [fn(&mut Device); 6] = [
        |d| d.page = Some("https://desk.tail1234.ts.net:8443".into()),
        |d| d.page_kind = Some(PageKind::Ts),
        |d| d.page = None,
        |d| d.page_kind = None,
        |d| d.page_mac = String::new(),
        |d| d.page_mac = "00".repeat(32),
    ];
    for (i, edit) in edits.into_iter().enumerate() {
        let mut edited = d.clone();
        edit(&mut edited);
        assert!(!verify(&edited, &key), "edit {i}");
    }
    // Another record's tag, or one added to a record paired without a page.
    let mut other = device(&key);
    other.id = "d2".into();
    seal(&mut other, &key);
    other.page = d.page.clone();
    other.page_kind = d.page_kind;
    other.page_mac = d.page_mac.clone();
    assert!(!verify(&other, &key), "another record's tag");
    let mut claimed = device(&key);
    claimed.page = Some(HOSTED.into());
    claimed.page_kind = Some(PageKind::Hosted);
    assert!(!verify(&claimed, &key), "a page added in the file");
    // A raised permission re-seals the record and keeps its page.
    let mut raised = d.clone();
    raised.permission = Permission::Write;
    seal(&mut raised, &key);
    assert!(verify(&raised, &key) && raised.page.as_deref() == Some(HOSTED));
}

#[test]
fn an_older_kelpie_reads_a_record_with_a_page_and_a_record_without_one_is_as_before() {
    let key = [3u8; 32];
    let d = hosted_device(&key);
    // What an older Kelpie checks: the record's own tag and `secure_mac`, over fields it knows; the page's three fields it never reads.
    let mut older = serde_json::to_value(&d).unwrap();
    let o = older.as_object_mut().unwrap();
    for unknown in ["page", "page_kind", "page_mac"] {
        assert!(o.remove(unknown).is_some(), "{unknown} is written");
    }
    let older: Device = serde_json::from_value(older).unwrap();
    assert!(tag_holds(&key, &mac_input(&older), &older.mac) && tag_holds(&key, &secure_input(&older), &older.secure_mac), "the record holds for an older reader");
    assert_eq!(older.mac, d.mac, "the page changes nothing an older Kelpie checks");
    // Here, with the page stripped, it is a record from before pages: it verifies, and nothing of a page is assumed.
    assert!(verify(&older, &key));
    assert!(older.page.is_none() && older.page_kind.is_none());
    // A record written before the fields exist.
    let plain = device(&key);
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("page"), "{json}");
    assert!(verify(&serde_json::from_str::<Device>(&json).unwrap(), &key));
}

#[test]
fn a_store_is_new_only_while_nothing_in_it_was_set_up() {
    let fresh: Store = serde_json::from_str(r#"{"version":2}"#).unwrap();
    assert!(fresh.is_new() && fresh.lan_on(), "a store from before the choice has this network's listeners");
    let set: [fn(&mut Store); 8] = [
        |s| s.enabled = true,
        |s| s.relay = Some(RelaySettings::default()),
        |s| s.tailscale = true,
        |s| s.cert = Some("c.pem".into()),
        |s| s.ip = Some("192.168.1.5".into()),
        |s| s.lan = Some(true),
        |s| s.lan = Some(false),
        |s| s.legacy.push(LegacyDevice { id: "x".into(), name: "Old".into(), created_at: 0 }),
    ];
    for (i, change) in set.into_iter().enumerate() {
        let mut s: Store = serde_json::from_str(r#"{"version":2}"#).unwrap();
        change(&mut s);
        assert!(!s.is_new(), "change {i}");
    }
    let off: Store = serde_json::from_str(r#"{"version":2,"lan":false}"#).unwrap();
    assert!(!off.lan_on());
    assert!(!serde_json::to_string(&fresh).unwrap().contains("lan"), "nothing written for a store that never chose");
}

#[test]
fn a_record_edited_in_the_file_no_longer_verifies() {
    let key = [3u8; 32];
    let d = device(&key);
    assert!(verify(&d, &key));
    assert!(!verify(&d, &[4u8; 32]), "another key");
    let mut raised = d.clone();
    raised.permission = Permission::Write;
    assert!(!verify(&raised, &key), "a raised permission");
    let mut swapped = d.clone();
    swapped.pk = "BBBB".into();
    assert!(!verify(&swapped, &key), "a swapped key");
    let mut kind = d.clone();
    kind.kind = Kind::App;
    assert!(!verify(&kind, &key), "a browser made into the app");
    let mut seen = d.clone();
    seen.last_seen = 99;
    assert!(verify(&seen, &key), "last seen grants nothing");
    let mut garbage = d.clone();
    garbage.mac = "zz".into();
    assert!(!verify(&garbage, &key));
    garbage.mac = String::new();
    assert!(!verify(&garbage, &key));
}

#[test]
fn a_secure_origin_cannot_be_claimed_in_the_file_and_an_older_kelpie_still_reads_the_record() {
    let key = [3u8; 32];
    let plain = device(&key);
    assert!(plain.secure_mac.is_empty(), "as before");
    let json = serde_json::to_value(&plain).unwrap();
    assert!(json.get("secure_mac").is_none());

    let mut claimed = plain.clone();
    claimed.secure_origin = true;
    assert!(!verify(&claimed, &key), "the flag set in the file");
    claimed.secure_mac = plain.mac.clone();
    assert!(!verify(&claimed, &key), "the other tag copied over");

    let mut secure = plain.clone();
    secure.secure_origin = true;
    seal(&mut secure, &key);
    assert!(verify(&secure, &key));
    assert_eq!(secure.mac, plain.mac, "what an older Kelpie checks has not changed");
    let mut other = device(&key);
    other.id = "d2".into();
    seal(&mut other, &key);
    other.secure_origin = true;
    other.secure_mac = secure.secure_mac.clone();
    assert!(!verify(&other, &key), "another record's tag");

    // A record written before this field exists: no flag, and it verifies.
    let old: Device = serde_json::from_str(&format!(r#"{{"id":"d1","name":"Phone","pk":"AAAA","permission":"read","kind":"pwa","created_at":7,"last_seen":0,"mac":"{}"}}"#, plain.mac)).unwrap();
    assert!(!old.secure_origin);
    assert!(verify(&old, &key));
}

#[test]
fn a_subscription_edited_in_the_file_is_not_used_and_the_record_still_holds() {
    let key = [3u8; 32];
    let plain = device(&key);
    let mut on = plain.clone();
    on.push = Some(PushSub { endpoint: "https://fcm.googleapis.com/fcm/send/a".into(), p256dh: "k".into(), lang: "en".into(), created_at: 1, origin: None, mac: String::new() });
    assert!(!push_holds(&on, &key), "not sealed yet");
    seal(&mut on, &key);
    assert!(push_holds(&on, &key));
    assert!(verify(&on, &key));
    assert_eq!(on.mac, plain.mac, "what an older Kelpie checks has not changed");
    assert!(!push_holds(&on, &[4u8; 32]), "another key");
    let mut edited = on.clone();
    edited.push.as_mut().unwrap().endpoint = "https://fcm.googleapis.com/fcm/send/mine".into();
    assert!(!push_holds(&edited, &key), "a changed address");
    assert!(verify(&edited, &key), "the pairing is not what was tampered with");
    let mut other = device(&key);
    other.id = "d2".into();
    seal(&mut other, &key);
    other.push = on.push.clone();
    assert!(!push_holds(&other, &key), "another record's subscription");
    let mut led_away = on.clone();
    led_away.push.as_mut().unwrap().origin = Some("https://elsewhere.example".into());
    assert!(!push_holds(&led_away, &key), "an origin added in the file");
    let mut with_origin = on.clone();
    with_origin.push.as_mut().unwrap().origin = Some("https://desk.tail.ts.net:8443".into());
    seal(&mut with_origin, &key);
    assert!(push_holds(&with_origin, &key));
    let mut changed = with_origin.clone();
    changed.push.as_mut().unwrap().origin = Some("https://elsewhere.example".into());
    assert!(!push_holds(&changed, &key), "an origin changed in the file");
    changed.push.as_mut().unwrap().origin = None;
    assert!(!push_holds(&changed, &key), "an origin removed from the file");
    let mut raised = on.clone();
    raised.permission = Permission::Write;
    seal(&mut raised, &key);
    assert!(push_holds(&raised, &key), "a permission change keeps it");
    // A record from before the field, and one written with it, read back.
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("push"));
    let back: Device = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
    assert_eq!(back.push, on.push);
}

#[test]
fn a_phones_alert_choices_are_outside_every_tag_and_an_older_record_reads_as_before() {
    use crate::notify::destinations::QuietHours;
    let key = [3u8; 32];
    let mut on = device(&key);
    on.push = Some(PushSub { endpoint: "https://fcm.googleapis.com/fcm/send/a".into(), p256dh: "k".into(), lang: "en".into(), created_at: 1, origin: None, mac: String::new() });
    seal(&mut on, &key);
    let sealed = on.clone();
    on.alerts = Some(AlertPrefs { kinds: Some(vec!["needs_you".into()]), quiet: Some(QuietHours { from: "22:00".into(), to: "07:00".into(), tz_min: 420, needs_you_through: true }) });
    assert!(verify(&on, &key) && push_holds(&on, &key), "set after the seal, every tag still holds");
    seal(&mut on, &key);
    assert_eq!((on.mac.as_str(), on.push.as_ref().unwrap().mac.as_str()), (sealed.mac.as_str(), sealed.push.as_ref().unwrap().mac.as_str()), "no tag covers them");
    let back: Device = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
    assert_eq!(back.alerts, on.alerts);
    assert!(verify(&back, &key) && push_holds(&back, &key), "read back, it still verifies");
    let mut edited = back.clone();
    edited.alerts.as_mut().unwrap().kinds = None;
    assert!(verify(&edited, &key) && push_holds(&edited, &key), "an edit in the file changes only which alerts arrive");
    // A record from before the field: nothing is written for it, and it loads and verifies with no choices.
    let json = serde_json::to_string(&sealed).unwrap();
    assert!(!json.contains("alerts"), "{json}");
    let older: Device = serde_json::from_str(&json).unwrap();
    assert!(older.alerts.is_none() && verify(&older, &key) && push_holds(&older, &key));
}

#[test]
fn a_passkey_edited_in_the_file_unlocks_nothing_and_the_record_still_holds() {
    let key = [3u8; 32];
    let plain = device(&key);
    let mut on = plain.clone();
    on.lock = Some(LockCredential { cred_id: "c".into(), spki: "s".into(), origin: "https://desk.example".into(), sign_count: 4, created_at: 1, mac: String::new() });
    assert!(!lock_holds(&on, &key), "not sealed yet");
    seal_lock(&mut on, &key);
    assert!(lock_holds(&on, &key));
    assert!(verify(&on, &key));
    assert_eq!(on.mac, plain.mac, "what an older Kelpie checks has not changed");
    assert!(!lock_holds(&on, &[4u8; 32]), "another key");
    let edits: [fn(&mut LockCredential); 4] = [|l| l.spki = "mine".into(), |l| l.cred_id = "mine".into(), |l| l.origin = "https://evil.example".into(), |l| l.sign_count = 0];
    for edit in edits {
        let mut edited = on.clone();
        edit(edited.lock.as_mut().unwrap());
        assert!(!lock_holds(&edited, &key));
        assert!(verify(&edited, &key), "the pairing is not what was tampered with");
    }
    let mut other = device(&key);
    other.id = "d2".into();
    seal(&mut other, &key);
    other.lock = on.lock.clone();
    assert!(!lock_holds(&other, &key), "another record's passkey");
    // Raising a permission re-seals the record, and does not bless what was edited in the file.
    let mut tampered = on.clone();
    tampered.lock.as_mut().unwrap().spki = "mine".into();
    tampered.permission = Permission::Write;
    seal(&mut tampered, &key);
    assert!(!lock_holds(&tampered, &key));
    let mut raised = on.clone();
    raised.permission = Permission::Write;
    seal(&mut raised, &key);
    assert!(lock_holds(&raised, &key), "a permission change keeps a passkey that holds");
    let json = serde_json::to_string(&plain).unwrap();
    assert!(!json.contains("lock"));
    let back: Device = serde_json::from_str(&serde_json::to_string(&on).unwrap()).unwrap();
    assert_eq!(back.lock, on.lock);
}

#[test]
fn lock_settings_edited_in_the_file_do_not_hold_and_a_store_from_before_has_the_defaults() {
    let key = [3u8; 32];
    let mut o = LockOptions { on: false, idle_s: 3600, recheck: false, plain_read: true, mac: String::new() };
    assert!(!options_hold(&o, &key), "not sealed");
    seal_options(&mut o, &key);
    assert!(options_hold(&o, &key));
    assert!(!options_hold(&o, &[4u8; 32]));
    let mut strict = LockOptions::default();
    seal_options(&mut strict, &key);
    let mut turned_off = strict.clone();
    turned_off.on = false;
    assert!(!options_hold(&turned_off, &key), "the switch flipped in the file");
    let store: Store = serde_json::from_str(r#"{"version":2,"enabled":true}"#).unwrap();
    assert!(store.lock.is_none());
    assert!(LockOptions::default().on && !LockOptions::default().recheck && LockOptions::default().plain_read);
}

#[test]
fn nothing_the_person_can_set_is_stricter_than_what_applies_when_the_settings_cannot_be_believed() {
    for on in [true, false] {
        for recheck in [true, false] {
            for plain_read in [true, false] {
                for idle_s in IDLE_CHOICES {
                    let chosen = LockOptions { on, idle_s, recheck, plain_read, mac: String::new() };
                    assert!(!chosen.weakened_by(&LockOptions::tightest()), "{chosen:?}");
                }
            }
        }
    }
    assert!(LockOptions::tightest().weakened_by(&LockOptions::default()), "the defaults are not it");
}

#[test]
fn what_takes_protection_away_is_told_from_what_adds_it() {
    let base = LockOptions { on: true, idle_s: 300, recheck: true, plain_read: false, mac: String::new() };
    for (weaker, why) in [(LockOptions { on: false, ..base.clone() }, "off"), (LockOptions { idle_s: 900, ..base.clone() }, "longer"), (LockOptions { recheck: false, ..base.clone() }, "no re-check"), (LockOptions { plain_read: true, ..base.clone() }, "reading over plain HTTP")] {
        assert!(base.weakened_by(&weaker), "{why}");
    }
    assert!(!base.weakened_by(&base));
    assert!(!base.weakened_by(&LockOptions { idle_s: 60, ..base.clone() }));
    let off = LockOptions { on: false, idle_s: 3600, recheck: false, plain_read: true, mac: String::new() };
    assert!(!off.weakened_by(&LockOptions { on: true, ..off.clone() }));
}

#[test]
fn relay_settings_and_tokens_edited_in_the_file_do_not_hold() {
    let key = [3u8; 32];
    let mut r = RelaySettings { on: true, url: "wss://relay.example".into(), room: Some("ab".repeat(16)), ticket: Some("t".into()), origin: Some("https://desk.tail.ts.net:8443".into()), ..Default::default() };
    assert!(!relay_holds(&r, &key), "not sealed");
    seal_relay(&mut r, &key);
    assert!(relay_holds(&r, &key));
    assert!(!relay_holds(&r, &[4u8; 32]));
    let edits: [fn(&mut RelaySettings); 4] = [|r| r.url = "wss://mine.example".into(), |r| r.room = Some("cd".repeat(16)), |r| r.origin = Some("https://evil.example".into()), |r| r.ticket = None];
    for edit in edits {
        let mut edited = r.clone();
        edit(&mut edited);
        assert!(!relay_holds(&edited, &key));
    }
    let mut off = r.clone();
    off.on = false;
    assert!(!relay_holds(&off, &key), "turned off in the file: it reads as not sealed, so as off");
    seal_relay(&mut off, &key);
    let mut on_again = off.clone();
    on_again.on = true;
    assert!(!relay_holds(&on_again, &key), "turned on in the file");

    let d = device(&key);
    let mut t = RelayToken { device: d.id.clone(), hash: "ab".repeat(32), issued: 1, expires: 2, mac: String::new() };
    seal_token(&mut t, &d, &key);
    assert!(token_holds(&t, &d, &key));
    let mut longer = t.clone();
    longer.expires = u64::MAX;
    assert!(!token_holds(&longer, &d, &key), "a later expiry");
    let mut other = device(&key);
    other.id = "d2".into();
    seal(&mut other, &key);
    let mut moved = t.clone();
    moved.device = "d2".into();
    assert!(!token_holds(&moved, &other, &key), "another device's token");
    let mut rekeyed = d.clone();
    rekeyed.pk = "BBBB".into();
    assert!(!token_holds(&t, &rekeyed, &key), "a swapped phone key");
    let store: Store = serde_json::from_str(r#"{"version":2,"enabled":true}"#).unwrap();
    assert!(store.relay.is_none(), "a store from before the relay");
}

#[test]
fn the_old_file_gives_its_settings_and_names_and_is_never_written() {
    let d = dir("legacy");
    let old = br#"{"enabled":true,"ip":"192.168.1.5","port":5000,"devices":[{"id":"x","name":"Old phone","token_sha256":"ab","can_write":true,"created_at":3}]}"#;
    std::fs::write(d.join(LEGACY_FILE), old).unwrap();
    let l = load(&d);
    assert!(l.broken.is_none() && l.fresh);
    assert!(l.store.enabled);
    assert_eq!(l.store.port, Some(5000));
    assert_eq!(l.store.ip.as_deref(), Some("192.168.1.5"));
    assert!(l.store.devices.is_empty(), "a token is not a key");
    assert_eq!(l.store.legacy.len(), 1);
    assert_eq!(l.store.legacy[0].name, "Old phone");
    assert_eq!(std::fs::read(d.join(LEGACY_FILE)).unwrap(), old);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_file_that_cannot_be_used_still_says_which_serve_entry_is_ours() {
    let d = dir("port");
    std::fs::write(d.join(FILE), br#"{"version":3,"enabled":true,"tailscale":true,"tailscale_port":5000}"#).unwrap();
    let l = load(&d);
    assert!(l.broken.is_some());
    assert_eq!(l.store.tailscale_port, Some(5000));
    assert!(!l.store.enabled && !l.store.tailscale, "nothing else of it counts");
    let _ = std::fs::remove_dir_all(&d);
    let d = dir("garbage-port");
    std::fs::write(d.join(FILE), b"{not json").unwrap();
    assert_eq!(load(&d).store.tailscale_port, None);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_unreadable_or_newer_file_is_copied_aside_and_reported() {
    for (tag, body) in [("garbage", &b"{not json"[..]), ("newer", &br#"{"version":3,"enabled":true}"#[..])] {
        let d = dir(tag);
        std::fs::write(d.join(FILE), body).unwrap();
        let l = load(&d);
        assert!(l.broken.is_some(), "{tag}");
        assert!(!l.store.enabled, "{tag}: phone access stays off");
        assert_eq!(std::fs::read(d.join(FILE)).unwrap(), body, "{tag}: left as it was");
        let copies: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.starts_with("mobile.v2.unreadable-") || n.starts_with("mobile.v2.json.damaged-")
            })
            .collect();
        assert_eq!(copies.len(), 1, "{tag}");
        assert_eq!(std::fs::read(copies[0].path()).unwrap(), body);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn a_file_zeroed_by_a_power_cut_comes_back_from_its_previous_version() {
    let d = dir("zeroed");
    let phone = Device { id: "d1".into(), name: "Phone".into(), pk: "AAAA".into(), permission: Permission::Read, kind: Kind::Pwa, created_at: 7, last_seen: 0, mac: "signed".into(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), push: None, lock: None, alerts: None, verified: false };
    let mut store = Store { version: VERSION, enabled: true, port: Some(4321), devices: vec![phone], ..Default::default() };
    crate::persist::save_state(&d.join(FILE), &serde_json::to_vec(&store).unwrap()).unwrap();
    store.port = Some(4322);
    crate::persist::save_state(&d.join(FILE), &serde_json::to_vec(&store).unwrap()).unwrap();
    let size = std::fs::metadata(d.join(FILE)).unwrap().len() as usize;
    std::fs::write(d.join(FILE), vec![0u8; size]).unwrap();
    let l = load(&d);
    assert!(l.broken.is_none(), "{:?}", l.broken);
    assert!(!l.store.enabled, "phone access is off: the lost save may have revoked a phone");
    assert!(l.store.devices.iter().all(|d| d.mac.is_empty()), "and every phone pairs again");
    assert_eq!(l.store.port, Some(4321));
    // Removed rather than damaged: a reset, so its previous version does not come back.
    std::fs::remove_file(d.join(FILE)).unwrap();
    assert!(load(&d).fresh);
    std::fs::write(d.join(FILE), vec![0u8; size]).unwrap();
    // With no usable previous version, it is reported as before and phone access stays off.
    std::fs::write(d.join(format!("{FILE}.prev")), b"{trunc").unwrap();
    let l = load(&d);
    assert!(l.broken.is_some() && !l.store.enabled);
    let _ = std::fs::remove_dir_all(&d);
}
