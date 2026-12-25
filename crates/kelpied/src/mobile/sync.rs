//! Keeping a phone's view of a terminal session up to date: when something changed, the rows
//! that differ from what that phone last confirmed, not the whole screen again.
//!
//! One task per followed session (`drive`, shared by every phone following it) waits for the
//! session's wake signal and, at most once per gap the load level allows, takes a snapshot of its
//! end under the session lock; nothing runs for a session nobody follows. One task per phone and
//! session (`run`) diffs the latest snapshot against the rows the phone last *acknowledged* (`ack`),
//! outside the lock. A frame therefore names the acknowledged frame it follows and says everything
//! that changed since, so frames in flight may be lost with their connection, and a phone that
//! reconnects, or moves between the direct and the relay path, carries on from the last frame it
//! acknowledged. At most `WINDOW_FRAMES` frames / `WINDOW_BYTES` wait for an acknowledgement; past
//! that the phone gets nothing until it answers, and then only the latest state, never a queue of
//! old ones. What was acknowledged is kept per (device, session) within `Views`' bounds.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::ser::SerializeTuple;
use serde::{Serialize, Serializer};
use tokio::sync::{mpsc, watch, Notify};

use super::risk::WaitInfo;
use crate::choices::Prompt;
use crate::load::{Level, Load};
use crate::session::{now_millis, ScreenView, Session};
use crate::vt::Run;

/// How long what was last acknowledged is kept after the phone's connection ended.
pub const RESUME_TTL: Duration = Duration::from_secs(300);
/// Resume cache: rows kept per (device, session) fit a frame (64 KiB), at most this many sessions
/// of a device and devices, and together this much; the least recently used go first.
const RESUME_SESSIONS_PER_DEVICE: usize = 20;
const RESUME_DEVICES: usize = 8;
const RESUME_BYTES: usize = 16 << 20;
/// Frames and bytes a phone may have sent and not acknowledged, per session.
pub const WINDOW_FRAMES: usize = 4;
pub const WINDOW_BYTES: usize = 128 * 1024;
/// Rows a view may have; also the most a phone can ask for.
pub const MAX_HEIGHT: usize = 200;
pub const MIN_HEIGHT: usize = 10;
/// A row longer than this is cut (a phone shows a hundred columns or so).
const MAX_ROW_CHARS: usize = 300;
/// The rows of a snapshot together stay under this, so that a frame stays under 64 KiB.
const MAX_ROWS_BYTES: usize = 56 * 1024;
/// How far the screen may have scrolled between two frames for the diff to still follow it.
const MAX_SHIFT: usize = 64;
const MAX_TITLE_CHARS: usize = 200;
/// A session whose frames average more than this redraws most of the screen each time (a full-screen
/// program, a flood of output): its phones get frames less often (`Level::heavy_gap`).
const HEAVY_FRAME_BYTES: f64 = 8.0 * 1024.0;

/// `line` cut to at most `chars` characters.
pub(super) fn cut(line: &str, chars: usize) -> &str {
    line.char_indices().nth(chars).map_or(line, |(at, _)| &line[..at])
}

/// Text and runs cut together to at most `chars` characters. Run lengths are UTF-16 code units, so
/// the cut is measured in those as well once the character count is known.
pub(super) fn cut_styled(line: &str, runs: &[Run], chars: usize) -> (String, Vec<Run>) {
    let text = cut(line, chars).to_string();
    let mut left = text.chars().map(char::len_utf16).sum::<usize>();
    let mut out = Vec::new();
    for &(len, fg, bg, attrs) in runs {
        if left == 0 {
            break;
        }
        let take = len.min(left);
        out.push((take, fg, bg, attrs));
        left -= take;
    }
    (text, out)
}

/// What a run costs in a frame: its compact `[len,fg,bg,attrs]` as serialized.
fn run_cost(run: &Run) -> usize {
    run.0.to_string().len() + run.1.to_string().len() + run.2.to_string().len() + run.3.to_string().len() + 5
}

