//! Mobile companion: a small web app the daemon serves on the local network, so a phone can see
//! every session, what needs the user, read a session's screen and (when allowed) answer it.
//!
//! Protocol v2 (JSON messages, inside kelpie-link on `/link`): the session list is pushed when it changes; a
//! terminal session's screen is followed with `sub` and arrives as row diffs (`sync`) that the phone
//! acknowledges (`ack`); a chat session is watched with `chat_sub` and its permission requests
//! answered with `chat_answer`. Sessions are addressed by id (handles are not stable across daemon
//! restarts) and what a phone may ask for is the closed table in `verbs`. A connection is built for
//! a bad network and a busy computer: heartbeats in both directions, two bounded lanes to the socket
//! (`lanes`), and rates that follow the machine's load (`load`).
//!
//! The page is a remote shell on this machine, so: off by default; bound to the machine's private and
//! Tailscale addresses, never 0.0.0.0 (`listen`); every message end-to-end encrypted with Noise (`link`,
//! the `kelpie-link` crate), whatever carries it; a device pairs with a single-use secret in a QR code (2
//! minutes) and only after the person types, in the Kelpie app, the code the phone shows and passes the OS
//! verification the daemon runs (`user_presence`); each device is a public key in a MAC'd record (`store`), `read` until raised, revocable; a
//! page in a browser may type only over HTTPS or Tailscale; HTTPS is used when a certificate is
//! configured (e.g. from `tailscale cert`), or by Tailscale Serve in front of one loopback listener (`tailscale`); a phone that
//! paired on a secure origin reaches nothing until its passkey passes, here and not in the page (`lock`); and such a phone may also
//! come through the relay, which forwards what it cannot read (`relay`).

pub mod audit;
mod lanes;
mod launch;
mod link;
mod listen;
mod lock;
mod pr;
pub mod relay;
pub mod risk;
mod screen_access;
pub(crate) mod screen_policy;
mod store;
mod sync;
pub mod tailscale;
pub(crate) mod turn;
mod verbs;
mod webauthn;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Notify};

use crate::daemon::{Daemon, Entry};
use crate::load::{Level, Load};
use crate::notify::destinations::{self, AlertPrefs, Destinations, Target};
use crate::notify::web_push;
use crate::notify::SecretStore;
use crate::session::{bounded_client_channel, next_client_id, now_millis, Answer, AnswerError, By, ClientTx, Outgoing, Resolution};
pub use lanes::CursorSlot;
use lanes::{Beat, Liveness, SLOW_AFTER};
use link::{Opened, Peer, Wire};
use lock::{Gate, LockMemory, LockPath};
use store::{Device, Kind, PageKind, Store};
pub use verbs::Permission;
use verbs::Verb;

pub const DEFAULT_PORT: u16 = 4817;
const CODE_TTL: Duration = Duration::from_secs(120);
/// Pairing codes alive at once (each QR shown makes one).
const LIVE_CODES: usize = 4;
/// Failed pairing attempts one address may make in a minute.
const PAIR_FAILURES: usize = 10;
/// Addresses the limiter remembers at once.
const LIMITER_ADDRESSES: usize = 1024;
/// A paired device may handshake this often (a flaky network reconnects in bursts).
const RECONNECT_BURST: usize = 5;
const RECONNECT_WINDOW: Duration = Duration::from_secs(10);
/// Wrong codes typed for one pairing request before it is declined.
const CODE_TRIES: u8 = 3;
/// First messages one pairing code answers per source address (a first message can be replayed); the rest are dropped.
const CODE_ATTEMPTS: u8 = 5;
/// Handshakes (a Diffie-Hellman each) the daemon does in a second, and handshakes under way at once: over either, a first
/// message is dropped unanswered. A WebSocket carries exactly one handshake, so one connection can do no more than that.
const HANDSHAKES_PER_SECOND: f64 = 20.0;
const HANDSHAKES_PENDING: usize = 16;
/// Of those, what one address may hold. When all of them are taken the oldest that has said nothing gives way to the newcomer, and a
/// first message seen before is dropped, so a place is held only by a phone that is really shaking hands. This machine itself is not
/// held to the address limit (no network sits between, and it could as well read the keys).
const HANDSHAKES_PENDING_PER_ADDRESS: usize = 4;
/// What one address may take of the machine's handshakes: a replayed first message costs a Diffie-Hellman, and can be sent by anyone
/// who saw one on plain HTTP.
const HANDSHAKES_PER_SECOND_PER_ADDRESS: f64 = 5.0;
/// WebSocket upgrades one address may make: a second's worth, then this many a second.
const UPGRADES_PER_SECOND_PER_ADDRESS: f64 = 5.0;
const UPGRADE_BURST: f64 = 20.0;
/// All upgrades through Tailscale Serve together, whatever address each one names: a program on this machine can name any, so this is what bounds it. Far above
/// what the few phones of one person do, reconnecting at once included.
const SERVE_UPGRADES_PER_SECOND: f64 = 20.0;
const SERVE_UPGRADE_BURST: f64 = 40.0;
/// So many connections given way or refused in a minute are a flood, which goes in the audit log once in `FLOOD_NOTE_GAP`.
const FLOOD_EVENTS: u32 = 20;
const FLOOD_NOTE_GAP: Duration = Duration::from_secs(300);
/// First messages remembered, and for how long: a phone's is new every time, since it carries a fresh ephemeral key, so seeing one again
/// means someone replays what they saw on the network.
const FIRST_MESSAGES_KEPT: usize = 256;
const FIRST_MESSAGE_MEMORY: Duration = Duration::from_secs(120);
/// What the person is told when a change that takes access away could not be written.
pub const NOT_SAVED_REMOVED: &str = "Removed for now, but this could not be saved: it will come back after a restart unless this is fixed.";
pub const NOT_SAVED_OFF: &str = "Turned off for now, but this could not be saved: it will come back on after a restart unless this is fixed.";
pub const NOT_SAVED_LOWERED: &str = "Changed for now, but this could not be saved: the phone will have its old permission after a restart unless this is fixed.";
/// A session this old starts over with a new handshake (each direction also rekeys every 2^16 messages).
const REHANDSHAKE_AFTER: Duration = Duration::from_secs(24 * 3600);
/// How often dormant devices are looked for, and connected ones noted as seen.
const SWEEP: Duration = Duration::from_secs(3600);
/// Followed and watched sessions per connection.
const MAX_FOLLOWED: usize = 16;
/// Text a phone may type in one message; a chat answer line may be longer (a tool's input).
const MAX_TYPED: usize = 16 * 1024;
const MAX_ANSWER_LINE: usize = 64 * 1024;
/// A chat message to the phone carries lines up to about this much (a longer line goes alone).
const CHAT_MESSAGE_BYTES: usize = 64 * 1024;
/// Least time between two `chat_sub` for one chat on one connection: each can mean a log of 2 MiB.
const CHAT_SUB_GAP: Duration = Duration::from_secs(1);
/// What the daemon has to say to one phone and has not yet been turned into messages: a phone
/// that lets more than this pile up is told to ask for its state again.
const EVENT_QUEUE: usize = 256;
/// A request repeated under the same `cid` (a retry after a lost reply, from any connection of the device) gets the first
/// reply again instead of being carried out twice: answers for 10 minutes, typing and keys for a minute.
const ANSWER_DEDUPE: Duration = Duration::from_secs(600);
const INPUT_DEDUPE: Duration = Duration::from_secs(60);
const DEDUPE_PER_DEVICE: usize = 512;
/// Least time between two test alerts of one phone.
const PUSH_TEST_GAP: Duration = Duration::from_secs(5);
/// Changes to one phone's subscription in a minute: each writes to the credential store and the audit log, and a phone that may only read could otherwise fill the log.
const PUSH_CHANGES_PER_MINUTE: usize = 10;
/// Changes to which alerts one phone wants in a minute: each rewrites the store and has every open window look again. A person going through the
/// choices makes several in a row, so this is more than for the subscription.
const PREFS_CHANGES_PER_MINUTE: usize = 30;

/// Credential-store keys: the desktop's Noise static key, and the key device records are MAC'd with.
const K_LINK: &str = "mobile-link-key";
const K_MAC: &str = "mobile-device-key";

struct Running {
    tls: bool,
    port: u16,
    listeners: Arc<listen::Listeners>,
    stop: Arc<Generation>,
    /// The routes, before they are told which listener's stop they answer to.
    app: Router,
    /// The listener Tailscale Serve forwards to, while the mode is on.
    loopback: Option<LoopbackListener>,
    /// `<name>:8443` while Tailscale publishes this computer: the name, our entry and the listener all hold.
    ts_origin: Option<String>,
    /// The port our entry forwards to could not be had, and the entry could not be removed either: Tailscale may be leading phones to another program.
    loopback_lost: bool,
}

struct LoopbackListener {
    port: u16,
    stop: Arc<Generation>,
}

/// Sticky shutdown: late subscribers (including HTTP upgrades) also see cancellation.
pub struct Generation {
    stopped: tokio::sync::watch::Sender<bool>,
}

impl Generation {
    fn new() -> Self {
        Self { stopped: tokio::sync::watch::channel(false).0 }
    }

    fn cancel(&self) {
        self.stopped.send_replace(true);
    }

    fn is_cancelled(&self) -> bool {
        *self.stopped.borrow()
    }

    async fn cancelled(&self) {
        let mut stopped = self.stopped.subscribe();
        let _ = stopped.wait_for(|stopped| *stopped).await;
    }

    fn watch(&self) -> watch::Receiver<bool> {
        self.stopped.subscribe()
    }
}

/// A phone that used a live code and waits for the person to type its six digits on the desktop.
struct Pending {
    name: String,
    kind: Kind,
    pk: [u8; 32],
    code: String,
    tries: u8,
    /// What the phone asks for (`read` unless it says otherwise).
    want: Permission,
    /// Where the request came from.
    address: IpAddr,
    /// It came from a page on an HTTPS origin.
    secure_origin: bool,
    /// The page its code was issued for.
    page: PageOrigin,
    reply: oneshot::Sender<Option<Device>>,
}

/// The page a pairing code is for, as the desktop issued it: a phone pairs with it only from there (`link::pair`), and its record keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageOrigin {
    pub kind: PageKind,
    /// `scheme://host[:port]`.
    pub origin: String,
}

/// A pairing secret shown in a QR code.
struct Code {
    psk: [u8; 32],
    kind: Kind,
    page: PageOrigin,
    at: Instant,
    /// First messages it has answered, by source address.
    attempts: HashMap<IpAddr, u8>,
}

/// One handshake under way.
struct PendingHandshake {
    number: u64,
    /// The address it counts against (none for this machine).
    address: Option<IpAddr>,
    give_way: Arc<Notify>,
    /// Its first message passed the check, so the phone is working on the handshake: it gives way to nobody.
    answered: bool,
}

/// The handshakes under way, oldest first.
#[derive(Default)]
struct Handshakes {
    next: u64,
    all: VecDeque<PendingHandshake>,
    by_address: HashMap<IpAddr, usize>,
}

impl Handshakes {
    fn forget_address(&mut self, address: Option<IpAddr>) {
        if let Some(ip) = address {
            if let Some(held) = self.by_address.get_mut(&ip) {
                *held = held.saturating_sub(1);
                if *held == 0 {
                    self.by_address.remove(&ip);
                }
            }
        }
    }
}

/// One handshake under way, from a connection's upgrade until its first valid sealed frame.
pub struct HandshakeSlot {
    number: u64,
    table: Arc<Mutex<Handshakes>>,
    give_way: Arc<Notify>,
}

impl HandshakeSlot {
    /// Resolves when a newer connection needs this place: the connection ends.
    pub async fn given_way(&self) {
        self.give_way.notified().await;
    }

    /// The first message passed the check: from here on this place is not given up, whoever comes.
    pub fn answered(&self) {
        if let Some(pending) = self.table.lock().all.iter_mut().find(|p| p.number == self.number) {
            pending.answered = true;
        }
    }
}

impl Drop for HandshakeSlot {
    fn drop(&mut self) {
        let mut table = self.table.lock();
        if let Some(i) = table.all.iter().position(|p| p.number == self.number) {
            if let Some(gone) = table.all.remove(i) {
                table.forget_address(gone.address);
            }
        }
    }
}

/// What the store knows about a key that opened a handshake.
pub enum KeyLookup {
    Paired(Box<Device>),
    /// A device's record that cannot be trusted now (its MAC fails, or the key that checks it cannot be read), or phone access
    /// is off or its settings unreadable: no access, and no reason for the phone to give up on its pairing.
    Unconfirmed,
    Unknown,
}

/// A pairing request that passed every check but the person's (`Mobile::check_approval`).
pub struct CheckedApproval {
    id: String,
    name: String,
    fingerprint: String,
    permission: Permission,
}

impl CheckedApproval {
    /// What the OS prompt asks.
    pub fn prompt(&self) -> crate::user_presence::Prompt {
        crate::user_presence::Prompt::Pair { name: self.name.clone(), key: self.fingerprint.clone(), permission: self.permission }
    }
}

/// A device added by `commit_approval`.
pub struct Approved {
    pub reply: Value,
    pub event: DeviceEvent,
    /// Old records of the same key it replaced.
    pub replaced: Vec<String>,
}

/// The permission a `mobile.set_permission` or `mobile.set_write` asks for: the one reading of its parameters, so that what is
/// judged is what is applied.
pub fn requested_permission(params: &Value) -> Result<Permission> {
    match params.get("permission").and_then(Value::as_str) {
        Some(p) => Permission::parse(p).ok_or_else(|| anyhow!("unknown permission {p:?}")),
        None if params.get("can_write").and_then(Value::as_bool) == Some(true) => Ok(Permission::Write),
        None => Ok(Permission::Read),
    }
}

/// The setting a `mobile.set_options` asks for, when it asks for one.
pub fn requested_dormant_days(params: &Value) -> Result<Option<u32>> {
    params.get("dormant_days").map(|days| days.as_u64().and_then(|d| u32::try_from(d).ok()).ok_or_else(|| anyhow!("dormant_days is a number of days (0: never)"))).transpose()
}

/// Something happened to a device: its own connection closes or reconnects, the others are told.
#[derive(Clone, Debug)]
pub struct DeviceEvent {
    pub id: String,
    pub name: String,
    /// `added`, `changed` or `removed`.
    pub change: &'static str,
    pub permission: Option<Permission>,
}

impl DeviceEvent {
    pub fn json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "change": self.change, "permission": self.permission.map(Permission::name)})
    }
}

/// The addresses phones are told to dial, numbered so a phone keeps the newest.
#[derive(Clone, Default)]
struct Addrs {
    seq: u64,
    list: Vec<String>,
    /// The Tailscale HTTPS origin, `<name>:8443`.
    ts: Option<String>,
    /// The relay and this computer's room there, while it is on.
    relay: Option<kelpie_link::Endpoint>,
}

/// The replies kept for one device: (`cid`, when, how long it counts, the reply).
type KeptReplies = VecDeque<(String, Instant, Duration, Value)>;

pub struct Mobile {
    dir: PathBuf,
    secrets: Arc<dyn SecretStore>,
    config: Mutex<Store>,
    /// Held while the store is saved (see `save`).
    saving: Mutex<()>,
    /// The store file could not be read: phone access stays off and nothing is written over it (until a reset).
    broken: Mutex<Option<String>>,
    running: Mutex<Option<Running>>,
    last_error: Mutex<Option<String>>,
    codes: Mutex<Vec<Code>>,
    pending: Mutex<HashMap<String, Pending>>,
    /// Failed pairing and handshake attempts by source address.
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    /// Handshakes of each paired device (see `RECONNECT_BURST`).
    reconnects: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Random per daemon start: a phone that sees it change knows ids, positions and anything
    /// it had in flight belong to the daemon before.
    epoch: String,
    /// The open connection of each device: a newer one for the same device ends the older.
    connections: Mutex<HashMap<String, OpenConn>>,
    /// Held while a connection is added or removed and the desktop told (`mobile.connection`), so that it hears them in the order they happened.
    connection_news: Mutex<()>,
    /// What each phone was last sent of each session, and the renders they share (see `sync`).
    views: Arc<sync::Views>,
    /// How busy the computer is; measured only while phone access is on.
    pub load: Arc<Load>,
    /// Chat output each open connection has been sent and has not yet taken (the logs in flight).
    waiting: Mutex<HashMap<u64, Arc<AtomicUsize>>>,
    /// When a pairing handshake was last let through (they are paced when the machine is loaded).
    paired_at: Mutex<Option<Instant>>,
    /// Project names from the app (the daemon only knows ids).
    projects: Mutex<HashMap<String, String>>,
    /// What a phone may start, as the app resolved it (`launch`); none until the app has sent it since this daemon started, and none
    /// again after it sent one that was refused.
    launch: Mutex<Result<launch::Catalogue, launch::Missing>>,
    /// How fast each device has been starting sessions (see `allow_start`).
    start_rate: Mutex<HashMap<String, SendBucket>>,
    /// How fast each device has been asking what it may start (see `allow_options`).
    options_rate: Mutex<HashMap<String, SendBucket>>,
    /// Requests with a `cid` being carried out now, by (device, cid) (see `CidTurn`).
    in_flight: InFlight,
    /// Devices added, changed, removed: their own sockets close or reconnect, the other phones are told.
    revoked: broadcast::Sender<DeviceEvent>,
    /// How fast each device has been sending chat messages (see `allow_send`).
    send_rate: Mutex<HashMap<String, SendBucket>>,
    /// The desktop's Noise static key, once read from (or made in) the credential store.
    link_key: Mutex<Option<kelpie_link::Keypair>>,
    mac_key: Mutex<Option<[u8; 32]>>,
    /// Replies by (device, cid) for repeated requests (see `ANSWER_DEDUPE`).
    replies: Mutex<HashMap<String, KeptReplies>>,
    /// Control a device holds (screen and browser takeover, later phases): each flag is checked by the control path on
    /// every input event, and cleared before a revoke or downgrade closes any socket.
    grants: Mutex<HashMap<String, Vec<Arc<AtomicBool>>>>,
    addrs: watch::Sender<Addrs>,
    /// What phones did and what was decided about them.
    audit: audit::AuditLog,
    /// How many handshakes are under way (`HANDSHAKES_PENDING`), and the machine's budget for them.
    handshakes: Arc<Mutex<Handshakes>>,
    handshake_budget: Mutex<SendBucket>,
    handshakes_by_address: Mutex<HashMap<IpAddr, SendBucket>>,
    upgrades_by_address: Mutex<HashMap<IpAddr, SendBucket>>,
    /// Kept apart from the ones by address, which addresses that are made up can flush.
    serve_upgrades: Mutex<HashMap<IpAddr, SendBucket>>,
    /// Connections given way or refused lately, and when that last went in the audit log.
    flood: Mutex<Flood>,
    /// The last save failed; what is in memory is ahead of the file (see `retry_save`).
    save_failed: AtomicBool,
    /// What the person was told about that, until it could be written.
    unsaved_text: Mutex<Option<String>>,
    /// A retry is running: a disk that hangs holds up one task, not one more every 10 s.
    retrying: AtomicBool,
    /// Hashes of the first messages seen lately, oldest first.
    first_messages: Mutex<VecDeque<([u8; 32], Instant)>>,
    /// The person typed a wrong code three times: the app is told (see `take_lockout`).
    locked_out: AtomicBool,
    /// The credential store would not give the key that checks device records the last time it was asked.
    key_unreadable: Mutex<bool>,
    /// Who has alerts on goes here, and from here to the phones (`notify::destinations`).
    destinations: Arc<Destinations>,
    /// When each phone last asked for a test alert.
    push_tested: Mutex<HashMap<String, Instant>>,
    /// When each phone last changed its subscription.
    push_changes: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// When each phone last changed which alerts it wants: a bucket of its own, so choosing them cannot use up the subscription's.
    prefs_changes: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// How Tailscale is asked (see `tailscale`).
    tailscale_cli: Mutex<Arc<dyn tailscale::Cli>>,
    /// Held while Tailscale is looked at: one child at a time.
    tailscale_check: tokio::sync::Mutex<()>,
    /// How many times the mode was ended. A turn-on started before the last of them must not finish (see `tailscale::turn_on`).
    tailscale_ended: AtomicU64,
    /// Held while Tailscale's serve configuration is being changed: one change at a time.
    tailscale_change: tokio::sync::Mutex<()>,
    /// The relay's connection and what it knows (`relay`).
    relay: relay::Runtime,
    /// The app lock's windows, challenges and settings as checked (`lock`).
    lock_memory: LockMemory,
    /// What phones may read of a project's pull request, and how fast (`pr`).
    pr: pr::PrMemory,
    /// The screen's ways as checked, and its use of the relay (`screen_access`).
    screen_memory: screen_access::ScreenMemory,
    /// A test on the only address it can bind holds this machine to the limits for an address.
    #[cfg(test)]
    loopback_is_remote: AtomicBool,
}

/// A device's key as people compare it: the start of its SHA-256 in groups of four (the phone shows the same).
pub fn fingerprint(pk: &[u8; 32]) -> String {
    let hex: String = Sha256::digest(pk).iter().take(8).map(|b| format!("{b:02X}")).collect();
    hex.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

/// See `Mobile::note_flood`.
struct Flood {
    events: u32,
    since: Instant,
    noted: Option<Instant>,
}

/// Makes a place for `ip` in a table of addresses that may be full, `stale` naming what goes first; false when there is none. What comes
/// through the relay never empties the table: its addresses are the relay's to give, so a relay address that finds the table full of others
/// pushes out relay addresses only, or finds no place.
fn place_for<V>(table: &mut HashMap<IpAddr, V>, ip: IpAddr, stale: impl Fn(&V) -> bool) -> bool {
    if table.len() < LIMITER_ADDRESSES || table.contains_key(&ip) {
        return true;
    }
    table.retain(|_, v| !stale(v));
    if table.len() >= LIMITER_ADDRESSES {
        if relay::is_slot_ip(ip) {
            table.retain(|a, _| !relay::is_slot_ip(*a));
        } else {
            table.clear();
        }
    }
    table.len() < LIMITER_ADDRESSES
}

/// Takes one from the bucket of `ip`, which fills at `rate` a second up to `burst`. False when it is empty. The table of addresses is
/// bounded: a bucket that has filled up says nothing, and goes first.
fn take_token(buckets: &Mutex<HashMap<IpAddr, SendBucket>>, ip: IpAddr, rate: f64, burst: f64) -> bool {
    let now = Instant::now();
    let mut buckets = buckets.lock();
    if !place_for(&mut *buckets, ip, |b| b.tokens + now.duration_since(b.at).as_secs_f64() * rate >= burst) {
        return false;
    }
    let b = buckets.entry(ip).or_insert(SendBucket { tokens: burst, at: now });
    b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * rate).min(burst);
    b.at = now;
    if b.tokens < 1.0 {
        return false;
    }
    b.tokens -= 1.0;
    true
}

/// Takes one from the bucket of `device`, which fills at `rate` a second up to `burst`. False when it is empty. Past 256 devices the buckets that
/// have filled up again are forgotten (they say nothing).
fn take_device_token(buckets: &Mutex<HashMap<String, SendBucket>>, device: &str, rate: f64, burst: f64) -> bool {
    let now = Instant::now();
    let mut buckets = buckets.lock();
    if buckets.len() > 256 {
        buckets.retain(|_, b| b.tokens + now.duration_since(b.at).as_secs_f64() * rate < burst);
    }
    let b = buckets.entry(device.to_string()).or_insert(SendBucket { tokens: burst, at: now });
    b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * rate).min(burst);
    b.at = now;
    if b.tokens < 1.0 {
        return false;
    }
    b.tokens -= 1.0;
    true
}

/// Chat messages one device may send: this many at once, then one a second.
const SEND_BURST: f64 = 3.0;
/// Sessions one device may start: this many at once, then one every ten seconds.
const START_BURST: f64 = 3.0;
const START_RATE: f64 = 0.1;
/// Times one device may ask what it may start (each a look on disk, through the login shell on Unix): this many at once, then two a second.
const OPTIONS_BURST: f64 = 4.0;
const OPTIONS_RATE: f64 = 2.0;

