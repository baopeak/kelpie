//! A phone's view of this computer's screen: a monitor or one window, as H.264, and the phone's input back.
//!
//! The helper `kelpie-screen` (spawned by the Kelpie app, which alone can: `provider` kind `screen`) captures and encodes; the app hands each
//! media message to this broker as `provider.event {sc, kind: "media", data}` (base64 on the local pipe), and the broker sends it to the phone
//! as a binary message on the phone's encrypted link (`mobile::lanes`, the media lane). JSON goes beside it: `sc_state`, `sc_stats`, `sc_fhb`,
//! `sc_end`. Like a browser pane's takeover (`takeover`), and with the same rules:
//!
//! - **A hold** is keyed by its device, the link connection and the provider's connection, rests on a grant flag (`Mobile::grant`) that a
//!   revoke, a lower permission, the app lock and phone access going off clear at once, and on the record as it is now (`control_held`, looked
//!   at again by its task); every input checks it, and its own task lets go within `WATCH`. A dropped link keeps it `SCREEN_REBIND_WINDOW` for
//!   the same device's next connection only (the same connection asking again keeps it, its picture started again from a keyframe; a newer
//!   connection of the device takes it over at once, `mobile::connection_opened`). **One screen at a time**: a start reserves the screen for its whole length, so a second one that comes
//!   meanwhile is refused as in use, and the first holder keeps it.
//! - **Flow:** the link is TCP, so nothing is lost and nothing should pile up. The helper encodes only while fewer frames than its window wait
//!   for the phone's acknowledgement (`sc_ack`, forwarded with its round trip as `screen.flow`, which also says how long the link's window has
//!   been full, counted here: the helper's bitrate is cut for that, never for its own count, which holds this computer's part of the way). The
//!   window is 3 frames and 192 KiB until the helper says otherwise (`window`): with `win` in each flow the daemon says it takes that, and the
//!   helper then sizes it to the round trip and the frame rate (`kelpie_screen::control::Controller::window`). Should the lane still be full, or
//!   more than the window's bytes wait, video is dropped up to the next keyframe, which is asked for at most once a second: a decoder given a
//!   frame whose reference never came would show garbage. **What is dropped is said**: `screen.flow` carries `dropped_through`, so the helper
//!   never waits for an acknowledgement that cannot come, and `lost_tiles`, since a dropped frame may have carried the unpaint of a crisp tile.
//!   What the phone may never have got is given up here as well (`forget_in_flight`): when it asks for a keyframe, when it asks for the screen
//!   again on the same connection, and when a frame has waited `LOST_AFTER` (behind the relay a phone asleep loses what was sent meanwhile
//!   while this side's connection stays up). Otherwise those frames would fill the window for good and hold back the very keyframe that ends
//!   the wait, and the picture, stale, would drop every touch too.
//!   Tiles go only while the lane has room for video beside them; the cursor never waits behind video: its latest place goes in a slot the
//!   writer takes before the media lane (`mobile::CursorSlot`). `screen.flow` also carries the bytes on the wire for the bytes of media (the link
//!   pads every message), so the encoder is asked for what the link really carries.
//! - **Input** older than 1 s by the computer's clock is dropped, and so is input while the phone's picture is stale (a frame unacknowledged
//!   for `STALE_AFTER`, or a keyframe owed for as long); at most `INPUT_PER_SECOND` messages a second. Text goes with an answer of its own,
//!   which the phone's connection does not wait for (`text_begin`): input that comes while text is typed waits for it here, in order.
//!   None of it is logged: the audit log has the start (the program, or a monitor) and the end.
//! - **Sharpen** (`sc_sharpen`): while crisp text is off for a slow link, the part of the picture the phone shows is sent crisp once, at most
//!   every `SHARPEN_GAP`.
//!
//! Through the relay only when the person allowed it on the computer (*See and control the screen without Tailscale*), with the phone's lock on, a
//! window open and a fresh Face ID for each new screen (`mobile::screen_policy`); such a screen is held to the relay WebSocket's rate and monthly
//! allowance, and ends within a look of its task when the switch goes off. A pane's takeover never goes through the relay.
//!
//! **Peer to peer** (`rtc`): the picture can leave the link for WebRTC data channels straight to the phone, set up inside the link; the hold's
//! media and cursor then go to the peer, and its acknowledgements and input come back on it, under the same rules. A failed peer gives the
//! picture back to the link when that way may be used, else the screen ends.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use kelpie_screen::control::{MAX_WINDOW, MAX_WINDOW_BYTES, MIN_WINDOW, MIN_WINDOW_BYTES};
use kelpie_screen::wire::{self, KIND_CURSOR, KIND_TILE, KIND_VIDEO};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::sync::{mpsc, Notify};
use tokio::time::Instant;

use crate::daemon::Daemon;
use crate::load::Level;
use crate::mobile::screen_policy::Via;
use crate::mobile::CursorSlot;
use crate::session::now_millis;
use crate::takeover::{Refused, IDLE_STOP, INPUT_PER_SECOND, INPUT_TTL_MS};

mod rtc;

const WATCH: Duration = Duration::from_millis(250);
pub const HEARTBEAT: Duration = Duration::from_secs(1);
/// A dropped link keeps a screen this long for the same device's next connection: long enough for a phone moving from Wi-Fi to mobile data, or
/// a relay that restarts. A pane's takeover keeps its own, shorter one (`takeover::REBIND_WINDOW`).
pub const SCREEN_REBIND_WINDOW: Duration = Duration::from_secs(45);
/// The computer's clipboard for the phone (`sc_copied`): how long the app may take to read it, and the most characters sent.
const COPIED_LIMIT: Duration = Duration::from_secs(3);
const MAX_COPIED: usize = 20_000;
/// One Sharpen at most this often.
pub const SHARPEN_GAP: Duration = Duration::from_secs(3);
/// Input messages that wait for a text being typed, at most (more are dropped: the phone sends a few a second).
const MAX_AFTER_TEXT: usize = 32;
/// The phone's picture is stale when a frame waited this long for its acknowledgement, or a keyframe has been owed this long: input is not sent.
pub const STALE_AFTER: Duration = Duration::from_secs(2);
/// Room the media lane keeps for video: a tile goes only with at least this many places free.
pub const ROOM_FOR_VIDEO: usize = 3;
const KEY_GAP: Duration = Duration::from_secs(1);
/// A frame unacknowledged this long never reached the phone (a phone asleep behind the relay, whose connection here stayed up): what is in
/// flight is given up and a keyframe asked for, as when the phone itself asks for one.
const LOST_AFTER: Duration = Duration::from_secs(10);
/// Starting the helper and its first look can take a while on a busy machine. The app answers within its own shorter budget.
pub const START_LIMIT: Duration = Duration::from_secs(15);
/// New screens are refused with less memory free than this (MiB): what a stream takes on this computer, with room to spare for the rest of
/// the machine. The helper's capture, colour conversion, encoder and peer measured at most 170 MiB of its own and 72 MiB of GPU memory shared
/// with the system for a 1080p monitor at full quality, peer to peer (a window started low: 100 and 32), so the floor is about 2.5 times
/// that. A share of all memory would refuse an 8 GB computer most of the day while a stream needs a small part of what is free.
pub const MIN_FREE_MB: u64 = 600;

fn refused(code: &'static str, message: impl Into<String>) -> Refused {
    Refused { code, message: message.into(), reason: None, busy: None }
}

/// What the load lets a new screen do.
#[derive(Debug, PartialEq)]
pub enum Admit {
    /// Start, at what the level allows.
    Start,
    /// Start at the lowest rung, and climb as the load allows (the helper is told the level: `start_low`).
    Low,
    /// Refused: the computer is overloaded, or has too little memory free for a stream.
    Busy(Refused),
}

