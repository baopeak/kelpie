use super::*;

#[test]
fn the_ladder_drops_frames_before_size_and_ends_at_a_third() {
    assert!(RUNGS.windows(2).all(|w| w[1].fps <= w[0].fps && w[1].scale <= w[0].scale && w[1] != w[0]));
    let first_scaled = RUNGS.iter().position(|r| r.scale < 100).unwrap();
    assert!(RUNGS[..first_scaled].iter().all(|r| r.scale == 100) && RUNGS[first_scaled - 1].fps == 8, "every frame rate down to 8 before any scaling");
    assert_eq!(RUNGS[LOWEST], rung(5, 33));
}

#[test]
fn an_encoder_over_its_budget_for_two_seconds_steps_down_and_climbs_back_slowly() {
    let mut o = Overuse::default();
    // 30 fps: 33 ms a frame; 30 ms encodes are 0.9 of it.
    let mut t = 0;
    let mut changed_at = None;
    while t <= 3000 {
        if o.sample(30.0, 1000.0 / 30.0, t) {
            changed_at = Some(t);
            break;
        }
        t += 33;
    }
    assert_eq!(o.rung, 1);
    assert!(changed_at.is_some_and(|c| (2000..2100).contains(&c)), "{changed_at:?}");
    // Now cheap: 5 ms against 50 ms (20 fps). Not up before 10 s, and not with fewer than 60 frames.
    let start = t;
    let mut up_at = None;
    while t <= start + 15_000 {
        if o.sample(5.0, 50.0, t) {
            up_at = Some(t - start);
            break;
        }
        t += 50;
    }
    assert_eq!(o.rung, 0);
    assert!(up_at.is_some_and(|u| u >= 10_000), "{up_at:?}");
    // In between, nothing moves.
    let mut o = Overuse::default();
    for i in 0..1000 {
        assert!(!o.sample(20.0, 1000.0 / 30.0, i * 33), "0.6 of the budget is fine");
    }
}

#[test]
fn a_test_delay_drives_the_encoder_down_the_whole_ladder() {
    // What `KELPIE_SCREEN_TEST_ENCODE_DELAY_MS` does on a runner with no GPU: a fixed 300 ms per frame.
    let mut c = Controller::new((1920, 1080), false, false, 0);
    let mut t = 0;
    while t < 60_000 {
        c.on_encoded(300.0, t);
        t += 100;
    }
    assert_eq!(c.overuse.rung, LOWEST);
    let p = c.params();
    assert_eq!((p.fps, p.h, p.reason, p.degraded), (5, 356, Reason::Cpu, true));
}

/// A frame that fills the bitrate for `gap` ms.
fn full(b: &Bandwidth, gap: u64) -> usize {
    (u64::from(b.kbps) * gap / 8) as usize
}

/// Frames that fill the link, each acknowledged after `rtt`.
fn acks(b: &mut Bandwidth, rtt: u32, from: u64, to: u64) {
    let mut t = from;
    while t < to {
        b.on_sent(full(b, 33), t);
        b.on_ack(rtt, t);
        t += 33;
    }
}

#[test]
fn a_full_window_for_twice_the_round_trip_takes_fifteen_percent_off_and_ten_seconds_of_sending_add_a_tenth() {
    // The daemon says how long the link's window has been full with each flow. A 400 ms round trip: a second of it (the most).
    let mut b = Bandwidth::new(0);
    acks(&mut b, 400, 0, 1000);
    let window = |b: &mut Bandwidth, full_ms: u64, t: u64| {
        b.on_link_window(full_ms);
        b.tick(3, t)
    };
    assert!(!window(&mut b, 0, 1000), "lag starts");
    assert!(!window(&mut b, 500, 1500));
    assert!(window(&mut b, 1000, 2000), "a second of it");
    assert_eq!(b.kbps, 1275);
    assert!(!window(&mut b, 1500, 2500), "not again within a second");
    assert!(window(&mut b, 2000, 3000));
    assert_eq!(b.kbps, 1083);
    assert_eq!((b.cut_counts.window, b.cut_counts.total()), (2, 2), "every cut counted by its rule, for the stats");
    let cuts = b.take_cuts();
    assert_eq!(cuts.iter().map(|c| (c.rule, c.from_kbps, c.to_kbps, c.link_full_ms, c.inflight)).collect::<Vec<_>>(), [(CutRule::Window, 1500, 1275, 1000, 3), (CutRule::Window, 1275, 1083, 2000, 3)], "with what the rule saw");
    // A 40 ms round trip: half a second of it is enough (twice the round trip, but never under half a second).
    let mut fast = Bandwidth::new(0);
    acks(&mut fast, 40, 0, 1000);
    assert!(!window(&mut fast, 400, 1400));
    assert!(window(&mut fast, 500, 1500), "half a second");
    assert!(!window(&mut fast, 1400, 2400) && window(&mut fast, 1500, 2500), "and a second more of the same spell for the next");
    // 300 ms: 600 ms of it.
    let mut mid = Bandwidth::new(0);
    acks(&mut mid, 300, 0, 1000);
    assert!(!window(&mut mid, 599, 1600) && window(&mut mid, 600, 1601));
    assert!(b.take_cuts().is_empty(), "each taken once");
    b.on_link_window(0);
    let mut t = 3500;
    let up = loop {
        b.on_sent(full(&b, 33), t);
        if b.tick(0, t) {
            break t;
        }
        t += 500;
        assert!(t < 20_000, "never went up");
    };
    assert_eq!((up, b.kbps), (13_000, 1191), "ten clean seconds of frames going out");
    // A still screen sends nothing: no evidence, so no increase, however long it lasts.
    let held = b.kbps;
    for t in (13_500..60_000).step_by(500) {
        assert!(!b.tick(0, t));
    }
    assert_eq!(b.kbps, held, "an application-limited stream earns nothing");
    let mut b2 = Bandwidth::new(0);
    let mut t = 0;
    while b2.kbps > MIN_KBPS {
        t += 1000;
        b2.on_link_window(t);
        b2.tick(3, t);
        if t > 10_000_000 {
            panic!("never reached the floor");
        }
    }
    assert_eq!(b2.kbps, MIN_KBPS);
    b2.on_link_window(t + 1000);
    assert!(!b2.tick(3, t + 1000), "no lower than the floor");
}