struct SendBucket {
    tokens: f64,
    at: Instant,
}

/// How long a repeat of a request waits for the first one with its `cid` to finish before it is told that one is still under way
/// (`in_progress`). Short: the repeat holds up its connection's other requests meanwhile, heartbeats among them, and a phone that hears
/// no heartbeat for 3 s takes the connection for dropped. The phone asks again after an `in_progress` anyway.
const CID_WAIT: Duration = Duration::from_secs(1);

type InFlight = Arc<Mutex<HashMap<(String, String), Arc<tokio::sync::Mutex<()>>>>>;

/// A request with a `cid` being carried out: one at a time for each (device, cid), over every connection of the device. A repeat sent
/// while the first is still running (a reconnect that re-sends a start the computer is still starting) waits for it here, then finds its
/// reply among the kept ones, and is never carried out beside it. Dropped once the reply is kept; the last one out takes the entry away.
struct CidTurn {
    map: InFlight,
    key: (String, String),
    held: Option<tokio::sync::OwnedMutexGuard<()>>,
}

impl CidTurn {
    /// Waits up to `wait` for the turn of (device, cid); `None` when the first is still running then.
    async fn take(map: &InFlight, device: &str, cid: &str, wait: Duration) -> Option<CidTurn> {
        let key = (device.to_string(), cid.to_string());
        let slot = map.lock().entry(key.clone()).or_default().clone();
        // Its own statement: the wait, and the slot it holds, are gone before the entry is looked at again.
        let got = tokio::time::timeout(wait, slot.lock_owned()).await;
        match got {
            Ok(held) => Some(CidTurn { map: map.clone(), key, held: Some(held) }),
            Err(_) => {
                Self::leave(map, &key);
                None
            }
        }
    }

    /// Takes the entry of `key` away when nobody holds or waits for it any more: only the map has it then. Each one that holds or waits
    /// has its own handle on the slot, let go of before it calls this, and a handle is only ever made under the map's lock, which is held
    /// here. So whoever comes last, a turn that ends or a repeat that gave up waiting, finds the map's handle alone, and no entry is left.
    fn leave(map: &InFlight, key: &(String, String)) {
        let mut map = map.lock();
        if map.get(key).is_some_and(|slot| Arc::strong_count(slot) == 1) {
            map.remove(key);
        }
    }
}

impl Drop for CidTurn {
    fn drop(&mut self) {
        // Let go of the turn first (a waiting repeat takes it now), then look whether anybody is left.
        let Some(held) = self.held.take() else { return };
        drop(held);
        Self::leave(&self.map, &self.key);
    }
}

/// Compares two strings in time independent of where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let v: Option<Vec<u8>> = (0..64).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
    v?.try_into().ok()
}

impl Mobile {
    #[cfg(test)]
    pub fn load(dir: &std::path::Path, secrets: Arc<dyn SecretStore>) -> Mobile {
        let destinations = Destinations::new(dir, secrets.clone(), Arc::new(destinations::NoHost));
        Mobile::load_with(dir, secrets, destinations)
    }

    pub fn load_with(dir: &std::path::Path, secrets: Arc<dyn SecretStore>, destinations: Arc<Destinations>) -> Mobile {
        let loaded = store::load(dir);
        let load = Load::new();
        let m = Mobile {
            dir: dir.to_path_buf(),
            secrets,
            config: Mutex::new(loaded.store),
            saving: Mutex::new(()),
            broken: Mutex::new(loaded.broken),
            running: Mutex::new(None),
            last_error: Mutex::new(None),
            codes: Mutex::new(Vec::new()),
            pending: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
            reconnects: Mutex::new(HashMap::new()),
            epoch: uuid::Uuid::new_v4().simple().to_string(),
            connections: Mutex::new(HashMap::new()),
            connection_news: Mutex::new(()),
            views: Arc::new(sync::Views::new(load.clone())),
            load,
            waiting: Mutex::new(HashMap::new()),
            paired_at: Mutex::new(None),
            projects: Mutex::new(HashMap::new()),
            launch: Mutex::new(Err(launch::Missing::NotSent)),
            start_rate: Mutex::new(HashMap::new()),
            options_rate: Mutex::new(HashMap::new()),
            in_flight: Arc::default(),
            revoked: broadcast::channel(16).0,
            send_rate: Mutex::new(HashMap::new()),
            link_key: Mutex::new(None),
            mac_key: Mutex::new(None),
            replies: Mutex::new(HashMap::new()),
            grants: Mutex::new(HashMap::new()),
            addrs: watch::channel(Addrs::default()).0,
            audit: audit::AuditLog::new(dir),
            handshakes: Arc::default(),
            handshakes_by_address: Mutex::new(HashMap::new()),
            upgrades_by_address: Mutex::new(HashMap::new()),
            serve_upgrades: Mutex::new(HashMap::new()),
            flood: Mutex::new(Flood { events: 0, since: Instant::now(), noted: None }),
            save_failed: AtomicBool::new(false),
            unsaved_text: Mutex::new(None),
            retrying: AtomicBool::new(false),
            first_messages: Mutex::new(VecDeque::new()),
            handshake_budget: Mutex::new(SendBucket { tokens: HANDSHAKES_PER_SECOND, at: Instant::now() }),
            locked_out: AtomicBool::new(false),
            key_unreadable: Mutex::new(false),
            destinations,
            push_tested: Mutex::new(HashMap::new()),
            push_changes: Mutex::new(HashMap::new()),
            prefs_changes: Mutex::new(HashMap::new()),
            #[cfg(not(test))]
            tailscale_cli: Mutex::new(Arc::new(tailscale::Program)),
            #[cfg(test)]
            tailscale_cli: Mutex::new(Arc::new(tailscale::Absent)),
            tailscale_check: tokio::sync::Mutex::new(()),
            tailscale_ended: AtomicU64::new(0),
            tailscale_change: tokio::sync::Mutex::new(()),
            relay: relay::Runtime::default(),
            lock_memory: LockMemory::default(),
            pr: pr::PrMemory::default(),
            screen_memory: screen_access::ScreenMemory::default(),
            #[cfg(test)]
            loopback_is_remote: AtomicBool::new(false),
        };
        m.verify_devices();
        m.publish_push();
        if loaded.fresh {
            m.keep();
        }
        m
    }

    /// Marks each device whose record carries the MAC it was given; the rest are refused until paired again. When the key that
    /// checks them cannot be read now nothing is concluded: they stay unchecked, and are looked at again when it can be
    /// (called when the app looks and when such a phone connects).
    fn verify_devices(&self) {
        self.check_lock_options();
        self.check_screen_options();
        if self.config.lock().devices.iter().all(|d| d.verified) {
            *self.key_unreadable.lock() = false;
            return;
        }
        let key = match self.mac_key(false) {
            Ok(key) => key,
            Err(e) => {
                tracing::warn!("phone access: device records cannot be checked now: {e:#}");
                *self.key_unreadable.lock() = true;
                return;
            }
        };
        *self.key_unreadable.lock() = false;
        for d in self.config.lock().devices.iter_mut().filter(|d| !d.verified) {
            d.verified = key.as_ref().is_some_and(|k| store::verify(d, k));
            if !d.verified {
                tracing::warn!("phone access: the record of device {:?} does not verify; it must be paired again", d.name);
            }
        }
        self.publish_push();
    }

    /// Tells the destinations who has alerts on: a device whose record and subscription both verify, while phone access is on. Whoever
    /// is no longer among them stops before this returns, which is what makes a revoke synchronous for alerts too.
    fn publish_push(&self) {
        let read = self.mac_key(false);
        let broken = self.broken.lock().is_some();
        // A store or a key that could not be read says nothing of who has alerts on: what they left to send stays until it can.
        self.destinations.set_devices_known(read.is_ok() && !broken && !*self.key_unreadable.lock());
        let key = read.ok().flatten();
        let test_base = self.destinations.test_base();
        let targets: HashMap<String, Target> = {
            let c = self.config.lock();
            let usable = |d: &&Device| d.verified && d.push.is_some() && key.as_ref().is_some_and(|k| store::push_holds(d, k));
            let target = |d: &Device| d.push.as_ref().filter(|p| web_push::endpoint_allowed(&p.endpoint, test_base.as_deref())).map(|p| (d.id.clone(), Target { endpoint: p.endpoint.clone(), p256dh: p.p256dh.clone(), lang: p.lang.clone(), origin: p.origin.clone(), prefs: d.alerts.clone() }));
            if c.enabled && !broken { c.devices.iter().filter(usable).filter_map(target).collect() } else { HashMap::new() }
        };
        self.destinations.set_devices(targets);
    }

    fn forget_push_secret(&self, device: &str) {
        if let Err(e) = self.secrets.delete(&destinations::auth_key(device)) {
            tracing::warn!("phone access: a subscription's secret could not be removed: {e:#}");
        }
    }

    /// Takes this phone's subscription from what its browser gave. The address is the phone's to name, so it is held to the closed
    /// list, and no refusal says it back. The signing key is made here if there is none yet. `connection_origin` is the `Origin` this connection came with.
    fn push_subscribe(&self, device: &str, req: &Value, connection_origin: Option<&str>) -> std::result::Result<(), Refusal> {
        let text = |k: &str| req[k].as_str().filter(|s| !s.is_empty());
        let (Some(endpoint), Some(p256dh), Some(auth)) = (text("endpoint"), text("p256dh"), text("auth")) else {
            return Err(refuse("bad_request", "a subscription needs its address and keys"));
        };
        if !web_push::endpoint_allowed(endpoint, self.destinations.test_base().as_deref()) {
            return Err(refuse("bad_endpoint", "That is not the address of a push service Kelpie knows."));
        }
        if !web_push::keys_valid(p256dh, auth) {
            return Err(refuse("bad_keys", "The browser gave keys Kelpie cannot use."));
        }
        let lang = if req["lang"].as_str() == Some("vi") { "vi" } else { "en" };
        // A page from before this was sent has none, and is held to what it was. One it names must be where this very connection's page is, so that its alerts can lead
        // nowhere the phone did not come from. That is a name as well as a listed address: a certificate of the person's own is for a name. Only this device's own alerts use it.
        let origin = text("origin");
        if origin.is_some_and(|o| Some(o) != connection_origin || !plain_origin(o)) {
            return Err(refuse("bad_origin", "This is not the address this page is connected through."));
        }
        // The look at every open says it again: what the computer already has costs no write. The file is not taken at its word: one that does not verify is sent nothing, and is replaced here.
        let same = |p: &store::PushSub| p.endpoint == endpoint && p.p256dh == p256dh && p.lang == lang && p.origin.as_deref() == origin;
        let has_it = self.destinations.has_device(device) && self.config.lock().devices.iter().any(|d| d.id == device && d.verified && d.push.as_ref().is_some_and(same));
        if has_it {
            return Ok(());
        }
        if !self.push_change_allowed(device) {
            return Err(refuse("rate_limited", "Alerts on this device were changed many times just now: wait a minute."));
        }
        let not_kept = || refuse("not_kept", "This computer's credential store would not keep the subscription.");
        self.destinations.vapid_public(true).map_err(|_| not_kept())?;
        let key = self.mac_key(true).map_err(|_| not_kept())?.ok_or_else(not_kept)?;
        self.secrets.set(&destinations::auth_key(device), auth).map_err(|_| not_kept())?;
        let name = {
            let mut c = self.config.lock();
            c.devices.iter_mut().find(|d| d.id == device && d.verified).map(|d| {
                d.push = Some(store::PushSub { endpoint: endpoint.to_string(), p256dh: p256dh.to_string(), lang: lang.to_string(), created_at: now_millis(), origin: origin.map(str::to_string), mac: String::new() });
                store::seal(d, &key);
                d.name.clone()
            })
        };
        let Some(name) = name else {
            // Removed since the secret was kept: nothing else would ever remove it.
            self.forget_push_secret(device);
            return Err(refuse("no_device", "This device is no longer paired."));
        };
        self.publish_push();
        self.keep();
        self.audit.add(device, "push_on", &name);
        Ok(())
    }

    /// Where an alert leads a phone whose own origin is not recorded. None while Tailscale mode is on and its origin is not back yet: a link to this network's address
    /// would open where the phone has no pairing, and the alert can wait for the right one.
    pub fn alert_url(&self) -> Option<String> {
        let tailscale = self.config.lock().tailscale;
        if tailscale && self.tailscale_origin().is_none() {
            return None;
        }
        self.running_url()
    }

    /// Whether this phone may change its subscription now (`PUSH_CHANGES_PER_MINUTE`).
    fn push_change_allowed(&self, device: &str) -> bool {
        change_allowed(&self.push_changes, device, PUSH_CHANGES_PER_MINUTE)
    }

    /// Ends a phone's alerts; true when it had them.
    fn push_unsubscribe(&self, device: &str) -> bool {
        let had = self.config.lock().devices.iter_mut().find(|d| d.id == device).and_then(|d| d.push.take()).is_some();
        if had {
            self.publish_push();
            self.keep();
            self.forget_push_secret(device);
        }
        had
    }

    /// The push service says the subscription at `endpoint` ended, or the record no longer has what it takes. The phone subscribes again when it next opens.
    /// A late answer about an address it has since left is no news about the one it has now.
    pub fn push_gone(&self, device: &str, endpoint: Option<&str>) {
        let moved = endpoint.is_some_and(|e| self.config.lock().devices.iter().any(|d| d.id == device && d.push.as_ref().is_some_and(|p| p.endpoint != e)));
        if !moved && self.push_unsubscribe(device) {
            self.audit.add(device, "push_gone", "the push service no longer takes this subscription");
        }
    }

    /// One test alert per phone per few seconds: each costs a request to someone else's service.
    fn push_test_allowed(&self, device: &str) -> bool {
        let now = Instant::now();
        let mut tested = self.push_tested.lock();
        tested.retain(|_, at| now.duration_since(*at) < PUSH_TEST_GAP);
        if tested.contains_key(device) {
            return false;
        }
        tested.insert(device.to_string(), now);
        true
    }

    /// What a phone is told about its alerts: the signing key, whether it is sent to, its own choices (null: everything) and which kinds this computer sends at all.
    fn push_facts(&self, device: &str) -> Value {
        let prefs = self.config.lock().devices.iter().find(|d| d.id == device).and_then(|d| d.alerts.clone());
        // What is being sent to, not what the file says: a subscription that does not verify gets nothing, and the phone should make a new one.
        json!({"vapid": self.destinations.vapid_public(false).ok().flatten(), "subscribed": self.destinations.has_device(device), "prefs": prefs, "events": self.destinations.sent_kinds()})
    }

    /// Keeps which alerts this phone wants (`push_prefs`; None: everything the computer sends). They stay while its alerts are off, for when they are on again.
    /// What the computer already has costs no write and is never held back (`PREFS_CHANGES_PER_MINUTE` counts changes only). True when they changed.
    fn set_alert_prefs(&self, device: &str, prefs: Option<AlertPrefs>) -> std::result::Result<bool, Refusal> {
        let changed = {
            let mut c = self.config.lock();
            let d = c.devices.iter_mut().find(|d| d.id == device && d.verified).ok_or_else(|| refuse("no_device", "This device is no longer paired."))?;
            let changed = d.alerts != prefs;
            if changed && !change_allowed(&self.prefs_changes, device, PREFS_CHANGES_PER_MINUTE) {
                return Err(refuse("rate_limited", "The alerts this device wants were changed many times just now: wait a minute."));
            }
            d.alerts = prefs;
            changed
        };
        if changed {
            self.publish_push();
            self.keep();
        }
        Ok(changed)
    }

    /// The key device records are MAC'd with. Made when `create` and only when the store says it has none: a read that failed,
    /// or a value that is no key, is an error and nothing is written over it (every record depends on this key).
    fn mac_key(&self, create: bool) -> Result<Option<[u8; 32]>> {
        let mut cached = self.mac_key.lock();
        if cached.is_some() {
            return Ok(*cached);
        }
        let k = match self.secrets.read(K_MAC).context("reading the device key")? {
            Some(s) => unhex32(&s).ok_or_else(|| anyhow!("the device key in the credential store is damaged: reset phone access"))?,
            None if create => {
                let k = kelpie_link::random_key().map_err(|e| anyhow!("{e}"))?;
                self.secrets.set(K_MAC, &hex(&k)).context("keeping the device key")?;
                k
            }
            None => return Ok(None),
        };
        *cached = Some(k);
        Ok(Some(k))
    }

    /// The desktop's Noise static key (made and kept in the credential store on first need).
    fn link_key(&self) -> Result<kelpie_link::Keypair> {
        let mut cached = self.link_key.lock();
        if let Some(k) = cached.as_ref() {
            return Ok(k.clone());
        }
        // Made only when the store says it has none: every phone's pairing depends on this key, so a read that failed or a value
        // that is no key is an error, and nothing is written over it.
        let k = match self.secrets.read(K_LINK).context("reading the phone link key")? {
            Some(s) => {
                let parts = (|| Some(kelpie_link::Keypair { private: unhex32(s.get(..64)?)?, public: unhex32(s.get(64..)?)? }))();
                parts.ok_or_else(|| anyhow!("the phone link key in the credential store is damaged: reset phone access"))?
            }
            None => {
                let k = kelpie_link::Keypair::generate().map_err(|e| anyhow!("{e}"))?;
                self.secrets.set(K_LINK, &format!("{}{}", hex(&k.private), hex(&k.public))).context("keep the phone link key in the credential store")?;
                k
            }
        };
        *cached = Some(k.clone());
        Ok(k)
    }

    /// Gives back the token `allow_send` took.
    fn refund_send(&self, device: &str) {
        if let Some(b) = self.send_rate.lock().get_mut(device) {
            b.tokens = (b.tokens + 1.0).min(SEND_BURST);
        }
    }

    /// Whether `device` may send a chat message now: at most one a second, in bursts of three. A message the chat then refuses
    /// (`refund_send`: too long, a command for the computer, a full queue) costs nothing: only a message that gets in spends one.
    /// The limiter is as strong as it was for what gets in.
    fn allow_send(&self, device: &str) -> bool {
        take_device_token(&self.send_rate, device, 1.0, SEND_BURST)
    }

    /// Whether `device` may start a session now: three at once, then one every ten seconds. Only a start that is carried out spends one
    /// (`refund_start` gives back the token of one refused after it was taken, or that failed).
    fn allow_start(&self, device: &str) -> bool {
        take_device_token(&self.start_rate, device, START_RATE, START_BURST)
    }

    /// Whether `device` may ask what it may start now (`OPTIONS_BURST`, `OPTIONS_RATE`).
    fn allow_options(&self, device: &str) -> bool {
        take_device_token(&self.options_rate, device, OPTIONS_RATE, OPTIONS_BURST)
    }

    fn refund_start(&self, device: &str) {
        if let Some(b) = self.start_rate.lock().get_mut(device) {
            b.tokens = (b.tokens + 1.0).min(START_BURST);
        }
    }

    /// Writes the store, unless the file on disk could not be read (it is never written over then). A slow disk holds up only other
    /// saves: every message of every phone reads the config, so its lock is held just to copy it. Saves stay in order, so
    /// an older copy is never written over a newer one.
    fn save(&self) -> Result<()> {
        let _one_at_a_time = self.saving.lock();
        if self.broken.lock().is_some() {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&*self.config.lock());
        let written = bytes.map_err(anyhow::Error::from).and_then(|bytes| crate::persist::save_state(&store::path(&self.dir), &bytes));
        self.save_failed.store(written.is_err(), Ordering::SeqCst);
        if written.is_ok() {
            self.unsaved_text.lock().take();
        }
        written.with_context(|| format!("saving {}", store::FILE))
    }

    /// `save` where a failure only needs trying again: said in the log, and picked up by `retry_save`.
    fn keep(&self) {
        if let Err(e) = self.save() {
            tracing::warn!("phone access: {e:#}");
        }
    }

    /// Whether what is in memory is ahead of the file.
    pub fn save_pending(&self) -> bool {
        self.save_failed.load(Ordering::SeqCst)
    }

    /// Reports a change that takes access away and could not be written. It holds for now and is lost at a restart, which is the one
    /// thing the person must not be left unaware of.
    pub fn unsaved(&self, what: &str) -> Result<()> {
        if !self.save_pending() {
            return Ok(());
        }
        // A phone that keeps its old permission does not hide from the person that another comes back, or that access comes back on.
        let mut text = self.unsaved_text.lock();
        if what != NOT_SAVED_LOWERED || text.is_none() {
            *text = Some(what.to_string());
        }
        drop(text);
        self.audit.add("-", "save_failed", what);
        bail!("{what}")
    }

    /// Whether a new retry may start: the one before it has ended. Followed by `retry_save` and `retry_ended`.
    pub fn claim_retry(&self) -> bool {
        !self.retrying.swap(true, Ordering::SeqCst)
    }

    pub fn retry_ended(&self) {
        self.retrying.store(false, Ordering::SeqCst);
    }

    /// Whether this first message was seen lately. A repeat is a replay: a phone's own retry is a new message.
    fn first_message_seen(&self, first: &[u8]) -> bool {
        let hash: [u8; 32] = Sha256::digest(first).into();
        let mut seen = self.first_messages.lock();
        while seen.front().is_some_and(|(_, at)| at.elapsed() >= FIRST_MESSAGE_MEMORY) {
            seen.pop_front();
        }
        if seen.iter().any(|(h, _)| *h == hash) {
            return true;
        }
        if seen.len() >= FIRST_MESSAGES_KEPT {
            seen.pop_front();
        }
        seen.push_back((hash, Instant::now()));
        false
    }

    /// Tries again to write what could not be. True when it now could, and the person's warning is gone.
    pub fn retry_save(&self) -> bool {
        if let Err(e) = self.save() {
            tracing::debug!("phone access: still: {e:#}");
            return false;
        }
        self.audit.add("-", "saved", "the change that could not be saved has been now");
        true
    }

    /// Connections given way or refused: a flood that goes on goes in the audit log, at most once in `FLOOD_NOTE_GAP`.
    fn note_flood(&self, what: &str, ip: IpAddr) {
        let mut flood = self.flood.lock();
        if flood.since.elapsed() > Duration::from_secs(60) {
            flood.events = 0;
            flood.since = Instant::now();
        }
        flood.events += 1;
        if flood.events >= FLOOD_EVENTS && flood.noted.is_none_or(|at| at.elapsed() >= FLOOD_NOTE_GAP) {
            flood.noted = Some(Instant::now());
            let events = flood.events;
            drop(flood);
            self.audit.add("-", "flood", &format!("{events} connections given way or refused in a minute, the last: {what} from {}", listen::shown(ip)));
        }
    }

    /// Whether `ip` may start another WebSocket now. Asked before the upgrade: a flood costs no task.
    fn upgrade_allowed(&self, ip: IpAddr) -> bool {
        if self.this_machine(ip) || take_token(&self.upgrades_by_address, ip, UPGRADES_PER_SECOND_PER_ADDRESS, UPGRADE_BURST) {
            return true;
        }
        self.note_flood("an upgrade refused", ip);
        false
    }

    /// Whether this connection may start a WebSocket now.
    fn upgrade_admitted(&self, peer: &Peer) -> bool {
        // Its own address first: what that refuses must cost the others nothing.
        self.upgrade_allowed(peer.ip()) && (!peer.through_serve || self.serve_upgrade_allowed())
    }

    /// Whether another upgrade may come through Tailscale Serve now, whoever it says it is.
    fn serve_upgrade_allowed(&self) -> bool {
        if take_token(&self.serve_upgrades, listen::BEHIND_SERVE, SERVE_UPGRADES_PER_SECOND, SERVE_UPGRADE_BURST) {
            return true;
        }
        self.note_flood("an upgrade through Tailscale Serve refused", listen::BEHIND_SERVE);
        false
    }