/// Whether a new screen may start under `status`, with what the last second `measured` (none while the test hook pins the load: the level
/// then stands for everything). L3 refuses, and so does free memory under `MIN_FREE_MB`; L2 starts low. A refusal says why, with the numbers.
/// L3 includes memory under 8 % free (`load::Sample::wants`), which on a computer of about 7.5 GB or more is reached before the floor, with
/// gigabytes still free on a large one: an L3 that memory causes (`Status::short_of_memory`) with nothing else asking for L3 in the last
/// second (`Sample::asks_l3_without_memory`: lag over 200 ms) and at least the floor measured free starts low as L2 does; reasons that ask for
/// less (some lag, the CPU, heat, battery saver) do not stop it. The helper is told the level without memory (`Load::stream_level`): memory alone
/// never lowers the picture nor pauses it, so such a start is at full quality.
pub fn admit(status: &crate::load::Status, measured: Option<&crate::load::Sample>) -> Admit {
    let free_mb = measured.and_then(|m| m.reading.memory_free_mb);
    let short = free_mb.is_some_and(|mb| mb < MIN_FREE_MB);
    let enough = free_mb.is_some_and(|mb| mb >= MIN_FREE_MB);
    let other_l3 = measured.is_some_and(|m| m.asks_l3_without_memory());
    if (status.level < Level::L3 || (status.short_of_memory() && !other_l3 && enough)) && !short {
        return if status.level >= Level::L2 { Admit::Low } else { Admit::Start };
    }
    // The reason the phone names, from what was measured: memory when it is under the floor, or short enough to overload the machine with
    // how much is free unknown; else the first of the level's other reasons in `BUSY_REASONS` (a computer held at L2 for memory and overloaded
    // by lag is refused for the lag). With the floor free, memory is not what refuses: the lag that asks for L3 on its own is named, even
    // before the level has taken it in, else the level's other reasons.
    let memory = short || (status.level >= Level::L3 && !enough && measured.is_some_and(|m| m.reading.short_of_memory()));
    let first = |skip_memory: bool| BUSY_REASONS.iter().copied().filter(|k| !skip_memory || *k != "memory").find(|k| status.reasons.iter().any(|r| r == k));
    let lag = (enough && other_l3).then_some("lag");
    let reason = if memory { "memory" } else { lag.or_else(|| first(enough)).unwrap_or("load") };
    let reading = measured.map(|m| &m.reading);
    let whole = |v: Option<f64>| v.filter(|v| v.is_finite()).map(|v| v.round() as u64);
    let pct = whole(reading.and_then(|r| r.memory_free));
    let cpu = whole(reading.and_then(|r| r.cpu));
    let lag = whole(measured.map(|m| m.lag_p95_ms));
    let busy = json!({"level": status.level.number(), "reasons": status.reasons, "reason": reason, "memory_free": pct, "memory_free_mb": free_mb, "min_free_mb": MIN_FREE_MB, "cpu": cpu, "lag_ms": lag});
    let message = match (reason, pct, free_mb, cpu) {
        ("memory", Some(pct), Some(mb), _) => format!("Only {pct} % of the computer's memory is free ({mb} MB). Close some programs on it, then try again."),
        ("memory", ..) => "The computer is short of memory. Close some programs on it, then try again.".to_string(),
        ("cpu", _, _, Some(cpu)) => format!("The computer's processor is fully busy ({cpu} %). Try again when it is less busy."),
        ("lag", ..) => "The computer is responding slowly. Try again when it is less busy.".to_string(),
        ("thermal", ..) => "The computer is too hot and slowed itself down. Try again when it has cooled.".to_string(),
        _ => "The computer is too busy to show its screen now. Try again in a moment.".to_string(),
    };
    Admit::Busy(Refused { code: "host_busy", message, reason: Some(reason), busy: Some(busy) })
}

/// The reasons a refusal names, the first the load gives in this order (`load::Sample::wants`), when memory is not short (`admit` names it
/// then): the event loop's lag raises it to L3; the CPU and heat hold it at L2; memory last, for a level held a moment after memory came back
/// or pinned by the test hook.
const BUSY_REASONS: &[&str] = &["lag", "cpu", "thermal", "memory"];

/// The phone connection a verb came on.
pub struct Phone<'a> {
    pub device: &'a str,
    pub name: &'a str,
    pub conn: u64,
    /// Its JSON lane, its media lane and its cursor slot.
    pub out: &'a mpsc::Sender<String>,
    pub media: &'a mpsc::Sender<Vec<u8>>,
    pub cursor: &'a CursorSlot,
    /// A page in a browser (its rule is a page's whatever its record), and a connection through the relay.
    pub browser: bool,
    pub relay: bool,
}

/// The connection a hold sends on.
#[derive(Clone)]
struct Link {
    conn: u64,
    out: mpsc::Sender<String>,
    media: mpsc::Sender<Vec<u8>>,
    cursor: CursorSlot,
}

impl Link {
    fn of(phone: &Phone<'_>) -> Link {
        Link { conn: phone.conn, out: phone.out.clone(), media: phone.media.clone(), cursor: phone.cursor.clone() }
    }
}

struct State {
    conn: Option<Link>,
    gone_at: Option<Instant>,
    /// Video frames sent and not acknowledged: number, when, size.
    sent: VecDeque<(u32, Instant, usize)>,
    /// Since when the link's window has been full (`note_window`): what the helper's controller cuts for, measured here, where frames
    /// leave for the phone and its acknowledgements arrive, so that neither the way to the helper nor its own loop counts as the link.
    full_since: Option<Instant>,
    /// The window the helper keeps: frames and bytes sent and not acknowledged, at most (3 and 192 KiB until it says otherwise).
    window: (u32, usize),
    unacked: usize,
    acked: u32,
    /// The last video frame dropped here: the helper hears it, and stops counting those frames as in flight.
    dropped_through: u32,
    /// Video is dropped until a keyframe, which was asked for, since then.
    need_key: bool,
    need_key_since: Instant,
    key_asked: Option<Instant>,
    last_input: Instant,
    last_beat: Instant,
    /// A tile could not be sent, or a frame that may have carried an unpaint was dropped: the helper paints every still cell again.
    lost_tiles: bool,
    /// Media bytes sent and what they took on the wire, since the helper was last told.
    raw: u64,
    wire: u64,
    inputs: (Instant, u32),
    /// A `down` went to the app and no `up` after it: the one thing a dropped message may still send is a `release`.
    held: bool,
    /// The highest video frame sent to the phone: an acknowledgement is never taken past it (a frame of a stream before could carry more).
    last_seq: u32,
    level: Level,
    idle: Duration,
    rebind: Duration,
    /// The number of the last pause or resume told to the app: those are sent after the lock is let go, so two may arrive out of order, and the
    /// app keeps the newest.
    version: u64,
    /// When the phone last asked for Sharpen.
    sharpened: Option<Instant>,
    /// A text is being typed: input that comes meanwhile waits for it (`after_text`, with when it came), so that text then Enter keep their
    /// order; what has waited longer than the 1 s any input may be old is dropped then, as it would have been on its own.
    typing: bool,
    after_text: Vec<(Instant, Vec<Value>)>,
    /// What went on the wire through the relay since the hold's task last counted it (`Mobile::count_relay_screen`).
    relay_bytes: u64,
    /// The picture goes peer to peer (on `rtc`; with none yet, it waits for one and nothing goes), not on the link.
    on_p2p: bool,
    /// Peer to peer only: a peer that fails ends the screen instead of giving the picture back to the link.
    p2p_only: bool,
    /// The peer the picture goes on, and one being opened (the first, or a new one after the phone's network changed).
    rtc: Option<rtc::Side>,
    rtc_next: Option<rtc::Side>,
    /// The helper was paused until a peer opens; since when the picture has waited for one.
    paused_for_p2p: bool,
    p2p_waiting: Option<Instant>,
    /// Peer to peer: bytes the phone acknowledged since the peer's last stats, and the rate the stream is held under while the media channel
    /// stays full (kbps), with how many clear stats in a row since it last tightened.
    acked_bytes: u64,
    ceiling: Option<u32>,
    clear_stats: u8,
    /// The phone's offers so far: an answer made for an older one (a slow STUN look-up) is not kept over a newer one.
    offers: u64,
    /// An `sc_path` said while the link was away: the next connection hears it (`rebind`).
    unsent_path: Option<String>,
    /// TURN credentials minted for this screen (`sc_rtc_servers`); whether the peer's pair goes through TURN now, as its stats last said (None
    /// before a new peer's first); what went through TURN in
    /// this screen, and since the hold's task last counted it; the peer's own count at its last stats (peer id, bytes); a renewal under way;
    /// and the screen's TURN allowance spent (no new credential for it).
    turn: Option<crate::mobile::turn::Minted>,
    turn_path: Option<bool>,
    turn_bytes: u64,
    turn_unsaved: u64,
    peer_bytes: (u64, u64),
    turn_renewing: bool,
    turn_capped: bool,
}