/// What a row costs in a frame: its text, the `[index,"…"],` around it, escapes, and its runs.
pub(super) fn cost(line: &str, runs: &[Run]) -> usize {
    let mut cost = line.len() + 8 + line.bytes().filter(|b| matches!(b, b'"' | b'\\') || *b < 0x20).count() * 5;
    if !runs.is_empty() {
        cost += 3 + runs.iter().map(run_cost).sum::<usize>() + runs.len().saturating_sub(1);
    }
    cost
}

/// Cuts rows to what a frame can carry: each to `MAX_ROW_CHARS`, and all together to
/// `MAX_ROWS_BYTES` (a screen of very long lines gets shorter rows, the same way every time).
fn fit(lines: Vec<(String, Vec<Run>)>) -> Vec<(String, Vec<Run>)> {
    let mut cap = MAX_ROW_CHARS;
    loop {
        let bytes: usize = lines.iter().map(|(l, r)| {
            let (l, r) = cut_styled(l, r, cap);
            cost(&l, &r)
        }).sum();
        if bytes <= MAX_ROWS_BYTES || cap <= 16 {
            return lines.iter().map(|(l, r)| cut_styled(l, r, cap)).collect();
        }
        cap /= 2;
    }
}

/// How the rows of `new` differ from `old` after the screen scrolled up by some lines: the
/// scroll (`shift`, lines dropped from the top of `old`) that leaves the fewest rows to send, and
/// the indexes of the rows that still differ. A line printed under a full screen then costs one
/// row, not all of them.
pub fn diff(old: &[Row], new: &[Row]) -> (usize, Vec<usize>) {
    // Rows are compared by their text and runs (a row past the old window is blank).
    let differs = |shift: usize, i: usize| match old.get(i + shift) {
        Some(o) => *o != new[i],
        None => !new[i].text.is_empty(),
    };
    let mut best = (0, (0..new.len()).filter(|&i| differs(0, i)).count());
    for shift in 1..=old.len().min(MAX_SHIFT) {
        if best.1 == 0 {
            break;
        }
        // Counted, and given up on as soon as it cannot beat the best so far.
        let mut count = 0;
        for i in 0..new.len() {
            count += usize::from(differs(shift, i));
            if count >= best.1 {
                break;
            }
        }
        if count < best.1 {
            best = (shift, count);
        }
    }
    (best.0, (0..new.len()).filter(|&i| differs(best.0, i)).collect())
}

/// Whether `diff(old, new)` finds nothing to send and no scroll: every row as it was, and the rows
/// past the old window blank. Gives up at the first row that differs.
fn unchanged(old: &[Row], new: &[Row]) -> bool {
    new.iter().enumerate().all(|(i, n)| old.get(i).map_or(n.text.is_empty(), |o| o == n))
}

/// One row of a view and a hash of its text and runs, taken once when the session is rendered: rows are told
/// apart by their hashes, and only rows whose hashes match have their contents compared.
#[derive(Clone)]
pub struct Row {
    hash: u64,
    text: Arc<str>,
    runs: Arc<[Run]>,
}

impl Row {
    fn new(text: Arc<str>, runs: Vec<Run>) -> Row {
        let mut hasher = std::hash::DefaultHasher::new();
        text.hash(&mut hasher);
        runs.len().hash(&mut hasher);
        for run in &runs {
            run.hash(&mut hasher);
        }
        Row { hash: hasher.finish(), text, runs: Arc::from(runs) }
    }
}

impl PartialEq for Row {
    fn eq(&self, other: &Row) -> bool {
        self.hash == other.hash
            && (Arc::ptr_eq(&self.text, &other.text) || *self.text == *other.text)
            && (Arc::ptr_eq(&self.runs, &other.runs) || *self.runs == *other.runs)
    }
}

/// The end of a session's screen as of one moment: shared by every phone that
/// follows the session (a phone that wants fewer rows takes the last of them).
pub struct Snapshot {
    lines: Vec<Row>,
    cursor: Option<(usize, usize)>,
    prompt: Option<Prompt>,
    waiting_since: Option<u64>,
    title: Option<String>,
    wait: Option<WaitInfo>,
}