/// A busy computer (a game, a build) with a perfect link: the helper's loop turns slowly and hears the daemon's flows late and in bunches,
/// so its own count of frames in flight sits at the window for seconds at a time, while the daemon sees every frame acknowledged within
/// 2 ms and its window never full. That is this computer's slowness, not the link's: never a bandwidth cut.
#[test]
fn a_slow_helper_on_a_perfect_link_is_never_cut() {
    let mut b = Bandwidth::new(0);
    let (mut t, mut heard_at, mut owed) = (0u64, 0u64, Vec::<u32>::new());
    while t < 120_000 {
        // A frame goes out every 70 ms (a slow encoder); the daemon has it acknowledged 1-2 ms later.
        b.on_sent(full(&b, 33), t);
        owed.push(1 + (t % 2) as u32);
        // The flows reach the helper only every 1.5 s (its stdin unread while the loop is stuck in a slow capture or encode).
        if t.saturating_sub(heard_at) >= 1500 {
            heard_at = t;
            for rtt in owed.drain(..) {
                b.on_ack(rtt, t);
                b.on_link_window(0);
            }
        }
        let inflight = owed.len().min(MIN_WINDOW as usize) as u32;
        b.tick(inflight, t);
        t += 70;
    }
    let cuts = b.take_cuts();
    assert!(cuts.is_empty() && b.cut_counts == CutCounts::default(), "{cuts:?}");
    assert_eq!(b.kbps, START_KBPS, "and no increase on what a held-up stream cannot show either");
    // A figure the daemon gave once is not repeated by the helper's clock: a flow that said a second, then none, is one cut, not one a second.
    let mut c = Bandwidth::new(0);
    c.on_link_window(1200);
    assert!(c.tick(3, 1000));
    for t in (1100..10_000).step_by(100) {
        assert!(!c.tick(3, t), "no news from the daemon: no more cuts");
    }
    assert_eq!(c.cut_counts.window, 1);
}

#[test]
fn a_queue_that_grows_is_cut_at_once_and_again_only_if_it_grows_after_the_cut() {
    let mut b = Bandwidth::new(0);
    acks(&mut b, 30, 0, 2000);
    assert!(!b.lagging(1));
    // 90 ms over the floor: the link's queue grows (Wi-Fi bufferbloat). Once the last half second is all above it, cut: not two
    // seconds later.
    acks(&mut b, 120, 2000, 2400);
    assert!(!b.tick(1, 2400), "the window still holds the floor");
    acks(&mut b, 120, 2400, 2600);
    assert!(b.tick(1, 2600), "half a second of queueing: cut now");
    assert_eq!(b.kbps, 1275);
    assert!(!b.tick(1, 2700), "nothing came after the cut yet");
    // It goes on growing after the cut: cut again, half a second on.
    acks(&mut b, 200, 2633, 3000);
    assert!(!b.tick(1, 3000), "half a second between cuts");
    assert!(b.tick(1, 3100), "growing still, on what came after the cut");
    assert_eq!(b.kbps, 1083);
    // It drains: no more cuts.
    acks(&mut b, 35, 3133, 3700);
    assert!(!b.tick(1, 3700), "the queue drained: no more cuts");
    assert!(!b.tick(1, 4500));
    // One late acknowledgement is not a trend.
    let mut c = Bandwidth::new(0);
    acks(&mut c, 30, 0, 2000);
    c.on_ack(300, 2010);
    assert!(!c.tick(1, 2010));
}