pub struct Hold {
    sc: String,
    device: String,
    provider: u64,
    /// What it rests on: the phone's page and the way it started (`Mobile::screen_held`). A screen stays on that way: a phone that comes back the
    /// other way ends it (`Broker::rebind`), so that a screen through the relay is always held to the relay's rule, rate and count.
    browser: bool,
    relay: bool,
    /// Held to the relay WebSocket's rate while on the link (a page through the relay; the native app is not).
    capped: bool,
    grant: Arc<AtomicBool>,
    ended: AtomicBool,
    wake: Notify,
    state: Mutex<State>,
}

impl Hold {
    fn live(&self) -> bool {
        !self.ended.load(Ordering::SeqCst) && self.grant.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
pub struct Broker {
    holds: Mutex<HashMap<String, Arc<Hold>>>,
    /// A start under way: the screen is reserved for it.
    starting: Mutex<bool>,
    /// Screens whose media came before their hold existed (the helper streams as soon as it starts, before the app's answer reaches the
    /// daemon): those frames were dropped unseen, so when the hold is made a keyframe is asked for at once. Without it the helper would count
    /// them as in flight for good, encode nothing more, and the hold would hold the phone's input back waiting for a keyframe nobody asked for.
    orphans: Mutex<VecDeque<String>>,
}

/// The screen reserved for a start, until it is dropped.
struct Starting<'a>(&'a Broker);

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        *self.0.starting.lock() = false;
    }
}

fn short(v: Option<&Value>, n: usize) -> String {
    v.and_then(Value::as_str).unwrap_or_default().chars().filter(|c| !c.is_control()).take(n).collect()
}

/// An executable's file name as the audit log has it (`Code.exe`): a name only, never a path, nothing else.
fn program(v: Option<&Value>) -> String {
    let name: String = short(v, 200).rsplit(['\\', '/']).next().unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ')).take(60).collect();
    if name.trim().is_empty() {
        "unknown program".into()
    } else {
        name
    }
}

/// What a message of `len` bytes takes on the link: chunks of `MAX_CHUNK`, each with its header byte and tag, the last padded to its bucket
/// (`kelpie_link::PAD_BUCKETS`). Phones that read padded chunks are all of them now, so it is counted for every phone.
pub fn wire_len(len: usize) -> usize {
    const TAG: usize = 16;
    let chunk = kelpie_link::MAX_CHUNK;
    let (full, rest) = (len / chunk, len % chunk);
    let mut total = full * (chunk + 1 + TAG);
    if rest > 0 || full == 0 {
        let plain = rest + 1;
        total += kelpie_link::PAD_BUCKETS.iter().copied().find(|b| *b >= plain).unwrap_or(plain) + TAG;
    }
    total
}

/// The app's `screen.pause` for a hold, numbered under its lock.
fn pause_notice(st: &mut State, sc: &str, paused: bool) -> Value {
    st.version += 1;
    json!({"sc": sc, "paused": paused, "v": st.version})
}

fn end_message(sc: &str, reason: &str) -> String {
    json!({"type": "sc_end", "sc": sc, "reason": reason, "server_ts": now_millis()}).to_string()
}

/// Why a stream ended, as the phone knows the words.
const END_REASONS: &[&str] = &["hotkey", "closed", "desktop", "encoder_failed", "app_closed", "replaced", "display_changed", "failed", "device_lost", "no_screen_permission"];
/// What the helper says about the picture, as the phone knows the words.
const STATES: &[&str] = &["live", "locked", "secure_desktop", "closed", "minimized", "elevated", "covered", "covered_dialog", "paused_load", "blocked", "not_front", "secure_input"];

/// Which computer this is, as the phone's key bar and texts need it (⌘ ⌥ ⌃ ⇧ on a Mac): the daemon runs on the computer it shares.
const HOST_OS: &str = if cfg!(target_os = "macos") { "mac" } else { "windows" };

const NO_SCREEN_PERMISSION: &str = "The Mac has not allowed Kelpie to record the screen. Allow it in System Settings → Privacy & Security → Screen Recording, on the Mac, then quit and open Kelpie again.";
const NO_ACCESSIBILITY: &str = "Not typed: the Mac has not allowed Kelpie to control it. Allow it in System Settings → Privacy & Security → Accessibility, on the Mac.";

/// A permission the Mac has not given, which the helper names first in its error (`no_screen_permission: …`, `no_accessibility: …`), as a
/// refusal with its own code and a plain text of the daemon's (never the helper's words).
fn permission_refusal(e: &str) -> Option<Refused> {
    if e.starts_with("no_screen_permission") {
        Some(refused("no_screen_permission", NO_SCREEN_PERMISSION))
    } else if e.starts_with("no_accessibility") {
        Some(refused("no_accessibility", NO_ACCESSIBILITY))
    } else {
        None
    }
}

/// A target as the phone is told it: only known fields, short strings.
/// The stage timings a stats event may carry (`kelpie_screen::control::Stages`).
const STAGE_FIELDS: &[&str] = &[
    "capture_to_send_ms_p50", "capture_to_send_ms_p95", "convert_ms_p95", "encode_ms_p50", "send_interval_ms_p95", "ack_rtt_ms_p50", "ack_rtt_ms_p95", "top_off", "big_frames", "held", "first_output_ms", "dxgi_first_full",
    "link_cuts", "link_cuts_queueing", "link_cuts_window", "link_cuts_size", "last_cut_queueing_ms", "last_cut_link_full_ms", "last_cut_inflight", "inflight_limit",
];

fn target_row(t: &Value) -> Option<Value> {
    let id = t["id"].as_str().filter(|s| kelpie_screen::targets::TargetId::parse(s).is_some())?;
    let kind = t["kind"].as_str().filter(|k| matches!(*k, "monitor" | "window"))?;
    let shortcut = t["shortcut"].as_str().filter(|s| matches!(*s, "ide" | "kelpie"));
    let n = |k: &str| t[k].as_i64().map_or(0, |v| v.clamp(0, 100_000));
    Some(json!({"id": id, "kind": kind, "title": short(t.get("title"), 120), "app": short(t.get("app"), 60), "shortcut": shortcut, "w": n("w"), "h": n("h"), "minimized": t["minimized"].as_bool() == Some(true), "primary": t["primary"].as_bool() == Some(true)}))
}

impl Broker {
    fn hold(&self, sc: &str) -> Option<Arc<Hold>> {
        self.holds.lock().get(sc).cloned()
    }

    /// The hold `sc`, if it is this device's, still live, and on this connection.
    fn held_here(&self, phone: &Phone<'_>, req: &Value) -> Result<Arc<Hold>, Refused> {
        let sc = req["sc"].as_str().unwrap_or_default();
        let hold = self.hold(sc).filter(|h| h.device == phone.device).ok_or_else(|| refused("sc_gone", "That screen has ended."))?;
        if !hold.live() {
            return Err(refused("sc_gone", "That screen has ended."));
        }
        if hold.state.lock().conn.as_ref().map(|l| l.conn) != Some(phone.conn) {
            return Err(refused("sc_elsewhere", "That screen is on another connection."));
        }
        Ok(hold)
    }

    /// Whether one more input message fits in this second.
    fn input_allowed(hold: &Hold) -> bool {
        let mut st = hold.state.lock();
        let now = Instant::now();
        if now.duration_since(st.inputs.0) >= Duration::from_secs(1) {
            st.inputs = (now, 0);
        }
        st.inputs.1 += 1;
        st.inputs.1 <= INPUT_PER_SECOND
    }

    /// Whether the phone's picture is too old to act on.
    fn stale(st: &State) -> bool {
        st.sent.front().is_some_and(|(_, at, _)| at.elapsed() >= STALE_AFTER) || (st.need_key && st.need_key_since.elapsed() >= STALE_AFTER)
    }