impl Snapshot {
    fn of(view: ScreenView) -> Snapshot {
        Snapshot {
            lines: fit(view.lines.into_iter().zip(view.styles).collect()).into_iter().map(|(l, r)| Row::new(Arc::from(l), r)).collect(),
            cursor: view.cursor,
            prompt: view.prompt,
            waiting_since: view.waiting_since,
            title: view.title.map(|t| t.chars().take(MAX_TITLE_CHARS).collect()),
            wait: view.wait,
        }
    }
}

/// What a frame carries besides its rows; a change in any of it is a frame.
#[derive(Clone, PartialEq)]
struct Extras {
    height: usize,
    cursor: Option<(usize, usize)>,
    prompt: Option<Prompt>,
    waiting_since: Option<u64>,
    title: Option<String>,
    wait: Option<WaitInfo>,
}

/// The screen a phone holds after a frame: its number and what it says.
struct Held {
    rev: u64,
    rows: Vec<Row>,
    extras: Extras,
    /// Size of the frame that brought it.
    bytes: usize,
}

/// What one phone was sent of one session.
struct Slot {
    /// The connection following it; another taking over ends the first's task.
    owner: u64,
    /// The last frame the phone confirmed holding; frames follow it. None: it holds nothing known.
    acked: Option<Held>,
    /// Frames sent after it and not confirmed, oldest first.
    flying: VecDeque<Held>,
    /// Since when nobody follows it, and when it was last used (the least recently used are dropped first).
    left: Option<Instant>,
    used: Instant,
    /// Woken when an acknowledgement arrives: a frame that waited for room may go.
    wake: Arc<Notify>,
    /// The phone never acknowledges (see `open_as`).
    legacy: bool,
}

impl Slot {
    fn latest(&self) -> Option<&Held> {
        self.flying.back().or(self.acked.as_ref())
    }

    /// The memory this slot holds while nobody follows it.
    fn kept(&self) -> usize {
        self.acked.as_ref().map_or(0, |a| a.rows.iter().map(|r| r.text.len() + r.runs.len() * std::mem::size_of::<Run>()).sum())
    }
}

#[derive(Debug)]
pub struct Lost;

/// What the next frame for a phone is.
pub enum Next {
    /// A frame to send; `more` when rows that changed did not fit and another should follow.
    Frame { text: String, more: bool },
    /// The phone holds this already.
    Same,
    /// Frames are waiting for an acknowledgement: nothing until it comes.
    Blocked,
}

type Snapshots = watch::Receiver<Option<Arc<Snapshot>>>;

/// The shared render of one followed session.
struct Feed {
    snapshots: watch::Sender<Option<Arc<Snapshot>>>,
    /// Until when (ms since the epoch) someone is typing into the session: its frames go at the calm rate
    /// whatever the load, since the echo of what is typed is what the person waits for.
    fast_until: AtomicU64,
    /// Woken when typing begins, so that a render waiting out a long gap does not make the echo wait with it.
    poke: Notify,
}

/// How long after a key a session keeps its calm frame rate.
const TYPING_BOOST_MS: u64 = 3000;

pub struct Views {
    /// The last frame number given out, for all of this daemon's phones and sessions. A slot comes and goes (a hidden page lets go of
    /// its session), and a number is never reused, so a phone that holds a frame from before cannot mistake it for another.
    last_rev: AtomicU64,
    /// Each slot has a lock of its own: one phone's frame is worked out without holding up the others'.
    slots: Mutex<HashMap<(String, String), Arc<Mutex<Slot>>>>,
    feeds: Mutex<HashMap<String, Arc<Feed>>>,
    load: Arc<Load>,
}

impl Default for Views {
    fn default() -> Self {
        Views::new(Load::new())
    }
}

impl Views {
    pub fn new(load: Arc<Load>) -> Views {
        Views { last_rev: AtomicU64::new(0), slots: Mutex::new(HashMap::new()), feeds: Mutex::new(HashMap::new()), load }
    }

    /// A connection starts following `session` for `device`. `have` is the frame the phone says it
    /// holds: if that is the last it confirmed, frames carry on from it; else the next one is whole.
    /// The returned signal fires when an acknowledgement arrives.
    #[cfg(test)]
    pub fn open(&self, device: &str, session: &str, conn: u64, have: Option<u64>) -> Arc<Notify> {
        self.open_as(device, session, conn, have, false)
    }