    /// Who is asking, for `status`: the verified app sees that it may approve.
    pub fn status(&self, app: bool) -> Value {
        self.verify_devices();
        let key_unreadable = *self.key_unreadable.lock();
        let options = self.lock_options();
        let screen = self.screen_options();
        // Read before the store's lock is taken below: it takes it itself.
        let screen_status = self.screen_status();
        let relay = self.relay_status();
        let open: HashMap<String, Value> = self.connections.lock().iter().map(|(id, o)| (id.clone(), json!({"route": o.route, "since": o.since}))).collect();
        let c = self.config.lock();
        let running = self.running.lock();
        let now = Instant::now();
        let code = self.codes.lock().iter().filter(|k| now.duration_since(k.at) < CODE_TTL).map(|k| (CODE_TTL - now.duration_since(k.at)).as_secs()).max();
        let addrs: Vec<String> = running.as_ref().map(|r| r.listeners.addrs().iter().map(listen::host).collect()).unwrap_or_default();
        let scheme = if running.as_ref().is_some_and(|r| r.tls) { "https" } else { "http" };
        json!({
            "enabled": c.enabled,
            "running": running.is_some(),
            "url": addrs.first().map(|a| format!("{scheme}://{a}/")),
            "urls": addrs.iter().map(|a| format!("{scheme}://{a}/")).collect::<Vec<_>>(),
            "addresses": addrs,
            "error": self.unsaved_text.lock().clone().filter(|_| self.save_pending()).or_else(|| self.last_error.lock().clone()),
            "store_error": self.broken.lock().clone(),
            "ip": c.ip,
            "port": c.port.unwrap_or(DEFAULT_PORT),
            "tls": c.cert.is_some() && c.key.is_some(),
            "cert": c.cert,
            "key": c.key,
            "ips": listen::addresses().into_iter().map(|(ip, name)| json!({"ip": ip.to_string(), "name": name})).collect::<Vec<_>>(),
            "devices": c.devices.iter().map(|d| {
                let (lock_reset, unlocked) = self.lock_facts(&d.id);
                json!({
                    "id": d.id, "name": d.name, "permission": d.permission.name(), "kind": d.kind.name(), "can_write": d.permission >= Permission::Write,
                    "created_at": d.created_at, "last_seen": d.last_seen, "secure_origin": d.secure_origin, "push": d.push.is_some(), "alerts": d.alerts, "state": if d.verified { "ok" } else if key_unreadable { "unchecked" } else { "unverified" },
                    "passkey": d.lock.is_some(), "lock_reset": lock_reset, "unlocked": unlocked, "may_control": d.verified && record_ceiling(d, options.on, &screen) == Permission::Control,
                    "page": d.page, "page_kind": d.page_kind.map(PageKind::name),
                    "connection": open.get(&d.id),
                })
            }).collect::<Vec<_>>(),
            "legacy": c.legacy.iter().map(|d| json!({"id": d.id, "name": d.name, "created_at": d.created_at})).collect::<Vec<_>>(),
            "pairing_expires_in": code,
            "pending": self.pending.lock().iter().map(|(id, p)| json!({"id": id, "name": p.name, "kind": p.kind.name(), "fingerprint": fingerprint(&p.pk), "want": p.want.name(), "address": listen::shown(p.address), "origin_kind": p.page.kind.name()})).collect::<Vec<_>>(),
            "lan": c.lan_on(),
            "new_store": c.is_new(),
            "dormant_days": c.dormant_days.unwrap_or(store::DEFAULT_DORMANT_DAYS),
            "tailscale": {"on": c.tailscale, "origin": running.as_ref().and_then(|r| r.ts_origin.clone()), "to_remove": c.tailscale_remove},
            "lock": {"on": options.on, "idle_s": options.idle_s, "recheck": options.recheck, "plain_read": options.plain_read},
            "screen": screen_status,
            "relay": relay,
            "app": app,
        })
    }

    /// What the device's record allows now (None while disabled, once revoked, or when its record does not verify).
    fn permission(&self, id: &str) -> Option<Permission> {
        if self.broken.lock().is_some() {
            return None;
        }
        let c = self.config.lock();
        if !c.enabled {
            return None;
        }
        c.devices.iter().find(|d| d.id == id && d.verified).map(|d| d.permission)
    }

    /// Whether phone access is on.
    pub fn is_on(&self) -> bool {
        self.config.lock().enabled
    }

    /// Whether the device's record is gone (revoked, expired, the kill switch, a reset). Phone access being off, or a record
    /// that does not verify, is not that: the pairing still exists.
    fn removed(&self, id: &str) -> bool {
        self.broken.lock().is_none() && !self.config.lock().devices.iter().any(|d| d.id == id)
    }

    /// Whether a record holds this key: one that lost its record to a new pairing of the same key is still paired.
    fn key_paired(&self, pk: &str) -> bool {
        self.config.lock().devices.iter().any(|d| d.pk == pk)
    }

    /// What is known of Noise static key `pk`. Looking changes nothing: a first message can be a replay. [`Self::seen`] follows
    /// once the phone proved it finished the handshake.
    fn lookup_key(&self, pk: &[u8; 32]) -> KeyLookup {
        let key = kelpie_link::b64(pk);
        if self.config.lock().devices.iter().any(|d| !d.verified && same(&d.pk, &key)) {
            self.verify_devices();
        }
        if self.broken.lock().is_some() {
            return KeyLookup::Unconfirmed;
        }
        let c = self.config.lock();
        if !c.enabled {
            return KeyLookup::Unconfirmed;
        }
        match c.devices.iter().find(|d| same(&d.pk, &key)) {
            Some(d) if d.verified => KeyLookup::Paired(Box::new(d.clone())),
            Some(_) => KeyLookup::Unconfirmed,
            None => KeyLookup::Unknown,
        }
    }

    /// The device is connected now. Written to disk at most once an hour for each: dormant devices are judged by this.
    fn seen(&self, id: &str) {
        self.seen_at(id, now_millis());
    }

    fn seen_at(&self, id: &str, now: u64) {
        let write = {
            let mut c = self.config.lock();
            let Some(d) = c.devices.iter_mut().find(|d| d.id == id) else { return };
            let stale = now.saturating_sub(d.last_seen) > SWEEP.as_millis() as u64;
            d.last_seen = now;
            stale
        };
        if write {
            self.keep();
        }
    }

    /// Removes devices unused for longer than the setting allows (they must be paired again). Connected ones are seen.
    fn expire_dormant(&self, now: u64) -> Vec<DeviceEvent> {
        let open: Vec<String> = self.connections.lock().keys().cloned().collect();
        for id in &open {
            self.seen_at(id, now);
        }
        let expired: Vec<(String, String)> = {
            let mut c = self.config.lock();
            let days = u64::from(c.dormant_days.unwrap_or(store::DEFAULT_DORMANT_DAYS));
            if days == 0 {
                return Vec::new();
            }
            let limit = days * 24 * 3600 * 1000;
            let old: Vec<(String, String)> = c.devices.iter().filter(|d| now.saturating_sub(d.last_seen.max(d.created_at)) > limit).map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.retain(|d| !old.iter().any(|(id, _)| *id == d.id));
            old
        };
        if expired.is_empty() {
            return Vec::new();
        }
        self.publish_push();
        self.keep();
        expired
            .into_iter()
            .map(|(id, name)| {
                self.stop_grants(&id);
                self.forget_lock(&id);
                self.forget_push_secret(&id);
                self.audit.add(&id, "expired", &format!("{name}: unused for too long"));
                let event = DeviceEvent { id, name, change: "removed", permission: None };
                let _ = self.revoked.send(event.clone());
                event
            })
            .collect()
    }

    /// Whether a wrong code just declined a pairing request three times (once per lockout).
    pub fn take_lockout(&self) -> bool {
        self.locked_out.swap(false, Ordering::SeqCst)
    }

    /// One more thing for the audit log.
    pub fn audit(&self, device: &str, action: &str, summary: &str) {
        self.audit.add(device, action, summary);
    }

    /// What the audit log holds (reads a file: off the event loop).
    pub fn audit_entries(&self, limit: usize) -> Value {
        self.audit.read(limit)
    }

    /// `mobile.audit`: the newest `limit` entries, of one action only when `action` names one (`audit::AuditLog::read_of`).
    pub fn audit_of(&self, limit: usize, action: Option<&str>) -> Value {
        self.audit.read_of(limit, action)
    }

    /// What the prompt asks when `days` keeps unused phones longer than now (never counts as longest); None when it does not.
    pub fn dormant_prompt(&self, days: u32) -> Option<crate::user_presence::Prompt> {
        let now = self.config.lock().dormant_days.unwrap_or(store::DEFAULT_DORMANT_DAYS);
        let longer = now != 0 && (days == 0 || days > now);
        longer.then_some(crate::user_presence::Prompt::KeepUnused { days })
    }

    pub fn set_options(&self, days: Option<u32>) -> Value {
        if let Some(days) = days {
            self.config.lock().dormant_days = Some(days);
            self.keep();
            self.audit.add("-", "setting", &format!("devices expire after {days} days unused (0: never)"));
        }
        json!({"dormant_days": self.config.lock().dormant_days.unwrap_or(store::DEFAULT_DORMANT_DAYS)})
    }

    /// Whether `ip` has failed to pair or handshake too often lately.
    fn pairing_blocked(&self, ip: IpAddr) -> bool {
        let mut by_ip = self.failures.lock();
        let recent = by_ip.get_mut(&ip).map(|f| {
            while f.front().is_some_and(|t| t.elapsed() > Duration::from_secs(60)) {
                f.pop_front();
            }
            f.len()
        });
        if recent == Some(0) {
            by_ip.remove(&ip);
        }
        recent.is_some_and(|n| n >= PAIR_FAILURES)
    }

    /// Whether a pairing handshake is too soon after the last, for the load the machine is under.
    fn pairing_paced(&self) -> bool {
        let gap = self.load.level().pairing_gap();
        if gap.is_zero() {
            return false;
        }
        let mut last = self.paired_at.lock();
        if last.is_some_and(|at| at.elapsed() < gap) {
            return true;
        }
        *last = Some(Instant::now());
        false
    }

    /// Counts a failed attempt; true when this one locks the address out.
    fn pairing_failed(&self, ip: IpAddr) -> bool {
        let mut by_ip = self.failures.lock();
        // Addresses whose failures all aged out go first; if the table is still full, it starts over, but never for the relay's addresses.
        if !place_for(&mut *by_ip, ip, |f| !f.back().is_some_and(|t| t.elapsed() <= Duration::from_secs(60))) {
            return false;
        }
        let attempts = by_ip.entry(ip).or_default();
        attempts.push_back(Instant::now());
        attempts.len() == PAIR_FAILURES
    }

    /// Whether `ip` is this machine itself, which is not held to the limits for an address.
    fn this_machine(&self, ip: IpAddr) -> bool {
        #[cfg(test)]
        if self.loopback_is_remote.load(Ordering::SeqCst) {
            return false;
        }
        ip.is_loopback()
    }

    /// A place among the handshakes under way, or None when this address holds its share. When every place is taken the oldest
    /// connection gives way to this one: a place held for long is worth nothing.
    fn handshake_slot(&self, ip: IpAddr) -> Option<HandshakeSlot> {
        let address = (!self.this_machine(ip)).then_some(ip);
        let mut table = self.handshakes.lock();
        if let Some(ip) = address {
            if table.by_address.get(&ip).copied().unwrap_or(0) >= HANDSHAKES_PENDING_PER_ADDRESS {
                self.note_flood("a connection over its address's share", ip);
                return None;
            }
        }
        if table.all.len() >= HANDSHAKES_PENDING {
            // The oldest that has said nothing yet; if every one has, nobody is let go and there is no room.
            let Some(oldest) = table.all.iter().position(|p| !p.answered) else {
                self.note_flood("a connection with no room", ip);
                return None;
            };
            if let Some(gone) = table.all.remove(oldest) {
                table.forget_address(gone.address);
                gone.give_way.notify_one();
            }
            self.note_flood("a connection given way", ip);
        }
        if let Some(ip) = address {
            *table.by_address.entry(ip).or_insert(0) += 1;
        }
        table.next += 1;
        let number = table.next;
        let give_way = Arc::new(Notify::new());
        table.all.push_back(PendingHandshake { number, address, give_way: give_way.clone(), answered: false });
        Some(HandshakeSlot { number, table: self.handshakes.clone(), give_way })
    }

    /// Whether the machine's budget has room for one more handshake's Diffie-Hellman now, and `ip` has not used its share of it.
    fn handshake_allowed(&self, ip: IpAddr) -> bool {
        if !self.this_machine(ip) && !take_token(&self.handshakes_by_address, ip, HANDSHAKES_PER_SECOND_PER_ADDRESS, HANDSHAKES_PER_SECOND_PER_ADDRESS) {
            self.note_flood("a handshake over its share", ip);
            return false;
        }
        let mut b = self.handshake_budget.lock();
        let now = Instant::now();
        b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * HANDSHAKES_PER_SECOND).min(HANDSHAKES_PER_SECOND);
        b.at = now;
        if b.tokens < 1.0 {
            drop(b);
            self.note_flood("a handshake over the machine's budget", ip);
            return false;
        }
        b.tokens -= 1.0;
        true
    }

    /// Whether a paired device may start again now (`RECONNECT_BURST` in `RECONNECT_WINDOW`). Asked only once it proved it finished
    /// the handshake: a replayed first message cannot lock the phone out.
    fn reconnect_allowed(&self, device: &str) -> bool {
        let mut all = self.reconnects.lock();
        if all.len() > 256 {
            all.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < RECONNECT_WINDOW));
        }
        let q = all.entry(device.to_string()).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= RECONNECT_WINDOW) {
            q.pop_front();
        }
        if q.len() >= RECONNECT_BURST {
            return false;
        }
        q.push_back(Instant::now());
        true
    }

    /// The live pairing codes (expired ones are dropped).
    fn live_codes(&self) -> Vec<([u8; 32], Kind)> {
        let mut codes = self.codes.lock();
        codes.retain(|c| c.at.elapsed() < CODE_TTL);
        codes.iter().map(|c| (c.psk, c.kind)).collect()
    }

    /// One more first message made with this code from `ip`. False when that is one too many from there. The code itself is
    /// not touched: first messages can be replayed, and only a finished handshake spends it.
    fn code_attempt(&self, psk: &[u8; 32], ip: IpAddr) -> bool {
        let mut codes = self.codes.lock();
        let Some(code) = codes.iter_mut().find(|c| c.psk == *psk) else { return false };
        if code.attempts.len() >= LIMITER_ADDRESSES && !code.attempts.contains_key(&ip) {
            return false;
        }
        let n = code.attempts.entry(ip).or_insert(0);
        *n = n.saturating_add(1);
        *n <= CODE_ATTEMPTS
    }

    /// The page a live code was issued for, without spending it.
    fn code_page(&self, psk: &[u8; 32]) -> Option<PageOrigin> {
        self.codes.lock().iter().find(|c| c.psk == *psk && c.at.elapsed() < CODE_TTL).map(|c| c.page.clone())
    }

    /// Spends a code that was just used: its kind and page, or None when it was spent or expired meanwhile.
    fn spend_code(&self, psk: &[u8; 32]) -> Option<(Kind, PageOrigin)> {
        let mut codes = self.codes.lock();
        let i = codes.iter().position(|c| c.psk == *psk && c.at.elapsed() < CODE_TTL)?;
        let code = codes.remove(i);
        Some((code.kind, code.page))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_pending(&self, id: &str, name: &str, kind: Kind, pk: [u8; 32], code: String, want: Permission, address: IpAddr, secure_origin: bool, page: PageOrigin, reply: oneshot::Sender<Option<Device>>) {
        self.pending.lock().insert(id.to_string(), Pending { name: name.to_string(), kind, pk, code, tries: 0, want, address, secure_origin, page, reply });
    }

    fn remove_pending(&self, id: &str) {
        self.pending.lock().remove(id);
    }

    /// A flag for control the device is given (screen or browser takeover): cleared when it is revoked or downgraded.
    pub fn grant(&self, device: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(true));
        self.grants.lock().entry(device.to_string()).or_default().push(flag.clone());
        flag
    }

    /// Stops everything the device controls, at once (before its sockets are closed).
    fn stop_grants(&self, device: &str) {
        for flag in self.grants.lock().remove(device).unwrap_or_default() {
            flag.store(false, Ordering::SeqCst);
        }
    }

    fn stop_all_grants(&self) {
        for (_, flags) in self.grants.lock().drain() {
            for flag in flags {
                flag.store(false, Ordering::SeqCst);
            }
        }
    }

    /// The reply a request with this `cid` got already, if it is a repeat within its window.
    fn repeated(&self, device: &str, cid: &str) -> Option<Value> {
        let mut all = self.replies.lock();
        let seen = all.get_mut(device)?;
        seen.retain(|(_, at, window, _)| at.elapsed() < *window);
        seen.iter().find(|(c, ..)| c == cid).map(|(.., reply)| reply.clone())
    }

    fn remember_reply(&self, device: &str, cid: &str, window: Duration, reply: &Value) {
        let mut all = self.replies.lock();
        if all.len() > 64 && !all.contains_key(device) {
            all.retain(|_, q| q.iter().any(|(_, at, window, _)| at.elapsed() < *window));
        }
        let seen = all.entry(device.to_string()).or_default();
        if seen.len() >= DEDUPE_PER_DEVICE {
            seen.pop_front();
        }
        seen.push_back((cid.to_string(), Instant::now(), window, reply.clone()));
    }
}

#[cfg(test)]
impl Mobile {
    /// A native app's record with `control`, sealed: what a takeover rests on, for tests outside this module.
    pub(crate) fn add_test_controller(&self, id: &str) {
        let mut pk = [0u8; 32];
        pk[..id.len().min(32)].copy_from_slice(&id.as_bytes()[..id.len().min(32)]);
        self.add_test_device(id, id, pk, Permission::Control, Kind::App);
        self.config.lock().enabled = true;
    }

    /// What the page leaving the app does (`lock_now`), for tests outside this module.
    pub(crate) fn lock_now_for_test(&self, device: &str) {
        self.lock_now(device);
    }

    /// A paired device as `approve` makes one (its record sealed with this store's key).
    fn add_test_device(&self, id: &str, name: &str, pk: [u8; 32], permission: Permission, kind: Kind) {
        let key = self.mac_key(true).expect("a readable store").expect("a key");
        let mut d = Device { id: id.into(), name: name.into(), pk: kelpie_link::b64(&pk), permission, kind, created_at: 1, last_seen: now_millis(), mac: String::new(), secure_origin: false, secure_mac: String::new(), page: None, page_kind: None, page_mac: String::new(), push: None, lock: None, alerts: None, verified: false };
        store::seal(&mut d, &key);
        self.config.lock().devices.push(d);
    }

    fn set_write(&self, id: &str, write: bool) -> Result<DeviceEvent> {
        self.set_permission(id, if write { Permission::Write } else { Permission::Read })
    }

    /// A person's whole decision on a pairing request, past the OS verification.
    fn approve(&self, params: &Value) -> Result<Approved> {
        let checked = self.check_approval(params)?;
        self.commit_approval(&checked)
    }
}

// ---------- RPCs (from the desktop app) ----------

impl Mobile {
    /// A project's name as the app last sent it.
    pub fn project_name(&self, id: &str) -> Option<String> {
        self.projects.lock().get(id).cloned()
    }

    /// The phone web app's address while phone access is on: the Tailscale origin when there is one, which opens away from home too.
    pub fn running_url(&self) -> Option<String> {
        let running = self.running.lock();
        let r = running.as_ref()?;
        if let Some(origin) = &r.ts_origin {
            return Some(format!("https://{origin}/"));
        }
        let addr = r.listeners.addrs().into_iter().next()?;
        Some(format!("{}://{}/", if r.tls { "https" } else { "http" }, listen::host(&addr)))
    }

    pub fn set_projects(&self, params: &Value) {
        let map = params.get("projects").and_then(Value::as_object).map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
        *self.projects.lock() = map;
    }

    /// `mobile.set_launch`: the whole launch catalogue in place of the last (`launch`). Kept in memory only, and never logged: profile
    /// environments can hold keys. A catalogue that is refused clears the last one too: what it held may be what the person just changed
    /// (bypass turned off), so phones start nothing until the app sends one that is accepted. The error says why, for the app to show.
    pub fn set_launch(&self, params: &Value) -> Result<()> {
        let parsed = launch::parse(params);
        let mut held = self.launch.lock();
        match parsed {
            Ok(c) => {
                *held = Ok(c);
                Ok(())
            }
            Err(why) => {
                *held = Err(launch::Missing::Refused);
                Err(anyhow!(why))
            }
        }
    }

    /// The phone's `new_options`, with `installed` the agents found on this computer.
    fn launch_options(&self, installed: &[&str]) -> Result<Value, (&'static str, String)> {
        launch::options(self.launch.lock().as_ref().map_err(|m| *m), installed)
    }

    /// The Tailscale origin (`<name>:8443`) while this computer is published.
    pub fn tailscale_origin(&self) -> Option<String> {
        self.running.lock().as_ref().and_then(|r| r.ts_origin.clone())
    }

    fn loopback_port(&self) -> Option<u16> {
        self.running.lock().as_ref().and_then(|r| r.loopback.as_ref().map(|l| l.port))
    }

    /// Sets the origin phones are told; true when that changed something. With the mode off there is none: a look that read it as on can get here after turning off
    /// has cleared the origin, and nothing would clear it again.
    fn set_tailscale_origin(&self, origin: Option<String>) -> bool {
        let listeners = {
            let c = self.config.lock();
            let mut running = self.running.lock();
            let Some(r) = running.as_mut() else { return false };
            let origin = origin.filter(|_| c.tailscale);
            if r.ts_origin == origin {
                return false;
            }
            r.ts_origin = origin;
            r.listeners.clone()
        };
        advertise(self, &listeners);
        self.relay_note_origin();
        true
    }

    /// The loopback port our entry forwards to is this one, from before the entry is written: whatever becomes of the command, what it leaves can be told for ours.
    /// With the mode off the entry counts as still to go until the turn-on finishes: a daemon that dies in between removes it at its next start.
    fn remember_port(&self, port: u16) {
        {
            let mut c = self.config.lock();
            c.tailscale_port = Some(port);
            c.tailscale_remove = c.tailscale_remove || !c.tailscale;
        }
        self.keep();
    }

    /// What became of removing our entry. When it could not be done that is kept, and tried again when Tailscale is next looked at. When it was,
    /// the port is forgotten: an entry someone makes on it later is theirs.
    fn removal_done(&self, removed: bool) {
        {
            let mut c = self.config.lock();
            c.tailscale_remove = !removed;
            if removed && !c.tailscale {
                c.tailscale_port = None;
            }
        }
        self.keep();
    }

    /// Stops the listener behind Tailscale Serve and what came through it.
    fn stop_loopback(&self) {
        let stopped = self.running.lock().as_mut().and_then(|r| r.loopback.take());
        if let Some(l) = stopped {
            l.stop.cancel();
        }
        self.set_tailscale_origin(None);
    }