    /// Ends hold `sc`: the phone and the app are told (the app only when it did not end it itself), and the audit log has it.
    pub fn end(&self, d: &Daemon, sc: &str, reason: &str, tell_app: bool) {
        let Some(hold) = self.holds.lock().remove(sc) else { return };
        if hold.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        hold.wake.notify_one();
        // Its peers end with it, and its TURN credentials.
        let (conn, peers, turn) = {
            let mut st = hold.state.lock();
            (st.conn.take(), (st.rtc.take(), st.rtc_next.take()), st.turn.take())
        };
        drop(peers);
        if let Some(turn) = turn {
            rtc::revoke_later(d, turn.username);
        }
        if let Some(Link { out, .. }) = conn {
            if let Err(mpsc::error::TrySendError::Full(msg)) = out.try_send(end_message(sc, reason)) {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let _ = tokio::time::timeout(Duration::from_secs(5), out.send(msg)).await;
                    });
                }
            }
        }
        if tell_app {
            d.providers.notify("screen", "screen.stop", json!({"sc": sc, "reason": reason}));
        }
        d.mobile.audit(&hold.device, "screen_stop", reason);
        if hold.relay {
            let left = std::mem::take(&mut hold.state.lock().relay_bytes);
            d.mobile.count_relay_screen(left);
            d.mobile.save_relay_screen_use();
        }
    }

    /// The link connection `conn` closed: its holds wait for the same device's next one, and the helper stops encoding meanwhile.
    pub fn link_closed(&self, d: &Daemon, conn: u64) {
        let gone: Vec<Value> = self
            .holds
            .lock()
            .values()
            .filter_map(|h| {
                let mut st = h.state.lock();
                if !st.conn.as_ref().is_some_and(|l| l.conn == conn) {
                    return None;
                }
                Self::set_gone(&mut st);
                Some(pause_notice(&mut st, &h.sc, true))
            })
            .collect();
        for params in gone {
            d.providers.notify("screen", "screen.pause", params);
        }
    }

    /// The link's window is full from when as many video frames as the helper's window sent from here wait for the phone, until fewer do.
    fn note_window(st: &mut State) {
        if st.sent.len() >= st.window.0 as usize {
            st.full_since.get_or_insert_with(Instant::now);
        } else {
            st.full_since = None;
        }
    }

    /// What the phone has not acknowledged is given up: it said it lost it (it asked for a keyframe, or for the screen again on the same
    /// connection), or it waited `LOST_AFTER`. The helper gives it up too on the keyframe asked for next (`dropped_through` says how far).
    /// Without it a window full of frames the phone never got would hold back even that keyframe (the byte check in `media`), for good, and
    /// keep the picture stale, so that every touch was dropped too.
    fn forget_in_flight(st: &mut State) {
        if !st.sent.is_empty() {
            st.dropped_through = st.dropped_through.max(st.last_seq);
        }
        st.sent.clear();
        st.unacked = 0;
        st.full_since = None;
    }

    fn set_gone(st: &mut State) {
        st.conn = None;
        st.gone_at = Some(Instant::now());
        st.sent.clear();
        st.full_since = None;
        st.unacked = 0;
        st.need_key = true;
        st.need_key_since = Instant::now();
    }

    /// The provider's connection is gone: every hold it had ends.
    pub fn provider_gone(&self, d: &Daemon, client: u64) {
        let gone: Vec<String> = self.holds.lock().values().filter(|h| h.provider == client).map(|h| h.sc.clone()).collect();
        for sc in gone {
            self.end(d, &sc, "app_closed", false);
        }
    }

    /// Whether `provider.event` params are this broker's.
    pub fn owns_event(params: &Value) -> bool {
        params.get("sc").is_some()
    }

    /// `provider.event` from `client`: media, a state, the stats, or a stream the helper ended. Only the hold's own provider is heard.
    pub fn on_event(&self, d: &Daemon, client: u64, params: &Value) {
        let sc = params["sc"].as_str().unwrap_or_default();
        let Some(hold) = self.hold(sc).filter(|h| h.provider == client) else {
            if params["kind"] == "media" && *self.starting.lock() {
                let mut orphans = self.orphans.lock();
                if !orphans.iter().any(|s| s == sc) {
                    orphans.push_back(sc.to_string());
                    while orphans.len() > 8 {
                        orphans.pop_front();
                    }
                }
            }
            return;
        };
        match params["kind"].as_str() {
            Some("media") => {
                let Some(bytes) = params["data"].as_str().and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()) else { return };
                self.media(d, &hold, bytes);
            }
            // The helper's window, sized to the link (only after this daemon said it takes one): within the bounds whatever it says.
            Some("window") => {
                let frames = params["frames"].as_u64().map_or(MIN_WINDOW, |f| f.clamp(u64::from(MIN_WINDOW), u64::from(MAX_WINDOW)) as u32);
                let bytes = params["bytes"].as_u64().map_or(MIN_WINDOW_BYTES, |b| b.clamp(MIN_WINDOW_BYTES as u64, MAX_WINDOW_BYTES as u64) as usize);
                let mut st = hold.state.lock();
                st.window = (frames, bytes);
                Self::note_window(&mut st);
            }
            Some("state") => {
                if let Some(state) = params["state"].as_str().filter(|s| STATES.contains(s)) {
                    self.tell(&hold, json!({"type": "sc_state", "sc": sc, "state": state, "server_ts": now_millis()}));
                }
            }
            Some("stats") => {
                let s = &params["stats"];
                let n = |k: &str| s[k].as_f64().filter(|v| v.is_finite()).map_or(json!(null), |v| json!((v * 10.0).round() / 10.0));
                let reason = s["reason"].as_str().filter(|r| matches!(*r, "none" | "cpu" | "bandwidth" | "load" | "encoder")).unwrap_or("none");
                let encoder = s["encoder"].as_str().filter(|e| matches!(*e, "hw" | "sw")).unwrap_or("hw");
                // The stages' timings for the measurement plan (`kelpie_screen::control::Stages`): known numbers only.
                let stages: serde_json::Map<String, Value> = STAGE_FIELDS.iter().map(|k| (k.to_string(), s["stages"][*k].as_f64().filter(|v| v.is_finite() && *v >= 0.0).map_or(json!(null), |v| json!((v * 10.0).round() / 10.0)))).collect();
                // Each cut of the bitrate, with the rule that made it and what it saw: why a stream got worse, in the daemon's log.
                for c in s["cuts"].as_array().into_iter().flatten().take(16) {
                    let Some(rule) = c["rule"].as_str().filter(|r| matches!(*r, "queueing" | "window" | "size")) else { continue };
                    let n = |k: &str| c[k].as_u64();
                    tracing::info!(sc, rule, from_kbps = ?n("from_kbps"), to_kbps = ?n("to_kbps"), rtt_recent_ms = ?n("rtt_recent_ms"), rtt_base_ms = ?n("rtt_base_ms"), link_full_ms = ?n("link_full_ms"), inflight = ?n("inflight"), "screen bandwidth cut");
                }
                let turn_mb = { let st = hold.state.lock(); (st.turn_bytes > 0).then(|| st.turn_bytes / (1024 * 1024)) };
                self.tell(&hold, json!({"type": "sc_stats", "sc": sc, "turn_mb": turn_mb, "fps": n("fps"), "w": n("w"), "h": n("h"), "kbps": n("kbps"), "encode_ms_p95": n("encode_ms_p95"), "dropped": n("dropped"), "reason": reason, "degraded": s["degraded"].as_bool() == Some(true), "level": n("level"), "encoder": encoder, "idr_ratio": n("idr_ratio"), "crisp": s["crisp"].as_bool(), "stages": stages}));
            }
            Some("encoder") => {
                let encoder = params["encoder"].as_str().filter(|e| matches!(*e, "hw" | "sw")).unwrap_or("hw");
                // Which encoder, and which low-latency settings it refused or did not keep: in the daemon's log, for the per-vendor table.
                let name = short(params.get("name"), 80);
                let refused: Vec<String> = params["refused"].as_array().map(|a| a.iter().take(16).filter_map(|s| s.as_str()).map(|s| s.chars().filter(|c| !c.is_control()).take(60).collect()).collect()).unwrap_or_default();
                // `why`: what made it the software encoder (a slow or failed hardware one, or graphics without video support).
                let why = short(params.get("why"), 160);
                tracing::info!(encoder = %name, kind = encoder, refused = ?refused, first_output_ms = ?params["first_output_ms"].as_f64(), why = %why, "screen encoder");
                self.tell(&hold, json!({"type": "sc_state", "sc": sc, "encoder": encoder, "state": "encoder"}));
            }
            Some("ended") => {
                let reason = params["reason"].as_str().and_then(|r| END_REASONS.iter().copied().find(|x| *x == r)).unwrap_or("app");
                self.end(d, sc, reason, false);
            }
            _ => {}
        }
    }

    /// A JSON message to the hold's phone, if it is connected; one that finds no room is dropped (the next state or stats replaces it).
    fn tell(&self, hold: &Hold, msg: Value) {
        if let Some(link) = hold.state.lock().conn.as_ref() {
            let _ = link.out.try_send(msg.to_string());
        }
    }

    fn ask_key(&self, d: &Daemon, hold: &Hold, st: &mut State) {
        if !st.need_key {
            st.need_key = true;
            st.need_key_since = Instant::now();
        }
        if st.key_asked.is_none_or(|at| at.elapsed() >= KEY_GAP) {
            st.key_asked = Some(Instant::now());
            d.providers.notify("screen", "screen.keyframe", json!({"sc": hold.sc}));
        }
    }

    /// A video frame that does not go: the helper hears it (no acknowledgement will come for it), a keyframe is asked for, and the tiles are
    /// painted again (the frame may have carried their unpaint).
    fn drop_video(&self, d: &Daemon, hold: &Hold, st: &mut State, seq: u32) {
        st.dropped_through = st.dropped_through.max(seq);
        st.lost_tiles = true;
        self.ask_key(d, hold, st);
    }

    fn media(&self, d: &Daemon, hold: &Hold, bytes: Vec<u8>) {
        let Some(peek) = wire::peek(&bytes) else { return };
        let mut st = hold.state.lock();
        let Some(Link { media: link_lane, cursor: link_cursor, .. }) = st.conn.clone() else { return };
        if !hold.live() {
            return;
        }
        let video = peek.kind == KIND_VIDEO;
        // Peer to peer, the peer's channels; waiting for a peer, nothing goes (a video frame is said dropped, as on a full lane).
        let p2p = st.on_p2p.then(|| st.rtc.as_ref().map(|s| (s.media.clone(), s.cursor.clone())));
        let (lane, peer_cursor) = match p2p {
            None => (link_lane, None),
            Some(Some((media, cursor))) => (media, Some(cursor)),
            Some(None) => {
                if video {
                    self.drop_video(d, hold, &mut st, peek.seq);
                }
                return;
            }
        };
        let on_link = peer_cursor.is_none();
        let wire_of = |len: usize| if on_link { wire_len(len) } else { rtc::rtc_wire_len(len) } as u64;
        // The cursor: its latest place, never behind video and never in its way.
        if peek.kind == KIND_CURSOR {
            st.raw += bytes.len() as u64;
            st.wire += wire_of(bytes.len());
            if hold.relay && on_link {
                st.relay_bytes += wire_len(bytes.len()) as u64;
            }
            match peer_cursor {
                Some(c) => c.put(bytes),
                None => link_cursor.put(bytes),
            }
            return;
        }
        if video && st.need_key && !peek.key {
            return self.drop_video(d, hold, &mut st, peek.seq);
        }
        // The window's bytes already wait: the helper sends a frame while fewer wait, whatever its size, and so a frame is taken here on the same
        // terms (dropping one it sent within its window would cost a keyframe for nothing).
        if video && st.unacked >= st.window.1 && !st.sent.is_empty() {
            return self.drop_video(d, hold, &mut st, peek.seq);
        }
        // A tile never takes the room a video frame needs: it goes only with room to spare, and one that does not is painted again.
        if !video && lane.capacity() < ROOM_FOR_VIDEO {
            if peek.kind == KIND_TILE {
                st.lost_tiles = true;
            }
            return;
        }
        let len = bytes.len();
        match lane.try_send(bytes) {
            Ok(()) => {
                st.raw += len as u64;
                st.wire += wire_of(len);
                if hold.relay && on_link {
                    st.relay_bytes += wire_len(len) as u64;
                }
                if video {
                    st.sent.push_back((peek.seq, Instant::now(), len));
                    Self::note_window(&mut st);
                    st.last_seq = st.last_seq.max(peek.seq);
                    st.unacked += len;
                    if peek.key {
                        st.need_key = false;
                    }
                }
            }
            Err(_) if video => self.drop_video(d, hold, &mut st, peek.seq),
            Err(_) => {
                if peek.kind == KIND_TILE {
                    st.lost_tiles = true;
                }
            }
        }
    }

    /// What the helper is told after an acknowledgement, and once a second: what the phone has, what was dropped, how long it took, what the
    /// wire costs, the load.
    fn flow(&self, d: &Daemon, hold: &Hold, rtt_ms: u64) {
        let msg = {
            let mut st = hold.state.lock();
            let lost_tiles = std::mem::take(&mut st.lost_tiles);
            let (raw, wire) = (std::mem::take(&mut st.raw), std::mem::take(&mut st.wire));
            let link_full_ms = st.full_since.map_or(0, |s| s.elapsed().as_millis() as u64);
            // `win`: this daemon takes the helper's window (`window`), so the helper may size it to the link.
            json!({"sc": hold.sc, "acked": st.acked, "dropped_through": st.dropped_through, "rtt_ms": rtt_ms, "level": st.level.number(), "lost_tiles": lost_tiles, "raw": raw, "wire": wire, "link_full_ms": link_full_ms, "win": true})
        };
        d.providers.notify("screen", "screen.flow", msg);
    }

    /// The phone decoded video frame `seq` (on the link or peer to peer): what was in flight up to it is done, and the helper hears it.
    fn ack(&self, d: &Daemon, hold: &Hold, seq: u32) {
        let rtt = {
            let mut st = hold.state.lock();
            // Never past what was sent: a frame of an earlier stream, acknowledged while this one started, could carry a higher number.
            let seq = seq.min(st.last_seq);
            let mut rtt = None;
            while let Some(&(s, at, len)) = st.sent.front() {
                if s > seq {
                    break;
                }
                st.sent.pop_front();
                st.unacked = st.unacked.saturating_sub(len);
                st.acked_bytes += len as u64;
                if s == seq {
                    rtt = Some(at.elapsed().as_millis() as u64);
                }
            }
            Self::note_window(&mut st);
            st.acked = st.acked.max(seq);
            rtt
        };
        self.flow(d, hold, rtt.unwrap_or(0));
    }

    /// Clicks, moves, the wheel and keys from the phone (on the link or peer to peer).
    fn input(&self, d: &Daemon, hold: &Hold, req: &Value) -> Result<(), Refused> {
        let ops = kelpie_screen::input::checked_ops(&req["ops"]).ok_or_else(|| refused("bad_request", "not input a screen takes"))?;
        // Late input, input onto a stale picture, or more than a phone needs is dropped without a word: the phone already shows it as not live.
        let stale = Self::stale(&hold.state.lock());
        if !kelpie_screen::input::fresh(req["st"].as_u64(), now_millis()) || stale || !Self::input_allowed(hold) {
            // A button pressed before is let go all the same, so it is never left pressed on the computer (keys go down and up in one
            // message): one `release` at most, with no place (the pointer does not move to where a stale picture put it), and only
            // while a press is outstanding, so a flood of late `up`s is one release or nothing.
            let mut st = hold.state.lock();
            let release = ops.iter().any(|op| op["k"] == "up" || op["k"] == "release") && std::mem::take(&mut st.held);
            if release && hold.live() {
                // While a text is typed the release waits behind what waits with it, so that it never overtakes a press there.
                if st.typing {
                    st.after_text.push((Instant::now(), vec![json!({"k": "release"})]));
                } else {
                    d.providers.notify("screen", "screen.input", json!({"sc": hold.sc, "ops": [{"k": "release"}], "t": now_millis()}));
                }
            }
            return Ok(());
        }
        if !hold.live() {
            return Err(refused("sc_gone", "That screen has ended."));
        }
        let mut st = hold.state.lock();
        // More than a phone sends while a text is typed: dropped whole, so that what is told as pressed stays what the computer has.
        if st.typing && st.after_text.len() >= MAX_AFTER_TEXT {
            return Ok(());
        }
        st.last_input = Instant::now();
        st.held = kelpie_screen::input::held_after(st.held, &ops);
        // A text is being typed: this goes after it. Otherwise now, told under the hold's lock so that input that comes meanwhile, or
        // what waited for a text, never overtakes it.
        if st.typing {
            st.after_text.push((Instant::now(), ops));
        } else {
            d.providers.notify("screen", "screen.input", json!({"sc": hold.sc, "ops": ops, "t": now_millis()}));
        }
        Ok(())
    }

    /// The phone's screen verbs. `Some` is a reply with content, `None` a plain ack.
    pub async fn phone_verb(&self, d: &Arc<Daemon>, phone: Phone<'_>, verb: &str, req: &Value) -> Result<Option<Value>, Refused> {
        match verb {
            "screens" => self.targets(d, &phone).await.map(Some),
            "sc_start" => self.start(d, &phone, req).await.map(Some),
            "sc_stop" => {
                let hold = self.held_here(&phone, req)?;
                self.end(d, &hold.sc, "phone", true);
                Ok(None)
            }
            "sc_ack" => {
                let hold = self.held_here(&phone, req)?;
                let seq = req["seq"].as_u64().filter(|s| *s <= u64::from(u32::MAX)).ok_or_else(|| refused("bad_request", "missing seq"))? as u32;
                self.ack(d, &hold, seq);
                Ok(None)
            }
            "sc_input" => {
                let hold = self.held_here(&phone, req)?;
                self.input(d, &hold, req).map(|()| None)
            }
            "sc_text" => self.text_begin(d, phone, req)?.await.map(Some),
            "sc_sharpen" => {
                let hold = self.held_here(&phone, req)?;
                let r = &req["rect"];
                let n = |k: &str| r[k].as_u64().filter(|v| *v <= u64::from(u16::MAX));
                let (Some(x), Some(y), Some(w), Some(h)) = (n("x"), n("y"), n("w"), n("h")) else { return Err(refused("bad_request", "missing rect")) };
                if w == 0 || h == 0 {
                    return Err(refused("bad_request", "an empty rect"));
                }
                {
                    let mut st = hold.state.lock();
                    // More often than that is dropped without a word: the phone holds to it too.
                    if st.sharpened.is_some_and(|at| at.elapsed() < SHARPEN_GAP) {
                        return Ok(None);
                    }
                    st.sharpened = Some(Instant::now());
                    st.last_input = Instant::now();
                }
                d.providers.notify("screen", "screen.sharpen", json!({"sc": hold.sc, "rect": {"x": x, "y": y, "w": w, "h": h}}));
                Ok(None)
            }
            // The part of the picture the phone shows (`rect`; none: all of it) and whether it decodes H.265: the helper encodes that part alone, at
            // the source's own resolution, no more often than it can use (`kelpie_screen::region`).
            "sc_view" => {
                let hold = self.held_here(&phone, req)?;
                let r = &req["rect"];
                let rect = if r.is_null() {
                    Value::Null
                } else {
                    let n = |k: &str| r[k].as_u64().filter(|v| *v <= u64::from(u16::MAX));
                    let (Some(x), Some(y), Some(w), Some(h)) = (n("x"), n("y"), n("w"), n("h")) else { return Err(refused("bad_request", "not a rect")) };
                    if w == 0 || h == 0 {
                        return Err(refused("bad_request", "an empty rect"));
                    }
                    json!({"x": x, "y": y, "w": w, "h": h})
                };
                hold.state.lock().last_input = Instant::now();
                d.providers.notify("screen", "screen.view", json!({"sc": hold.sc, "rect": rect, "hevc": req["hevc"] == true}));
                Ok(None)
            }
            // The text on the computer's clipboard, for the phone to copy: read by the app, once, when the person asks. A phone that may use the
            // screen could paste it there and read it, so this shows it nothing new.
            "sc_copied" => {
                let hold = self.held_here(&phone, req)?;
                hold.state.lock().last_input = Instant::now();
                let got = d.providers.request_within("screen", "screen.copied", json!({"sc": hold.sc}), COPIED_LIMIT).await;
                let got = got.map_err(|e| refused("not_copied", if e.to_string().starts_with("concealed") { "The program it was copied from marked it as secret, so Kelpie does not send it." } else { "Kelpie could not read the computer's clipboard. Try again." }))?;
                let all = got["text"].as_str().unwrap_or_default();
                let text: String = all.chars().take(MAX_COPIED).collect();
                Ok(Some(json!({"type": "ack", "result": "ok", "cut": text.len() < all.len(), "text": text})))
            }
            "sc_key" => {
                let hold = self.held_here(&phone, req)?;
                let mut st = hold.state.lock();
                // The phone will show nothing before the keyframe: what is on its way is of no use to it, and may never arrive.
                Self::forget_in_flight(&mut st);
                self.ask_key(d, &hold, &mut st);
                Ok(None)
            }
            "sc_resume" => {
                let hold = self.held_here(&phone, req)?;
                hold.state.lock().last_input = Instant::now();
                d.providers.notify("screen", "screen.resume_load", json!({"sc": hold.sc}));
                Ok(None)
            }
            "sc_rebind" => self.rebind(d, &phone, req).map(|()| None),
            "sc_rtc_offer" => self.rtc_offer_begin(d, phone, req)?.await.map(Some),
            "sc_rtc_ice" => self.rtc_ice(&phone, req).map(|()| None),
            "sc_via" => self.rtc_via(d, &phone, req).map(|()| None),
            "sc_rtc_servers" => self.rtc_servers_begin(d, phone, req)?.await.map(Some),
            _ => Err(refused("unknown_verb", format!("unknown request {verb:?}"))),
        }
    }

    /// Text for the shared screen, sent to the app now; what is returned is its answer, which the caller may await elsewhere (the phone's
    /// connection does: its acknowledgements must not wait for typing). Input that comes for the screen meanwhile waits for the text, and goes
    /// once it is typed, in order. One text at a time.
    pub fn text_begin(&self, d: &Arc<Daemon>, phone: Phone<'_>, req: &Value) -> Result<impl std::future::Future<Output = Result<Value, Refused>> + Send + 'static, Refused> {
        let hold = self.held_here(&phone, req)?;
        let text = req["text"].as_str().and_then(kelpie_screen::input::checked_text).ok_or_else(|| refused("bad_request", "missing or too long text"))?;
        if !kelpie_screen::input::fresh(req["st"].as_u64(), now_millis()) {
            return Err(refused("not_sent", "Not sent: it came too late. Check the screen, then type it again."));
        }
        if hold.state.lock().typing {
            return Err(refused("not_sent", "Not sent: the text before it is still being typed. Check the screen, then type it again."));
        }
        hold.state.lock().last_input = Instant::now();
        if !hold.live() {
            return Err(refused("sc_gone", "That screen has ended."));
        }
        // How its new lines are typed, and whether Enter follows it (API 62): passed on as the phone said, nothing when it said nothing.
        let mut params = json!({"sc": hold.sc, "text": text, "t": now_millis()});
        kelpie_screen::input::TextOpts::from_request(req).to_request(&mut params);
        let asked = d.providers.begin("screen", "screen.text", params).map_err(|e| refused("not_sent", format!("Not sent: {e}. Check the screen, then type it again.")))?;
        hold.state.lock().typing = true;
        let d = d.clone();
        Ok(async move {
            let answer = d.providers.answer(asked, crate::provider::TIMEOUT).await;
            // What came meanwhile goes now, after the text, in order and under the hold's lock (new input waits for it). What waited longer
            // than any input may be old is dropped, as it would have been on its own; a press among it is let go, so that no button stays
            // pressed on the computer.
            {
                let mut st = hold.state.lock();
                st.typing = false;
                let waited = std::mem::take(&mut st.after_text);
                if hold.live() {
                    let mut let_go = false;
                    for (at, ops) in waited {
                        let release_only = ops.iter().all(|op| op["k"] == "release");
                        if !release_only && at.elapsed() > Duration::from_millis(INPUT_TTL_MS) {
                            let_go |= ops.iter().any(|op| matches!(op["k"].as_str(), Some("down" | "up" | "release")));
                            continue;
                        }
                        d.providers.notify("screen", "screen.input", json!({"sc": hold.sc, "ops": ops, "t": now_millis()}));
                    }
                    if let_go {
                        st.held = false;
                        d.providers.notify("screen", "screen.input", json!({"sc": hold.sc, "ops": [{"k": "release"}], "t": now_millis()}));
                    }
                }
            }
            match answer {
                Ok(_) => Ok(json!({"type": "ack", "result": "sent"})),
                // The helper types only into the shared window, in front: anywhere else, nothing is typed, and the phone says so.
                Err(e) if e.to_string().starts_with("covered_dialog") => Err(refused("covered", "Not typed: a dialog of another program is in front of the shared window, and this phone cannot see it. Share the whole monitor to type into this dialog.")),
                Err(e) if e.to_string().starts_with("not_front_partial") => Err(refused("not_front", "Stopped partway: another window took the focus on the computer. Check what was typed before typing again.")),
                Err(e) if e.to_string().starts_with("not_front") => Err(refused("not_front", "Not typed: the shared window is not in front on the computer. Tap it, then type again.")),
                Err(e) => Err(permission_refusal(&e.to_string()).unwrap_or_else(|| refused("not_sent", format!("Not sent: {e}. Check the screen, then type it again.")))),
            }
        })
    }

    /// What may be seen, and the ways this phone may choose now (`paths`: each with whether it is available, and why not), and how the relay is named.
    async fn targets(&self, d: &Arc<Daemon>, phone: &Phone<'_>) -> Result<Value, Refused> {
        if d.providers.provider("screen").is_none() {
            return Err(refused("no_app", "Open Kelpie on the computer to see its screen."));
        }
        let got = d.providers.request_within("screen", "screen.targets", json!({}), START_LIMIT).await.map_err(|e| permission_refusal(&e.to_string()).unwrap_or_else(|| refused("no_app", format!("{e}"))))?;
        let mut rows: Vec<Value> = got["targets"].as_array().map(|a| a.iter().take(kelpie_screen::targets::MAX_TARGETS).filter_map(target_row).collect()).unwrap_or_default();
        // Through the relay a window is named by its program, never by its title (a document's name): the list is asked for with no Face ID.
        if phone.relay {
            for row in rows.iter_mut().filter(|r| r["kind"] == "window") {
                row["title"] = row["app"].clone();
            }
        }
        let paths = d.mobile.screen_paths(phone.device, phone.browser, phone.relay);
        Ok(json!({"type": "ack", "result": "ok", "targets": rows, "paths": paths, "relay": d.mobile.relay_label(), "os": HOST_OS}))
    }

    async fn start(&self, d: &Arc<Daemon>, phone: &Phone<'_>, req: &Value) -> Result<Value, Refused> {
        let target = req["target"].as_str().filter(|t| kelpie_screen::targets::TargetId::parse(t).is_some()).ok_or_else(|| refused("bad_request", "missing target"))?.to_string();
        let status = d.mobile.load.status();
        // The stream is held by the load without memory; whether it may start, by the whole load.
        let level = d.mobile.load.stream_level();
        if let Admit::Busy(refusal) = admit(&status, d.mobile.load.measured().as_ref()) {
            return Err(refusal);
        }
        let Some(provider) = d.providers.provider("screen") else { return Err(refused("no_app", "Open Kelpie on the computer to see its screen.")) };
        let in_use = || refused("sc_taken", "The computer's screen is in use by another device.");
        if self.holds.lock().values().any(|h| h.device != phone.device) {
            return Err(in_use());
        }
        // Reserved for the whole start, through the app's answer: a second start, by any device, does not slip in meanwhile.
        let _starting = {
            let mut starting = self.starting.lock();
            if *starting {
                return Err(in_use());
            }
            *starting = true;
            Starting(self)
        };
        // Who may start one, which way, and with what Face ID (`screen_policy`): the passkey's check is blocking, and is used once.
        let via = Via::parse(req["via"].as_str()).ok_or_else(|| refused("bad_request", "unknown way"))?;
        let (dd, device, browser, relay, proof, tgt) = (d.clone(), phone.device.to_string(), phone.browser, phone.relay, req["recheck"].clone(), target.clone());
        let can_p2p = req["p2p"] == true;
        let (via, max_kbps) = tokio::task::spawn_blocking(move || dd.mobile.screen_may_start(&device, browser, relay, via, can_p2p, &tgt, &proof))
            .await
            .map_err(|_| refused("not_kept", "That did not finish."))?
            .map_err(|(code, message)| refused(code, message))?;
        let mine: Vec<String> = self.holds.lock().values().map(|h| h.sc.clone()).collect();
        for sc in mine {
            self.end(d, &sc, "replaced", true);
        }
        let grant = d.mobile.grant(phone.device);
        let sc = uuid::Uuid::new_v4().simple().to_string();
        // `max_kbps`: a screen through the relay WebSocket is held to its rate (an older app ignores it, and the daemon still counts the month).
        // Peer to peer first, nothing on the link meanwhile: P2P, or TURN with the relay WebSocket turned off.
        let peer_first = via == Via::P2p || (via == Via::Turn && !d.mobile.screen_options().methods.relay_ws);
        let on_link_relay = via == Via::Relay || (via == Via::Turn && !peer_first);
        let params = json!({"sc": sc, "target": target, "device": phone.name, "level": level.number(), "max_kbps": if on_link_relay { max_kbps } else { None }});
        let started = match d.providers.request_within("screen", "screen.start", params, START_LIMIT).await {
            Ok(v) => v,
            Err(e) => {
                // It may yet start in the app after this gave up on it (a timeout): it is told to let go.
                d.providers.notify("screen", "screen.stop", json!({"sc": sc, "reason": "failed"}));
                return Err(permission_refusal(&e.to_string()).unwrap_or_else(|| refused("no_screen", format!("{e}"))));
            }
        };
        if !grant.load(Ordering::SeqCst) {
            d.providers.notify("screen", "screen.stop", json!({"sc": sc, "reason": "revoked"}));
            return Err(refused("sc_gone", "Control was taken away."));
        }
        let now = Instant::now();
        let mut state = State {
            conn: Some(Link::of(phone)),
            gone_at: None,
            sent: VecDeque::new(),
            full_since: None,
            window: (MIN_WINDOW, MIN_WINDOW_BYTES),
            unacked: 0,
            acked: 0,
            dropped_through: 0,
            need_key: true,
            need_key_since: now,
            key_asked: None,
            last_input: now,
            last_beat: now,
            lost_tiles: false,
            raw: 0,
            wire: 0,
            inputs: (now, 0),
            level,
            idle: IDLE_STOP,
            rebind: SCREEN_REBIND_WINDOW,
            version: 0,
            held: false,
            last_seq: 0,
            sharpened: None,
            typing: false,
            after_text: Vec::new(),
            relay_bytes: 0,
            on_p2p: false,
            p2p_only: false,
            rtc: None,
            rtc_next: None,
            paused_for_p2p: false,
            p2p_waiting: None,
            acked_bytes: 0,
            ceiling: None,
            clear_stats: 0,
            offers: 0,
            unsent_path: None,
            turn: None,
            turn_path: None,
            turn_bytes: 0,
            turn_unsaved: 0,
            peer_bytes: (0, 0),
            turn_renewing: false,
            turn_capped: false,
        };
        // The link closed while the app was starting: the hold waits for the same device's next connection, like one whose link dropped.
        let link_gone = phone.out.is_closed() || phone.media.is_closed();
        let pause = link_gone.then(|| {
            Self::set_gone(&mut state);
            pause_notice(&mut state, &sc, true)
        });
        // Peer to peer from the start: nothing goes until the phone's peer opens (the phone offers as soon as it has the answer), and only that way.
        let p2p = peer_first;
        if p2p {
            state.p2p_only = true;
        }
        let hold = Arc::new(Hold { sc: sc.clone(), device: phone.device.to_string(), provider, browser: phone.browser, relay: phone.relay, capped: max_kbps.is_some(), grant, ended: AtomicBool::new(false), wake: Notify::new(), state: Mutex::new(state) });
        self.holds.lock().insert(sc.clone(), hold.clone());
        // Frames that came before this hold were dropped unseen: the helper gives them up with a keyframe asked for now.
        let lost = {
            let mut orphans = self.orphans.lock();
            let before = orphans.len();
            orphans.retain(|s| *s != sc);
            orphans.len() != before
        };
        if lost {
            let mut st = hold.state.lock();
            self.ask_key(d, &hold, &mut st);
        }
        if let Some(params) = pause {
            d.providers.notify("screen", "screen.pause", params);
        }
        if p2p {
            let mut st = hold.state.lock();
            Self::wait_for_p2p(d, &hold, &mut st);
        }
        let title = short(started.get("title"), 80);
        let kind = if started["kind"] == "window" { "window" } else { "monitor" };
        // The program, never the window's title, which can name a document.
        let what = format!("{} via {}", if kind == "window" { format!("window: {}", program(started.get("exe"))) } else { "monitor".to_string() }, via.word());
        d.mobile.audit(phone.device, "screen_start", &what);
        // Which encoder, and which low-latency settings it refused or did not keep (the per-vendor table): its own report may come before the
        // hold exists, so the start's answer says it too.
        let refused: Vec<String> = started["refused"].as_array().map(|a| a.iter().take(16).filter_map(|s| s.as_str()).map(|s| s.chars().filter(|c| !c.is_control()).take(60).collect()).collect()).unwrap_or_default();
        tracing::info!(encoder = %short(started.get("encoder_name"), 80), kind = %short(started.get("encoder"), 4), refused = ?refused, "screen encoder");
        tokio::spawn(watch(d.clone(), hold));
        let n = |k: &str| started[k].as_u64().unwrap_or(0).min(100_000);
        // `t0`: the computer's clock when the stream started, from which each frame's capture time is counted (the phone works out how old a
        // picture is from it).
        Ok(json!({"type": "ack", "result": "ok", "sc": sc, "kind": kind, "title": title, "w": n("w"), "h": n("h"), "encoder": if started["encoder"] == "sw" { "sw" } else { "hw" }, "t0": started["t0"].as_u64(), "via": via.word(), "os": HOST_OS}))
    }

    fn rebind(&self, d: &Daemon, phone: &Phone<'_>, req: &Value) -> Result<(), Refused> {
        let sc = req["sc"].as_str().unwrap_or_default();
        let hold = self.hold(sc).filter(|h| h.device == phone.device && h.live()).ok_or_else(|| refused("sc_gone", "That screen has ended."))?;
        // A screen goes by the rule, the rate and the count of the way it started on (a screen through the relay asked Face ID, and is held to
        // the relay's rate and month): one whose phone came back the other way ends, and the phone starts it again.
        if hold.relay != phone.relay {
            let sc = hold.sc.clone();
            drop(hold);
            self.end(d, &sc, "route_changed", true);
            return Err(refused("route_changed", "The connection now goes another way: see the screen again."));
        }
        let params = {
            let mut st = hold.state.lock();
            // The connection that holds it already (a hello after an unlock, a phone that slept and woke on the same connection): it keeps the
            // screen, but what was sent meanwhile may never have reached it, so the picture starts again from a keyframe.
            if st.conn.as_ref().is_some_and(|l| l.conn == phone.conn) {
                Self::forget_in_flight(&mut st);
                self.ask_key(d, &hold, &mut st);
                return Ok(());
            }
            let window = st.rebind;
            if st.conn.is_some() || st.gone_at.is_none_or(|at| at.elapsed() >= window) {
                return Err(refused("sc_gone", "That screen has ended."));
            }
            st.conn = Some(Link::of(phone));
            st.gone_at = None;
            st.sent.clear();
            st.full_since = None;
            st.unacked = 0;
            st.need_key = true;
            st.need_key_since = Instant::now();
            // A screen waiting for its peer stays paused until that opens; where the picture went while the link was away is said now.
            let paused = st.paused_for_p2p;
            if let Some(path) = st.unsent_path.take() {
                let _ = phone.out.try_send(path);
            }
            pause_notice(&mut st, sc, paused)
        };
        // The helper goes on, with a keyframe first: never a frame from before the gap.
        d.providers.notify("screen", "screen.pause", params);
        hold.wake.notify_one();
        Ok(())
    }

    #[cfg(test)]
    fn count(&self) -> usize {
        self.holds.lock().len()
    }
}