    /// [`Self::open`] for a phone that may not acknowledge (`legacy`: a page from before frames were
    /// acknowledged): every frame it is sent counts as confirmed at once, as the first protocol had it,
    /// so no window holds it back.
    pub fn open_as(&self, device: &str, session: &str, conn: u64, have: Option<u64>, legacy: bool) -> Arc<Notify> {
        let mut slots = self.slots.lock();
        let now = Instant::now();
        let shared = slots.entry((device.to_string(), session.to_string())).or_insert_with(|| Arc::new(Mutex::new(Slot { owner: conn, acked: None, flying: VecDeque::new(), left: None, used: now, wake: Arc::new(Notify::new()), legacy }))).clone();
        let mut slot = shared.lock();
        if have.is_none_or(|h| slot.acked.as_ref().is_none_or(|a| a.rev != h)) {
            slot.acked = None;
        }
        // What was sent and not confirmed may or may not have arrived: the phone's word is the base.
        slot.flying.clear();
        slot.owner = conn;
        slot.legacy = legacy;
        slot.left = None;
        slot.used = now;
        let wake = slot.wake.clone();
        drop(slot);
        self.trim(&mut slots);
        wake
    }

    /// The connection ended: what was confirmed is kept for a while.
    pub fn leave(&self, device: &str, conn: u64) {
        let mut slots = self.slots.lock();
        let now = Instant::now();
        for ((d, _), slot) in slots.iter() {
            let mut slot = slot.lock();
            if d == device && slot.owner == conn && slot.left.is_none() {
                slot.left = Some(now);
                slot.used = now;
                slot.flying.clear();
            }
        }
        self.trim(&mut slots);
    }

    /// Nothing follows `session` for `device` any more (the phone stopped, or it is gone).
    pub fn close(&self, device: &str, session: &str, conn: u64) {
        let mut slots = self.slots.lock();
        let key = (device.to_string(), session.to_string());
        if slots.get(&key).is_some_and(|s| s.lock().owner == conn) {
            slots.remove(&key);
        }
    }

    /// The phone confirms it holds frame `rev` of `session`: frames follow it from now on.
    pub fn ack(&self, device: &str, session: &str, conn: u64, rev: u64) {
        let Some(shared) = self.slot(device, session) else { return };
        let mut guard = shared.lock();
        let slot = &mut *guard;
        if slot.owner != conn {
            return;
        }
        if let Some(at) = slot.flying.iter().position(|h| h.rev == rev) {
            slot.acked = slot.flying.drain(..=at).next_back();
            slot.used = Instant::now();
            slot.wake.notify_one();
        }
    }

    /// The slot of `session` for `device`, out of the map: its lock is never held with the map's.
    fn slot(&self, device: &str, session: &str) -> Option<Arc<Mutex<Slot>>> {
        self.slots.lock().get(&(device.to_string(), session.to_string())).cloned()
    }

    /// Slots held, followed or not.
    #[cfg(test)]
    pub fn slot_count(&self) -> usize {
        self.slots.lock().len()
    }

    /// Drops what has been kept too long (see `trim`).
    pub fn sweep(&self) {
        self.trim(&mut self.slots.lock());
    }