#[test]
fn a_round_trip_that_steps_up_and_stays_is_a_new_base_not_a_queue_to_cut_for_minutes() {
    // Another route (LAN to the relay, Wi-Fi to LTE), or a phone's decoder that got slower: 30 ms, then 90 ms for good.
    let mut b = Bandwidth::new(0);
    acks(&mut b, 30, 0, 2000);
    let (mut t, mut next_tick) = (2000u64, 2000u64);
    while t < 30_000 {
        b.on_sent(full(&b, 33), t);
        b.on_ack(90, t);
        if t >= next_tick {
            next_tick += 100;
            b.tick(1, t);
        }
        t += 33;
    }
    // Counted by the controller itself: with frames going out all along, the bitrate also climbs meanwhile.
    let cuts = b.cut_counts.total();
    assert!(cuts <= 2, "{cuts} cuts for a step that held: the floor is taken again, not cut to the bottom");
    assert!(b.kbps >= START_KBPS * 70 / 100, "{} kbps", b.kbps);
    // Cuts are bounded whatever the round trips say: a link that keeps rising is cut three times in ten seconds at most.
    let mut c = Bandwidth::new(0);
    acks(&mut c, 30, 0, 2000);
    let (mut rtt, mut t, mut cuts, mut next_tick) = (100u32, 2000u64, 0, 2000u64);
    while t < 12_000 {
        c.on_sent(full(&c, 33), t);
        c.on_ack(rtt, t);
        rtt += 2;
        if t >= next_tick {
            next_tick += 100;
            if c.tick(1, t) {
                cuts += 1;
            }
        }
        t += 33;
    }
    assert!(cuts <= MAX_CUTS, "{cuts}");
}

/// What loopback looks like: every frame acknowledged within 2 ms, at 30 fps, with stills and bursts. Nothing to cut for: a cut here is a
/// false one (the e2e's "early bandwidth cut" was its own phone not reading while the test waited on the event loop, not this).
#[test]
fn a_link_that_answers_every_frame_at_once_is_never_cut() {
    let mut b = Bandwidth::new(0);
    let (mut inflight, mut t) = (0u32, 0u64);
    while t < 120_000 {
        // A still second in every five (nothing sent), else a frame every 33 ms, acknowledged 1-2 ms later.
        if (t / 1000) % 5 != 4 {
            b.on_sent(full(&b, 33), t);
            inflight += 1;
            b.tick(inflight, t);
            b.on_ack(1 + (t % 2) as u32, t + 2);
            inflight -= 1;
        }
        b.tick(inflight, t + 2);
        t += 33;
    }
    assert_eq!(b.cut_counts.total(), 0, "{} kbps", b.kbps);
    assert!(b.kbps >= START_KBPS, "and it may rise: {} kbps", b.kbps);
}

#[test]
fn a_new_connection_forgets_the_round_trips_of_the_one_before() {
    let mut b = Bandwidth::new(0);
    acks(&mut b, 30, 0, 2000);
    b.new_route();
    // The new route is 90 ms: its floor, not the old 30 ms, is the base.
    acks(&mut b, 90, 2000, 3000);
    assert_eq!(b.queueing_ms(), Some(0.0));
    assert!(!b.tick(1, 3000));
}
#[test]
fn a_link_that_cannot_hold_a_rate_is_not_pushed_to_it_more_than_three_times_a_minute() {
    // Every up-step brings lag at once (10 % loss on cellular): count down-after-up cycles over five minutes.
    let mut b = Bandwidth::new(0);
    let mut cycles_per_min = [0u32; 5];
    let (mut t, mut lag_until) = (0u64, 0u64);
    while t < 300_000 {
        let was = b.kbps;
        b.on_sent(full(&b, 33), t);
        // The lag is the link's: the daemon sees its window full from the up-step on.
        let lagging = t < lag_until;
        b.on_link_window(if lagging { t + 1500 - lag_until } else { 0 });
        let changed = b.tick(if lagging { 3 } else { 0 }, t);
        if changed && b.kbps > was {
            lag_until = t + 1500;
        } else if changed && b.kbps < was {
            cycles_per_min[(t / 60_000) as usize] += 1;
        }
        t += 250;
    }
    assert!(cycles_per_min.iter().all(|c| *c <= 3), "{cycles_per_min:?}");
    assert!(cycles_per_min.iter().sum::<u32>() >= 3, "it still tries: {cycles_per_min:?}");
}