    /// A pairing QR code, whose link opens this daemon's page: at the Tailscale origin while there is one, unless `plain` asks for this
    /// network's own address (the separate, read-only pairing). Until a native app exists nothing else can be asked for: a native
    /// client's record has no ceiling below `control` and no cap on its transport.
    pub fn pair_start(&self, plain: bool) -> Result<Value> {
        let (tls, addrs, port, ts) = {
            let running = self.running.lock();
            let r = running.as_ref().ok_or_else(|| anyhow!("turn mobile access on first"))?;
            (r.tls, r.listeners.addrs(), r.port, r.ts_origin.clone().filter(|_| !plain))
        };
        if plain && !self.config.lock().lan_on() {
            bail!("this network's listeners are off, so a phone cannot pair over this network: turn them on in Settings → Mobile");
        }
        let kind = Kind::Pwa;
        let key = self.link_key()?;
        let psk = kelpie_link::random_key().map_err(|e| anyhow!("{e}"))?;
        let lan: Vec<String> = addrs.iter().map(listen::host).collect();
        // A phone can pair through the relay too, with a token from this code, and with no address of this network to bind.
        let relay = if plain { None } else { self.relay_endpoint() };
        // The page the installed app is at, while Tailscale is not publishing it now.
        let relay_host = if ts.is_none() && relay.is_some() { self.relay_live().and_then(|r| r.origin?.strip_prefix("https://").map(str::to_string)) } else { None };
        let over_relay = relay.is_some();
        // The Tailscale origin first, then the relay: what does not fit in a QR code is left out from the end, so they are the last to go.
        let endpoints = ts.iter().map(|a| kelpie_link::Endpoint::tailscale(a)).chain(relay).chain(lan.iter().map(|a| kelpie_link::Endpoint::lan(a))).collect();
        // The secret travels in the fragment: browsers never send it in a request or a Referer.
        let preferred = self.config.lock().ip.clone();
        let host = match ts.as_ref().or(relay_host.as_ref()) {
            Some(origin) => origin.clone(),
            // The address chosen, if something listens there: with Tailscale mode on the server also runs with this network's listeners down.
            None => preferred.and_then(|ip| ip.parse::<IpAddr>().ok()).filter(|ip| addrs.iter().any(|a| a.ip() == *ip)).map(|ip| listen::host(&SocketAddr::new(ip, port))).or_else(|| lan.first().cloned()).ok_or_else(|| anyhow!("no address to pair on"))?,
        };
        let secure = tls || ts.is_some() || relay_host.is_some();
        let scheme = if secure { "https" } else { "http" };
        let page_kind = if ts.is_some() || relay_host.is_some() {
            PageKind::Ts
        } else if tls {
            PageKind::Own
        } else {
            PageKind::Plain
        };
        self.new_code(psk, kind, PageOrigin { kind: page_kind, origin: format!("{scheme}://{host}") });
        if over_relay {
            self.relay_pair(&psk);
        }
        let (link, qr) = pair_link(scheme, &host, kelpie_link::QrPayload { dpk: key.public, psk, endpoints, name: listen::hostname() })?;
        // Whether a phone that pairs at this link can have a passkey, and so type while the lock is on.
        let passkey = webauthn::rp_id(&format!("{scheme}://{host}")).is_some();
        // `tailscale`: the link is the installed app's origin, so the app can scan it; `relay`: a phone may pair through the relay too.
        Ok(json!({"url": link, "qr": qr_svg(&qr), "expires_in": CODE_TTL.as_secs(), "kind": kind.name(), "tls": secure, "tailscale": ts.is_some() || relay_host.is_some(), "relay": over_relay, "passkey": passkey, "hosted": false}))
    }

    /// A pairing QR code for the app the relay hosts at its own origin: the link opens that page, and the only way it names to this computer is the relay (a page
    /// there can use neither this network's addresses nor Tailscale's). The relay must be on, connected, of a version that takes several origins, and serving the
    /// page (`relay::hosted_check`, which the caller runs first).
    pub fn pair_start_hosted(&self) -> Result<Value> {
        ensure!(self.running.lock().is_some(), "turn mobile access on first");
        let hosted = self.hosted_ready()?;
        let relay = self.relay_endpoint().ok_or_else(|| anyhow!("turn the relay on first"))?;
        let kind = Kind::Pwa;
        let key = self.link_key()?;
        let psk = kelpie_link::random_key().map_err(|e| anyhow!("{e}"))?;
        self.new_code(psk, kind, PageOrigin { kind: PageKind::Hosted, origin: hosted.clone() });
        // The room lets the page in before its token is told: the control queue keeps that order.
        self.relay_note_origin();
        self.relay_pair(&psk);
        let host = hosted.strip_prefix("https://").unwrap_or(&hosted);
        let (link, qr) = pair_link("https", host, kelpie_link::QrPayload { dpk: key.public, psk, endpoints: vec![relay], name: listen::hostname() })?;
        let passkey = webauthn::rp_id(&hosted).is_some();
        Ok(json!({"url": link, "qr": qr_svg(&qr), "expires_in": CODE_TTL.as_secs(), "kind": kind.name(), "tls": true, "tailscale": false, "relay": true, "passkey": passkey, "hosted": true}))
    }

    /// Keeps a new pairing code: the oldest goes when too many are live.
    fn new_code(&self, psk: [u8; 32], kind: Kind, page: PageOrigin) {
        let mut codes = self.codes.lock();
        codes.retain(|c| c.at.elapsed() < CODE_TTL);
        if codes.len() >= LIVE_CODES {
            codes.remove(0);
        }
        codes.push(Code { psk, kind, page, at: Instant::now(), attempts: HashMap::new() });
    }

    /// The person says no to a pairing request (no verification: it adds nothing).
    pub fn decline(&self, params: &Value) -> Result<()> {
        let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
        let p = self.pending.lock().remove(id).ok_or_else(|| anyhow!("no such request (it may have timed out)"))?;
        self.audit.add("-", "pair_declined", &format!("{}, key {}", p.name, fingerprint(&p.pk)));
        let _ = p.reply.send(None);
        Ok(())
    }

    /// Everything about allowing a pairing request that needs no prompt (the verified app only): the request exists, `code` is
    /// the six digits the phone shows (three wrong ones decline it), and the permission (`read` unless said) is within what
    /// its kind may have. The request keeps waiting: [`Self::commit_approval`] takes it once the person verified.
    pub fn check_approval(&self, params: &Value) -> Result<CheckedApproval> {
        let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
        let typed: String = params.get("code").and_then(Value::as_str).unwrap_or_default().chars().filter(char::is_ascii_digit).collect();
        let wanted = params.get("permission").and_then(Value::as_str).map(|p| Permission::parse(p).ok_or_else(|| anyhow!("unknown permission {p:?}"))).transpose()?.unwrap_or(Permission::Read);
        let mut pending = self.pending.lock();
        let p = pending.get_mut(id).ok_or_else(|| anyhow!("no such request (it may have timed out)"))?;
        if !same(&typed, &p.code) {
            p.tries += 1;
            if p.tries >= CODE_TRIES {
                let p = pending.remove(id).expect("present");
                self.audit.add("-", "lockout", &format!("{}, key {}: wrong code three times", p.name, fingerprint(&p.pk)));
                self.locked_out.store(true, Ordering::SeqCst);
                let _ = p.reply.send(None);
                bail!("wrong code three times: the request was declined; pair the phone again");
            }
            bail!("that is not the code the phone shows");
        }
        if wanted > p.kind.ceiling() {
            let p = pending.remove(id).expect("present");
            let _ = p.reply.send(None);
            bail!("a page in a browser cannot be given {}", wanted.name());
        }
        Ok(CheckedApproval { id: id.to_string(), name: p.name.clone(), fingerprint: fingerprint(&p.pk), permission: wanted })
    }

    /// Adds the device of a checked request, after the person verified. The request must still be there: it may have timed out,
    /// been declined or the phone may have gone during the prompt, and then nothing is added.
    pub fn commit_approval(&self, checked: &CheckedApproval) -> Result<Approved> {
        let wanted = checked.permission;
        let p = self.pending.lock().remove(&checked.id).ok_or_else(|| anyhow!("no such request (it timed out while you were verifying)"))?;
        let key = match self.mac_key(true) {
            Ok(Some(key)) => key,
            failed => {
                let _ = p.reply.send(None);
                let why = failed.err().map_or_else(|| "no key".to_string(), |e| format!("{e:#}"));
                bail!("the credential store did not give the device key ({why}): phone access cannot pair devices on this computer");
            }
        };
        let mut device = Device {
            id: uuid::Uuid::new_v4().to_string(), name: p.name.clone(), pk: kelpie_link::b64(&p.pk), permission: wanted, kind: p.kind, created_at: now_millis(), last_seen: now_millis(), mac: String::new(),
            secure_origin: p.secure_origin, secure_mac: String::new(), page: Some(p.page.origin.clone()), page_kind: Some(p.page.kind), page_mac: String::new(), push: None, lock: None, alerts: None, verified: false,
        };
        store::seal(&mut device, &key);
        let replaced: Vec<(String, String)> = {
            let mut c = self.config.lock();
            // One record per key: pairing a phone again replaces its old record (whose connection then ends).
            let old = c.devices.iter().filter(|d| d.pk == device.pk).map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.retain(|d| d.pk != device.pk);
            c.devices.push(device.clone());
            old
        };
        if device.secure_origin {
            self.may_set_up_passkey(&device.id);
        }
        self.keep();
        self.publish_push();
        let replaced_ids = replaced.iter().map(|(id, _)| id.clone()).collect();
        for (id, name) in replaced {
            self.stop_grants(&id);
            self.forget_lock(&id);
            self.forget_push_secret(&id);
            let _ = self.revoked.send(DeviceEvent { id, name, change: "replaced", permission: None });
        }
        self.audit.add(&device.id, "pair", &format!("{}, key {}, {}, {}", device.name, fingerprint(&p.pk), device.kind.name(), device.permission.name()));
        let event = DeviceEvent { id: device.id.clone(), name: device.name.clone(), change: "added", permission: Some(device.permission) };
        let _ = self.revoked.send(event.clone());
        let _ = p.reply.send(Some(device.clone()));
        Ok(Approved { reply: json!({"id": device.id, "permission": device.permission.name()}), event, replaced: replaced_ids })
    }

    /// What the OS prompt asks when `permission` raises what the device may do now; None when it does not (lowering, or no change,
    /// needs nobody). What cannot be applied at all is refused here, with no prompt.
    pub fn raise_prompt(&self, id: &str, permission: Permission) -> Result<Option<crate::user_presence::Prompt>> {
        let lock_on = self.lock_options().on;
        let c = self.config.lock();
        let d = c.devices.iter().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
        anyhow::ensure!(d.verified, "this device must be paired again");
        anyhow::ensure!(permission <= record_ceiling(d, lock_on, &self.screen_options()), "{}", ceiling_refusal(d, permission));
        Ok((permission > d.permission).then(|| crate::user_presence::Prompt::Raise { name: d.name.clone(), permission }))
    }

    /// Removes a device (or the name of one paired before kelpie-link). Whatever it controls stops first.
    pub fn revoke(&self, id: &str) -> Result<DeviceEvent> {
        self.stop_grants(id);
        self.forget_lock(id);
        let removed = {
            let mut c = self.config.lock();
            let device = c.devices.iter().position(|d| d.id == id).map(|i| c.devices.remove(i).name);
            device.or_else(|| c.legacy.iter().position(|d| d.id == id).map(|i| c.legacy.remove(i).name))
        };
        let name = removed.ok_or_else(|| anyhow!("no such device"))?;
        // Alerts stop first: a slow disk does not keep them going.
        self.publish_push();
        self.keep();
        self.forget_push_secret(id);
        self.audit.add(id, "revoke", &name);
        let event = DeviceEvent { id: id.to_string(), name, change: "removed", permission: None };
        let _ = self.revoked.send(event.clone());
        Ok(event)
    }

    /// Changes what a device may do (a raise needs the verified app; the dispatcher checks). A lower permission stops its
    /// control at once and makes its connection start again.
    pub fn set_permission(&self, id: &str, permission: Permission) -> Result<DeviceEvent> {
        let key = self.mac_key(true)?.ok_or_else(|| anyhow!("the credential store did not keep the device key"))?;
        let lock_on = self.lock_options().on;
        let screen = self.screen_options();
        let lower = {
            let c = self.config.lock();
            let d = c.devices.iter().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
            anyhow::ensure!(d.verified, "this device must be paired again");
            // Lowering is always allowed, whatever the device could be raised to now.
            anyhow::ensure!(permission <= d.permission || permission <= record_ceiling(d, lock_on, &screen), "{}", ceiling_refusal(d, permission));
            permission < d.permission
        };
        // What it controls stops before anything else changes.
        if lower {
            self.stop_grants(id);
        }
        let event = {
            let mut c = self.config.lock();
            let d = c.devices.iter_mut().find(|d| d.id == id).ok_or_else(|| anyhow!("no such device"))?;
            d.permission = permission;
            store::seal(d, &key);
            DeviceEvent { id: id.to_string(), name: d.name.clone(), change: "changed", permission: Some(permission) }
        };
        self.keep();
        self.audit.add(id, "permission", &format!("{} now {}", event.name, permission.name()));
        // Reconnecting picks the new permission up (the device stays paired).
        let _ = self.revoked.send(event.clone());
        Ok(event)
    }

    /// Turns phone access off. Tailscale mode ends with it, and only the person can bring it back: `mobile.enable` is open to the plain
    /// user token and must not publish anything. The serve entry goes in `tailscale::remove_after_off`, which the caller starts.
    pub fn disable(&self) {
        self.stop_all_grants();
        self.forget_all_locks();
        // The relay hears last: what the sessions still say goes first (a removed phone's `revoked`), then nobody is let in there, also when
        // the relay is out of reach now (it is told once it answers).
        let _ = self.relay_wind_down(false);
        {
            let mut c = self.config.lock();
            c.enabled = false;
            // Under the same lock as a turn-on's last step: either it sees this and does not finish, or the mode was on here and goes.
            self.tailscale_ended.fetch_add(1, Ordering::SeqCst);
            if std::mem::replace(&mut c.tailscale, false) {
                c.tailscale_remove = true;
            }
        }
        if let Some(r) = self.running.lock().take() {
            r.listeners.stop_all();
            r.stop.cancel();
        }
        self.codes.lock().clear();
        self.publish_push();
        self.keep();
    }

    /// The kill switch: phone access off (listeners stopped, sockets closed, control stopped) and every device removed, whether
    /// or not it is online. Keeps the keys and needs no verification: it only ever takes access away.
    pub fn revoke_all(&self) -> Vec<DeviceEvent> {
        // Removed before the sockets close, so each phone is told it was removed (`client`).
        let devices: Vec<(String, String)> = {
            let mut c = self.config.lock();
            let all = c.devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.clear();
            all
        };
        self.disable();
        for (_, p) in self.pending.lock().drain() {
            let _ = p.reply.send(None);
        }
        self.keep();
        for (id, _) in &devices {
            self.forget_push_secret(id);
        }
        self.audit.add("-", "revoke_all", &format!("phone access off, {} devices removed", devices.len()));
        let events: Vec<DeviceEvent> = devices.into_iter().map(|(id, name)| DeviceEvent { id, name, change: "removed", permission: None }).collect();
        for e in &events {
            let _ = self.revoked.send(e.clone());
        }
        events
    }

    /// Forgets every device and pairing, makes new keys and turns phone access off. Also the way out of a store file
    /// that could not be read (it was copied aside when it was found).
    pub fn reset(&self) -> Vec<DeviceEvent> {
        // Removed before the sockets close, so each phone is told it was removed (`client`).
        let devices: Vec<(String, String)> = {
            let mut c = self.config.lock();
            let all = c.devices.iter().map(|d| (d.id.clone(), d.name.clone())).collect();
            c.devices.clear();
            all
        };
        // The room goes with the keys: its list and ticket would otherwise outlive them.
        let _ = self.relay_wind_down(true);
        self.disable();
        for (_, p) in self.pending.lock().drain() {
            let _ = p.reply.send(None);
        }
        for (id, _) in &devices {
            self.forget_push_secret(id);
        }
        self.relay_forget();
        for key in [K_LINK, K_MAC, destinations::K_VAPID].into_iter().chain(relay::KEYS) {
            if let Err(e) = self.secrets.delete(key) {
                tracing::warn!("phone access reset: {e:#}");
            }
        }
        *self.link_key.lock() = None;
        *self.mac_key.lock() = None;
        self.destinations.forget_vapid();
        {
            let mut c = self.config.lock();
            c.legacy.clear();
            c.version = store::VERSION;
            // Whatever the mode was, and even from a file that could not be used: an entry of ours goes too.
            c.tailscale_remove = c.tailscale_remove || c.tailscale_port.is_some();
            // Sealed with the key that just went: back to the strictest.
            c.lock = None;
            c.relay = None;
            c.screen = None;
        }
        self.check_lock_options();
        self.check_screen_options();
        *self.broken.lock() = None;
        self.keep();
        self.audit.add("-", "reset", "phone access reset: devices forgotten, new keys");
        let events: Vec<DeviceEvent> = devices.into_iter().map(|(id, name)| DeviceEvent { id, name, change: "removed", permission: None }).collect();
        for e in &events {
            let _ = self.revoked.send(e.clone());
        }
        events
    }
}

/// Starts (or restarts) the server with `params` (`ip`, `port`, `cert`, `key`) merged into the
/// saved settings. Returns the status.
pub async fn enable(daemon: Arc<Daemon>, params: Value) -> Result<Value> {
    let m = &daemon.mobile;
    if let Some(why) = m.broken.lock().clone() {
        bail!("{why}. Reset phone access in Settings → Mobile to start again (a copy of the file was kept).");
    }
    let turned_on;
    {
        let mut c = m.config.lock();
        if let Some(ip) = params.get("ip").and_then(Value::as_str) {
            c.ip = Some(ip.to_string()).filter(|s| !s.is_empty());
        }
        if let Some(port) = params.get("port").and_then(Value::as_u64) {
            c.port = Some(u16::try_from(port).ok().filter(|p| *p >= 1024).ok_or_else(|| anyhow!("port must be 1024–65535"))?);
        }
        // This network's listeners. Closing them weakens nothing, and opening them is what turning phone access on always did.
        if let Some(lan) = params.get("lan") {
            c.lan = Some(lan.as_bool().ok_or_else(|| anyhow!("lan must be true or false"))?);
        }
        turned_on = !c.enabled;
        let path = |k: &str| params.get(k).map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string));
        if let Some(v) = path("cert") {
            c.cert = v;
        }
        if let Some(v) = path("key") {
            c.key = v;
        }
        if let Some(r) = m.running.lock().take() {
            r.listeners.stop_all();
            r.stop.cancel();
        }
        c.enabled = true;
    }
    m.keep();
    m.publish_push();
    if turned_on {
        m.audit("-", "phone_access_on", "turned on");
    }
    tailscale::remove_after_off(&daemon);
    // Before it starts: with Tailscale mode on it can go on with no address of this network, and says so.
    *m.last_error.lock() = None;
    if let Err(e) = start(daemon.clone()).await {
        *m.last_error.lock() = Some(format!("{e:#}"));
        return Err(e);
    }
    Ok(m.status(false))
}

/// At daemon start: serve again if it was on.
pub async fn autostart(daemon: Arc<Daemon>) {
    tailscale::remove_after_off(&daemon);
    if daemon.mobile.config.lock().enabled && daemon.mobile.broken.lock().is_none() {
        // What an earlier start could not do is no longer the news; this start says its own.
        *daemon.mobile.last_error.lock() = None;
        if let Err(e) = start(daemon.clone()).await {
            tracing::warn!("mobile access: {e:#}");
            *daemon.mobile.last_error.lock() = Some(format!("{e:#}"));
        }
    }
}

async fn start(daemon: Arc<Daemon>) -> Result<()> {
    let (ip, port, cert, key, lan) = {
        let c = daemon.mobile.config.lock();
        (c.ip.clone(), c.port.unwrap_or(DEFAULT_PORT), c.cert.clone(), c.key.clone(), c.lan_on())
    };
    // With Tailscale mode or the relay on, no address here is no reason to stop: a laptop away from home has none, and that is what they are for.
    let keep_going = daemon.mobile.config.lock().tailscale || daemon.mobile.relay_live().is_some();
    if !lan && !keep_going {
        bail!("Turn on the relay or Tailscale: nothing else reaches this computer");
    }
    let mut no_network = None;
    // This network's listeners off: nothing is bound to its addresses.
    let ips = if !lan {
        Vec::new()
    } else {
        match listen::wanted(ip.as_deref()) {
            Ok(ips) => ips,
            Err(e) if keep_going => {
                no_network = Some(e);
                Vec::new()
            }
            Err(e) => return Err(e),
        }
    };
    // The key is made before anything listens: a credential store that will not keep it is reported now.
    daemon.mobile.link_key()?;
    let tls = match (cert, key) {
        (Some(c), Some(k)) => Some(tls_acceptor(&c, &k)?),
        _ => None,
    };
    let listeners = Arc::new(listen::Listeners::default());
    let (fresh, _, error) = listeners.rebind(&ips, port).await;
    if fresh.is_empty() && lan {
        let why = error.or(no_network).unwrap_or_else(|| anyhow!("nothing to listen on"));
        if !keep_going {
            return Err(why);
        }
        *daemon.mobile.last_error.lock() = Some(format!("{why:#}"));
    }
    let stop = Arc::new(Generation::new());
    let routes = Router::new().route("/link", get(link_socket)).fallback(page).with_state(daemon.clone());
    let app = routes.clone().layer(axum::Extension(stop.clone()));
    {
        let c = daemon.mobile.config.lock();
        if !c.enabled {
            listeners.stop_all();
            bail!("mobile access was disabled while starting");
        }
        if let Some(old) = daemon.mobile.running.lock().replace(Running { tls: tls.is_some(), port, listeners: listeners.clone(), stop: stop.clone(), app: routes, loopback: None, ts_origin: None, loopback_lost: false }) {
            old.listeners.stop_all();
            old.stop.cancel();
        }
    }
    for (listener, own) in fresh {
        tokio::spawn(serve_listener(listener, app.clone(), tls.clone(), stop.clone(), own, false));
    }
    advertise(&daemon.mobile, &listeners);
    if daemon.mobile.config.lock().tailscale {
        tokio::spawn(tailscale::resume(daemon.clone()));
    }
    relay::follow(&daemon);
    // Measuring the machine's load runs exactly as long as this server does.
    let told = Arc::downgrade(&daemon);
    daemon.mobile.load.start(
        stop.watch(),
        Arc::new(move |seconds| {
            if let Some(daemon) = told.upgrade() {
                daemon.broadcast("daemon.unresponsive", json!({"seconds": seconds}));
            }
        }),
    );
    // Devices unused for too long must be paired again; looked for now and every hour while phone access is on.
    let (sweeper, sweep_stop) = (Arc::downgrade(&daemon), stop.clone());
    tokio::spawn(async move {
        loop {
            let Some(d) = sweeper.upgrade() else { return };
            for event in d.mobile.expire_dormant(now_millis()) {
                d.drop_device_queues(&event.id, "revoked");
                d.broadcast("mobile.device_changed", event.json());
                d.broadcast("mobile.updated", json!({}));
            }
            drop(d);
            tokio::select! {
                _ = sweep_stop.cancelled() => return,
                _ = tokio::time::sleep(SWEEP) => {}
            }
        }
    });
    // Without a chosen address the listeners follow the machine's addresses (while there are any to have).
    if ip.is_none() && lan {
        let (daemon, listeners, stop) = (Arc::downgrade(&daemon), listeners.clone(), stop.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => return,
                    _ = listen::changed() => {}
                }
                listen::settle().await;
                if stop.is_cancelled() {
                    return;
                }
                let Some(d) = daemon.upgrade() else { return };
                let ips = listen::wanted(None).unwrap_or_default();
                let (fresh, changed, _) = listeners.rebind(&ips, port).await;
                for (listener, own) in fresh {
                    tokio::spawn(serve_listener(listener, app.clone(), tls.clone(), stop.clone(), own, false));
                }
                if changed {
                    tracing::info!("phone access now on {:?}", listeners.addrs());
                    if !listeners.addrs().is_empty() {
                        *d.mobile.last_error.lock() = None;
                    }
                    advertise(&d.mobile, &listeners);
                    d.broadcast("mobile.updated", json!({}));
                }
            }
        });
    }
    tracing::info!("mobile access on {:?}", listeners.addrs());
    Ok(())
}

/// Tells every connected phone (and the next to connect) where this computer can be reached.
fn advertise(m: &Mobile, listeners: &listen::Listeners) {
    let list: Vec<String> = listeners.addrs().iter().map(listen::host).collect();
    let ts = m.tailscale_origin();
    let relay = m.relay_endpoint();
    m.addrs.send_modify(|a| {
        if a.list != list || a.ts != ts || a.relay != relay {
            a.seq += 1;
            a.list = list;
            a.ts = ts;
            a.relay = relay;
        }
    });
}