    /// Enforces the resume cache's limits: too old, too many for a device, too many devices, too much
    /// memory. Only slots nobody follows are ever dropped, the least recently used first.
    fn trim(&self, slots: &mut HashMap<(String, String), Arc<Mutex<Slot>>>) {
        slots.retain(|_, s| s.lock().left.is_none_or(|at| at.elapsed() < RESUME_TTL));
        // Short of memory (not merely busy): nothing is kept for phones that are away. Checked wherever
        // the cache is touched, so a phone that comes back finds it empty even if no one else is connected.
        if self.load.status().short_of_memory() {
            slots.retain(|_, s| s.lock().left.is_none());
        }
        // When a slot nobody follows was last used.
        let left_used = |s: &Mutex<Slot>| {
            let s = s.lock();
            s.left.map(|_| s.used)
        };
        let oldest = |slots: &HashMap<(String, String), Arc<Mutex<Slot>>>, of: &dyn Fn(&(String, String)) -> bool| {
            slots.iter().filter(|(k, _)| of(k)).filter_map(|(k, s)| left_used(s).map(|used| (k, used))).min_by_key(|(_, used)| *used).map(|(k, _)| k.clone())
        };
        loop {
            let mut per_device: HashMap<&str, usize> = HashMap::new();
            for (d, _) in slots.keys() {
                *per_device.entry(d).or_default() += 1;
            }
            let crowded = per_device.iter().find(|(_, n)| **n > RESUME_SESSIONS_PER_DEVICE).map(|(d, _)| d.to_string());
            let victim = if let Some(d) = crowded {
                oldest(slots, &|k| k.0 == d)
            } else if per_device.len() > RESUME_DEVICES {
                // The device whose newest slot is oldest, and its oldest slot.
                let stalest = per_device.keys().filter_map(|d| slots.iter().filter(|(k, _)| k.0 == *d).filter_map(|(_, s)| left_used(s)).max().map(|used| (used, d.to_string()))).min().map(|(_, d)| d);
                stalest.and_then(|d| oldest(slots, &|k| k.0 == d))
            } else if slots.values().map(|s| s.lock().kept()).sum::<usize>() > RESUME_BYTES {
                oldest(slots, &|_| true)
            } else {
                None
            };
            match victim {
                Some(key) => {
                    slots.remove(&key);
                }
                None => return,
            }
        }
    }

    /// Someone typed into `session`: for a few seconds it is rendered and sent at the calm rate.
    pub fn boost(&self, session: &str) {
        if let Some(feed) = self.feeds.lock().get(session) {
            feed.fast_until.store(now_millis() + TYPING_BOOST_MS, Ordering::Relaxed);
            feed.poke.notify_one();
        }
    }

    fn typing(&self, session: &str) -> bool {
        self.feeds.lock().get(session).is_some_and(|f| f.fast_until.load(Ordering::Relaxed) > now_millis())
    }

    /// The renders of `id`, started if nobody has them yet. Its task ends with its last follower.
    fn follow(self: &Arc<Self>, id: &str, session: &Weak<Session>) -> Snapshots {
        let mut feeds = self.feeds.lock();
        // A new follower has not seen what is already rendered.
        let subscribe = |feed: &Feed| {
            let mut receiver = feed.snapshots.subscribe();
            receiver.mark_changed();
            receiver
        };
        if let Some(feed) = feeds.get(id).filter(|f| f.snapshots.receiver_count() > 0) {
            return subscribe(feed);
        }
        let feed = Arc::new(Feed { snapshots: watch::channel(None).0, fast_until: AtomicU64::new(0), poke: Notify::new() });
        let receiver = subscribe(&feed);
        feeds.insert(id.to_string(), feed.clone());
        tokio::spawn(drive(self.clone(), id.to_string(), session.clone(), feed));
        receiver
    }