#[test]
fn crisp_text_turns_itself_off_on_a_slow_or_lagging_link_and_back_on_once_it_is_calm() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    assert!(c.crisp_ok(0, 0), "1.5 Mbps to start: room for it");
    assert!(!c.crisp_ok(MIN_WINDOW, 0), "the window full: lag");
    // A second of lag on the link cuts the bitrate: off for ten seconds after the cut, even with the link quiet again.
    c.tick(MIN_WINDOW, 1000);
    c.bandwidth.on_link_window(1000);
    c.tick(MIN_WINDOW, 2000);
    c.bandwidth.on_link_window(0);
    assert_eq!(c.bandwidth.kbps, 1275);
    assert!(!c.crisp_ok(0, 2000 + CRISP_CALM_MS - 1));
    assert!(c.crisp_ok(0, 2000 + CRISP_CALM_MS));
    // A slow link (cellular, a weak Wi-Fi): below 1 Mbps, off whatever else.
    c.bandwidth.kbps = 900;
    assert!(!c.crisp_ok(0, 100_000));
    c.bandwidth.kbps = 2000;
    assert!(c.crisp_ok(0, 100_000));
    c.set_level(3, 100_000);
    assert!(!c.crisp_ok(0, 100_000), "a machine at L3 has no CPU for it");
}

#[test]
fn the_bitrate_decides_the_rung_down_to_a_third_at_5_fps() {
    let mut b = Bandwidth::new(0);
    let mut at = |k: u32| {
        b.kbps = k;
        b.rung()
    };
    assert_eq!([at(4000), at(1000), at(600), at(400), at(350), at(250), at(180)], [0, 2, 4, 5, 6, 7, 8]);
    assert_eq!(RUNGS[at(250)], rung(6, 50), "250 kbps: half at 6 fps");
    assert_eq!(RUNGS[at(180)], rung(5, 33), "under 220 kbps: a third at 5 fps");
    // A 1080p monitor at 180 kbps is about 360p; a window keeps 540 lines; a 4K monitor's half is 540 lines, not 1080.
    let mut c = Controller::new((1920, 1080), false, false, 0);
    c.bandwidth.kbps = 180;
    assert_eq!((c.params().fps, c.params().h), (5, 356));
    let mut w = Controller::new((1920, 1080), true, false, 0);
    w.bandwidth.kbps = 180;
    assert_eq!(w.params().h, MIN_WINDOW_LINES);
    let mut k = Controller::new((3840, 2160), false, false, 0);
    k.bandwidth.kbps = 250;
    assert_eq!((k.params().w, k.params().h, k.params().degraded), (960, 540, true));
}

#[test]
fn a_capped_stream_starts_at_its_cap_and_never_climbs_past_it() {
    let mut b = Bandwidth::new(0);
    b.set_cap(500);
    assert_eq!(b.kbps, 500);
    let mut t = 0;
    while t < 120_000 {
        b.on_sent(full(&b, 33), t);
        b.tick(0, t);
        t += 500;
    }
    assert_eq!(b.kbps, 500, "ten clean seconds add nothing past the cap");
    assert_eq!(b.rung(), 4, "500 kbps: 8 fps");
    b.set_cap(10);
    assert_eq!(b.kbps, MIN_KBPS, "never under the floor");
}

/// A screen that began on the relay (500 kbps, cut there to 361) and moved to a peer 13-29 ms away: a phone's Wi-Fi asleep between small frames
/// answers some of them 60-90 ms late. This took the picture down to 150 kbps, a third of its size, for minutes.
#[test]
fn a_new_way_starts_the_rate_again_and_a_good_link_is_never_cut_for_late_answers() {
    let mut b = Bandwidth::new(0);
    b.set_cap(500);
    b.kbps = 361;
    b.last_down = Some(0);
    b.set_cap(MAX_KBPS);
    assert_eq!(b.kbps, 361, "a cap let out alone raises nothing");
    b.new_way(1000);
    assert_eq!((b.kbps, b.last_down), (START_KBPS, None), "nothing of the other way is kept");
    // Mostly still: a 5 KB frame every 200 ms, a second in three answered late.
    let mut t = 1000;
    while t < 61_000 {
        b.on_sent(5000, t);
        let rtt = if (t / 1000) % 3 == 2 { 85 } else { 20 };
        b.on_ack(rtt, t);
        b.on_delivered(5000, rtt, t);
        b.tick(1, t);
        t += 200;
    }
    assert_eq!(b.cut_counts.total(), 0, "{:?}", b.take_cuts());
    assert!(b.kbps >= START_KBPS && b.rung() == 0, "{} kbps", b.kbps);
    // Held to the relay's rate again, it starts within it.
    b.set_cap(500);
    b.new_way(t);
    assert_eq!(b.kbps, 500);
}