/// What a hold's task does on its own: lets go when its grant, its record, its link or its idle time runs out, says it is alive, and tells the
/// helper the flow and the load once a second.
async fn watch(d: Arc<Daemon>, hold: Arc<Hold>) {
    loop {
        tokio::select! {
            _ = hold.wake.notified() => {}
            _ = tokio::time::sleep(WATCH) => {}
        }
        if hold.ended.load(Ordering::SeqCst) {
            return;
        }
        // The grant first, then what it rests on as it is now: every path that takes control away clears the grant; this holds whatever a later one forgets.
        let (way, waited) = {
            let st = hold.state.lock();
            (rtc::way_now(&hold, &st), st.p2p_waiting.filter(|_| st.rtc_next.is_none()).map(|at| at.elapsed()))
        };
        if !hold.grant.load(Ordering::SeqCst) || !d.mobile.screen_held(&hold.device, hold.browser, hold.relay, way) {
            return d.screen.end(&d, &hold.sc, "revoked", true);
        }
        // Waiting for a peer that nobody is opening any more.
        if waited.is_some_and(|w| w >= rtc::P2P_WAIT) {
            return d.screen.end(&d, &hold.sc, "p2p_failed", true);
        }
        // What went through the relay since the last look, counted outside the hold's lock (the store may be saved); the month's allowance spent
        // ends the screen, whatever was left of it at its start.
        let relay_bytes = std::mem::take(&mut hold.state.lock().relay_bytes);
        if relay_bytes > 0 {
            d.mobile.count_relay_screen(relay_bytes);
            if d.mobile.relay_screen_spent() {
                return d.screen.end(&d, &hold.sc, "relay_budget_spent", true);
            }
        }
        // What went through TURN, counted the same way; past the screen's, the day's or the month's allowance its credential ends.
        if d.screen.turn_look(&d, &hold) {
            return;
        }
        let now = Instant::now();
        let level = d.mobile.load.stream_level();
        let (ending, beat) = {
            let mut st = hold.state.lock();
            st.level = level;
            if st.sent.front().is_some_and(|(_, at, _)| now.duration_since(*at) >= LOST_AFTER) {
                Broker::forget_in_flight(&mut st);
                d.screen.ask_key(&d, &hold, &mut st);
            }
            if st.gone_at.is_some_and(|at| now.duration_since(at) >= st.rebind) {
                (Some("link_lost"), false)
            } else if now.duration_since(st.last_input) >= st.idle {
                (Some("idle"), false)
            } else if now.duration_since(st.last_beat) >= HEARTBEAT {
                st.last_beat = now;
                if let Some(link) = st.conn.as_ref() {
                    let _ = link.out.try_send(json!({"type": "sc_fhb", "sc": hold.sc, "server_ts": now_millis()}).to_string());
                }
                (None, true)
            } else {
                (None, false)
            }
        };
        if let Some(reason) = ending {
            return d.screen.end(&d, &hold.sc, reason, true);
        }
        // While the link's window is full no acknowledgement brings a flow: the helper hears how long it has been full at every look.
        if beat || hold.state.lock().full_since.is_some() {
            d.screen.flow(&d, &hold, 0);
        }
    }
}

#[cfg(test)]
mod tests;