    /// The frame that brings the phone from the last frame it confirmed to the end of `snapshot`
    /// (its last `height` rows), if it differs from what it holds now. At most the rows `level`
    /// allows go in one frame, the ones at the bottom first.
    pub fn frame(&self, device: &str, session: &str, conn: u64, snapshot: &Snapshot, height: usize, level: Level) -> Result<Next, Lost> {
        let skip = snapshot.lines.len().saturating_sub(height);
        let lines = &snapshot.lines[skip..];
        let extras = Extras {
            height: lines.len(),
            cursor: snapshot.cursor.and_then(|(row, col)| row.checked_sub(skip).map(|row| (row, col))),
            prompt: snapshot.prompt.clone(),
            waiting_since: snapshot.waiting_since,
            title: snapshot.title.clone(),
            wait: snapshot.wait.clone(),
        };
        let shared = self.slot(device, session).ok_or(Lost)?;
        let mut guard = shared.lock();
        let slot = &mut *guard;
        if slot.owner != conn {
            return Err(Lost);
        }
        slot.used = Instant::now();
        if slot.flying.len() >= WINDOW_FRAMES || slot.flying.iter().map(|h| h.bytes).sum::<usize>() >= WINDOW_BYTES {
            return Ok(Next::Blocked);
        }
        if let Some(latest) = slot.latest() {
            if latest.extras == extras && unchanged(&latest.rows, lines) {
                return Ok(Next::Same);
            }
        }
        let (base, shift, changed) = match &slot.acked {
            Some(a) => {
                let (shift, rows) = diff(&a.rows, lines);
                (Some(a.rev), shift, rows)
            }
            None => (None, 0, (0..lines.len()).filter(|&i| !lines[i].text.is_empty()).collect()),
        };
        // From the bottom: what the phone looks at first.
        let (mut budget, mut sent) = (level.frame_rows_bytes(), Vec::new());
        for &i in changed.iter().rev() {
            let c = cost(&lines[i].text, &lines[i].runs);
            if c > budget && !sent.is_empty() {
                break;
            }
            budget = budget.saturating_sub(c);
            sent.push(i);
        }
        sent.reverse();
        let more = sent.len() < changed.len();
        // What the phone holds once it has applied this: the confirmed screen scrolled, with these rows in.
        // (`sent` is in order: each row is taken once, from the snapshot or from what was confirmed.)
        let blank = Row::new(Arc::from(""), Vec::new());
        let mut fresh = sent.iter().peekable();
        let rows: Vec<Row> = (0..lines.len())
            .map(|i| match fresh.next_if_eq(&&i) {
                Some(_) => lines[i].clone(),
                None => slot.acked.as_ref().and_then(|a| a.rows.get(i + shift)).unwrap_or(&blank).clone(),
            })
            .collect();
        let rev = self.last_rev.fetch_add(1, Ordering::Relaxed) + 1;
        let frame = Frame {
            kind: "screen", id: session, rev, base, shift,
            rows: sent.iter().map(|&i| WireRow { index: i, text: &lines[i].text, runs: &lines[i].runs }).collect(),
            height: extras.height, cursor: extras.cursor, prompt: &extras.prompt,
            waiting_since: extras.waiting_since, title: &extras.title, wait: extras.wait.as_ref(),
            server_ts: now_millis(), level: level.number(),
        };
        let text = serde_json::to_string(&frame).expect("a frame is plain data");
        let held = Held { rev, rows, extras, bytes: text.len() };
        if slot.legacy {
            slot.acked = Some(held);
        } else {
            slot.flying.push_back(held);
        }
        Ok(Next::Frame { text, more })
    }
}

/// A row in a frame: `[index, text]` when unstyled, `[index, text, runs]` when styled.
struct WireRow<'a> {
    index: usize,
    text: &'a str,
    runs: &'a [Run],
}

impl Serialize for WireRow<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut row = serializer.serialize_tuple(if self.runs.is_empty() { 2 } else { 3 })?;
        row.serialize_element(&self.index)?;
        row.serialize_element(self.text)?;
        if !self.runs.is_empty() {
            row.serialize_element(self.runs)?;
        }
        row.end()
    }
}

/// A screen frame as it goes out.
#[derive(Serialize)]
struct Frame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    id: &'a str,
    rev: u64,
    base: Option<u64>,
    shift: usize,
    rows: Vec<WireRow<'a>>,
    height: usize,
    cursor: Option<(usize, usize)>,
    prompt: &'a Option<Prompt>,
    waiting_since: Option<u64>,
    title: &'a Option<String>,
    /// The daemon's label and the command, for the card over a prompt or a wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    wait: Option<&'a WaitInfo>,
    /// When the daemon made it, and the load level then: the phone can show how old what it sees is.
    server_ts: u64,
    level: u8,
}