#[test]
fn a_link_that_carried_a_big_frame_fast_is_climbed_within_seconds_and_let_go_once_it_is_full() {
    let mut b = Bandwidth::new(0);
    b.kbps = 300;
    b.on_delivered(90_000, 40, 0);
    assert!(!b.tick(1, 10), "one burst alone proves nothing");
    b.on_delivered(90_000, 45, 20);
    let mut t = 100;
    while t < 9500 {
        b.on_sent(4000, t);
        b.tick(1, t);
        t += 100;
    }
    assert_eq!(b.kbps, MAX_KBPS, "under ten seconds, not minutes");
    // The link stops taking frames: what it carried before counts for nothing, and it is cut.
    b.on_link_window(1000);
    assert!(b.tick(3, 9600));
    b.on_link_window(0);
    assert!(b.kbps < MAX_KBPS && !b.tick(1, 10_700), "{} kbps, and not back up on old evidence", b.kbps);
    // A slow link proves only what it carries: 12 KB in 480 ms is 200 kbps, half of which is trusted.
    let mut slow = Bandwidth::new(0);
    slow.kbps = 400;
    slow.on_delivered(12_000, 480, 0);
    slow.on_delivered(12_000, 480, 100);
    assert!(!slow.tick(1, 200) && slow.kbps == 400);
}

#[test]
fn a_keyframe_on_a_slow_link_always_takes_the_dip() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    assert!(!c.key_dip(true), "at the top rung only a big frame does");
    c.bandwidth.kbps = 300;
    assert!(!c.key_dip(true), "two-thirds at 6 fps: not yet");
    c.bandwidth.kbps = 250;
    assert!(c.key_dip(true) && !c.key_dip(false), "from half at 6 fps, keyframes only");
    c.bandwidth.kbps = 4000;
    c.overuse.rung = LOWEST;
    assert!(c.key_dip(true), "whatever moved the ladder down");
}

#[test]
fn the_window_of_frames_in_flight_follows_the_round_trip_and_the_frame_rate() {
    let at = |rtt: u32, fps_rung: usize, win: bool| {
        let mut c = Controller::new((1920, 1080), false, false, 0);
        c.set_win(win);
        c.overuse.rung = fps_rung;
        acks(&mut c.bandwidth, rtt, 0, 1000);
        c.window()
    };
    assert_eq!(at(100, 0, true).0, 6, "30 fps at 100 ms");
    assert_eq!(at(200, 0, true).0, 9, "30 fps at 200 ms");
    assert_eq!(at(1000, 0, true).0, MAX_WINDOW, "never more than 12");
    assert_eq!(at(10, 0, true).0, MIN_WINDOW, "never fewer than 3");
    assert_eq!(at(200, 2, true).0, 5, "15 fps at 200 ms");
    assert_eq!(at(200, 0, false), (MIN_WINDOW, MIN_WINDOW_BYTES), "a daemon that does not take another: 3 frames and 192 KiB");
    let c = {
        let mut c = Controller::new((1920, 1080), false, false, 0);
        c.set_win(true);
        c
    };
    assert_eq!(c.window(), (MIN_WINDOW, MIN_WINDOW_BYTES), "no round trip yet");
    // The bytes: the rate over the round trip and 100 ms, between 192 KiB and 2 MiB.
    let mut big = Controller::new((1920, 1080), false, false, 0);
    big.set_win(true);
    big.bandwidth.kbps = MAX_KBPS;
    acks(&mut big.bandwidth, 900, 0, 1000);
    assert_eq!(big.window().1, (MAX_KBPS as usize) * 1000 / 8);
    // The gate holds to it, and so does the lag test.
    let mut g = Controller::new((1920, 1080), false, false, 0);
    g.set_win(true);
    acks(&mut g.bandwidth, 200, 0, 1000);
    assert!(g.may_encode(8, 0, None) && !g.may_encode(9, 0, None), "nine frames at 200 ms");
    assert!(!g.may_encode(1, MIN_WINDOW_BYTES, None), "nor more bytes than its own");
    g.tick(8, 1000);
    assert!(!g.bandwidth.lagging(8) && g.bandwidth.lagging(9));
}

#[test]
fn a_queue_is_seen_within_a_few_frames_at_any_rate_and_one_late_frame_is_not_one() {
    let first_cut = |fps: u8, gap: u64| {
        let mut b = Bandwidth::new(0);
        b.fps = fps;
        let mut t = 0;
        while t < 3000 {
            b.on_ack(30, t);
            t += gap;
        }
        let step = t;
        while t < step + 3000 {
            b.on_sent(full(&b, gap), t);
            b.on_ack(90, t);
            if b.tick(1, t) {
                return Some(t - step);
            }
            t += gap;
        }
        None
    };
    assert!(first_cut(30, 33).is_some_and(|ms| ms <= 600), "{:?}", first_cut(30, 33));
    assert!(first_cut(6, 167).is_some_and(|ms| ms <= 900), "{:?}", first_cut(6, 167));
    // One late acknowledgement among frames on time is not a trend, at 6 fps either.
    for (fps, gap) in [(30u8, 33u64), (6, 167)] {
        let mut b = Bandwidth::new(0);
        b.fps = fps;
        let mut t = 0;
        while t < 3000 {
            b.on_ack(if t == 2000 / gap * gap { 300 } else { 30 }, t);
            assert!(!b.tick(1, t), "{fps} fps at {t}");
            t += gap;
        }
    }
}