/// Accepts connections on one address until that address or the whole server stops. `through_serve`: the loopback listener behind Tailscale
/// Serve, whose connections end with it (`own` holds for what came through it, whichever of the two stopped).
async fn serve_listener(listener: tokio::net::TcpListener, app: Router, tls: Option<tokio_rustls::TlsAcceptor>, all: Arc<Generation>, own: Arc<Generation>, through_serve: bool) {
    loop {
        let accepted = tokio::select! {
            biased;
            _ = all.cancelled() => break,
            _ = own.cancelled() => break,
            a = listener.accept() => a,
        };
        let Ok((tcp, addr)) = accepted else { continue };
        keep_alive(&tcp);
        // A keystroke's frame goes out at once, not after Nagle's wait for more.
        if let Err(e) = tcp.set_nodelay(true) {
            tracing::debug!("nodelay: {e}");
        }
        // Who is calling, for the pairing limiter and the transport's cap.
        let peer = if through_serve { Peer::behind_serve(addr) } else { Peer::direct(addr, tls.is_some()) };
        let app = app.clone().layer(axum::Extension(peer));
        let tls = tls.clone();
        let connection_stop = if through_serve { own.clone() } else { all.clone() };
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = connection_stop.cancelled() => {}
                _ = async move {
                    let svc = hyper_util::service::TowerToHyperService::new(app);
                    let builder = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
                    let _ = match tls {
                        Some(acceptor) => match acceptor.accept(tcp).await {
                            Ok(s) => builder.serve_connection_with_upgrades(hyper_util::rt::TokioIo::new(s), svc).await,
                            Err(_) => return,
                        },
                        None => builder.serve_connection_with_upgrades(hyper_util::rt::TokioIo::new(tcp), svc).await,
                    };
                } => {}
            }
        });
    }
    if through_serve {
        own.cancel();
    }
}

/// Asks the OS to probe an idle connection (after 30 s, every 10 s, three times): a backstop for
/// the heartbeat, which notices a path that died first.
fn keep_alive(tcp: &tokio::net::TcpStream) {
    let probes = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10)).with_retries(3);
    if let Err(e) = socket2::SockRef::from(tcp).set_tcp_keepalive(&probes) {
        tracing::debug!("keep-alive: {e}");
    }
}

fn tls_acceptor(cert: &str, key: &str) -> Result<tokio_rustls::TlsAcceptor> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert).context("certificate file")?.collect::<Result<_, _>>().context("certificate file")?;
    let key = PrivateKeyDer::from_pem_file(key).context("key file")?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(config)))
}

/// Whether `device` may make one more change of the kind `changes` counts, at most `per_minute` in any minute; counts it when it may.
fn change_allowed(changes: &Mutex<HashMap<String, VecDeque<Instant>>>, device: &str, per_minute: usize) -> bool {
    let now = Instant::now();
    let mut changes = changes.lock();
    changes.retain(|_, at| at.back().is_some_and(|last| now.duration_since(*last) < Duration::from_secs(60)));
    let at = changes.entry(device.to_string()).or_default();
    at.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    if at.len() >= per_minute {
        return false;
    }
    at.push_back(now);
    true
}

/// `scheme://host[:port]` and nothing else: what goes in front of the link in an alert.
fn plain_origin(origin: &str) -> bool {
    let rest = origin.strip_prefix("https://").or_else(|| origin.strip_prefix("http://")).unwrap_or("");
    !rest.is_empty() && origin.len() <= 300 && !rest.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
}

/// The most a connection may do whatever its device's record says: a page in a browser (a device paired as one, or any
/// connection whose upgrade carried a browser's `Origin`) may type only over HTTPS (its listener's own, or Tailscale Serve's) or from a
/// Tailscale address (or from this machine itself, which no network sits between); over plain HTTP elsewhere the page could have been
/// swapped on the way, so it may only read. The native app is not capped. Through the relay come only devices paired on a secure origin,
/// whose page is this daemon's and came over HTTPS (`link::reconnect`).
/// A page may take control only as this computer's own HTTPS page, reached directly or through Tailscale Serve: never through the relay, where takeover is not offered.
/// What its record allows, and its lock, decide the rest (`record_ceiling`, `Mobile::control_now`).
fn transport_cap(kind: Kind, browser: bool, peer: &Peer) -> Permission {
    if kind == Kind::App && !browser {
        return Permission::Control;
    }
    if peer.secure_origin && !peer.via_relay() {
        return Permission::Control;
    }
    if peer.tls || peer.via_relay() || peer.ip().is_loopback() || listen::tailscale(peer.ip()) {
        Permission::Write
    } else {
        Permission::Read
    }
}

/// The most a device's record may be raised to. A page in a browser may be given control once it paired on this computer's HTTPS origin and its app
/// lock is set up and on: control then rests on its passkey as well as on its key, and an auto-lock lets go of it like a revoke.
/// A device paired on the app the relay hosts goes past typing only once the screen is allowed through the relay (`screen_policy::hosted_ceiling`),
/// and then for the screen alone: whoever deploys that page could change it, so it never takes over a pane (`transport_cap`).
fn record_ceiling(d: &Device, lock_on: bool, screen: &store::ScreenOptions) -> Permission {
    match d.kind {
        Kind::App => Permission::Control,
        _ if d.page_kind == Some(PageKind::Hosted) => screen_policy::hosted_ceiling(screen, lock_on, d.lock.is_some()),
        Kind::Pwa if d.secure_origin && d.lock.is_some() && lock_on => Permission::Control,
        Kind::Pwa => Permission::Write,
    }
}

fn ceiling_refusal(d: &Device, permission: Permission) -> String {
    if permission == Permission::Control && d.page_kind == Some(PageKind::Hosted) {
        "a phone using the hosted app can read and type; it may see and control the screen only with \"See and control the screen without Tailscale\" on, the app lock on and a passkey set up, and never takes over a pane".into()
    } else if permission == Permission::Control {
        "a page in a browser can be given control only once it was paired over HTTPS (Tailscale), and its app lock is set up and on".into()
    } else {
        format!("a page in a browser cannot be given {}", permission.name())
    }
}

/// Why a connection of this lock path may not take control as things are at this moment, the first reason that holds; Ok when it may. A connection
/// from a page in a browser (`browser`) is held to the page's rule whatever its record's kind, an app record used from a browser too: paired on a secure
/// origin that is not the hosted app, a passkey on record, the lock on, and a window its passkey opened. Only the native app's own connection is not.
/// The reasons are what the phone is told (`control_word`).
fn control_rule(d: &Device, lock_on: bool, path: LockPath, gate: Gate, browser: bool) -> Result<(), &'static str> {
    if d.kind == Kind::App && !browser {
        return Ok(());
    }
    if d.page_kind == Some(PageKind::Hosted) {
        Err("hosted_app")
    } else if !d.secure_origin {
        Err("plain_page")
    } else if !lock_on {
        Err("lock_off")
    } else if d.lock.is_none() {
        Err("no_passkey")
    } else if path != LockPath::Passkey || gate != Gate::Open {
        Err("locked")
    } else {
        Ok(())
    }
}

/// What a page's control rests on, whatever its record's kind: paired on a secure origin that is not the hosted app, a passkey on record and the lock on.
fn page_may_control(d: &Device, lock_on: bool) -> bool {
    control_rule(d, lock_on, LockPath::Passkey, Gate::Open, true).is_ok()
}

/// What the phone is told about control on this connection (`device.control` in its hello): "ok", or the first reason that holds, in this order:
/// `hosted_app`, `not_granted` (its record is below control), `plain_page` (not paired on a secure origin, or this connection's page is not one),
/// `via_relay`, `lock_off`, `no_passkey`, `locked`. `rule` is `control_rule`'s answer and `cap` the transport's (`transport_cap`), held to reading
/// where the lock's gate is (`Gate::ReadOnly`).
fn control_word(rule: Result<(), &'static str>, record: Permission, cap: Permission, via_relay: bool) -> &'static str {
    match rule {
        Err("hosted_app") => "hosted_app",
        _ if record < Permission::Control => "not_granted",
        Err("plain_page") => "plain_page",
        _ if via_relay => "via_relay",
        _ if cap < Permission::Control => "plain_page",
        Err(reason) => reason,
        Ok(()) => "ok",
    }
}

impl Mobile {
    /// Why `device` may not take control on a connection of this lock path, as things are at this moment (`control_rule`); Ok when it may.
    fn control_reason(&self, device: &str, path: LockPath, gate: Gate, browser: bool) -> Result<(), &'static str> {
        let lock_on = self.lock_options().on;
        let c = self.config.lock();
        c.devices.iter().find(|d| d.id == device).map_or(Err("not_granted"), |d| control_rule(d, lock_on, path, gate, browser))
    }

    /// Whether `device` may take control on a connection of this lock path, as things are at this moment.
    fn control_now(&self, device: &str, path: LockPath, gate: Gate, browser: bool) -> bool {
        self.control_reason(device, path, gate, browser).is_ok()
    }

    /// Whether `device` still holds what a takeover rests on, read again as the hold goes (`takeover::watch`): a verified record with `control`, and for a page
    /// its lock on and a window its passkey opened. Every path that takes control away also clears the device's grants; this holds if one forgets.
    pub(crate) fn control_held(&self, device: &str) -> bool {
        let lock_on = self.lock_options().on;
        let window = self.window_open(device);
        if self.broken.lock().is_some() {
            return false;
        }
        let c = self.config.lock();
        c.enabled
            && c.devices.iter().find(|d| d.id == device && d.verified).is_some_and(|d| {
                d.permission >= Permission::Control
                    && match d.kind {
                        Kind::App => true,
                        Kind::Pwa => page_may_control(d, lock_on) && window,
                    }
            })
    }
}

// ---------- HTTP ----------

// The phone client (app/phone, built by `pnpm build:phone`), embedded by build.rs as `PHONE_ASSETS`.
include!(concat!(env!("OUT_DIR"), "/phone_assets.rs"));

/// The embedded file for a request path: `/` is the page; anything else must be a file of the bundle.
fn phone_asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let path = if path == "/" { "/index.html" } else { path };
    PHONE_ASSETS.iter().find(|(p, _, _)| *p == path).map(|(_, ty, body)| (*ty, *body))
}

/// `relay`: what the page may connect to besides itself, the relay while it is on (`Mobile::relay_connect_src`) and nothing else.
fn secure_headers(mut r: Response, relay: Option<&str>) -> Response {
    const ONLY_SELF: &str = "default-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self'; script-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
    let h = r.headers_mut();
    let csp = relay.and_then(|relay| HeaderValue::from_str(&ONLY_SELF.replace("connect-src 'self'", &format!("connect-src 'self' {relay}"))).ok());
    h.insert(header::CONTENT_SECURITY_POLICY, csp.unwrap_or(HeaderValue::from_static(ONLY_SELF)));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    r
}

async fn page(State(daemon): State<Arc<Daemon>>, method: axum::http::Method, uri: axum::http::Uri) -> Response {
    let relay = daemon.mobile.relay_connect_src();
    if method != axum::http::Method::GET && method != axum::http::Method::HEAD {
        return secure_headers(StatusCode::METHOD_NOT_ALLOWED.into_response(), relay.as_deref());
    }
    let Some((ty, body)) = phone_asset(uri.path()) else {
        return secure_headers(StatusCode::NOT_FOUND.into_response(), relay.as_deref());
    };
    let mut r = secure_headers(([(header::CONTENT_TYPE, ty)], body).into_response(), relay.as_deref());
    // Files under /assets/ carry a hash of their content in their name: the browser may keep them. The page,
    // the service worker and the manifest are asked for again every time.
    if uri.path().starts_with("/assets/") {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    r
}

/// WebSockets only from the page itself (no cross-site socket hijacking).
fn same_origin(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    match headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        Some(origin) => origin.split_once("://").is_some_and(|(_, rest)| rest == host),
        None => true, // non-browser clients send no Origin
    }
}