/// Renders `id` for its followers: when the session says it changed, at most as often as the load
/// level allows.
async fn drive(views: Arc<Views>, id: String, session: Weak<Session>, feed: Arc<Feed>) {
    if let Some(mut wake) = session.upgrade().map(|s| s.watch()) {
        loop {
            // Anything after this is seen as a change next time round.
            wake.borrow_and_update();
            let Some(view) = session.upgrade().map(|s| s.screen_view(MAX_HEIGHT)) else { break };
            feed.snapshots.send_replace(Some(Arc::new(Snapshot::of(view))));
            let gap = if feed.fast_until.load(Ordering::Relaxed) > now_millis() { Level::L0.focused_gap() } else { views.load.level().focused_gap() };
            tokio::select! {
                _ = tokio::time::sleep(gap) => {}
                _ = feed.poke.notified() => {}
            }
            tokio::select! {
                _ = feed.snapshots.closed() => {
                    // Decided under the lock `follow` subscribes under: a follower that arrived since the
                    // last one left keeps the render going (else it would wait on a render nobody makes).
                    let mut feeds = views.feeds.lock();
                    if feed.snapshots.receiver_count() == 0 {
                        if feeds.get(&id).is_some_and(|f| Arc::ptr_eq(f, &feed)) {
                            feeds.remove(&id);
                        }
                        return;
                    }
                }
                changed = wake.changed() => if changed.is_err() { break },
            }
        }
    }
    let mut feeds = views.feeds.lock();
    if feeds.get(&id).is_some_and(|f| Arc::ptr_eq(f, &feed)) {
        feeds.remove(&id);
    }
}

/// One phone following one session.
pub struct Follow {
    pub views: Arc<Views>,
    pub device: String,
    pub conn: u64,
    pub id: String,
    pub height: usize,
    pub session: Weak<Session>,
    pub out: mpsc::Sender<String>,
    /// The session the phone is looking at (the others get frames less often when the machine is busy).
    pub focused: Arc<AtomicBool>,
    /// Woken by an acknowledgement (`Views::open` gives it).
    pub acked: Arc<Notify>,
}

/// Sends frames until the phone stops following, the connection is gone or the session is.
pub async fn run(f: Follow) {
    let mut snapshots = f.views.follow(&f.id, &f.session);
    let mut levels = f.views.load.subscribe();
    // The size of recent frames, to notice a session that redraws everything each time; when the last went.
    let mut average = 0.0;
    let mut last: Option<Instant> = None;
    let mut more = false;
    'frames: loop {
        if !more {
            tokio::select! {
                changed = snapshots.changed() => if changed.is_err() { break },
                _ = f.acked.notified() => {}
                _ = levels.changed() => {}
            }
        }
        more = false;
        // Spaced out by the level (a calm machine's gap is the render's own): the wait comes before the
        // state is read, so that what is sent is the newest. It is looked at again every 50 ms, since the
        // level may change, and so may someone start typing, while it lasts.
        let level = loop {
            let level = f.views.load.level();
            let calm = f.views.typing(&f.id).then(|| Level::L0.focused_gap());
            let gap = calm.or(if f.focused.load(Ordering::Relaxed) { Some(level.focused_gap()) } else { level.background_gap() });
            // Paused (a background session at L3): the next change of level or of the session wakes it.
            let Some(gap) = gap else { continue 'frames };
            let gap = if average > HEAVY_FRAME_BYTES { gap.max(level.heavy_gap()) } else { gap };
            match last.map(|at| gap.saturating_sub(at.elapsed())).filter(|w| !w.is_zero()) {
                Some(wait) => tokio::time::sleep(wait.min(Duration::from_millis(50))).await,
                None => break level,
            }
        };
        // A place in the socket's queue first: the state is read only once it can be sent.
        let Ok(slot) = f.out.reserve().await else { break };
        let Some(snapshot) = snapshots.borrow_and_update().clone() else { continue };
        match f.views.frame(&f.device, &f.id, f.conn, &snapshot, f.height, level) {
            Ok(Next::Frame { text, more: rest }) => {
                average = average * 0.7 + text.len() as f64 * 0.3;
                slot.send(text);
                last = Some(Instant::now());
                more = rest;
            }
            Ok(Next::Same | Next::Blocked) => {}
            Err(Lost) => return,
        }
    }
    f.views.close(&f.device, &f.id, f.conn);
}

#[cfg(test)]
mod tests;