#[test]
fn a_stream_started_on_a_loaded_machine_starts_at_the_lowest_rung_and_climbs_as_the_encoder_allows() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    c.set_level(2, 0);
    c.start_low();
    let p = c.params();
    assert_eq!((p.fps, p.h, p.degraded, p.reason), (RUNGS[LOWEST].fps, fit((1920, 1080), RUNGS[LOWEST].scale, 0, u32::MAX).1, true, Reason::Load), "{p:?}: reduced for the load, not for a slow encoder");
    // A light encoder: a rung up once ten seconds and 60 frames have gone by, never in one jump.
    let mut t = 0;
    while c.rung() == LOWEST && t < 60_000 {
        t += 200;
        c.on_encoded(5.0, t);
    }
    assert_eq!(c.rung(), LOWEST - 1, "one rung up after {t} ms");
    assert!(t >= 10_000, "{t}");
    // A busy encoder does not climb: it stays where it is.
    let mut c = Controller::new((1920, 1080), false, false, 0);
    c.set_level(2, 0);
    c.start_low();
    for t in (0..60_000).step_by(200) {
        c.on_encoded(150.0, t);
    }
    assert_eq!(c.rung(), LOWEST);
    // A slow hardware encoder at the lowest rung it started at is not swapped for the software one, which costs the loaded machine more.
    let mut slow = Controller::new((1920, 1080), false, false, 0);
    slow.set_level(2, 0);
    slow.start_low();
    assert!((0..60_000).step_by(200).all(|t| slow.on_encoded(60.0, t).is_none()), "no UseSoftware while started low");
    // However far it climbs, the level's cap holds: 15 fps and 720 lines at L2.
    c.overuse.rung = 0;
    assert_eq!((c.params().fps, c.params().h), (15, 720));
}

#[test]
fn load_caps_and_the_software_encoder_only_ever_lower_and_say_why() {
    let mut c = Controller::new((3840, 2160), false, false, 0);
    let p = c.params();
    assert_eq!((p.fps, p.w, p.h, p.reason, p.degraded), (30, 1920, 1080, Reason::None, false), "a 4K monitor at the top rung is 1080p, and not reduced");
    c.set_level(1, 0);
    let p = c.params();
    assert_eq!((p.fps, p.h, p.reason), (20, 1080, Reason::Load));
    c.set_level(2, 0);
    assert_eq!((c.params().fps, c.params().h), (15, 720));
    c.set_level(3, 0);
    assert_eq!((c.params().fps, c.params().h, c.params().degraded), (8, 540, true));
    c.set_level(0, 0);
    c.set_software(true);
    let p = c.params();
    assert_eq!((p.fps, p.h, p.reason), (15, 720, Reason::Encoder));
    assert!(p.kbps <= SOFTWARE_MAX_KBPS);
    // A cap above what the ladder already asks changes nothing, and is not the reason.
    let mut c = Controller::new((1280, 720), false, false, 0);
    c.overuse.rung = 4;
    c.set_level(1, 0);
    let p = c.params();
    assert_eq!((p.fps, p.h, p.reason), (8, 720, Reason::Cpu));
}

#[test]
fn a_5k_or_ultrawide_monitor_is_shown_within_the_top_rung() {
    assert_eq!(fit((5120, 2880), 100, 0, u32::MAX), (1920, 1080), "5K: level 4 instead of no encoder at all");
    assert_eq!(fit((5120, 1440), 100, 0, u32::MAX), (1920, 540), "ultrawide: no wider than 1920");
    assert_eq!(fit((2560, 1440), 50, 0, u32::MAX), (960, 540), "half of the top rung's 1080 lines");
    assert_eq!(fit((3840, 2160), 50, 0, u32::MAX), (960, 540), "4K at half: 540 lines");
    assert_eq!(fit((3840, 2160), 50, 0, 720), (960, 540), "under a cap it does not reach");
    assert_eq!(fit((1366, 768), 100, 0, u32::MAX), (1366, 768), "smaller ones as they are");
    let c = Controller::new((5120, 2880), false, false, 0);
    assert!(!c.params().degraded);
}

#[test]
fn padding_on_the_wire_lowers_what_the_encoder_is_asked_for() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    assert_eq!(c.params().kbps, START_KBPS);
    for _ in 0..200 {
        c.bandwidth.on_wire(5_000, 10_000);
    }
    assert!((c.bandwidth.wire_factor() - 2.0).abs() < 0.01);
    assert!((c.params().kbps as i64 - i64::from(START_KBPS / 2)).abs() <= 2, "{}", c.params().kbps);
    c.bandwidth.on_wire(1, 100);
    assert!(c.bandwidth.wire_factor() <= 4.0, "a ratio is held to 4");
}

