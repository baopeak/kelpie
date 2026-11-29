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
mod conn;
mod http;
mod lanes;
mod launch;
mod link;
mod listen;
mod lock;
mod pr;
pub mod relay;
mod rpc;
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
use conn::{acknowledges, client, pair_link, qr_svg, Conn, OpenConn};
#[cfg(test)]
use conn::{addrs_message, connection_closed, connection_opened, device_hello, heartbeat};
#[cfg(test)]
pub(crate) use conn::connection_opened_for_test;
use http::{link_socket, page, sessions, CLOSE_TIMEOUT, NOT_PAIRED, RECONNECT, REPLACED, SILENT, SLOW_CONSUMER, UNCONFIRMED};
#[cfg(test)]
use http::{phone_asset, same_origin, within};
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