/// `/link`: kelpie-link over a WebSocket (see `link`). A connection whose upgrade carries an `Origin` is a page in a browser.
async fn link_socket(State(daemon): State<Arc<Daemon>>, axum::Extension(generation): axum::Extension<Arc<Generation>>, axum::Extension(peer): axum::Extension<Peer>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if generation.is_cancelled() || !daemon.mobile.config.lock().enabled {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ts_origin = daemon.mobile.tailscale_origin();
    let peer = peer.with_headers(&headers, ts_origin.as_deref());
    if !daemon.mobile.upgrade_admitted(&peer) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let browser = headers.contains_key(header::ORIGIN);
    // One Noise message per WebSocket message.
    ws.max_message_size(kelpie_link::MAX_NOISE_MESSAGE + 16).max_frame_size(kelpie_link::MAX_NOISE_MESSAGE + 16).on_upgrade(move |s| link::accept(daemon, link::Carrier::Socket(s), generation, peer, browser))
}

fn sessions(daemon: &Daemon) -> Value {
    let priorities = daemon.effective_map();
    json!(daemon
        .list()
        .into_iter()
        .map(|s| {
            // The person's boost of it: until when (null: until its turn ends), so the phone shows and ends it.
            let boost = priorities.get(&s.spec.id).filter(|e| e.boosted);
            json!({
                "id": s.spec.id, "name": s.spec.name, "kind": s.spec.kind, "title": s.title,
                "status": s.status, "unread": s.unread, "alive": s.alive, "chat": s.chat,
                "project_id": s.spec.project_id, "cwd": s.spec.cwd, "last_activity": s.last_activity,
                "waiting_since": s.waiting_since, "boosted": boost.is_some(), "boost_until": boost.and_then(|e| e.boost_until),
            })
        })
        .collect::<Vec<_>>())
}

/// Close codes: 4401 the device is not paired (in a session it follows the sealed `{type: "revoked"}`, which is what makes a
/// phone forget its pairing: a close frame proves nothing, anyone on the path can send one); 4408 the connection must
/// be made again, the device stays paired (its permission changed, it fell too far behind, or phone access was turned off);
/// 4409 another connection of this device took over (the page waits until it is looked at again
/// instead of fighting for the slot); 4410 the phone stopped answering heartbeats; 4411 it cannot
/// take what is sent (`slow_consumer`). The last two are for reconnecting. Before a session exists:
/// 4401 this computer does not know the key (the phone keeps it until the person forgets it), 4402 it knows the key and cannot
/// confirm the record now, 4403 the pairing code is not valid, 4429 too many attempts, 4503 the computer is busy (`link`).
const NOT_PAIRED: u16 = 4401;
const UNCONFIRMED: u16 = 4402;
const RECONNECT: u16 = 4408;
const REPLACED: u16 = 4409;
const SILENT: u16 = 4410;
const SLOW_CONSUMER: u16 = 4411;

/// How long a close frame may take to leave: a peer that stopped reading must not keep its
/// connection (and what hangs on it) alive.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether `fut` finished within `limit`.
#[cfg(test)]
async fn within<F: std::future::Future>(limit: Duration, fut: F) -> bool {
    tokio::time::timeout(limit, fut).await.is_ok()
}

/// What a message on the device-event channel means for the connection of `device`.
#[derive(Debug, PartialEq)]
enum OnEvent {
    /// Close with this code: the device was removed (unpaired), or changed (reconnect and find out).
    Close(u16, &'static str),
    /// Another device was added, changed or removed: the phone is told.
    Tell(Value),
    /// The receiver fell behind and may have missed something about this device: look at its record again.
    Recheck,
    /// How this device's lock stands may have changed.
    Lock,
    /// Nothing for this connection.
    Nothing,
}

fn on_event(event: Result<DeviceEvent, broadcast::error::RecvError>, device: &str) -> OnEvent {
    match event {
        Ok(e) if e.change == "lock" => {
            if e.id == device {
                OnEvent::Lock
            } else {
                OnEvent::Nothing
            }
        }
        Ok(e) if e.id == device => {
            if e.change == "removed" {
                OnEvent::Close(NOT_PAIRED, "revoked")
            } else if e.change == "replaced" {
                // The same key was paired again. Whatever still uses the old record (another tab of the browser) holds that key
                // and the pairing just saved, so it must not be told to forget them.
                OnEvent::Close(REPLACED, "replaced")
            } else {
                OnEvent::Close(RECONNECT, "changed")
            }
        }
        Ok(e) => {
            let mut told = e.json();
            told["type"] = json!("device_changed");
            OnEvent::Tell(told)
        }
        Err(broadcast::error::RecvError::Lagged(_)) => OnEvent::Recheck,
        Err(broadcast::error::RecvError::Closed) => OnEvent::Close(RECONNECT, "closed"),
    }
}

/// A request that was not carried out: `code` for programs, `message` for people; `reason` says
/// why an answer is stale. An answer's result is `stale` (somebody else answered it, or it
/// moved on: `answered_by` and `at` say who and when), `dup` (this device answered it already)
/// or `refused`.
struct Refusal {
    code: &'static str,
    reason: Option<&'static str>,
    message: String,
    result: &'static str,
    answered: Option<Box<Resolution>>,
    /// A screen refused for the load (`host_busy`): the level, its reasons and the numbers (`screen::admit`), as `busy` in the reply.
    busy: Option<Value>,
}

fn refuse(code: &'static str, message: impl Into<String>) -> Refusal {
    Refusal { code, reason: None, message: message.into(), result: "refused", answered: None, busy: None }
}

/// What a device is told about an answer that was not written.
fn already_answered(device: &str, answer: Resolution, message: &str) -> Refusal {
    let mine = answer.by.id == device;
    let result = if mine { "dup" } else { "stale" };
    Refusal { code: result, reason: Some("answered"), message: message.into(), result, answered: Some(Box::new(answer)), busy: None }
}

fn answer_refusal(device: &str, e: AnswerError) -> Refusal {
    match e {
        AnswerError::Prompt => refuse("prompt", "A prompt is waiting on this session: answer it, or send the text anyway."),
        AnswerError::Stale(reason) => Refusal { code: "stale", reason: Some(reason), message: "That prompt was answered already, or has changed.".into(), result: "stale", answered: None, busy: None },
        AnswerError::Answered(answer) => already_answered(device, answer, "That prompt was answered already."),
        AnswerError::UnknownKey => refuse("bad_request", "unknown key"),
    }
}

fn chat_answer_refusal(device: &str, e: crate::chat::NotAnswered) -> Refusal {
    match e {
        crate::chat::NotAnswered::NotAnAnswer => refuse("bad_answer", "That is not the answer to that request."),
        crate::chat::NotAnswered::Lasting => refuse("one_shot", ONE_SHOT),
        crate::chat::NotAnswered::AlreadyAnswered(answer) => already_answered(device, answer, "That request was answered already."),
    }
}

/// What a chat answer decided, for the audit log: the decision word, not the tool's input.
fn chat_decision(line: &str) -> String {
    let v: Value = serde_json::from_str(line).unwrap_or_default();
    let word = v.pointer("/response/response/behavior").or_else(|| v.pointer("/result/decision")).or_else(|| v.pointer("/result/outcome/optionId")).or_else(|| v.pointer("/result/action"));
    word.and_then(Value::as_str).unwrap_or("answer").chars().take(40).collect()
}

/// A rule that outlasts this one answer is the computer's to make: a phone's approvals are one-shot.
const ONE_SHOT: &str = "A choice that lasts (\"always\", \"don't ask again\", \"for this session\") can only be made on the computer. Answer this one time here.";

/// A terminal session a phone follows.
struct Followed {
    task: tokio::task::JoinHandle<()>,
    /// The one the phone is looking at; the others are paced harder when the machine is busy.
    focused: Arc<AtomicBool>,
}

/// One phone's connection.
struct Conn {
    daemon: Arc<Daemon>,
    device: String,
    /// The device's name, for the other side of an answer to say who answered.
    name: String,
    /// This connection as a client of the daemon (it hears the daemon's events, and attaches to chats).
    id: u64,
    tx: ClientTx,
    /// Where screen frames and chat messages (JSON text) wait for the socket, and where what must not
    /// wait behind them does.
    out: mpsc::Sender<String>,
    /// Where a screen's binary media waits for the socket, behind everything else (`screen`).
    media: mpsc::Sender<Vec<u8>>,
    /// Where a screen's cursor waits for the socket: its latest place only, ahead of the media (`lanes::CursorSlot`).
    cursor: lanes::CursorSlot,
    /// Where a screen's own messages wait: the writer's control queue, ahead of the bulk lane and media (`lanes::Lanes::ctl`).
    ctl: mpsc::Sender<String>,
    /// Whether this phone is locked, for the wire's writer: set wherever `locked` is, so not one media message follows the `locked` message.
    media_locked: Arc<AtomicBool>,
    /// Terminal sessions followed, by session id.
    followed: HashMap<String, Followed>,
    /// Chat sessions watched.
    watched: HashSet<String>,
    /// Chats a phone asked for and was told `busy`: it is told when to ask again (`chat_resync`).
    owed: HashSet<String>,
    /// When each chat was last asked for (`chat_sub`).
    chat_at: HashMap<String, Instant>,
    /// Chat output sent to this connection and not yet taken by its socket.
    waiting: Arc<AtomicUsize>,
    /// The daemon had more to say than the queue holds: the next look at the list is a full one.
    overflowed: Arc<AtomicBool>,
    /// The most this connection may do whatever the device's record says (`transport_cap`).
    cap: Permission,
    /// How it reaches this computer (`link::route_of`).
    route: &'static str,
    list: Option<(Value, Value)>,
    rev: u64,
    /// The `Origin` this connection came with, if it is a page.
    page_origin: Option<String>,
    /// The phone does not acknowledge frames or answer heartbeats (see `acknowledges`).
    legacy: bool,
    /// Which lock this connection goes by.
    lock_path: LockPath,
    /// This page's origin when it is a secure one: where a passkey can be set up from.
    secure_page: Option<String>,
    /// The secret of the window this page opened (`lock`), if it says it holds one.
    resume: Option<String>,
    /// The phone was last told it is locked: nothing about a session goes out.
    locked: bool,
    /// How its lock stands, as it was last told.
    lock_told: &'static str,
    /// A token for the relay, sent once after the hello (`relay`).
    relay_offer: Option<String>,
    _phone: Option<crate::load::PhoneGuard>,
}

impl Conn {
    /// The session list and project names as they are now, with the next `rev`, when they differ
    /// from what this phone has (or `force`).
    fn publish(&mut self, force: bool) -> Option<Value> {
        if self.locked {
            return None;
        }
        let now = (sessions(&self.daemon), json!(self.daemon.mobile.projects.lock().clone()));
        if !force && self.list.as_ref() == Some(&now) {
            return None;
        }
        self.rev += 1;
        let msg = json!({"type": "sessions", "rev": self.rev, "sessions": now.0, "projects": now.1});
        self.list = Some(now);
        Some(msg)
    }

    async fn handle(&mut self, granted: Permission, req: &Value) -> Option<Value> {
        let name = req["type"].as_str()?;
        let tag = req.get("req").filter(|r| r.is_string() || r.is_number()).cloned();
        // The lock comes before all else a request is checked for, its dedupe and the verbs that do not pass through `run`. Read from the clock, so it holds from the moment a window ends.
        let gate = self.daemon.mobile.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
        if gate == Gate::Locked && Verb::parse(name).is_some_and(|v| !v.passes_lock()) {
            return Some(json!({"type": "error", "req": tag, "code": "locked", "reason": null, "message": "Kelpie is locked on this phone."}));
        }
        let granted = if gate == Gate::ReadOnly { granted.min(Permission::Read) } else { granted };
        let granted = if granted >= Permission::Control && !self.daemon.mobile.control_now(&self.device, self.lock_path, gate, self.page_origin.is_some()) { Permission::Write } else { granted };
        // Typing, answers and starting a session may carry a `cid`: a repeat of one (a retry after a lost reply, over this or another connection
        // of the device) gets the first reply again, marked `dup`, and is not carried out twice. The daemon run's memory
        // only: a phone that sees `daemon_epoch` change starts over anyway.
        let window = match Verb::parse(name) {
            Some(v @ (Verb::Input | Verb::Key)) if v.needs() <= granted => Some(INPUT_DEDUPE),
            // A merge keeps its own turn and reply (`Conn::pr_verb`): it is answered after this returns.
            Some(v @ (Verb::Answer | Verb::ChatAnswer | Verb::NewSession)) if v.needs() <= granted => Some(ANSWER_DEDUPE),
            _ => None,
        };
        let cid = window.and(req.get("cid").and_then(Value::as_str).filter(|c| !c.is_empty() && c.len() <= 64));
        // Held until the reply is kept (dropped on return): a repeat that comes while this one runs, over another connection, waits for it.
        let mut _turn = None;
        if let Some(cid) = cid {
            match CidTurn::take(&self.daemon.mobile.in_flight, &self.device, cid, CID_WAIT).await {
                Some(turn) => _turn = Some(turn),
                // Not kept: the phone asks again with the same cid, and gets the first one's reply once there is one.
                None => return Some(json!({"type": "error", "req": tag, "code": "in_progress", "reason": null, "message": "That is still being done on the computer."})),
            }
            if let Some(mut reply) = self.daemon.mobile.repeated(&self.device, cid) {
                reply["dup"] = json!(true);
                if let Some(t) = tag {
                    reply["req"] = t;
                }
                return Some(reply);
            }
        }
        let reply = self.reply(granted, name, req, tag).await;
        self.note(name, req, reply.as_ref());
        if let (Some(cid), Some(window)) = (cid, window) {
            let mut kept = reply.clone().unwrap_or_else(|| json!({"type": "ack"}));
            if let Some(o) = kept.as_object_mut() {
                o.remove("req");
            }
            self.daemon.mobile.remember_reply(&self.device, cid, window, &kept);
        }
        reply
    }

    /// The audit log's line for what this phone just did (only what was carried out; never the text itself).
    fn note(&self, name: &str, req: &Value, reply: Option<&Value>) {
        // What a takeover sends never goes in the log: the broker notes its start and its end.
        if reply.is_some_and(|r| r["type"] == "error" || r["result"] == "dup") || !matches!(Verb::parse(name), Some(v) if v.needs() >= Permission::Write && !v.takeover()) {
            return;
        }
        // Looking at what may be started changes nothing, and a start is noted by its handler (`session_new`), which knows the agent and the project.
        // A challenge for a merge changes nothing either, and a merge is noted by its own handler (`pr_merge`), from the thread that carries it out.
        if matches!(name, "new_options" | "new_session" | "pr_challenge" | "pr_merge") {
            return;
        }
        let id = req["id"].as_str().unwrap_or_default();
        let text = |k: &str| req[k].as_str().map(audit::text_summary).unwrap_or_default();
        let summary = match name {
            "key" => format!("{id}: key {}", req["key"].as_str().unwrap_or_default()),
            "answer" => format!("{id}: {}", req["key"].as_str().map_or_else(|| text("text"), |k| format!("key {k}"))),
            "chat_answer" => format!("{id}: request {}, {}", req["request_id"], chat_decision(req["line"].as_str().unwrap_or_default())),
            "chat_cancel" => format!("{id}: {}", req["qid"].as_str().unwrap_or_default()),
            _ => format!("{id}: {}", text("text")),
        };
        self.daemon.mobile.audit(&self.device, name, &summary);
    }

    async fn reply(&mut self, granted: Permission, name: &str, req: &Value, tag: Option<Value>) -> Option<Value> {
        // A push service may take seconds to answer a test: its reply comes later, on the bulk lane.
        if name == "push_test" {
            return self.push_test(tag);
        }
        if name == "sc_text" {
            return self.screen_text(granted, req, tag);
        }
        if name == "sc_rtc_offer" {
            return self.screen_offer(granted, req, tag);
        }
        if name == "sc_rtc_servers" {
            return self.screen_servers(granted, req, tag);
        }
        // `git` and `gh` can take minutes: their answers come later, so that this connection goes on with heartbeats and the rest meanwhile.
        if matches!(name, "pr_get" | "pr_challenge" | "pr_merge") {
            return self.pr_verb(granted, name, req, tag).await;
        }
        match self.run(granted, name, req).await {
            Ok(Some(mut reply)) => {
                if let Some(t) = tag {
                    reply["req"] = t;
                }
                Some(reply)
            }
            Ok(None) => tag.map(|t| json!({"type": "ack", "req": t})),
            Err(r) => {
                let mut reply = json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message});
                if let Some(busy) = r.busy {
                    reply["busy"] = busy;
                }
                if matches!(name, "answer" | "chat_answer") {
                    reply["result"] = json!(r.result);
                    if let Some(answer) = r.answered {
                        reply["answered_by"] = json!(answer.by.name);
                        reply["at"] = json!(answer.at);
                    }
                }
                Some(reply)
            }
        }
    }

    /// A test alert to this phone, sent from a thread that is not this connection's: a slow push service keeps nothing here waiting, a revoke least of all.
    fn push_test(&self, tag: Option<Value>) -> Option<Value> {
        let refused = |r: Refusal| Some(json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message}));
        if let Err(r) = self.secure_transport() {
            return refused(r);
        }
        if !self.daemon.mobile.push_test_allowed(&self.device) {
            return refused(refuse("rate_limited", "A test alert was just sent: wait a moment."));
        }
        let (daemon, device, out) = (self.daemon.clone(), self.device.clone(), self.out.clone());
        let tag = tag.clone();
        tokio::task::spawn_blocking(move || {
            let reply = match daemon.mobile.destinations.test_device(&device) {
                Ok(()) => json!({"type": "ack", "req": tag, "result": "ok"}),
                Err(e) => json!({"type": "error", "req": tag, "code": "push_failed", "reason": null, "message": e}),
            };
            let _ = out.try_send(reply.to_string());
        });
        None
    }

    /// Alerts need a page that cannot have been swapped on the way, as typing does (`transport_cap`). A browser would not offer them on one either.
    fn secure_transport(&self) -> Result<(), Refusal> {
        if self.cap < Permission::Write {
            return Err(refuse("insecure", "Alerts need HTTPS: open Kelpie through Tailscale, or use ntfy."));
        }
        Ok(())
    }

    /// What the phone is told now and then: that it should ask again for a chat it was refused, and
    /// the whole picture after the daemon had more to say than the queue held.
    fn housekeeping(&mut self) -> Vec<Value> {
        let mut told = Vec::new();
        if self.overflowed.swap(false, Ordering::Relaxed) {
            told.extend(self.publish(true));
            told.extend(self.watched.iter().map(|id| json!({"type": "chat_resync", "id": id})));
            self.owed.clear();
        }
        // The log that made it busy has been taken, and no other phone's start-over is in the way.
        if !self.owed.is_empty() && self.chat_room().is_ok() {
            told.extend(self.owed.drain().map(|id| json!({"type": "chat_resync", "id": id})));
        }
        told
    }

    /// Whether another chat log may start towards this phone: it has taken the last, and not too
    /// many are on their way to phones at the machine's load.
    fn chat_room(&self) -> Result<(), Refusal> {
        if self.waiting.load(Ordering::Relaxed) >= crate::chat::RESET_WAITING_MAX {
            return Err(refuse("busy", "The last chat log is still being sent."));
        }
        let limit = self.daemon.mobile.load.level().chat_resets();
        if limit != usize::MAX {
            let others = self.daemon.mobile.waiting.lock().iter().filter(|(id, waiting)| **id != self.id && waiting.load(Ordering::Relaxed) > 0).count();
            if others >= limit {
                return Err(refuse("busy", "Kelpie is busy sending chat logs to other phones."));
            }
        }
        Ok(())
    }

    fn entry(&self, req: &Value) -> Result<(String, Entry), Refusal> {
        let id = req["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 128).ok_or_else(|| refuse("bad_request", "missing session id"))?;
        self.daemon.by_id(id).map(|e| (id.to_string(), e)).ok_or_else(|| refuse("no_session", "That session is gone."))
    }

    fn terminal(&self, req: &Value) -> Result<(String, Arc<crate::session::Session>), Refusal> {
        match self.entry(req)? {
            (id, Entry::Term(s)) => Ok((id, s)),
            _ => Err(refuse("chat", "This is a chat session: watch it with chat_sub.")),
        }
    }

    fn chat(&self, req: &Value) -> Result<(String, Arc<crate::chat::ChatSession>), Refusal> {
        match self.entry(req)? {
            (id, Entry::Chat(c)) => Ok((id, c)),
            _ => Err(refuse("not_chat", "This is a terminal session.")),
        }
    }

    /// Room for one more followed or watched session (finished ones do not count).
    fn make_room(&mut self, id: &str) -> Result<(), Refusal> {
        self.followed.retain(|_, f| !f.task.is_finished());
        // A chat that was closed while watched is no longer open.
        let daemon = self.daemon.clone();
        self.watched.retain(|w| daemon.by_id(w).is_some());
        self.chat_at.retain(|c, _| daemon.by_id(c).is_some());
        self.owed.retain(|c| daemon.by_id(c).is_some());
        if !self.followed.contains_key(id) && !self.watched.contains(id) && self.followed.len() + self.watched.len() >= MAX_FOLLOWED {
            return Err(refuse("too_many", "Too many sessions open at once."));
        }
        Ok(())
    }

    /// A control verb (a pane's takeover, the screen or a merge) this connection may not use now, and why.
    fn control_refused(&self, verb: Verb, granted: Permission) -> Result<(), Refusal> {
        if verb.needs() == Permission::Control && verb.needs() > granted {
            if self.daemon.mobile.permission(&self.device).is_some_and(|record| record >= Permission::Control) {
                let what = if verb.screen() {
                    "Seeing the computer's screen"
                } else if verb.merge() {
                    "Merging a pull request"
                } else {
                    "Taking over a pane"
                };
                return Err(refuse("no_control", format!("{what} needs this computer's HTTPS address through Tailscale (not the relay), with the app lock on and unlocked.")));
            }
            return Err(refuse("no_control", "This device may not take control. Allow it in Kelpie → Settings → Mobile."));
        }
        Ok(())
    }

    /// Text typed on the shared screen: its answer comes once the computer has typed it, on the screen's control queue, while this connection
    /// goes on reading the phone (its acknowledgements above all, which a long text must not hold back). Input that comes meanwhile waits for
    /// the text on the computer (`screen::Broker::text_begin`), so that text then Enter keep their order.
    fn screen_text(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        let refused = |r: Refusal| Some(json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message}));
        if let Err(r) = self.screen_refused(Verb::ScText, granted) {
            return refused(r);
        }
        let phone = self.screen_phone();
        match self.daemon.screen.text_begin(&self.daemon, phone, req) {
            Ok(typing) => self.reply_later(tag, typing),
            Err(r) => refused(refuse(r.code, r.message)),
        }
    }

    /// The phone's WebRTC offer for its screen: answered once this computer's peer is made (a STUN look-up can take most of a second), on the
    /// screen's control queue, while this connection goes on reading the phone's acknowledgements and input.
    fn screen_offer(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        let refused = |r: Refusal| Some(json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message}));
        if let Err(r) = self.screen_refused(Verb::ScRtcOffer, granted) {
            return refused(r);
        }
        let phone = self.screen_phone();
        match self.daemon.screen.rtc_offer_begin(&self.daemon, phone, req) {
            Ok(answering) => self.reply_later(tag, answering),
            Err(r) => refused(refuse(r.code, r.message)),
        }
    }

    /// The ICE servers for the screen's next offer: TURN credentials may be minted at the relay meanwhile, so the answer comes later.
    fn screen_servers(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        let refused = |r: Refusal| Some(json!({"type": "error", "req": tag, "code": r.code, "reason": r.reason, "message": r.message}));
        if let Err(r) = self.screen_refused(Verb::ScRtcServers, granted) {
            return refused(r);
        }
        let phone = self.screen_phone();
        match self.daemon.screen.rtc_servers_begin(&self.daemon, phone, req) {
            Ok(answering) => self.reply_later(tag, answering),
            Err(r) => refused(refuse(r.code, r.message)),
        }
    }

    /// A screen verb's answer that comes later, on the screen's control queue.
    fn reply_later(&self, tag: Option<Value>, answer: impl std::future::Future<Output = Result<Value, crate::takeover::Refused>> + Send + 'static) -> Option<Value> {
        let out = self.ctl.clone();
        tokio::spawn(async move {
            let reply = match answer.await {
                Ok(mut reply) => {
                    reply["req"] = tag.unwrap_or(Value::Null);
                    reply
                }
                Err(r) => json!({"type": "error", "req": tag, "code": r.code, "reason": null, "message": r.message}),
            };
            // Waits for room: an answer is never dropped (the queue is a few messages a second at most).
            let _ = tokio::time::timeout(lanes::SLOW_AFTER, out.send(reply.to_string())).await;
        });
        None
    }

    /// Whether this connection may use the screen now, `granted` being what it may do as its transport and its lock's gate allow
    /// (`Conn::handle`). Over a direct link it is control's own rule, as it always was. Through the relay (`screen_policy`): only with the screen
    /// allowed through it, a connection that may type (its gate open), the lock on and a window open; refused as `no_control` with the
    /// reason, which an older phone ignores.
    fn screen_refused(&self, verb: Verb, granted: Permission) -> Result<(), Refusal> {
        if self.route != "relay" {
            return self.control_refused(verb, granted);
        }
        let rule = if granted < Permission::Write { Err(screen_policy::Reason::Locked) } else { self.daemon.mobile.screen_allowed(&self.device, self.page_origin.is_some(), true) };
        rule.map_err(|r| Refusal { reason: Some(r.code()), ..refuse("no_control", r.message()) })
    }

    /// The screen broker's view of this connection.
    fn screen_phone(&self) -> crate::screen::Phone<'_> {
        crate::screen::Phone { device: &self.device, name: &self.name, conn: self.id, out: &self.ctl, media: &self.media, cursor: &self.cursor, browser: self.page_origin.is_some(), relay: self.route == "relay" }
    }

    /// Whether `granted` is enough for `verb`, and whether a request that names a daemon run names this one.
    fn verb_allowed(&self, verb: Verb, granted: Permission, req: &Value) -> Result<(), Refusal> {
        if verb.needs() > granted {
            // What its record allows is another matter from what this connection does: Settings cannot help when it is the address that holds it back.
            if self.daemon.mobile.permission(&self.device).is_some_and(|record| verb.needs() <= record) {
                return Err(refuse("read_only", "This device can only read at this address. To type, pair it through Tailscale or at an HTTPS name."));
            }
            return Err(refuse("read_only", "This device may read but not type. Allow it in Kelpie → Settings → Mobile."));
        }
        // A phone that names the daemon run it talked to: after a restart its ids and positions mean nothing.
        if verb.needs() >= Permission::Write && req.get("epoch").is_some_and(|e| e.as_str() != Some(&self.daemon.mobile.epoch)) {
            return Err(refuse("epoch", "Kelpie restarted since this was sent."));
        }
        Ok(())
    }

    /// Carries out one request of the verb table; `Some` is a reply with content, `None` a plain ack.
    async fn run(&mut self, granted: Permission, name: &str, req: &Value) -> Result<Option<Value>, Refusal> {
        let verb = Verb::parse(name).ok_or_else(|| refuse("unknown_verb", format!("unknown request {name:?}")))?;
        // The screen goes by its own rule (`screen_policy`); a pane's takeover by control's (never through the relay).
        if verb.screen() {
            self.screen_refused(verb, granted)?;
            let phone = self.screen_phone();
            return self.daemon.screen.phone_verb(&self.daemon, phone, name, req).await.map_err(|r| Refusal { reason: r.reason, busy: r.busy, ..refuse(r.code, r.message) });
        }
        self.control_refused(verb, granted)?;
        if verb.takeover() {
            let phone = crate::takeover::Phone { device: &self.device, name: &self.name, conn: self.id, out: &self.out };
            return self.daemon.takeover.phone_verb(&self.daemon, phone, name, req).await.map_err(|r| refuse(r.code, r.message));
        }
        self.verb_allowed(verb, granted, req)?;
        let enter = req["enter"].as_bool() == Some(true);
        match verb {
            Verb::List => return Ok(self.publish(true)),
            Verb::Hb => {
                // Answered unless it is an answer itself.
                if req["echo"].as_bool() == Some(true) {
                    return Ok(None);
                }
                let load = self.daemon.mobile.load.level();
                return Ok(Some(json!({"type": "hb", "echo": true, "n": req["n"], "server_ts": now_millis(), "level": load.number()})));
            }
            Verb::Ack => {
                let id = req["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 128).ok_or_else(|| refuse("bad_request", "missing session id"))?;
                let rev = req["rev"].as_u64().ok_or_else(|| refuse("bad_request", "missing rev"))?;
                self.daemon.mobile.views.ack(&self.device, id, self.id, rev);
            }
            Verb::Sub => {
                let (id, session) = self.terminal(req)?;
                self.make_room(&id)?;
                let height = req["height"].as_u64().map_or(sync::MAX_HEIGHT, |h| h as usize).clamp(sync::MIN_HEIGHT, sync::MAX_HEIGHT);
                if let Some(previous) = self.followed.remove(&id) {
                    previous.task.abort();
                }
                // The session being looked at is the last one asked for, unless the phone says it is a background one.
                let focused = req["focus"].as_bool() != Some(false);
                if focused {
                    for other in self.followed.values() {
                        other.focused.store(false, Ordering::Relaxed);
                    }
                }
                let focused = Arc::new(AtomicBool::new(focused));
                let m = &self.daemon.mobile;
                let have = req["have_rev"].as_u64().or_else(|| req["rev"].as_u64());
                let acked = m.views.open_as(&self.device, &id, self.id, have, self.legacy);
                let follow = sync::Follow { views: m.views.clone(), device: self.device.clone(), conn: self.id, id: id.clone(), height, session: Arc::downgrade(&session), out: self.out.clone(), focused: focused.clone(), acked };
                self.followed.insert(id, Followed { task: tokio::spawn(sync::run(follow)), focused });
            }
            Verb::Unsub => {
                // Let go first: a session that is gone still counts against the limit until then.
                let id = req["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 128).ok_or_else(|| refuse("bad_request", "missing session id"))?;
                if let Some(followed) = self.followed.remove(id) {
                    followed.task.abort();
                    // Aborted before it could say so: nothing follows it for this device any more.
                    self.daemon.mobile.views.close(&self.device, id, self.id);
                }
                self.owed.remove(id);
                self.chat_at.remove(id);
                if self.watched.remove(id) {
                    if let Some(Entry::Chat(c)) = self.daemon.by_id(id) {
                        c.detach(self.id);
                    }
                }
            }
            Verb::ChatSub => {
                let (id, chat) = self.chat(req)?;
                self.make_room(&id)?;
                if self.chat_at.get(&id).is_some_and(|at| at.elapsed() < CHAT_SUB_GAP) {
                    return Err(refuse("too_fast", "Asked for that chat again too soon."));
                }
                // Refused while a log is still on its way, here or (at a busy load) to other phones: the
                // phone is told to ask again when there is room.
                if let Err(busy) = self.chat_room() {
                    self.owed.insert(id);
                    return Err(busy);
                }
                chat.observe(self.id, &self.tx, &json!(format!("chat:{id}")), req["since_seq"].as_u64(), &self.waiting)
                    .map_err(|_| refuse("busy", "The last chat log is still being sent."))?;
                self.owed.remove(&id);
                self.chat_at.insert(id.clone(), Instant::now());
                self.watched.insert(id);
            }
            Verb::Input => {
                let (id, session) = self.terminal(req)?;
                self.daemon.mobile.views.boost(&id);
                let text = req["text"].as_str().ok_or_else(|| refuse("bad_request", "missing text"))?;
                if text.len() > MAX_TYPED {
                    return Err(refuse("too_long", "too long"));
                }
                self.typing_allowed(&session, None)?;
                if session.choice_lasts(text.trim()) {
                    return Err(refuse("one_shot", ONE_SHOT));
                }
                if !session.is_alive() {
                    return Err(refuse("exited", "This session has stopped."));
                }
                let by = By { id: self.device.clone(), name: self.name.clone() };
                let typed = session.type_message_by(text, req["force"].as_bool() == Some(true), by).map_err(|e| answer_refusal(&self.device, e))?;
                if enter {
                    // Waited for here: the next message of this phone then starts after this Enter.
                    tokio::time::sleep(crate::session::ENTER_DELAY).await;
                    // Skipped when someone else typed meanwhile or a prompt came up: the text is on the
                    // prompt line, not sent.
                    let entered = session.enter_if(typed);
                    return Ok((!entered || req.get("req").is_some()).then(|| json!({"type": "ack", "entered": entered})));
                }
            }
            Verb::Key => {
                let (id, session) = self.terminal(req)?;
                self.daemon.mobile.views.boost(&id);
                let bytes = req["key"].as_str().and_then(verbs::key_bytes).ok_or_else(|| refuse("bad_request", "unknown key"))?;
                self.typing_allowed(&session, req["key"].as_str())?;
                if req["key"].as_str().is_some_and(|k| session.choice_lasts(k)) {
                    return Err(refuse("one_shot", ONE_SHOT));
                }
                if !session.is_alive() {
                    return Err(refuse("exited", "This session has stopped."));
                }
                session.input_by(bytes, By { id: self.device.clone(), name: self.name.clone() });
            }
            Verb::Answer => {
                let (_, session) = self.terminal(req)?;
                let answer = match (req["key"].as_str(), req["text"].as_str()) {
                    (Some(key), _) => Answer::Key(key),
                    (None, Some(text)) if text.len() <= MAX_TYPED => Answer::Text(text),
                    _ => return Err(refuse("bad_request", "an answer is a key or text")),
                };
                // What is typed goes in as it is, so on a prompt with a lasting choice only its plain choices are let through.
                if session.screen_prompt().is_some_and(|p| !p.plain_answer(req["key"].as_str(), req["text"].as_str())) {
                    return Err(refuse("one_shot", ONE_SHOT));
                }
                // A dangerous approval needs the passkey again, if the person asked for that. Esc is the one answer known to refuse: a key of a menu cannot be told apart, so any other asks.
                if self.lock_path.passkey() && self.daemon.mobile.recheck_on() && req["key"].as_str() != Some("esc") {
                    if let Some(command) = session.dangerous_wait() {
                        self.check_recheck(req, req["waiting_since"].as_u64().unwrap_or_default().to_string(), command).await?;
                    }
                }
                let by = By { id: self.device.clone(), name: self.name.clone() };
                session.answer_by(req["waiting_since"].as_u64(), answer, enter, by).map_err(|e| answer_refusal(&self.device, e))?;
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
            Verb::ChatSend => {
                let (_, chat) = self.chat(req)?;
                let cid = req["cid"].as_str().filter(|c| !c.is_empty() && c.len() <= 64).ok_or_else(|| refuse("bad_request", "missing cid"))?;
                let text = req["text"].as_str().ok_or_else(|| refuse("bad_request", "missing text"))?;
                let by = By { id: self.device.clone(), name: self.name.clone() };
                // A retry of a message the queue remembers costs nothing and makes no second one.
                if let Some((qid, state)) = chat.sent_state(&by.id, cid) {
                    return Ok(Some(json!({"type": "ack", "result": "dup", "qid": qid, "state": state.name()})));
                }
                if text.len() > MAX_TYPED {
                    return Err(refuse("too_long", crate::chat::SendRefused::TooLong.message()));
                }
                if !self.daemon.mobile.allow_send(&self.device) {
                    return Err(refuse("rate_limited", "Sending too fast: wait a moment."));
                }
                let new = crate::chat::NewMessage { cid: cid.to_string(), by, text: text.to_string(), images: Vec::new(), origin: crate::chat::MessageOrigin::Phone };
                // The permission is read again once the chat's queue is locked: a revoke that came in since the check at the top
                // leaves nothing behind. A message the queue refuses spent nothing.
                let daemon = self.daemon.clone();
                let device = self.device.clone();
                let cap = self.cap;
                let q = chat
                    .enqueue_if(new, &|| daemon.mobile.permission(&device).map(|p| p.min(cap)) >= Some(Permission::Write))
                    .map_err(|r| {
                        self.daemon.mobile.refund_send(&self.device);
                        refuse(r.code(), r.message())
                    })?;
                if q.dup {
                    self.daemon.mobile.refund_send(&self.device);
                }
                return Ok(Some(json!({"type": "ack", "result": if q.dup { "dup" } else { "ok" }, "qid": q.qid, "state": q.state.name(), "ahead": q.ahead})));
            }
            Verb::ChatCancel => {
                let (_, chat) = self.chat(req)?;
                let qid = req["qid"].as_str().filter(|q| !q.is_empty() && q.len() <= 64).ok_or_else(|| refuse("bad_request", "missing qid"))?;
                chat.cancel_by(qid, &By { id: self.device.clone(), name: self.name.clone() }).map_err(|_| refuse("too_late", "That message already went out, or was cancelled."))?;
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
            Verb::ChatStop => {
                let (_, chat) = self.chat(req)?;
                let stopped = chat.stop(By { id: self.device.clone(), name: self.name.clone() });
                return Ok(Some(json!({"type": "ack", "result": if stopped == crate::chat::Stopped::Done { "ok" } else { "noop" }})));
            }
            Verb::ChatResume => {
                let (_, chat) = self.chat(req)?;
                chat.resume();
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
            Verb::NewOptions => {
                if !self.daemon.mobile.allow_options(&self.device) {
                    return Err(refuse("rate_limited", "Asking too often: wait a moment."));
                }
                // Which agents are installed is a look on disk (through the login shell on Unix): off this task.
                let daemon = self.daemon.clone();
                let options = tokio::task::spawn_blocking(move || daemon.mobile.launch_options(&crate::agents::installed_presets()));
                let options = options.await.map_err(|_| refuse("not_kept", "That did not finish."))?;
                return options.map(Some).map_err(|(code, message)| refuse(code, message));
            }
            Verb::NewSession => return self.new_session(req).await.map(Some),
            Verb::Boost => {
                let (id, _) = self.entry(req)?;
                let boost = req["boost"].as_str().filter(|b| matches!(*b, "30m" | "1h" | "2h" | "turn" | "off")).ok_or_else(|| refuse("bad_request", "boost is 30m, 1h, 2h, turn or off"))?;
                let mut params = json!({"id": id, "boost": boost});
                if let Some(r) = req["replace"].as_str().filter(|r| !r.is_empty() && r.len() <= 128) {
                    params["replace"] = json!(r);
                }
                return match self.daemon.priority_rpc("session.priority.set", &params) {
                    Ok(_) => Ok(Some(json!({"type": "ack", "result": "ok"}))),
                    Err(e) => Err(refuse("refused", e.to_string())),
                };
            }
            // Answered later, off this connection's loop, by `Conn::pr_verb`.
            Verb::PrGet | Verb::PrChallenge | Verb::PrMerge => return Err(refuse("bad_request", "not here")),
            Verb::PushInfo => {
                self.secure_transport()?;
                let (daemon, device) = (self.daemon.clone(), self.device.clone());
                let facts = tokio::task::spawn_blocking(move || {
                    daemon.mobile.destinations.vapid_public(true)?;
                    Ok::<Value, String>(daemon.mobile.push_facts(&device))
                });
                return match facts.await {
                    Ok(Ok(facts)) => Ok(Some(json!({"type": "push_info", "vapid": facts["vapid"], "subscribed": facts["subscribed"]}))),
                    _ => Err(refuse("not_kept", "This computer's credential store would not give the signing key.")),
                };
            }
            Verb::PushSub => {
                self.secure_transport()?;
                let (daemon, device, req, page) = (self.daemon.clone(), self.device.clone(), req.clone(), self.page_origin.clone());
                tokio::task::spawn_blocking(move || daemon.mobile.push_subscribe(&device, &req, page.as_deref())).await.map_err(|_| refuse("not_kept", "That did not finish."))??;
                self.daemon.broadcast("mobile.updated", json!({}));
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
            Verb::PushUnsub => {
                self.secure_transport()?;
                let (daemon, device) = (self.daemon.clone(), self.device.clone());
                let had = tokio::task::spawn_blocking(move || {
                    let had = daemon.mobile.push_unsubscribe(&device);
                    if had {
                        daemon.mobile.audit.add(&device, "push_off", "turned off on the phone");
                    }
                    had
                });
                let had = had.await.unwrap_or(false);
                if had {
                    self.daemon.broadcast("mobile.updated", json!({}));
                }
                return Ok(Some(json!({"type": "ack", "result": if had { "ok" } else { "noop" }})));
            }
            Verb::PushPrefs => {
                self.secure_transport()?;
                let prefs = AlertPrefs::from_request(req).map_err(|why| refuse("bad_request", why))?;
                let (daemon, device, kept) = (self.daemon.clone(), self.device.clone(), prefs.clone());
                if tokio::task::spawn_blocking(move || daemon.mobile.set_alert_prefs(&device, kept)).await.map_err(|_| refuse("not_kept", "That did not finish."))?? {
                    self.daemon.broadcast("mobile.updated", json!({}));
                }
                return Ok(Some(json!({"type": "ack", "result": "ok", "prefs": prefs})));
            }
            // Handled by `reply`, which sends what it comes to when it is known.
            Verb::PushTest => return Err(refuse("bad_request", "not here")),
            Verb::LockChallenge => {
                let m = &self.daemon.mobile;
                let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
                let state = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
                return Ok(Some(json!({"type": "ack", "result": "ok", "lock": m.lock_info(&self.device, state, self.secure_page.as_deref())})));
            }
            Verb::LockEnrol => {
                let (daemon, device, req, page) = (self.daemon.clone(), self.device.clone(), req.clone(), self.secure_page.clone());
                let told = daemon.clone();
                let resume = tokio::task::spawn_blocking(move || daemon.mobile.lock_enrol(&device, &req, page.as_deref())).await.map_err(|_| refuse("not_kept", "That did not finish."))??;
                told.broadcast("mobile.device_changed", json!({"id": self.device, "name": self.name, "change": "lock_enrolled", "permission": null}));
                told.broadcast("mobile.updated", json!({}));
                self.resume = Some(resume.clone());
                return Ok(Some(json!({"type": "ack", "result": "ok", "resume": resume})));
            }
            Verb::LockUnlock => {
                let (daemon, device, req) = (self.daemon.clone(), self.device.clone(), req.clone());
                let resume = tokio::task::spawn_blocking(move || daemon.mobile.lock_unlock(&device, &req)).await.map_err(|_| refuse("not_kept", "That did not finish."))??;
                self.resume = Some(resume.clone());
                return Ok(Some(json!({"type": "ack", "result": "ok", "resume": resume})));
            }
            Verb::LockNow => {
                if self.lock_path.passkey() {
                    self.daemon.mobile.lock_now(&self.device);
                }
            }
            Verb::LockTouch => self.daemon.mobile.lock_touch(&self.device, self.resume.as_deref()),
            // Carried out by the broker above.
            Verb::Panes | Verb::TkStart | Verb::TkInput | Verb::TkText | Verb::TkAck | Verb::TkStop | Verb::TkRebind => return Err(refuse("bad_request", "not here")),
            Verb::Screens | Verb::ScStart | Verb::ScStop | Verb::ScAck | Verb::ScInput | Verb::ScText | Verb::ScKey | Verb::ScRebind | Verb::ScResume | Verb::ScSharpen | Verb::ScRtcOffer | Verb::ScRtcIce | Verb::ScVia | Verb::ScRtcServers => return Err(refuse("bad_request", "not here")),
            Verb::ChatAnswer => {
                let (_, chat) = self.chat(req)?;
                let request_id = req.get("request_id").filter(|r| r.is_string() || r.is_number()).ok_or_else(|| refuse("bad_request", "missing request_id"))?;
                let line = req["line"].as_str().filter(|l| l.len() <= MAX_ANSWER_LINE).ok_or_else(|| refuse("bad_request", "missing or too long line"))?;
                // A dangerous approval needs the passkey again, if the person asked for that. A refusal never does.
                if self.lock_path.passkey() && self.daemon.mobile.recheck_on() {
                    if let Some(command) = chat.dangerous_approval(request_id, line) {
                        let request = request_id.as_str().map_or_else(|| request_id.to_string(), str::to_string);
                        self.check_recheck(req, request, command).await?;
                    }
                }
                let by = By { id: self.device.clone(), name: self.name.clone() };
                // An approval of a heavy shell command waits for the command gate, then is given (the phone is answered now).
                let spec = chat.spec.lock().clone();
                if let Some(command) = chat.approved_command_for(request_id, line).filter(|c| Daemon::chat_hold_wanted(&spec, c)) {
                    let (daemon, request_id, line) = (self.daemon.clone(), request_id.clone(), line.to_string());
                    let (device, lock_path, resume) = (self.device.clone(), self.lock_path, self.resume.clone());
                    self.daemon.hold_chat_approval(spec.id, command, move || {
                        // The phone may have lost its right to answer while the approval waited: revoked, read-only, locked.
                        let gate = daemon.mobile.lock_gate(&device, lock_path, resume.as_deref());
                        if daemon.mobile.permission(&device).is_none_or(|p| p < Permission::Write) || matches!(gate, Gate::Locked | Gate::ReadOnly) {
                            tracing::info!("a held approval was not given: the phone may no longer answer");
                            return false;
                        }
                        chat.answer(&request_id, &line, by).map_err(|e| tracing::info!("a held approval was not given: {e:?}")).is_ok()
                    });
                    return Ok(Some(json!({"type": "ack", "result": "ok"})));
                }
                chat.answer(request_id, line, by).map_err(|e| chat_answer_refusal(&self.device, e))?;
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
        }
        Ok(None)
    }

    /// A phone starts an agent in a project (`new_session`): with what the launch catalogue holds for them, as the desktop's launchers would,
    /// and nothing of the phone's but the first prompt. The agent must be installed and the folder there; a busy computer and a phone that
    /// starts too many are refused. The audit log and the app hear which agent in which project, never the prompt.
    ///
    /// What costs nothing is checked first (the catalogue, the prompt, the load, the rate), then what looks on disk (through the login shell
    /// on Unix), and after that wait whether this phone may still start anything at all: a revoke, a downgrade or a lock may have come
    /// meanwhile, or the person changed the settings the catalogue was made from. The rate's token is spent once the cheap checks pass,
    /// also by a start the look on disk refuses (that look is what the rate holds back); only a start that passed every check and then
    /// could not be created gives it back.
    async fn new_session(&self, req: &Value) -> Result<Value, Refusal> {
        req["cid"].as_str().filter(|c| !c.is_empty() && c.len() <= 64).ok_or_else(|| refuse("bad_request", "missing cid"))?;
        let planned = launch::plan(self.daemon.mobile.launch.lock().as_ref().map_err(|m| *m), req).map_err(|(code, message)| refuse(code, message))?;
        if self.daemon.mobile.load.level() >= Level::L3 {
            return Err(refuse("busy", "The computer is too busy to start a session now. Try again in a minute."));
        }
        if !self.daemon.mobile.allow_start(&self.device) {
            return Err(refuse("rate_limited", "Starting sessions too fast: wait a moment."));
        }
        let (kind, path) = (planned.agent.kind.clone(), planned.project.path.clone());
        let checked = path.clone();
        let found = tokio::task::spawn_blocking(move || {
            let installed = crate::agents::installed_presets();
            let known: Vec<&str> = crate::agents::all_presets().into_iter().map(|p| p.id).collect();
            crate::subs::check_agent(&kind, &known, &installed).map_err(|_| refuse("not_installed", "That agent is not installed on this computer."))?;
            // Whether the folder is there only: the session starts in it as the catalogue names it (`Planned::create_params`).
            crate::daemon::existing_folder(&path, &path).map(drop).map_err(|_| refuse("no_folder", "That project's folder is not on this computer any more."))
        });
        found.await.map_err(|_| refuse("not_kept", "That did not finish.")).and_then(|r| r)?;
        self.may_still_start()?;
        let planned = self.still_planned(req, &checked)?;
        let (daemon, params, device, name) = (self.daemon.clone(), planned.create_params(), self.device.clone(), self.name.clone());
        let (kind, project) = (planned.agent.kind.clone(), planned.project.id.clone());
        match tokio::task::spawn_blocking(move || daemon.create_for_phone(params, &device, &name, |id| planned.summary(id))).await {
            Ok(Ok(info)) => Ok(json!({"type": "ack", "result": "ok", "id": info.spec.id})),
            failed => {
                // The cause stays on this computer. The log gets the agent, the project and the system's error only: the error's text
                // names the command line (on Windows even its root cause does), whose arguments (a profile's) can hold a key.
                match failed {
                    Ok(Err(e)) => {
                        let os = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>()).map(|io| format!("{:?} (os error {:?})", io.kind(), io.raw_os_error()));
                        tracing::warn!(kind = %kind, project = %project, "a phone's start of an agent failed: {}", os.as_deref().unwrap_or("not a system error"));
                    }
                    Err(e) => tracing::warn!(kind = %kind, project = %project, "a phone's start of an agent did not finish: {e}"),
                    Ok(Ok(_)) => {}
                }
                self.daemon.mobile.refund_start(&self.device);
                Err(refuse("not_started", "The session could not be started on the computer. Look there to see why."))
            }
        }
    }

    /// The start planned again from the catalogue as it is now, after the look on disk: the person may have turned bypass off, hidden the
    /// agent or removed the project meanwhile (or the app's latest catalogue was refused), and a phone never starts with settings since
    /// changed. Its arguments and environment are the ones the session gets. Refused as well when the project's folder is no longer the one
    /// that was looked at (`checked`).
    fn still_planned(&self, req: &Value, checked: &str) -> Result<launch::Planned, Refusal> {
        launch::plan(self.daemon.mobile.launch.lock().as_ref().map_err(|m| *m), req)
            .ok()
            .filter(|p| p.project.path == checked)
            .ok_or_else(|| refuse("launch_changed", "Your computer's settings changed; try again."))
    }

    /// Whether this phone may still start a session, read again after a wait: phone access is on, it is still paired, may type at this
    /// address and is not locked. What `handle` checked before the wait may have changed since.
    fn may_still_start(&self) -> Result<(), Refusal> {
        let m = &self.daemon.mobile;
        if !m.is_on() {
            return Err(refuse("mobile_off", "Phone access was turned off on the computer."));
        }
        let Some(record) = m.permission(&self.device) else {
            return Err(refuse("unpaired", "This phone is no longer paired with the computer."));
        };
        match m.lock_gate(&self.device, self.lock_path, self.resume.as_deref()) {
            Gate::Locked => return Err(refuse("locked", "Kelpie is locked on this phone.")),
            Gate::ReadOnly => return Err(refuse("read_only", "This device may read but not type.")),
            Gate::Open => {}
        }
        if record.min(self.cap) < Permission::Write {
            return Err(refuse("read_only", "This device may read but not type. Allow it in Kelpie → Settings → Mobile."));
        }
        Ok(())
    }

    /// The phone was locked: nothing it followed or watched goes on. What it had confirmed stays for a while (`sync`), in this daemon's memory only, so that it picks up where it was.
    fn lock_down(&mut self) {
        for (_, followed) in self.followed.drain() {
            followed.task.abort();
        }
        self.daemon.mobile.views.leave(&self.device, self.id);
        for id in self.watched.drain() {
            if let Some(Entry::Chat(c)) = self.daemon.by_id(&id) {
                c.detach(self.id);
            }
        }
        self.owed.clear();
        self.chat_at.clear();
        self.list = None;
    }

    /// The first thing a phone hears, or the next once it was unlocked. Locked, it says nothing of any session or project.
    async fn hello(&mut self, device: &Device, record: Permission) -> Value {
        let daemon = self.daemon.clone();
        let m = &daemon.mobile;
        let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
        self.locked = gate == Gate::Locked;
        self.media_locked.store(self.locked, Ordering::SeqCst);
        self.lock_told = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
        let cap = if gate == Gate::ReadOnly { self.cap.min(Permission::Read) } else { self.cap };
        // Control only while it holds (`Mobile::control_now`): the phone offers takeover from what it hears here, and says why not from `control`.
        // The reason goes by what this connection may do with the lock's gate applied: one held to reading over plain HTTP hears `plain_page`.
        let rule = m.control_reason(&self.device, self.lock_path, gate, self.page_origin.is_some());
        let control = control_word(rule, record, cap, self.route == "relay");
        let cap = if cap >= Permission::Control && rule.is_err() { Permission::Write } else { cap };
        let first = self.publish(true);
        // Only where it can be used (`Conn::secure_transport`). Read each time, off this task: until there is a key it asks the credential store, which can be slow.
        let push = if !self.locked && self.cap >= Permission::Write {
            let (asker, id) = (daemon.clone(), device.id.clone());
            tokio::task::spawn_blocking(move || asker.mobile.push_facts(&id)).await.ok()
        } else {
            None
        };
        let (rev, listed, projects) = match first {
            Some(first) => (first["rev"].clone(), first["sessions"].clone(), first["projects"].clone()),
            None => (json!(0), json!([]), json!({})),
        };
        json!({
            "type": "hello", "v": 2, "api": kelpie_proto::API_LEVEL, "daemon_epoch": m.epoch, "rev": rev, "pad": true,
            "device": ({
                let mut d = device_hello(device, record, cap, control);
                // Whether the screen may be seen on this connection, and why not (`screen_policy`): the hosted app's screen goes by it.
                d["screen"] = json!(if self.route == "relay" { m.screen_allowed(&self.device, self.page_origin.is_some(), true).err().map_or("ok", |r| r.code()) } else { control });
                d
            }),
            // This computer is also published over Tailscale: a fact, with no address, so a page the relay hosts can say where the screen is.
            "ts": m.tailscale_origin().is_some(),
            "push": push,
            "locked": self.locked,
            "lock": m.lock_info(&self.device, self.lock_told, self.secure_page.as_deref()),
            "sessions": listed, "projects": projects,
            "load": m.load.status().json(), "server_ts": now_millis(),
            "hb": {"idle_s": 20, "pong_s": 8, "dead_s": 45, "legacy": self.legacy, "ack_frames": sync::WINDOW_FRAMES, "ack_bytes": sync::WINDOW_BYTES, "ack_every_frames": 2, "ack_every_ms": 250},
        })
    }

    /// What the phone must hear because how its lock stands has changed, if it has. Locking stops what it controls and all it was sent; unlocking is a new hello.
    async fn lock_change(&mut self, device: &Device, record: Permission) -> Option<Value> {
        let daemon = self.daemon.clone();
        let m = &daemon.mobile;
        let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
        let state = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
        if state == self.lock_told {
            return None;
        }
        if gate != Gate::Locked {
            return Some(self.hello(device, record).await);
        }
        self.lock_told = state;
        if !self.locked {
            self.locked = true;
        self.media_locked.store(true, Ordering::SeqCst);
            m.stop_grants(&self.device);
            self.lock_down();
        }
        Some(json!({"type": "locked", "lock": m.lock_info(&self.device, state, self.secure_page.as_deref()), "server_ts": now_millis()}))
    }

    /// With the re-check on, what is typed while a dangerous request is open could be its approval, with no passkey and with the end of the command unread. So only what is known not to approve
    /// goes through: Esc and Ctrl+C. A card may not be showing, so this does not send the person to one alone. Only a connection the passkey is asked of: others have none to give.
    fn typing_allowed(&self, session: &crate::session::Session, key: Option<&str>) -> Result<(), Refusal> {
        if self.lock_path.passkey() && !matches!(key, Some("esc" | "ctrl-c")) && self.daemon.mobile.recheck_on() && session.typing_may_approve_danger() {
            return Err(refuse("recheck", "This request is marked dangerous, so typing here could approve it with no passkey. Answer it on the computer, or on its card if one is showing. Esc and Ctrl+C still work."));
        }
        Ok(())
    }

    /// A dangerous approval carries its own assertion, or is refused as `recheck`. Only a connection the passkey is asked of: others have none to give.
    async fn check_recheck(&self, req: &Value, request: String, command: String) -> Result<(), Refusal> {
        let (daemon, device, proof) = (self.daemon.clone(), self.device.clone(), req["recheck"].clone());
        tokio::task::spawn_blocking(move || daemon.mobile.lock_recheck(&device, &proof, &request, &command)).await.map_err(|_| refuse("not_kept", "That did not finish."))?
    }

    fn end(&mut self) {
        // A hold on this connection waits a while for the device's next one.
        self.daemon.takeover.link_closed(self.id);
        self.daemon.screen.link_closed(&self.daemon, self.id);
        for (_, followed) in self.followed.drain() {
            followed.task.abort();
        }
        self.daemon.mobile.views.leave(&self.device, self.id);
        self.daemon.mobile.waiting.lock().remove(&self.id);
        self.daemon.unregister_client(self.id);
    }
}

/// A paired device's connection, once it proved it finished its handshake (`link`); `first` is what it said then.
async fn client(daemon: Arc<Daemon>, mut wire: Wire, generation: Arc<Generation>, device: Device, peer: Peer, browser: bool, first: Value) {
    daemon.mobile.seen(&device.id);
    let legacy = !acknowledges(Some(&first));
    // A phone that reads padded chunks gets them from the hello on, so that a carrier on the way sees a few sizes and not what was said.
    if first["caps"].as_array().is_some_and(|caps| caps.iter().any(|c| c == "pad")) {
        wire.session().set_padding(true);
    }
    let cap = transport_cap(device.kind, browser, &peer);
    let route = link::route_of(&peer);
    let lock_path = daemon.mobile.lock_path(&device, &peer);
    let secure_page = peer.origin.clone().filter(|_| peer.secure_origin);
    // The daemon's events reach the phone through an adapter: a connection is a client like the app,
    // with a queue that has a limit.
    let id = next_client_id();
    let (tx, rx, overflowed) = bounded_client_channel(EVENT_QUEUE);
    daemon.register_client(id, tx.clone());
    daemon.set_client_role(id, &crate::auth::Role::User);
    let lanes = lanes::lanes();
    let dirty = Arc::new(Notify::new());
    let mut adapter = tokio::spawn(adapt(daemon.clone(), rx, lanes.bulk.clone(), lanes.slow.clone(), dirty.clone(), device.id.clone()));
    let waiting = Arc::new(AtomicUsize::new(0));
    daemon.mobile.waiting.lock().insert(id, waiting.clone());
    let mut conn = Conn {
        daemon: daemon.clone(), device: device.id.clone(), name: device.name.clone(), id, tx, out: lanes.bulk.clone(), media: lanes.media.clone(), cursor: lanes.cursor.clone(), ctl: lanes.ctl.clone(), media_locked: Arc::new(AtomicBool::new(false)),
        followed: HashMap::new(), watched: HashSet::new(), owed: HashSet::new(), chat_at: HashMap::new(), waiting, overflowed,
        cap, route, list: None, rev: 0, page_origin: peer.origin.clone(), legacy, lock_path, secure_page, resume: first["resume"].as_str().filter(|r| r.len() <= 64).map(str::to_string), locked: false, lock_told: "",
        relay_offer: daemon.mobile.relay_grant(&device, &first), _phone: Some(daemon.mobile.load.phone()),
    };
    // The device's older connection, if any, is told it was replaced.
    let replaced = Arc::new(Notify::new());
    connection_opened(&daemon, &device.id, OpenConn { conn: id, replaced: replaced.clone(), route, since: now_millis() });
    let open = OpenGuard { daemon: daemon.clone(), device: device.id.clone(), conn: id };
    let mut wires = Wires { bulk_rx: lanes.bulk_rx, ctl_rx: lanes.ctl_rx, media_rx: Some(lanes.media_rx), slow: lanes.slow, dirty, replaced };
    // Dropping serve cancels an in-flight request/send, then the common cleanup still runs.
    tokio::select! {
        biased;
        _ = generation.cancelled() => {}
        _ = serve(&mut conn, &mut wire, &device, &mut wires, &mut adapter, &generation) => {}
    }
    // The device is not connected now: said before anything more is awaited.
    drop(open);
    // Turned off because every device was removed (kill switch, reset): the phone forgets a pairing that no longer exists,
    // instead of trying a computer that stays silent. Plain "phone access off" keeps the record, and with it the pairing.
    if generation.is_cancelled() && daemon.mobile.removed(&device.id) {
        wire.close(NOT_PAIRED, "revoked").await;
    }
    adapter.abort();
    conn.end();
}

/// Takes a connection out of `Mobile::connections` (`connection_closed`) however its task ends: a panic, or the task dropped, as well as a
/// plain return. A device must not stay "connected now" after its connection is gone.
struct OpenGuard {
    daemon: Arc<Daemon>,
    device: String,
    conn: u64,
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        connection_closed(&self.daemon, &self.device, self.conn);
    }
}

/// A device's open connection (`Mobile::connections`).
struct OpenConn {
    conn: u64,
    /// How it hears that a newer connection of the same device took over.
    replaced: Arc<Notify>,
    /// How it reaches this computer (`link::route_of`), and since when it has been connected that way.
    route: &'static str,
    since: u64,
}

/// `open` is now its device's connection; the older one, if any, is told it was replaced. The desktop hears of it (`mobile.connection`) unless the
/// device was connected the same way already: a connection that takes over from its older one is no gap, and keeps its `since`.
fn connection_opened(daemon: &Daemon, device: &str, mut open: OpenConn) {
    let _order = daemon.mobile.connection_news.lock();
    let route = open.route;
    let older = {
        let mut map = daemon.mobile.connections.lock();
        if let Some(o) = map.get(device).filter(|o| o.route == route) {
            open.since = o.since;
        }
        map.insert(device.to_string(), open)
    };
    if let Some(older) = &older {
        older.replaced.notify_one();
        // Its holds wait for this connection from now on: it may take a while to close (its socket may be stalled), and this one's first
        // request may be to take them over (`sc_rebind`).
        daemon.takeover.link_closed(older.conn);
        daemon.screen.link_closed(daemon, older.conn);
    }
    if older.map(|o| o.route) != Some(route) {
        daemon.broadcast("mobile.connection", json!({"id": device, "route": route}));
    }
}

/// `connection_opened` for other modules' tests: connection `conn` of `device` opens, over Tailscale.
#[cfg(test)]
pub(crate) fn connection_opened_for_test(daemon: &Daemon, device: &str, conn: u64) {
    connection_opened(daemon, device, OpenConn { conn, replaced: Arc::new(Notify::new()), route: "tailscale", since: 0 });
}
/// Connection `conn` of `device` ended. Unless a newer one took over from it (and said so), the device is not connected now, and the desktop hears of it.
fn connection_closed(daemon: &Daemon, device: &str, conn: u64) {
    let _order = daemon.mobile.connection_news.lock();
    let gone = {
        let mut map = daemon.mobile.connections.lock();
        let ours = map.get(device).is_some_and(|o| o.conn == conn);
        if ours {
            map.remove(device);
        }
        ours
    };
    if gone {
        daemon.broadcast("mobile.connection", json!({"id": device, "route": null}));
    }
}

/// Whether the first message (`{caps}`) says the phone acknowledges frames and answers heartbeats. A client that says
/// nothing is served without either: nothing is withheld until it acknowledges and no silence is held against it (the OS
/// keep-alive and the write timeout still end a dead one).
fn acknowledges(first: Option<&Value>) -> bool {
    let caps = first.and_then(|v| v["caps"].as_array());
    ["ack", "hb"].iter().all(|c| caps.is_some_and(|caps| caps.iter().any(|x| x == c)))
}

/// What a connection waits on besides its socket.
struct Wires {
    bulk_rx: mpsc::Receiver<String>,
    /// A screen's own messages, for the writer's control queue.
    ctl_rx: mpsc::Receiver<String>,
    /// A screen's media, handed to the wire's writer when the connection is served (`Wire::attach_media`).
    media_rx: Option<mpsc::Receiver<Vec<u8>>>,
    /// Something decided this phone cannot take what it is sent.
    slow: Arc<Notify>,
    /// The session list may have changed.
    dirty: Arc<Notify>,
    /// Another connection of this device took over.
    replaced: Arc<Notify>,
}

/// A heartbeat: `n` counts them, `server_ts` lets the phone see the clock and data age.
fn heartbeat(n: u64, level: Level) -> String {
    json!({"type": "hb", "n": n, "server_ts": now_millis(), "level": level.number()}).to_string()
}

/// What a phone is told about the machine's load: the level, why, since when.
fn load_status(load: &Load) -> String {
    let mut msg = load.status().json();
    msg["type"] = json!("load.status");
    msg["server_ts"] = json!(now_millis());
    msg.to_string()
}

/// A QR code as the desktop shows it.
fn qr_svg(qr: &qrcode::QrCode) -> String {
    qr.render::<qrcode::render::svg::Color>()
        .min_dimensions(240, 240)
        .dark_color(qrcode::render::svg::Color("#141823"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build()
}

/// The pairing link and its QR code. A QR code holds about 2 KB, less than the payload may be: addresses that would not fit are left
/// out, as a page knows the address it came from, so a computer with many of them can still pair. The secret stays in the fragment.
fn pair_link(scheme: &str, host: &str, mut payload: kelpie_link::QrPayload) -> Result<(String, qrcode::QrCode)> {
    loop {
        let link = format!("{scheme}://{host}/#p={}", payload.encode());
        match qrcode::QrCode::new(link.as_bytes()) {
            Ok(qr) => return Ok((link, qr)),
            Err(e) if payload.endpoints.is_empty() => return Err(e.into()),
            Err(_) => {
                payload.endpoints.pop();
            }
        }
    }
}

/// What the phone is told about itself: what it may do on this connection, whether the transport holds it below its record, and why it may not take
/// control (`control`, see `control_word`).
fn device_hello(device: &Device, record: Permission, cap: Permission, control: &str) -> Value {
    let effective = record.min(cap);
    // `capped` says the address holds it back from typing; control held back by its lock is another matter, and its permission says so.
    json!({"id": device.id, "name": device.name, "can_write": effective >= Permission::Write, "permission": effective.name(), "kind": device.kind.name(), "capped": effective.min(Permission::Write) < record.min(Permission::Write), "control": control})
}

/// Where this computer can be reached, for a phone to dial next time (after an address change above all). `list` is what a page from
/// before `endpoints` reads: the direct addresses only. A page the relay hosts and a locked phone (`whole` false, see `addrs_whole`) hear
/// the relay alone, marked `partial`: it is what keeps such a phone reaching this computer when its room changes, and they are told
/// nothing of the Tailscale name, this network's addresses or this computer's hostname. A phone takes the relay from a `partial` one and
/// keeps the rest of what it knows.
fn addrs_message(a: &Addrs, whole: bool) -> String {
    if !whole {
        let endpoints: Vec<kelpie_link::Endpoint> = a.relay.iter().cloned().collect();
        return json!({"type": "addrs", "seq": a.seq, "list": [], "endpoints": endpoints, "partial": true}).to_string();
    }
    let endpoints: Vec<kelpie_link::Endpoint> = a.ts.iter().map(|o| kelpie_link::Endpoint::tailscale(o)).chain(a.relay.clone()).chain(a.list.iter().map(|l| kelpie_link::Endpoint::lan(l))).collect();
    json!({"type": "addrs", "seq": a.seq, "list": a.list, "endpoints": endpoints, "hostname": listen::hostname()}).to_string()
}

/// The record allows nothing now: a phone whose record is gone is told so, one that is merely not let in now (phone access off)
/// connects again.
async fn no_access(wire: &mut Wire, m: &Mobile, device: &Device) {
    if m.removed(&device.id) && m.key_paired(&device.pk) {
        wire.close(REPLACED, "replaced").await;
    } else if m.removed(&device.id) {
        wire.close(NOT_PAIRED, "revoked").await;
    } else {
        wire.close(RECONNECT, "off").await;
    }
}

/// Whether this connection may hear every address this computer has (`addrs_message`): not a page the relay hosts, and not while locked.
fn addrs_whole(conn: &Conn, device: &Device) -> bool {
    !conn.locked && device.page_kind != Some(PageKind::Hosted)
}

/// Tells the phone how its lock now stands, if that changed. Unlocked, it then hears where this computer is, as much of it as this connection
/// may (`addrs_whole`), which it was not told while locked.
async fn tell_lock_change(conn: &mut Conn, wire: &mut Wire, device: &Device, record: Permission, addrs: &watch::Receiver<Addrs>) -> bool {
    let Some(told) = conn.lock_change(device, record).await else {
        return true;
    };
    if !wire.send(&told.to_string()).await {
        return false;
    }
    if told["type"] != "hello" {
        return true;
    }
    let msg = addrs_message(&addrs.borrow(), addrs_whole(conn, device));
    wire.send(&msg).await
}

async fn serve(conn: &mut Conn, wire: &mut Wire, device: &Device, wires: &mut Wires, adapter: &mut tokio::task::JoinHandle<()>, generation: &Generation) {
    if generation.is_cancelled() {
        return;
    }
    let daemon = conn.daemon.clone();
    let m = &daemon.mobile;
    let load = m.load.clone();
    let mut revoked = m.revoked.subscribe();
    let mut load_changes = load.subscribe();
    let mut addrs = m.addrs.subscribe();
    // What the record allowed when the connection began: a change means connect again.
    let Some(record) = m.permission(&device.id) else {
        no_access(wire, m, device).await;
        return;
    };
    let hello = conn.hello(device, record).await;
    if !wire.send(&hello.to_string()).await {
        return;
    }
    let told = addrs.borrow_and_update().clone();
    if !wire.send(&addrs_message(&told, addrs_whole(conn, device))).await {
        return;
    }
    if let Some(offer) = conn.relay_offer.take() {
        if !wire.send(&offer).await {
            return;
        }
    }
    // A screen's media goes from the wire's own writer, behind every other message, and none of it to a locked phone: the writer reads
    // `media_locked`, which is set wherever `conn.locked` is.
    if let Some(media) = wires.media_rx.take() {
        if !wire.attach_media(media, conn.cursor.clone(), conn.media_locked.clone()).await {
            return;
        }
    }
    let (mut live, mut beats) = (Liveness::new(Instant::now()), 0);
    let began = Instant::now();
    let mut tick = tokio::time::interval(lanes::TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // Also check synchronously: a busy socket can keep this future ready without yielding.
        if generation.is_cancelled() {
            return;
        }
        // In this order: what ends the connection, the heartbeat, then the
        // phone's own requests and the list, and the bulk lane last.
        tokio::select! {
            biased;
            r = revoked.recv() => {
                match on_event(r, &device.id) {
                    OnEvent::Close(code, reason) => {
                        wire.close(code, reason).await;
                        return;
                    }
                    // Who else is paired is not for a locked phone.
                    OnEvent::Tell(msg) => {
                        if !conn.locked && !wire.send(&msg.to_string()).await {
                            return;
                        }
                    }
                    // Something may have been missed: the record decides, and how the lock stands is looked at below.
                    OnEvent::Recheck => match conn.daemon.mobile.permission(&device.id) {
                        None => {
                            no_access(wire, m, device).await;
                            return;
                        }
                        Some(now) if now != record => {
                            wire.close(RECONNECT, "changed").await;
                            return;
                        }
                        Some(_) => {}
                    },
                    OnEvent::Lock | OnEvent::Nothing => {}
                }
                if !tell_lock_change(conn, wire, device, record, &addrs).await {
                    return;
                }
            }
            // The writer stopped (the socket is gone, or a message took longer than it may): this connection is over, whatever it is reading.
            _ = &mut wire.dead => return,
            _ = wires.slow.notified() => {
                wire.close(SLOW_CONSUMER, "slow_consumer").await;
                return;
            }
            _ = &mut *adapter => return,
            _ = wires.replaced.notified() => {
                wire.close(REPLACED, "replaced").await;
                return;
            }
            _ = tick.tick() => {
                // A message whose chunks stopped coming: this session is broken, the phone handshakes again.
                if wire.session().reassembly_expired(now_millis()) {
                    return;
                }
                if began.elapsed() >= REHANDSHAKE_AFTER {
                    wire.close(RECONNECT, "rehandshake").await;
                    return;
                }
                // A window that ran out: this connection hears within a tick, whatever the sweep has got to.
                if !tell_lock_change(conn, wire, device, record, &addrs).await {
                    return;
                }
                let level = load.level();
                let beat = live.tick(Instant::now(), level.patience(), |since| load.healthy_since(since));
                match if conn.legacy { Beat::Quiet } else { beat } {
                    Beat::Dead => {
                        wire.close(SILENT, "silent").await;
                        return;
                    }
                    Beat::Ping => {
                        beats += 1;
                        if !wire.send(&heartbeat(beats, level)).await {
                            return;
                        }
                    }
                    Beat::Quiet => {}
                }
                // While the machine is loaded the phone hears it every second (a missed one is soon replaced).
                if level > Level::L0 && !wire.send(&load_status(&load)).await {
                    return;
                }
                conn.daemon.mobile.views.sweep();
                for msg in conn.housekeeping() {
                    if !wire.send(&msg.to_string()).await {
                        return;
                    }
                }
            }
            changed = load_changes.changed() => {
                if changed.is_err() {
                    return;
                }
                if !wire.send(&load_status(&load)).await {
                    return;
                }
            }
            changed = addrs.changed() => {
                if changed.is_err() {
                    return;
                }
                let now = addrs.borrow_and_update().clone();
                if !wire.send(&addrs_message(&now, addrs_whole(conn, device))).await {
                    return;
                }
            }
            _ = wires.dirty.notified() => {
                if let Some(list) = conn.publish(false) {
                    if !wire.send(&list.to_string()).await {
                        return;
                    }
                }
            }
            msg = wire.ws.recv() => {
                let Some(Ok(msg)) = msg else { return };
                // Anything at all, a ping frame included, says the phone is there.
                live.heard(Instant::now());
                let text = match wire.open(msg) {
                    Opened::Text(t) => t,
                    Opened::Nothing => continue,
                    Opened::End => return,
                };
                let Ok(req) = serde_json::from_str::<Value>(&text) else { continue };
                if generation.is_cancelled() {
                    return;
                }
                // Every request is checked against the device's record as it is now, and held to what this transport allows.
                let Some(granted) = conn.daemon.mobile.permission(&device.id) else {
                    no_access(wire, m, device).await;
                    return;
                };
                if let Some(reply) = conn.handle(granted.min(conn.cap), &req).await {
                    if !wire.send(&reply.to_string()).await {
                        return;
                    }
                }
                // What it asked for may have locked or unlocked it, and it hears that after the reply.
                if !tell_lock_change(conn, wire, device, record, &addrs).await {
                    return;
                }
            }
            // A screen's own messages, on the writer's control queue: never behind the bulk lane or media.
            Some(msg) = wires.ctl_rx.recv() => {
                if !conn.locked && !wire.send(&msg).await {
                    return;
                }
            }
            // What was on its way when the phone was locked goes no further. Taken only while the writer's bulk queue has room, so this task
            // never waits on it and goes on reading the phone.
            Some(msg) = wires.bulk_rx.recv(), if wire.bulk_room() => {
                if !conn.locked && !wire.send_bulk(&msg) {
                    return;
                }
            }

        }
    }
}


/// Turns what the daemon tells this connection (a client like any other) into messages for the
/// phone: a changed session list wakes the connection to publish it, a chat's log arrives as
/// `chat` messages, and a request answered elsewhere as `chat_resolved`.
async fn adapt(daemon: Arc<Daemon>, mut rx: mpsc::Receiver<Outgoing>, bulk: mpsc::Sender<String>, slow: Arc<Notify>, dirty: Arc<Notify>, device: String) {
    let mut translator = Translator { device, ..Default::default() };
    while let Some(first) = rx.recv().await {
        // What else is waiting is taken with it: of several states of one chat's queue only the
        // latest is worth sending.
        let mut batch = vec![first];
        while batch.len() < 16 {
            match rx.try_recv() {
                Ok(o) => batch.push(o),
                Err(_) => break,
            }
        }
        let mut messages: Vec<Value> = batch.iter().flat_map(|o| translator.translate(&daemon, &o.data, &dirty)).collect();
        latest_queue_only(&mut messages);
        for msg in messages {
            // Everything about a chat goes the same way, in order: a resolution or a resync is queued after
            // the lines it is about, and the lane is first in, first out. A message waits for room in the
            // lane; no room for `SLOW_AFTER` means a phone that cannot keep up.
            match tokio::time::timeout(SLOW_AFTER, bulk.send(msg.to_string())).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                Err(_) => {
                    slow.notify_one();
                    return;
                }
            }
        }
        // Written off only once the phone's queue took it: a phone that cannot keep up makes the
        // chat stop feeding it (and tell it to resync) instead of a backlog growing here.
        for o in batch {
            if let Some(credit) = o.credit {
                credit.fetch_sub(o.data.len(), Ordering::Relaxed);
            }
        }
    }
}

/// Of several `chat_queue` messages for one chat, keeps the last: each says the whole state of the
/// queue, and the ones in between are out of date. What they list as dropped is kept (it is news,
/// not state).
fn latest_queue_only(messages: &mut Vec<Value>) {
    let mut later: HashSet<String> = HashSet::new();
    let mut carried: HashMap<String, Vec<Value>> = HashMap::new();
    let mut keep = vec![true; messages.len()];
    for (i, m) in messages.iter().enumerate().rev() {
        if m["type"] != "chat_queue" {
            continue;
        }
        let id = m["id"].as_str().unwrap_or_default().to_string();
        if !later.insert(id.clone()) {
            keep[i] = false;
            if let Some(d) = m["dropped"].as_array() {
                carried.entry(id).or_default().extend(d.iter().cloned());
            }
        }
    }
    let mut at = 0;
    messages.retain(|_| {
        at += 1;
        keep[at - 1]
    });
    for m in messages.iter_mut().filter(|m| m["type"] == "chat_queue") {
        if let Some(extra) = carried.remove(m["id"].as_str().unwrap_or_default()) {
            let mut all: Vec<Value> = extra;
            all.extend(m["dropped"].as_array().cloned().unwrap_or_default());
            m["dropped"] = json!(all);
        }
    }
}

/// What `adapt` remembers between frames.
#[derive(Default)]
struct Translator {
    /// The device this connection is for: its own queued messages are marked `mine`.
    device: String,
    /// Session id of each handle seen.
    ids: HashMap<u32, String>,
    /// Chats whose attach reply came: the next output frame of that handle is the log it promised,
    /// in this mode.
    awaiting: HashMap<u32, String>,
}

impl Translator {
    fn session_of(&mut self, daemon: &Daemon, handle: u32) -> Option<String> {
        if let Some(id) = self.ids.get(&handle) {
            return Some(id.clone());
        }
        let id = daemon.session_id_of(handle)?;
        self.ids.insert(handle, id.clone());
        Some(id)
    }

    fn translate(&mut self, daemon: &Daemon, frame: &[u8], dirty: &Notify) -> Vec<Value> {
        // A frame is `u32 length | u8 kind | payload`.
        match frame.get(4).copied() {
            Some(kelpie_proto::KIND_OUTPUT) if frame.len() >= 17 => {
                let handle = u32::from_le_bytes(frame[5..9].try_into().unwrap());
                let seq = u64::from_le_bytes(frame[9..17].try_into().unwrap());
                let mode = self.awaiting.remove(&handle).unwrap_or_else(|| "live".into());
                self.session_of(daemon, handle).map(|id| chat_messages(&id, &mode, seq, &frame[17..])).unwrap_or_default()
            }
            Some(kelpie_proto::KIND_JSON) => {
                let body = &frame[5..];
                let is = |event: &str| body.starts_with(format!(r#"{{"event":"{event}""#).as_bytes());
                // A boost set, ended or run out changes the rows too (`boosted`, `boost_until`).
                if is("session.updated") || is("session.closed") || is("policy.resources.changed") {
                    dirty.notify_one();
                    return Vec::new();
                }
                let parse = || serde_json::from_slice::<Value>(body).ok();
                if is("chat.resolved") {
                    return parse().map(|v| vec![json!({"type": "chat_resolved", "id": v["params"]["id"], "request_id": v["params"]["request_id"], "by": v["params"]["by"], "dropped": v["params"]["dropped"], "answered_by": v["params"]["answered_by"], "at": v["params"]["at"]})]).unwrap_or_default();
                }
                if is("chat.queue") {
                    return parse().map(|v| vec![queue_message(&v["params"], &self.device)]).unwrap_or_default();
                }
                if is("chat.request_info") {
                    return parse().map(|v| vec![json!({"type": "chat_request_info", "id": v["params"]["id"], "request_id": v["params"]["request_id"], "command": v["params"]["command"], "risk": v["params"]["risk"]})]).unwrap_or_default();
                }
                if is("session.resync") {
                    let handle = parse().and_then(|v| v["params"]["handle"].as_u64()).and_then(|h| u32::try_from(h).ok());
                    return handle.and_then(|h| self.session_of(daemon, h)).map(|id| vec![json!({"type": "chat_resync", "id": id})]).unwrap_or_default();
                }
                // The reply to a `chat_sub` attach (its request id names the session); the log follows.
                if body.starts_with(br#"{"id":"chat:"#) {
                    let v = parse().unwrap_or_default();
                    if let (Some(handle), Some(result)) = (v["result"]["handle"].as_u64().and_then(|h| u32::try_from(h).ok()), v.get("result")) {
                        self.awaiting.insert(handle, result["mode"].as_str().unwrap_or("reset").to_string());
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

/// The queue of a chat as the phone is told it: who queued each message (`mine`: this device did).
fn queue_message(p: &Value, device: &str) -> Value {
    let item = |e: &Value| {
        let text: String = e["text"].as_str().unwrap_or_default().chars().take(300).collect();
        let mut v = json!({"qid": e["qid"], "cid": e["cid"], "by": e["by"]["name"], "mine": e["by"]["id"].as_str() == Some(device), "kind": e["kind"], "text": text, "images": e["images"], "reason": e["reason"], "needs_window": e["needs_window"]});
        // Who cancelled it, for the phone whose message it was: the computer, or another phone.
        if e["cancelled_by"].is_object() {
            v["cancelled_by"] = json!(if e["cancelled_by"]["id"] == "desktop" { "desktop" } else { "phone" });
            v["cancelled_by_name"] = e["cancelled_by"]["name"].clone();
        }
        v
    };
    let list = |key: &str| p[key].as_array().map(|a| a.iter().map(item).collect::<Vec<_>>());
    let mut msg = json!({"type": "chat_queue", "id": p["id"], "items": list("items").unwrap_or_default(), "paused": p["paused"], "held": p["held"], "in_flight": p["in_flight"]});
    if let Some(dropped) = list("dropped") {
        msg["dropped"] = json!(dropped);
    }
    msg
}

/// A log line as a phone is sent it. A message that goes to a phone is at most `MAX_APP_MESSAGE`: a line that would not fit
/// once it is JSON-escaped (6 bytes for each control character at worst) becomes a notice, as a line too long for the log does,
/// so the position in the log stays right and the connection is not lost to it again and again.
fn phone_line(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    // Room for the rest of the message around the one line.
    let room = kelpie_link::MAX_APP_MESSAGE - 1024;
    if line.len() > room / 6 && serde_json::to_string(text.as_ref()).map_or(usize::MAX, |escaped| escaped.len()) > room {
        return json!({"type": "kelpie_stderr", "text": format!("[a {} byte line is not shown on the phone]", line.len())}).to_string();
    }
    text.into_owned()
}

/// A chat's log lines as messages of about `CHAT_MESSAGE_BYTES`. `seq` is the log position after
/// the last line; each message says the position after its own, so a phone that loses the
/// connection halfway resumes from the last whole message. The first message of a reset or delta
/// carries `mode`, the rest say `more`.
fn chat_messages(id: &str, mode: &str, seq: u64, data: &[u8]) -> Vec<Value> {
    let mut groups: Vec<(Vec<String>, usize)> = Vec::new();
    for line in data.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let size = line.len() + 1;
        match groups.last_mut() {
            Some((lines, bytes)) if *bytes + size <= CHAT_MESSAGE_BYTES => {
                lines.push(phone_line(line));
                *bytes += size;
            }
            _ => groups.push((vec![phone_line(line)], size)),
        }
    }
    if groups.is_empty() {
        groups.push((Vec::new(), 0));
    }
    let mut later: usize = groups.iter().map(|g| g.1).sum();
    let rest = if mode == "live" { "live" } else { "more" };
    groups
        .into_iter()
        .enumerate()
        .map(|(i, (lines, bytes))| {
            later -= bytes;
            json!({"type": "chat", "id": id, "mode": if i == 0 { mode } else { rest }, "seq": seq.saturating_sub(later as u64), "lines": lines})
        })
        .collect()
}

#[cfg(test)]
mod tests;