#[test]
fn frames_lost_on_the_way_never_hold_the_stream() {
    // A keyframe at 0 ms, then three deltas the daemon drops (its lane was full): nothing is acknowledged, so nothing more may be encoded.
    let mut f = Flight::default();
    let c = Controller::new((1920, 1080), false, false, 0);
    assert!(f.wants_key());
    f.sent(50_000);
    f.encoded(true, 0);
    f.acked(1);
    assert_eq!(f.inflight_bytes(), 0);
    for _ in 0..3 {
        f.sent(1000);
        f.encoded(false, 0);
    }
    assert_eq!((f.inflight(), f.inflight_bytes()), (3, 3000));
    assert!(!c.may_encode(f.inflight(), f.inflight_bytes(), Some(1000)), "the window is full");
    // The daemon says what it dropped and asks for a keyframe within the keyframe's second: the frames are given up, and nothing but a
    // keyframe is encoded, once its second is over.
    f.dropped_through(4);
    f.ask_key(500);
    assert_eq!((f.inflight(), f.inflight_bytes()), (0, 0));
    assert!(f.gated() && !f.wants_key(), "a delta now would only be dropped");
    f.tick(999);
    assert!(f.gated());
    f.tick(1000);
    assert!(f.wants_key() && !f.gated() && c.may_encode(f.inflight(), f.inflight_bytes(), Some(1000)), "the next frame is a keyframe, and it may go");
    f.sent(40_000);
    f.encoded(true, 1000);
    assert!(!f.wants_key());
    // A phone whose decoder failed asks later: the keyframe goes at once, whatever is in flight.
    for _ in 0..3 {
        f.sent(1000);
    }
    f.ask_key(5000);
    assert!(f.wants_key() && f.inflight() == 0 && f.inflight_bytes() == 0);
    // An acknowledgement is never for a frame that was not sent.
    let mut g = Flight::default();
    g.sent(10);
    g.acked(99);
    assert_eq!((g.inflight(), g.inflight_bytes()), (0, 0));
    g.sent(10);
    g.restart();
    assert!(g.wants_key() && g.inflight() == 0 && g.inflight_bytes() == 0);
}

#[test]
fn a_window_keeps_540_lines_at_the_lowest_rung() {
    let mut c = Controller::new((1280, 960), true, false, 0);
    c.overuse.rung = LOWEST;
    assert_eq!((c.params().w, c.params().h), (720, 540));
    let mut m = Controller::new((1280, 960), false, false, 0);
    m.overuse.rung = LOWEST;
    assert_eq!((m.params().w, m.params().h), (420, 316), "a monitor goes to a third");
}

#[test]
fn five_minutes_of_l3_pause_the_stream_until_the_person_resumes_it() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    c.set_level(3, 1000);
    assert_eq!(c.tick(0, 1000 + L3_PAUSE_MS - 1), None);
    assert_eq!(c.tick(0, 1000 + L3_PAUSE_MS), Some(Event::PausedForLoad));
    assert!(c.paused_for_load() && !c.may_encode(0, 0, None));
    assert_eq!(c.tick(0, 2000 + L3_PAUSE_MS), None, "said once");
    c.resume(2000 + L3_PAUSE_MS);
    assert!(c.may_encode(0, 0, None));
    assert_eq!(c.tick(0, 3000 + L3_PAUSE_MS), None, "five more minutes before the next");
    c.set_level(2, 4000 + L3_PAUSE_MS);
    assert_eq!(c.tick(0, 4000 + 3 * L3_PAUSE_MS), None, "not at L2");
}

#[test]
fn the_hardware_encoder_gives_way_only_when_slow_at_the_lowest_rung_for_five_seconds() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    let mut t = 0;
    // 50 ms a frame is shed by the ladder (it settles at 10 fps, where 50 ms is half the budget): no software for that.
    for i in 0..1200 {
        assert_eq!(c.on_encoded(50.0, i * 100), None);
    }
    assert!(c.rung() < LOWEST);
    // 300 ms a frame is too slow even at 5 fps: once at the lowest rung for five seconds, software.
    let mut c = Controller::new((1920, 1080), false, false, 0);
    let mut asked = None;
    while t < 120_000 && asked.is_none() {
        asked = c.on_encoded(300.0, t).map(|e| (e, t, c.rung()));
        t += 100;
    }
    let (event, at, rung_then) = asked.expect("asked for software");
    assert_eq!((event, rung_then), (Event::UseSoftware, LOWEST));
    assert!(at >= 5000);
    assert_eq!(c.on_encoded(300.0, t), None, "asked once");
    let mut fast = Controller::new((1920, 1080), false, false, 0);
    fast.overuse.rung = LOWEST;
    for i in 0..200 {
        assert_eq!(fast.on_encoded(20.0, i * 100), None);
    }
}

#[test]
fn frames_wait_for_the_phone_and_for_the_rung_s_interval() {
    let mut c = Controller::new((1920, 1080), false, false, 0);
    assert!(c.may_encode(0, 0, None));
    assert!(c.may_encode(2, 0, Some(40)));
    assert!(!c.may_encode(MIN_WINDOW, 0, Some(1000)), "the window is full");
    assert!(!c.may_encode(0, 0, Some(20)), "30 fps: not before 33 ms");
    assert!(c.may_encode(0, 0, Some(33)));
    c.overuse.rung = 2;
    assert!(!c.may_encode(0, 0, Some(60)) && c.may_encode(0, 0, Some(67)), "15 fps");
}

#[test]
fn keyframes_come_at_most_once_a_second_and_requests_are_not_lost() {
    let mut g = KeyframeGate::default();
    assert!(g.request(0));
    assert!(!g.request(200) && !g.request(400), "within the second: wait");
    assert!(!g.due(900));
    assert!(g.due(1000), "the waiting ones become one");
    assert!(!g.due(1500));
    g.made(3000);
    assert!(!g.request(3500));
    assert!(g.due(4000));
    assert!(g.request(6000));
}

#[test]
fn a_second_s_report_has_the_rate_the_size_and_why() {
    let mut s = Stats::new(0);
    for i in 0..30 {
        s.frame(if i == 0 { 60_000 } else { 6_000 }, i == 0, 4.0 + f64::from(i % 5));
    }
    s.dropped_encoder = 2;
    for i in 0..30u64 {
        s.timing(i * 33, 40.0 + (i % 10) as f64, 2.0);
        s.ack(60 + (i % 3) as u32 * 10);
    }
    s.top_off = 4;
    s.dxgi_first_full = Some(1);
    s.link_cuts = CutCounts { queueing: 0, window: 1, size: 0 };
    s.inflight_limit = 6;
    s.cut(Cut { rule: CutRule::Window, from_kbps: 1500, to_kbps: 1275, rtt_recent_ms: Some(32), rtt_base_ms: Some(30), link_full_ms: 1020, inflight: 3 });
    let p = Params { fps: 30, w: 1920, h: 1080, kbps: 1500, reason: Reason::None, degraded: false };
    assert!(s.report(999, &p, 0, false, Some(true)).is_none());
    let r = s.report(1000, &p, 1, false, Some(false)).unwrap();
    assert_eq!((r.fps, r.kbps, r.dropped, r.encoder, r.level), (30, (60_000 + 29 * 6_000) * 8 / 1000, 2, "hw", 1));
    assert_eq!(r.idr_ratio, Some(10.0));
    assert_eq!(r.encode_ms_p95, 8.0);
    assert_eq!(serde_json::to_value(&r).unwrap()["reason"], "none");
    assert_eq!(serde_json::to_value(&r).unwrap()["crisp"], false, "crisp text off for now");
    let st = &r.stages;
    assert_eq!((st.capture_to_send_ms_p50, st.capture_to_send_ms_p95, st.convert_ms_p95, st.send_interval_ms_p95), (Some(45.0), Some(49.0), Some(2.0), Some(33.0)));
    assert_eq!((st.ack_rtt_ms_p50, st.ack_rtt_ms_p95, st.top_off, st.held), (Some(70.0), Some(80.0), 4, 0));
    // Which rule cut, and what it saw: by rule in the stages, each cut once in the report for the daemon's log.
    assert_eq!((st.link_cuts, st.link_cuts_window, st.link_cuts_queueing, st.link_cuts_size), (1, 1, 0, 0));
    assert_eq!((st.last_cut_queueing_ms, st.last_cut_link_full_ms, st.last_cut_inflight, st.inflight_limit), (Some(2), Some(1020), Some(3), 6));
    assert_eq!(serde_json::to_value(&r).unwrap()["cuts"][0]["rule"], "window");
    assert_eq!(s.report(1500, &p, 0, true, None), None, "counters started again");
    s.timing(2000, 10.0, 1.0);
    let later = s.report(2000, &p, 0, false, None).unwrap();
    assert!(later.cuts.is_empty() && serde_json::to_value(&later).unwrap().get("cuts").is_none(), "each cut is reported once");
    assert_eq!(later.stages.last_cut_link_full_ms, Some(1020), "the last cut's figures stay");
    let later = later.stages;
    assert_eq!(later.send_interval_ms_p95, Some(1043.0), "the interval carries on from the last frame before the report");
    assert_eq!(later.dxgi_first_full, Some(1), "said once, kept in every report after");
}
