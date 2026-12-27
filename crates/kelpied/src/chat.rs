//! Structured ("chat mode") agent processes: Claude `-p --input-format stream-json`, Codex
//! `app-server`, ACP agents (`omp acp`). The daemon is a protocol-neutral JSON-lines relay —
//! adapters in the UI speak each dialect — plus a tiny classifier so the dashboard knows when
//! a chat needs the user even while no window is attached.
//!
//! Lines travel as `KIND_OUTPUT` frames (one or more `\n`-terminated lines per frame); the
//! log is replayed in full on attach so a reopened window rebuilds the conversation.

use kelpie_proto::command::NoWindow as _;
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use base64::Engine as _;
use kelpie_proto::Frame;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

mod queue;
mod steers;
mod turns;

use queue::{Dropped, Entry, InFlight, NewEntry, Origin, Queue, Refused, State, TooLate};
use turns::{Conversation, Dialect, Written};

use crate::proc_tree::{Priority, ProcTree};
use crate::session::{json_out, By, ClientTx, Outgoing, Resolution, SessionInfo, SessionSpec, SUB_BUDGET};
use crate::status::{exit_failed, Activity, Status, MIN_WORK_FOR_UNREAD};

const LOG_MAX_LINES: usize = 20_000;
/// Base64 of the replayed log must stay well under `kelpie_proto::MAX_FRAME_LEN`.
const LOG_MAX_BYTES: usize = 12 << 20;
const MAX_LINE: usize = 4 << 20;
/// A line longer than this loses the bytes of a picture the person sent: one 5 MB picture would
/// otherwise evict most of the log, or be over `MAX_LINE` and lost with its message's words.
const PICTURE_LINE_MAX: usize = 2 << 20;
/// The most a window may hand over for one message (`chat.write_turn`).
const TURN_MAX: usize = 16 << 20;
/// The longest `kelpie_answer` line: an answer that does not fit keeps only its verdict.
const ANSWER_LINE_MAX: usize = 16 * 1024;
/// What a phone that watches (rather than runs) the chat is sent when it starts or lost its place:
/// the last of the log, with the handshake answers the adapters need ahead of it.
const OBSERVER_LINES: usize = 2_000;
const OBSERVER_BYTES: usize = 2 << 20;
/// A connection with more than this much of chat log still waiting for its socket is not sent
/// another start-over (one is up to 2 MiB).
pub(crate) const RESET_WAITING_MAX: usize = 256 * 1024;
/// Request ids kept (answered, and asked but not yet answered); the oldest are forgotten first.
const REQUESTS_MAX: usize = 10_000;
/// The text of a message as `kelpie_sent` logs it.
const SENT_TEXT_MAX: usize = 64 * 1024;
/// Handshake responses the UI adapters need to rebuild state (and the agents' command, model
/// and skill lists the composer offers); kept when the log is trimmed.
const PINNED_IDS: &[&str] = &[
    r#""id":"kelpie-init""#,
    r#""id":"kelpie-thread""#,
    r#""id":"kelpie-session""#,
    r#""id":"kelpie-models""#,
    r#""id":"kelpie-skills""#,
    r#""request_id":"kelpie-init""#,
    r#""sessionUpdate":"available_commands_update""#,
];

struct Sub {
    client: u64,
    tx: ClientTx,
    credit: Arc<AtomicUsize>,
    stalled: bool,
    /// Watches without being the window the user works in: does not focus the chat or read it.
    observer: bool,
}

struct Inner {
    /// Lines kept from trimmed parts of the log: the latest of each `PINNED_IDS` kind.
    pinned: Vec<(usize, Arc<[u8]>)>,
    pinned_bytes: usize,
    log: VecDeque<Arc<[u8]>>,
    log_bytes: usize,
    seq: u64,
    subs: Vec<Sub>,
    stdin: Option<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>,
    tree: Option<Arc<ProcTree>>,
    pid: Option<u32>,
    /// When that process started (`procs::start_time_of`), read right after it was started.
    pid_start: Option<u64>,
    alive: bool,
    exit_code: Option<i32>,
    /// Kelpie stopped the process, so its exit code says nothing about failure.
    stopped: bool,
    activity: Activity,
    focused: bool,
    unread: bool,
    last_status: Status,
    last_broadcast: Option<SessionInfo>,
    working_since: Option<Instant>,
    last_activity: u64,
    /// `last_activity` as of the last broadcast; output alone re-broadcasts at most every 30 s.
    broadcast_activity: u64,
    interrupted: bool,
    /// When the log last carried a `kelpie_time` line (unix ms).
    last_stamp: u64,
    /// The conversation's title, as the agent names it (ACP `session_info_update`).
    title: Option<String>,
    /// Wall-clock ms the current wait on the user began.
    waiting_since: Option<u64>,
    /// The agent's requests that have been answered, and by whom, this run of the process.
    answered: Recent<Resolution>,
    /// The requests the agent has made (this run) and nobody has answered yet: the only ones a
    /// phone may answer.
    pending: Recent<Pending>,
    dialect: Dialect,
    /// The ids the agent last printed, to address a turn or an interrupt to.
    conv: Conversation,
    /// The messages waiting to be written, and the turn the agent is running.
    q: Queue,
    /// Counts the lines the daemon built, for their request ids.
    built: u64,
    /// What the agent was last told about asking before it acts (launch arguments, a mode chip, a turn's policy): best effort.
    /// `perm_skip`: it may act without asking (any of the ways); `perm_bypass`: full bypass, nothing asked and no sandbox.
    perm_skip: bool,
    perm_bypass: bool,
    /// The `kelpie` MCP server added, by the daemon, to the `mcpServers` of every ACP call that opens a conversation (it holds
    /// this session's token, which never passes through the window).
    acp_mcp: Option<Value>,
    /// User turns written to the agent (a message that starts a turn, whoever built it). Permission answers, interrupts and other
    /// lines are not turns. Sub-sessions' reports are judged turn by turn (see `ChildWatch::sync_turn`).
    turn_count: u64,
    /// Claude: what was said during the running turn and not read yet, which a `result` does not end (`chat/steers.rs`).
    steers: steers::Steers,
    /// Claude: a stop was written during the run going on, so its `error_during_execution` is that stop and no failure.
    stop_asked: bool,
    /// Which run of the process this is: it grows with every spawn (a "continue" timer is for one run).
    run: u64,
    /// Claude: the conversation its lines last named (`session_id` of its `init` and of a limit message).
    claude_session: Option<String>,
    /// Claude: the running turn printed the usage-limit message; the reset its words name, if any. Taken when the turn ends.
    limit_seen: Option<Option<u64>>,
    /// Claude: when the limit that refuses its requests lifts (`rate_limit_event`, wall-clock ms), while one does.
    limit_rejected_until: Option<u64>,
    /// A turn just ended on the usage limit: the daemon takes it once, to set the "continue" timer.
    limit_new: Option<ChatLimit>,
}

/// A chat turn that ended on the subscription's usage limit, and what a "continue" for it must still find.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatLimit {
    pub run: u64,
    pub conversation: Option<String>,
    /// `turn_count` when the limit stopped it: any message sent since makes the timer void.
    pub turn: u64,
    /// When the limit lifts (wall-clock ms), when the agent said.
    pub reset_at: Option<u64>,
}

/// What a Claude line says about the usage limit.
#[derive(Debug, PartialEq)]
enum LimitLine {
    /// The turn stopped on it (an `assistant` line with `error: rate_limit`): its conversation and the reset its text names.
    Stopped { session: Option<String>, reset_at: Option<u64> },
    /// A `rate_limit_event`: the limit refuses requests until then (ms), or it does not (`None`).
    Event(Option<u64>),
}

/// Reads a Claude stream-json line for the usage limit. Only lines that mention it are parsed.
fn limit_line(line: &str) -> Option<LimitLine> {
    if !line.contains("rate_limit") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    match v.get("type").and_then(Value::as_str)? {
        "assistant" if v.get("error").and_then(Value::as_str) == Some("rate_limit") => {
            let blocks = v.pointer("/message/content").and_then(Value::as_array);
            let text: Vec<&str> = blocks.into_iter().flatten().filter_map(|b| b.get("text").and_then(Value::as_str)).collect();
            let session = v.get("session_id").and_then(Value::as_str).map(str::to_string);
            Some(LimitLine::Stopped { session, reset_at: crate::limit_reset::reset_at_ms(&text.join("\n")) })
        }
        "rate_limit_event" => {
            let info = v.get("rate_limit_info")?;
            let rejected = info.get("status").and_then(Value::as_str) == Some("rejected");
            Some(LimitLine::Event(info.get("resetsAt").and_then(Value::as_u64).filter(|_| rejected).map(|s| s.saturating_mul(1000))))
        }
        _ => None,
    }
}

/// Reads a Codex `app-server` or ACP (`agy acp`) JSON-RPC line for a subscription usage or model-quota stop.
fn jsonrpc_limit_line(kind: &str, line: &str) -> Option<LimitLine> {
    if !(line.contains("limit") || line.contains("Limit") || line.contains("quota") || line.contains("Quota") || line.contains("EXHAUSTED") || line.contains("exhausted")) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let candidates = [
        v.pointer("/error/message").and_then(Value::as_str),
        v.pointer("/error/data/details").and_then(Value::as_str),
        v.pointer("/error/data/message").and_then(Value::as_str),
        v.pointer("/params/turn/error/message").and_then(Value::as_str),
        v.pointer("/params/error/message").and_then(Value::as_str),
        v.pointer("/params/message").and_then(Value::as_str),
    ];
    for msg in candidates.into_iter().flatten() {
        if crate::limit_reset::is_usage_limit_text(kind, msg) {
            return Some(LimitLine::Stopped { session: None, reset_at: crate::limit_reset::reset_at_ms(msg) });
        }
    }
    None
}

/// The conversation a Claude `system/init` line names.
fn init_session(line: &str) -> Option<String> {
    if !line.contains("\"init\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let init = v.get("type").and_then(Value::as_str) == Some("system") && v.get("subtype").and_then(Value::as_str) == Some("init");
    init.then(|| v.get("session_id").and_then(Value::as_str).map(str::to_string)).flatten()
}

/// The ACP calls that open a conversation and carry the agent's `mcpServers`.
const ACP_OPENERS: [&str; 3] = ["session/new", "session/load", "session/resume"];

/// `line` (one JSON-RPC line, its newline kept) with `server` added to `params.mcpServers` when the line opens an ACP
/// conversation. `None` when it is anything else, when the list already holds a server of that name (the app's own wins), or when
/// `mcpServers` is not a list: such a line is written as it came.
fn with_mcp_server(line: &[u8], server: &Value) -> Option<Vec<u8>> {
    let head = String::from_utf8_lossy(&line[..line.len().min(300)]);
    if !ACP_OPENERS.iter().any(|m| head.contains(m)) {
        return None;
    }
    let end = line.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(0, |i| i + 1);
    let mut v: Value = serde_json::from_slice(&line[..end]).ok()?;
    if !ACP_OPENERS.contains(&v.get("method")?.as_str()?) {
        return None;
    }
    let params = v.get_mut("params")?.as_object_mut()?;
    let list = params.entry("mcpServers").or_insert(Value::Null);
    if list.is_null() {
        *list = json!([]);
    }
    let list = list.as_array_mut()?;
    let name = server.get("name").and_then(Value::as_str);
    if list.iter().any(|s| s.get("name").and_then(Value::as_str) == name) {
        return None;
    }
    list.push(server.clone());
    let mut out = serde_json::to_vec(&v).ok()?;
    out.push(b'\n');
    Some(out)
}

/// `chat.request_info`: what a phone's card says about a request. Worked out only when a phone is there to read it.
fn request_info(session: &str, worktree: &str, pending: &Pending) -> Value {
    let label = crate::mobile::risk::label(&pending.request, worktree);
    json!({"event": "chat.request_info", "params": {"id": session, "request_id": pending.id, "command": pending.request.shown, "risk": label}})
}

/// A request of the agent that asks the person: what is needed to answer it as cancelled.
#[derive(Clone)]
struct Pending {
    id: Value,
    method: String,
    /// The options of this request that hold for it alone (ACP `allow_once`, `reject_once`): the only ones a phone can pick.
    once: Vec<String>,
    /// Those of them that approve.
    allows: Vec<String>,
    /// What it asks for, as its own fields say: never its title or its reason.
    request: crate::mobile::risk::Request,
    /// Claude's tool input, which its yes repeats (`KEPT_INPUT`).
    input: Option<Value>,
}

impl Inner {
    /// The log after stream offset `since`, when that is a line boundary still in the log.
    fn since(&self, since: u64) -> Option<Vec<u8>> {
        let behind = self.seq.checked_sub(since)? as usize;
        if behind > self.log_bytes {
            return None;
        }
        let (mut at, mut taken) = (self.log.len(), 0);
        while taken < behind {
            at = at.checked_sub(1)?;
            taken += self.log[at].len();
        }
        (taken == behind).then(|| self.log.iter().skip(at).flat_map(|l| l.iter().copied()).collect())
    }

    /// The end of the log within the observer caps, behind the latest of each kind of pinned line.
    fn recent(&self) -> Vec<u8> {
        let (mut cut, mut bytes) = (self.log.len(), 0);
        while cut > 0 && self.log.len() - cut < OBSERVER_LINES && (bytes + self.log[cut - 1].len() <= OBSERVER_BYTES || cut == self.log.len()) {
            cut -= 1;
            bytes += self.log[cut].len();
        }
        // The latest of each kind among the lines cut off; trimmed ones are in `pinned`.
        let mut found: Vec<(usize, &Arc<[u8]>)> = Vec::new();
        for line in self.log.iter().take(cut).rev() {
            if let Some(kind) = pinned_kind(line).filter(|k| !found.iter().any(|(f, _)| f == k)) {
                found.push((kind, line));
            }
        }
        let kept: Vec<&Arc<[u8]>> = self.pinned.iter().filter(|(k, _)| !found.iter().any(|(f, _)| f == k)).map(|(_, l)| l).collect();
        let found = found.into_iter().rev().map(|(_, l)| l);
        kept.into_iter().chain(found).chain(self.log.iter().skip(cut)).flat_map(|l| l.iter().copied()).collect()
    }
}

/// `line` without the bytes of the pictures in the person's message, if it is one that has any: a
/// Claude `user` line (the echo of what was sent, or a tool's picture in its result), or an ACP
/// `user_message_chunk` (a loaded conversation). The words stay; each picture keeps its type, with
/// `data` empty and `kelpie_stripped` saying how long it was. Codex logs carry paths, not bytes.
fn without_picture_bytes(line: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(line).ok()?;
    let changed = if v.get("type").and_then(Value::as_str) == Some("user") {
        strip_image_blocks(v.pointer_mut("/message/content")?.as_array_mut()?)
    } else if v.get("method").and_then(Value::as_str) == Some("session/update") && v.pointer("/params/update/sessionUpdate").and_then(Value::as_str) == Some("user_message_chunk") {
        strip_image_data(v.pointer_mut("/params/update/content")?)
    } else {
        false
    };
    changed.then(|| v.to_string())
}

/// Claude's image blocks, also those inside a tool's result.
fn strip_image_blocks(blocks: &mut [Value]) -> bool {
    let mut changed = false;
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("image") => changed |= block.get_mut("source").is_some_and(strip_data),
            Some("tool_result") => changed |= block.get_mut("content").and_then(Value::as_array_mut).is_some_and(|inner| strip_image_blocks(inner)),
            _ => {}
        }
    }
    changed
}

/// ACP's image content, which holds its `data` directly.
fn strip_image_data(content: &mut Value) -> bool {
    content.get("type").and_then(Value::as_str) == Some("image") && strip_data(content)
}

fn strip_data(holder: &mut Value) -> bool {
    let Some(len) = holder.get("data").and_then(Value::as_str).map(str::len) else { return false };
    holder["data"] = json!("");
    holder["kelpie_stripped"] = json!(len);
    true
}

/// Which kind of handshake answer (`PINNED_IDS`) a log entry is, if it is one.
fn pinned_kind(line: &[u8]) -> Option<usize> {
    let head = String::from_utf8_lossy(&line[..line.len().min(256)]);
    PINNED_IDS.iter().position(|id| head.contains(id)).filter(|_| line.len() < 1 << 20)
}

/// What a line written to the agent says about asking before it acts, as (may act without asking, full bypass): `None` for a
/// line that says nothing about it. The chat's launch arguments are read separately (`set_launch_permissions`).
fn permission_skip(dialect: Dialect, v: &Value) -> Option<(bool, bool)> {
    match dialect {
        Dialect::Claude if v.pointer("/request/subtype").and_then(Value::as_str) == Some("set_permission_mode") => {
            let bypass = v.pointer("/request/mode").and_then(Value::as_str) == Some("bypassPermissions");
            Some((bypass, bypass))
        }
        // Never asking is not full bypass while a sandbox holds: that needs the sandbox off too.
        Dialect::Codex if v.get("method").and_then(Value::as_str) == Some("turn/start") => v.pointer("/params/approvalPolicy").map(|p| {
            let never = p.as_str() == Some("never");
            let open = v.pointer("/params/sandboxPolicy/type").and_then(Value::as_str) == Some("dangerFullAccess");
            (never, never && open)
        }),
        Dialect::Acp if v.get("method").and_then(Value::as_str) == Some("session/set_mode") => {
            let mode = v.pointer("/params/modeId").and_then(Value::as_str).unwrap_or_default().to_lowercase();
            let bypass = mode.contains("bypass") || mode.contains("yolo");
            Some((bypass, bypass))
        }
        _ => None,
    }
}

/// What `chat.resolved` calls who gave the answer that counted.
fn kind(by: &By) -> &'static str {
    if by.is_desktop() {
        "desktop"
    } else if *by == By::telegram() {
        "telegram"
    } else if by.is_kelpie() {
        "kelpie"
    } else {
        "phone"
    }
}

/// Keys remembered in the order they came, the oldest forgotten first once there are too many.
struct Recent<V> {
    items: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V: Clone> Recent<V> {
    fn new() -> Self {
        Recent { items: HashMap::new(), order: VecDeque::new() }
    }

    fn get(&self, key: &str) -> Option<V> {
        self.items.get(key).cloned()
    }

    fn insert(&mut self, key: String, value: V) {
        if self.items.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > REQUESTS_MAX {
            if let Some(old) = self.order.pop_front() {
                self.items.remove(&old);
            }
        }
    }

    fn remove(&mut self, key: &str) {
        self.items.remove(key);
    }

    fn clear(&mut self) {
        self.items.clear();
        self.order.clear();
    }
}

/// Why a phone's answer to an agent request was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotAnswered {
    /// The line is not exactly the answer to a request the agent is waiting on.
    NotAnAnswer,
    /// The answer would make a rule that outlasts the request: a phone cannot.
    Lasting,
    /// The request was answered, by this one.
    AlreadyAnswered(Resolution),
}

/// A message put in the queue: what to call it, what became of it (a retry of a message the queue
/// remembers is `dup`), and how many waited ahead of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    pub qid: String,
    pub state: State,
    pub dup: bool,
    pub ahead: usize,
}

/// What a stop did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Nothing was running (or nothing can be addressed yet).
    Nothing,
    Done,
}

/// Why the lines a window built for its message were not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteRefused {
    /// The message is not the one offered to this window (the offer timed out, or it was handled).
    TooLate,
    /// The agent started a turn since the offer: the message waits its turn again.
    Busy,
    /// The chat is being handed to a terminal.
    Switching,
}

pub use queue::{NewEntry as NewMessage, Origin as MessageOrigin, Refused as SendRefused};

/// What clients are told of the queue changes with these: length, paused, held, a turn in flight, the head and whether it waits for a window.
type Shape = (usize, bool, bool, bool, Option<(String, bool)>);

/// A chat log is already on its way to this connection: ask again once it has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

/// A JSON-RPC id as one key: numbers by value (`7` and `7.0` are the same id), strings as they are.
fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(format!("s:{s}")),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9e15).map(|f| f as i64))
            .map(|i| format!("n:{i}")),
        _ => None,
    }
}

/// Whether a JSON-RPC request of the agent is a question to the person: an approval, a question,
/// a permission or an elicitation. Not a request for the client's file system, terminal or tools.
fn asks_the_user(method: &str) -> bool {
    method.contains("requestApproval") || matches!(method, "execCommandApproval" | "applyPatchApproval" | "session/request_permission") || method.ends_with("requestUserInput") || method.contains("elicitation")
}

/// A request the agent makes *to the person*: its key, its id as the agent wrote it, and what it asks.
struct Ask {
    key: String,
    id: Value,
    method: String,
    once: Vec<String>,
    allows: Vec<String>,
    request: crate::mobile::risk::Request,
    input: Option<Value>,
}

/// A tool input kept for an approval the daemon writes itself (`telegram_approval`): Claude's yes repeats it. A bigger one is not kept, and its request is answered elsewhere.
const KEPT_INPUT: usize = 16 * 1024;

/// The request a line makes *to the person*: Claude's `control_request` asking leave to use a tool
/// (or an elicitation), or a JSON-RPC request of the kinds in [`asks_the_user`]. Every other request
/// (hooks, MCP messages, file or terminal access, tool calls) is the client's to answer, never a
/// phone's. The two dialects' ids never meet.
fn ask_of(line: &str) -> Option<Ask> {
    if line.len() > 1 << 20 || !(line.contains("control_request") || line.contains("\"method\"")) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type").and_then(Value::as_str) == Some("control_request") {
        let subtype = v.pointer("/request/subtype").and_then(Value::as_str)?;
        let id = v.get("request_id").filter(|id| id.is_string() && matches!(subtype, "can_use_tool" | "elicitation"))?;
        let request = match v.pointer("/request/tool_name").and_then(Value::as_str) {
            Some(tool) => crate::mobile::risk::from_tool(tool, v.pointer("/request/input").unwrap_or(&Value::Null), None),
            None => Default::default(),
        };
        let input = v.pointer("/request/input").filter(|i| i.is_object() && subtype == "can_use_tool" && i.to_string().len() <= KEPT_INPUT).cloned();
        return Some(Ask { key: format!("control:{}", id.as_str()?), id: id.clone(), method: subtype.to_string(), once: Vec::new(), allows: Vec::new(), request, input });
    }
    let method = v.get("method")?.as_str()?;
    let id = v.get("id")?;
    let of_kinds = |kinds: &[&str]| -> Vec<String> { v.pointer("/params/options").and_then(Value::as_array).map(|options| options.iter().filter(|o| o["kind"].as_str().is_some_and(|k| kinds.contains(&k))).filter_map(|o| o["optionId"].as_str().map(str::to_string)).collect()).unwrap_or_default() };
    let (once, allows) = (of_kinds(&["allow_once", "reject_once"]), of_kinds(&["allow_once"]));
    asks_the_user(method).then(|| id_key(id).map(|k| Ask { key: format!("rpc:{k}"), id: id.clone(), method: method.to_string(), once, allows, request: rpc_request(method, &v["params"]), input: None })).flatten()
}

/// What a JSON-RPC agent's request asks for. Codex names its command (a string or its words) and directory; ACP names a kind of tool with its raw input. A title and a reason are the agent's own
/// words, and stay out of this: a request with nothing else to go by is labelled unknown.
fn rpc_request(method: &str, params: &Value) -> crate::mobile::risk::Request {
    use crate::mobile::risk::{command_text, from_tool, shown_text, Request};
    let cwd = params["cwd"].as_str().map(str::to_string);
    match method {
        "item/commandExecution/requestApproval" | "execCommandApproval" => {
            let command = command_text(&params["command"]);
            Request { tool: Some("exec".into()), shown: shown_text(command.clone().unwrap_or_default()), command, cwd, ..Default::default() }
        }
        "applyPatchApproval" => {
            let paths: Vec<String> = params["fileChanges"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default();
            Request { tool: Some("apply_patch".into()), shown: shown_text(paths.join("\n")), paths, cwd, ..Default::default() }
        }
        "session/request_permission" => {
            let call = &params["toolCall"];
            let kind = call["kind"].as_str().unwrap_or_default();
            let mut request = from_tool(kind, &call["rawInput"], None);
            if request.paths.is_empty() {
                request.paths = call["locations"].as_array().map(|l| l.iter().filter_map(|x| x["path"].as_str().map(str::to_string)).collect()).unwrap_or_default();
            }
            if kind.is_empty() {
                request.tool = None;
            }
            request
        }
        // Nothing here names what would run: `item/fileChange/requestApproval` points at an item in the log, and a grant or a form is not a command.
        _ => Request { shown: shown_text(params.get("permissions").map_or_else(String::new, Value::to_string)), cwd, ..Default::default() },
    }
}

/// Whether an answer says yes. What is not known for a refusal counts as one that does: asking for the passkey once too often beats not asking.
fn answer_approves(allows: &[String], answer: &Value) -> bool {
    let Some(body) = answer.pointer("/response/response").or_else(|| answer.get("result")) else {
        return false;
    };
    if let Some(behavior) = body["behavior"].as_str() {
        return behavior != "deny";
    }
    if let Some(decision) = body["decision"].as_str() {
        return !matches!(decision, "decline" | "cancel" | "denied" | "abort");
    }
    if let Some(action) = body["action"].as_str() {
        return !matches!(action, "decline" | "cancel");
    }
    match body["outcome"]["outcome"].as_str() {
        Some("cancelled") => false,
        Some("selected") => body["outcome"]["optionId"].as_str().is_some_and(|o| allows.iter().any(|a| a == o)),
        _ => true,
    }
}

/// Whether an answer holds for this one request and makes no rule that outlasts it. A phone's approvals are one-shot, so this is
/// a list of what is known to be one-shot for each kind of request (what the app's adapters write), and anything else is the
/// computer's to decide: a new field or a new decision word of an agent is refused until it is known. `once` are the
/// request's own one-time options.
fn answer_is_one_shot(method: &str, once: &[String], answer: &Value) -> bool {
    // An error reply refuses the request as such and grants nothing.
    let Some(body) = answer.pointer("/response/response").or_else(|| answer.get("result")) else {
        return answer.get("error").is_some() || answer.pointer("/response/error").is_some();
    };
    let only = |keys: &[&str]| body.as_object().is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())));
    let word = |key: &str, words: &[&str]| body.get(key).and_then(Value::as_str).is_some_and(|w| words.contains(&w));
    let decided = |words: &[&str]| only(&["decision"]) && word("decision", words);
    const CODEX: &[&str] = &["accept", "decline", "cancel"];
    match method {
        "can_use_tool" => only(&["behavior", "updatedInput", "message"]) && word("behavior", &["allow", "deny"]),
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => decided(CODEX),
        "execCommandApproval" | "applyPatchApproval" => decided(&["approved", "denied", "abort"]),
        // Its own answer says how long it holds; only this turn is one-shot.
        "item/permissions/requestApproval" => decided(CODEX) || (only(&["permissions", "scope"]) && word("scope", &["turn"])),
        "session/request_permission" => {
            let outcome = &body["outcome"];
            let keys = |keys: &[&str]| outcome.as_object().is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())));
            only(&["outcome"])
                && match outcome["outcome"].as_str() {
                    Some("cancelled") => keys(&["outcome"]),
                    Some("selected") => keys(&["outcome", "optionId"]) && outcome["optionId"].as_str().is_some_and(|o| once.iter().any(|x| x == o)),
                    _ => false,
                }
        }
        m if m.ends_with("requestUserInput") => only(&["answers"]),
        m if m.contains("elicitation") => only(&["action", "content"]) && word("action", &["accept", "decline", "cancel"]),
        _ => false,
    }
}

#[cfg(test)]
fn request_key(line: &str) -> Option<String> {
    ask_of(line).map(|a| a.key)
}

/// The request a line written to the agent's stdin answers, if it looks like an answer to one
/// (used to let the first answer win, from wherever it comes; not to decide what may be written):
/// its key, the id as written, and the line parsed.
fn answered_key(line: &[u8]) -> Option<(String, Value, Value)> {
    if line.len() > 1 << 20 {
        return None;
    }
    let v: Value = serde_json::from_slice(line).ok()?;
    if v.get("type").and_then(Value::as_str) == Some("control_response") {
        let id = v.pointer("/response/request_id").filter(|id| id.is_string())?.clone();
        return Some((format!("control:{}", id.as_str()?), id, v));
    }
    // A response has an id and a result or error, and no method (a request does).
    let id = v.get("id")?.clone();
    if v.get("method").is_some() || (v.get("result").is_none() && v.get("error").is_none()) {
        return None;
    }
    let key = format!("rpc:{}", id_key(&id)?);
    Some((key, id, v))
}

/// What the log keeps of an answer: the verdict and what the person said, never the tool input it
/// echoes (`updatedInput` can hold whole files). Claude: `behavior`, `message`, a question's `answers`,
/// `lasting` (it also changes permissions) and the `mode` it sets. JSON-RPC (Codex, ACP): `result`, or that it failed.
fn answer_record(line: &Value) -> Value {
    if line.get("type").and_then(Value::as_str) != Some("control_response") {
        return line.get("result").map_or_else(|| json!({"error": true}), |result| json!({"result": result}));
    }
    if line.pointer("/response/subtype").and_then(Value::as_str) != Some("success") {
        return json!({"error": true});
    }
    let r = &line["response"]["response"];
    let permissions = r.get("updatedPermissions").filter(|p| !p.is_null());
    let mut record = json!({"lasting": permissions.is_some()});
    for key in ["behavior", "message"] {
        if let Some(text) = r.get(key).filter(|v| v.is_string()) {
            record[key] = text.clone();
        }
    }
    // Only a question's, which echoes its `questions`: another tool can have an input of that name.
    let input = r.get("updatedInput").filter(|i| i.get("questions").is_some_and(Value::is_array));
    if let Some(answers) = input.and_then(|i| i.get("answers")).filter(|a| a.is_object()) {
        record["answers"] = answers.clone();
    }
    let set_mode = permissions.and_then(Value::as_array).and_then(|list| list.iter().find(|p| p["type"] == "setMode"));
    if let Some(mode) = set_mode.and_then(|p| p.get("mode")).filter(|m| m.is_string()) {
        record["mode"] = mode.clone();
    }
    record
}

/// `record` without what the person wrote.
fn verdict_of(record: &Value) -> Value {
    let keep = |from: &Value, keys: &[&str]| -> Value { keys.iter().filter_map(|k| from.get(*k).map(|v| (k.to_string(), v.clone()))).collect() };
    match record.get("result") {
        Some(result) => json!({"result": keep(result, &["decision", "outcome", "action"])}),
        None => keep(record, &["behavior", "lasting", "mode", "error"]),
    }
}

/// The log line for the answer that counted, at most `ANSWER_LINE_MAX` long. None for what is nobody's
/// answer (ACP's `cancelled`, which a stop sends) and for what would not fit even as a verdict.
fn answer_line(request_id: &Value, line: &Value, who: &Resolution) -> Option<String> {
    if line.pointer("/result/outcome/outcome").and_then(Value::as_str) == Some("cancelled") {
        return None;
    }
    let entry = |answer: &Value| json!({"type": "kelpie_answer", "request_id": request_id, "by": kind(&who.by), "answered_by": who.by.name, "at": who.at, "answer": answer}).to_string();
    let record = answer_record(line);
    let full = entry(&record);
    if full.len() <= ANSWER_LINE_MAX {
        return Some(full);
    }
    Some(entry(&verdict_of(&record))).filter(|l| l.len() <= ANSWER_LINE_MAX)
}

/// `line` if it is exactly the answer to request `request_id` in the agent's own dialect and
/// nothing else: for Claude a `control_response` carrying that `request_id`, for JSON-RPC agents
/// (Codex, ACP) a response with that id. Any other key, or a line that is also something else (a
/// request, a user message), is refused. The value is returned parsed: what is written is
/// re-serialized from it, never the phone's text.
fn exact_answer(line: &str, request_id: &Value) -> Option<(String, Value)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let only = |o: &serde_json::Map<String, Value>, allowed: &[&str]| o.keys().all(|k| allowed.contains(&k.as_str()));
    let o = v.as_object()?;
    if o.contains_key("type") {
        let r = o.get("response")?.as_object()?;
        let id = r.get("request_id")?.as_str()?;
        let ok = o.get("type")?.as_str()? == "control_response"
            && only(o, &["type", "response"])
            && only(r, &["subtype", "request_id", "response", "error"])
            && matches!(r.get("subtype").and_then(Value::as_str), Some("success" | "error"))
            && request_id.as_str() == Some(id);
        return ok.then(|| (format!("control:{id}"), v.clone()));
    }
    let id = o.get("id")?;
    let ok = only(o, &["jsonrpc", "id", "result", "error"])
        && o.get("jsonrpc").is_none_or(|j| j.as_str() == Some("2.0"))
        && o.contains_key("result") != o.contains_key("error")
        && id_key(id).is_some()
        && id_key(id) == id_key(request_id);
    ok.then(|| (format!("rpc:{}", id_key(id).unwrap_or_default()), v.clone()))
}

pub struct ChatSession {
    pub handle: u32,
    pub spec: Mutex<SessionSpec>,
    inner: Mutex<Inner>,
}

impl ChatSession {
    pub fn new(handle: u32, spec: SessionSpec) -> Arc<ChatSession> {
        let kind = spec.kind.clone();
        Arc::new(ChatSession {
            handle,
            spec: Mutex::new(spec),
            inner: Mutex::new(Inner {
                pinned: Vec::new(),
                pinned_bytes: 0,
                log: VecDeque::new(),
                log_bytes: 0,
                seq: 0,
                subs: Vec::new(),
                stdin: None,
                tree: None,
                pid: None,
                pid_start: None,
                alive: false,
                exit_code: None,
                activity: Activity { alive: false, ..Default::default() },
                focused: false,
                unread: false,
                last_status: Status::Exited,
                stopped: false,
                last_broadcast: None,
                working_since: None,
                last_activity: 0,
                broadcast_activity: 0,
                title: None,
                waiting_since: None,
                interrupted: false,
                last_stamp: 0,
                answered: Recent::new(),
                pending: Recent::new(),
                dialect: Dialect::of(&kind),
                conv: Conversation::default(),
                q: Queue::new(),
                built: 0,
                perm_skip: false,
                perm_bypass: false,
                acp_mcp: None,
                turn_count: 0,
                steers: steers::Steers::default(),
                stop_asked: false,
                run: 0,
                claude_session: None,
                limit_seen: None,
                limit_rejected_until: None,
                limit_new: None,
            }),
        })
    }

    /// The agent says something, as if it came on stdout.
    #[cfg(test)]
    pub(crate) fn ingest_for_test(&self, line: String) {
        self.ingest_line(line);
    }

    /// A running agent with no process: what is written to it shows up on the receiver.
    #[cfg(test)]
    pub(crate) fn live_for_test(&self) -> tokio::sync::mpsc::UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut g = self.inner.lock();
        g.stdin = Some(tx);
        g.alive = true;
        g.activity.alive = true;
        rx
    }

    /// `env`: extra variables of the process (`KELPIE_CLI`), set before the spec's own.
    pub fn spawn(self: &Arc<Self>, argv: &[String], env: &[(String, String)]) -> Result<()> {
        let spec = self.spec.lock().clone();
        let mut cmd = tokio::process::Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false)
            .env("KELPIE_SESSION_ID", &spec.id)
            .env(kelpie_proto::SESSION_TOKEN_ENV, crate::auth::session_token(&spec.id))
            .env(kelpie_proto::SESSION_ENDPOINT_ENV, kelpie_proto::endpoint_key(&kelpie_proto::endpoint()));
        if let Some(dispatch) = &spec.dispatch_id {
            cmd.env("KELPIE_DISPATCH_ID", dispatch);
        }
        if std::path::Path::new(&spec.cwd).is_dir() {
            cmd.current_dir(&spec.cwd);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        for (k, v) in spec.env.iter().filter(|(k, _)| !crate::session::is_injected_env(k)) {
            cmd.env(k, v);
        }
        cmd.no_window(); // CREATE_NO_WINDOW
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().with_context(|| format!("spawn {argv:?}"))?;
        let pid = child.id();
        let pid_start = pid.and_then(crate::procs::start_time_of);
        let tree = pid.and_then(|p| ProcTree::adopt(p, None, None).ok()).map(Arc::new);
        let mut stdin = child.stdin.take().context("stdin")?;
        let stdout = child.stdout.take().context("stdout")?;
        let stderr = child.stderr.take().context("stderr")?;
        let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        {
            let mut g = self.inner.lock();
            g.stdin = Some(in_tx);
            g.tree = tree;
            g.pid = pid;
            g.pid_start = pid_start;
            g.alive = true;
            g.exit_code = None;
            g.stopped = false;
            g.interrupted = false;
            g.activity = Activity { alive: true, ..Default::default() };
            g.last_status = Status::Idle;
            // A new process numbers its requests afresh.
            g.answered.clear();
            g.pending.clear();
            g.conv = Conversation::default();
            g.q.flight = None;
            g.steers.clear();
            g.stop_asked = false;
            g.run += 1;
            g.claude_session = None;
            g.limit_seen = None;
            g.limit_rejected_until = None;
            g.limit_new = None;
        }
        tokio::spawn(async move {
            while let Some(bytes) = in_rx.recv().await {
                if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let me = Arc::clone(self);
        tokio::spawn(async move {
            // `read_until` rather than `lines()`: one invalid UTF-8 byte must not end the relay.
            let mut reader = BufReader::with_capacity(256 * 1024, stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => me.ingest_line(String::from_utf8_lossy(&buf).trim_end().to_string()),
                }
            }
        });
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                me.ingest_line(json!({"type": "kelpie_stderr", "text": line}).to_string());
            }
        });
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let code = child.wait().await.ok().and_then(|s| s.code()).unwrap_or(-1);
            {
                let mut g = me.inner.lock();
                g.alive = false;
                g.stdin = None;
                g.tree = None;
                g.exit_code = Some(code);
                g.activity.alive = false;
                // Nothing can take the waiting messages now: they are reported, not kept.
                me.end_queue(&mut g, "exited");
            }
            me.ingest_line(json!({"type": "kelpie_exit", "code": code}).to_string());
        });
        Ok(())
    }

    fn ingest_line(&self, mut line: String) {
        if line.trim().is_empty() {
            return;
        }
        if line.len() > PICTURE_LINE_MAX {
            if let Some(lighter) = without_picture_bytes(&line) {
                line = lighter;
            }
        }
        if line.len() > MAX_LINE {
            // Keep frames bounded; the agent's line is replaced by a notice.
            line = json!({"type": "kelpie_stderr", "text": format!("[dropped a {} byte line]", line.len())}).to_string();
        }
        let now = Instant::now();
        let mut derived = classify(&line);
        let title = conversation_title(&line);
        let run_model = claude_run_model(&line);
        let ask = ask_of(&line);
        let echo = steers::echo_text(&line);
        let run_start = steers::starts_run(&line);
        let chat_kind = self.spec.lock().kind.clone();
        let remote = self.spec.lock().remote.is_some();
        let mut g = self.inner.lock();
        if g.dialect == Dialect::Claude {
            if let Some(id) = init_session(&line) {
                g.claude_session = Some(id.clone());
                let mut spec = self.spec.lock();
                if spec.agent_session_id.as_deref().is_none_or(|cur| cur.is_empty() || cur == "latest") {
                    spec.agent_session_id = Some(id);
                }
            }
            match limit_line(&line) {
                Some(LimitLine::Stopped { session, reset_at }) => {
                    if session.is_some() {
                        g.claude_session = session;
                    }
                    // Another computer's agent prints that computer's clock, which this one cannot read.
                    g.limit_seen = Some(reset_at.filter(|_| !remote));
                }
                Some(LimitLine::Event(until)) => g.limit_rejected_until = until,
                None => {}
            }
        } else if let Some(LimitLine::Stopped { reset_at, .. }) = jsonrpc_limit_line(&chat_kind, &line) {
            g.limit_seen = Some(reset_at.filter(|_| !remote));
        }
        let before = Self::shape(&g);
        // A run the person stopped ends in `error_during_execution`: that is the stop, not a failure.
        let mut failed_turn = derived == Some(Status::Idle) && turn_failed(&line) && !(g.stop_asked && stop_result(&line));
        if g.dialect == Dialect::Claude {
            if let Some(text) = &echo {
                g.steers.echoed(text);
            }
            if run_start || matches!(derived, Some(Status::Working | Status::Waiting)) {
                g.steers.went_on();
            }
            // A stop is over with the run it stopped (its `result`); one written as a run starts is that run's, so `system/init`
            // does not end it.
            if derived == Some(Status::Idle) {
                g.stop_asked = false;
            }
            // Claude goes on at once with what it was told during the run and has not read: the turn is not over, and the stop
            // (if that ended the run) is done.
            if derived == Some(Status::Idle) && g.steers.result(now, failed_turn) {
                derived = Some(Status::Working);
                failed_turn = false;
                g.q.stopped_at = None;
            }
        }
        self.note_agent_line(&mut g, &line, derived);
        if title.is_some() {
            g.title = title;
        }
        // The next broadcast (`tick` compares the whole info) carries it to the sidebar and the phones.
        if let Some(model) = run_model.filter(|_| g.dialect == Dialect::Claude) {
            let mut spec = self.spec.lock();
            if spec.model.as_deref() != Some(model.as_str()) {
                spec.model = Some(model);
            }
        }
        let asked = ask.as_ref().map(|a| a.key.clone());
        if let Some(Ask { key, id, method, once, allows, request, input }) = ask {
            g.pending.insert(key, Pending { id, method, once, allows, request, input });
        }
        self.append(&mut g, line);
        // Behind the line it is about, for the phones watching. With none, nothing is worked out.
        if let Some(pending) = asked.and_then(|k| g.pending.get(&k)) {
            self.tell_request(&mut g, &pending);
        }
        g.activity.on_output(now);
        g.last_activity = crate::session::now_millis();
        if let Some(status) = derived {
            g.activity.on_hook(status, failed_turn, now);
            if status == Status::Idle {
                Self::note_limit(&mut g, failed_turn);
            }
        }
        // The line may have ended the turn the next message waits for.
        let dropped = self.pump(&mut g, now);
        self.announce_if(&mut g, before, &dropped);
    }

    fn conversation_id(g: &Inner) -> Option<String> {
        match g.dialect {
            Dialect::Claude => g.claude_session.clone(),
            Dialect::Codex => g.conv.thread.clone(),
            Dialect::Acp => g.conv.session.clone(),
        }
    }

    /// A turn ended: if it failed after the usage-limit message, the chat is stopped by the limit, and the daemon is told once.
    fn note_limit(g: &mut Inner, failed_turn: bool) {
        let Some(said) = g.limit_seen.take() else { return };
        if !failed_turn {
            return;
        }
        // The exact time of the event that refused the request (it may come before or after the words), while it is still
        // ahead; else what the words say.
        let now = crate::session::now_millis();
        let reset_at = g.limit_rejected_until.filter(|t| *t > now).or(said);
        g.activity.on_limit();
        if g.activity.limited {
            g.limit_new = Some(ChatLimit { run: g.run, conversation: Self::conversation_id(g), turn: g.turn_count, reset_at });
        }
    }

    /// A message went to the agent: whatever limit stopped the last turn is the person's to handle now.
    fn limit_over(g: &mut Inner) {
        g.activity.limited = false;
        g.limit_seen = None;
        g.limit_new = None;
    }

    /// What a "continue" timer set now must still find, while the usage limit stops the chat.
    pub fn limited_now(&self) -> Option<ChatLimit> {
        let g = self.inner.lock();
        let limited = g.alive && g.activity.failed && g.activity.limited;
        limited.then(|| ChatLimit { run: g.run, conversation: Self::conversation_id(&g), turn: g.turn_count, reset_at: None })
    }

    /// The turn that just ended on the usage limit, once (see [`ChatLimit`]).
    pub fn take_limit(&self) -> Option<ChatLimit> {
        self.inner.lock().limit_new.take()
    }

    /// Sends `text` as a message for a timer that waits out the usage limit: only into the same run of the process and the same
    /// conversation that the limit stopped, while that is still so and nothing was sent or queued since. It goes through the
    /// queue like any message. Checked and queued under one lock.
    pub fn continue_if_limited(&self, limit: &ChatLimit, text: &str) -> Result<(), crate::session::Refused> {
        use crate::session::Refused as R;
        let now = Instant::now();
        let mut g = self.inner.lock();
        if !g.alive || g.stdin.is_none() {
            return Err(R::Exited);
        }
        if g.run != limit.run {
            return Err(R::Restarted);
        }
        if Self::conversation_id(&g) != limit.conversation {
            return Err(R::Conversation);
        }
        if g.turn_count != limit.turn || !g.q.items.is_empty() || g.q.paused || g.q.held {
            return Err(R::InputSince);
        }
        if !(g.activity.failed && g.activity.limited) || g.q.flight.is_some() || !Self::idle(&g, now) {
            return Err(R::NotLimited);
        }
        let before = Self::shape(&g);
        let new = NewEntry { cid: format!("kelpie-continue-{}-{}", limit.run, limit.turn), by: By::kelpie(), text: text.into(), images: Vec::new(), origin: Origin::Kelpie };
        g.q.push(new, now, crate::session::now_millis()).map_err(|_| R::InputSince)?;
        let dropped = self.pump(&mut g, now);
        self.announce_if(&mut g, before, &dropped);
        Ok(())
    }

    /// Adds a line to the log and sends it to everyone attached.
    fn append(&self, g: &mut Inner, mut line: String) {
        line.push('\n');
        // The agents' lines carry no time: a `kelpie_time` line ahead of the first one of each
        // second lets a replayed transcript show when every message came.
        let wall = crate::session::now_millis();
        if wall >= g.last_stamp + 1000 {
            g.last_stamp = wall;
            line.insert_str(0, &format!("{}\n", json!({"type": "kelpie_time", "at": wall})));
        }
        let bytes: Arc<[u8]> = Arc::from(line.into_bytes());
        g.seq += bytes.len() as u64;
        g.log_bytes += bytes.len();
        g.log.push_back(bytes.clone());
        while g.log.len() > LOG_MAX_LINES || g.log_bytes + g.pinned_bytes > LOG_MAX_BYTES {
            let Some(old) = g.log.pop_front() else { break };
            g.log_bytes -= old.len();
            let Some(kind) = pinned_kind(&old) else { continue };
            // A newer answer of the same kind (a new thread, a later command list) replaces it.
            if let Some(i) = g.pinned.iter().position(|(k, _)| *k == kind) {
                let (_, prev) = g.pinned.remove(i);
                g.pinned_bytes -= prev.len();
            }
            g.pinned_bytes += old.len();
            g.pinned.push((kind, old));
        }
        if g.subs.is_empty() {
            return;
        }
        let handle = self.handle;
        let frame: Arc<[u8]> = Frame::Output { handle, seq: g.seq, data: bytes.to_vec() }.encode().into();
        let len = frame.len();
        g.subs.retain_mut(|s| {
            if s.stalled {
                return true;
            }
            if s.credit.load(Ordering::Relaxed) + len > SUB_BUDGET {
                s.stalled = true;
                return s.tx.send(json_out(&json!({"event": "session.resync", "params": {"handle": handle}}))).is_ok();
            }
            s.credit.fetch_add(len, Ordering::Relaxed);
            s.tx.send(Outgoing { data: frame.clone(), credit: Some(s.credit.clone()) }).is_ok()
        });
    }

    // ---------- the turn queue ----------

    /// Whether the agent is between turns. Only what the agent's own lines said counts (`classify`):
    /// before its first turn nothing was said, and it is idle; output alone, which a fresh agent prints
    /// for its handshake, is not work.
    ///
    /// A way out of a stuck "working": a turn that nobody started (nothing in flight: the queue and every raw turn line set one)
    /// and that has printed nothing for `STALE_WORKING` is over as far as the queue goes (a late chunk after a result leaves the
    /// last classified line a `Working` one). A real turn is always in flight, so a long silent one is never mistaken for it, and
    /// a question for the person (`Waiting`) never counts as idle.
    ///
    /// A stop: until the stopped turn ends (its `Idle` line) nothing counts as idle, so no message goes into a turn that is
    /// still stopping (Codex answers a `turn/start` during a turn with an error). A stopped turn that printed nothing at all for
    /// `STOP_GRACE` is let go of by `tick` (`released`), for the queue only, until the agent's next classified line.
    fn idle(g: &Inner, now: Instant) -> bool {
        if g.q.stopped_at.is_some() {
            return false;
        }
        if g.q.released {
            return true;
        }
        match g.activity.hook {
            None => true,
            Some((Status::Working, _)) if g.q.flight.is_none() && g.activity.last_output.is_none_or(|o| now.duration_since(o) > queue::STALE_WORKING) => true,
            _ => g.activity.status(now) == Status::Idle,
        }
    }

    /// What a client is told of the queue changes with these.
    fn shape(g: &Inner) -> Shape {
        (g.q.items.len(), g.q.paused, g.q.held, g.q.flight.is_some(), g.q.items.front().map(|e| (e.qid.clone(), e.waiting_window)))
    }

    fn announce_if(&self, g: &mut Inner, before: Shape, dropped: &[Dropped]) {
        if Self::shape(g) != before || !dropped.is_empty() {
            self.announce(g, dropped);
        }
    }

    /// Tells everyone attached how the queue stands (`chat.queue`). `dropped` lists what left it
    /// without being sent.
    fn announce(&self, g: &mut Inner, dropped: &[Dropped]) {
        if g.subs.is_empty() {
            return;
        }
        let id = self.spec.lock().id.clone();
        let event = json_out(&json!({"event": "chat.queue", "params": g.q.view(self.handle, &id, dropped)}));
        g.subs.retain(|s| s.tx.send(Outgoing { data: event.data.clone(), credit: None }).is_ok());
    }

    /// What the agent's output says about the queue: its turn ended (an `Idle` line, or an error
    /// answer to the request that started it), the conversation it is in, and a request of the
    /// client that nobody is attached to answer.
    fn note_agent_line(&self, g: &mut Inner, line: &str, derived: Option<Status>) {
        if let Some(flight) = g.q.flight.as_mut() {
            flight.output = true;
        }
        if derived.is_some() {
            // The agent speaks for itself again: the queue's own "idle after a silent stop" is over.
            g.q.released = false;
        }
        if derived == Some(Status::Idle) {
            g.q.flight = None;
            // The stopped turn ended.
            g.q.stopped_at = None;
        }
        let dialect = g.dialect;
        let conversation = match dialect {
            Dialect::Claude => false,
            Dialect::Codex => line.contains("kelpie-thread") || line.contains("thread/started") || line.contains("turn/started") || line.contains("turn/completed"),
            Dialect::Acp => line.contains("kelpie-session"),
        };
        let may_end = g.q.flight.as_ref().is_some_and(|f| f.req.is_some()) && line.contains("\"error\"");
        // ACP agents ask the client for files and terminals; with no window attached nobody would
        // answer, and a turn waiting on it would hang.
        let unattended = dialect == Dialect::Acp && line.contains("\"method\"") && line.contains("\"id\"") && !g.subs.iter().any(|s| !s.observer);
        if !(conversation || may_end || unattended) {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { return };
        if conversation {
            g.conv.learn_agent_line(dialect, &v);
            let learned = match dialect {
                Dialect::Codex => g.conv.thread.clone(),
                Dialect::Acp => g.conv.session.clone(),
                Dialect::Claude => None,
            };
            if let Some(id) = learned.filter(|s| !s.is_empty()) {
                let mut spec = self.spec.lock();
                if spec.agent_session_id.as_deref().is_none_or(|cur| cur.is_empty() || cur == "latest") {
                    spec.agent_session_id = Some(id);
                }
            }
        }
        if may_end && v.get("method").is_none() && v.get("error").is_some() {
            let id = v.get("id").and_then(id_key);
            if id.is_some() && g.q.flight.as_ref().is_some_and(|f| f.req == id) {
                g.q.flight = None;
            }
        }
        if unattended {
            if let (Some(id), Some(method)) = (v.get("id"), v.get("method").and_then(Value::as_str)) {
                if !asks_the_user(method) {
                    let refusal = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("Kelpie does not implement {method}")}});
                    if let Some(stdin) = &g.stdin {
                        let _ = stdin.send(format!("{refusal}\n").into_bytes());
                    }
                }
            }
        }
    }

    /// What lines written to the agent's stdin mean for the queue: a turn line starts a turn nobody
    /// asked the queue about (an older app, an adapter's own queue, a steer), an interrupt makes a
    /// waiting queue wait, and a request that opens another conversation makes the old id wrong.
    /// Lines are observed, never blocked.
    fn observe_written(&self, g: &mut Inner, bytes: &[u8], now: Instant) {
        for line in bytes.split(|b| *b == b'\n') {
            let head = &line[..line.len().min(300)];
            let head = String::from_utf8_lossy(head);
            if !["user", "interrupt", "/start", "/resume", "/prompt", "/cancel", "session/", "thread/", "set_permission_mode", "approvalPolicy"].iter().any(|m| head.contains(m)) {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
            let dialect = g.dialect;
            g.conv.learn_written(dialect, &v);
            if let Some((skips, bypass)) = permission_skip(dialect, &v) {
                g.perm_skip = skips;
                g.perm_bypass = bypass;
            }
            match turns::written(dialect, &v) {
                Written::Turn { req } => {
                    g.turn_count += 1;
                    Self::limit_over(g);
                    // Somebody else's message (the queue's own are committed elsewhere): the user is talking to it again.
                    g.q.mail_hold = false;
                    if g.q.flight.is_none() {
                        g.q.flight = Some(InFlight { qid: None, req, since: now, output: false });
                        g.steers.started(&v);
                        g.stop_asked = false;
                    } else if dialect == Dialect::Claude {
                        // Said during the running turn: Claude reads it at its next step, or runs it right after the turn's result.
                        g.steers.written(&v);
                    }
                }
                Written::Interrupt => {
                    // A turn that runs is now stopping; an interrupt with nothing running stops nothing.
                    if g.q.flight.is_some() || !Self::idle(g, now) {
                        g.q.stopped_at = Some(now);
                        g.q.released = false;
                        g.stop_asked = true;
                    }
                    g.q.interrupted(now);
                }
                Written::Other => {}
            }
        }
    }

    /// Writes the head of the queue when the agent can take it, or offers it to the window that
    /// queued it. The gate: alive, not held or paused, no turn running, the agent idle, and (Codex,
    /// ACP) the conversation known. Returns the messages given up on.
    fn pump(&self, g: &mut Inner, now: Instant) -> Vec<Dropped> {
        let mut dropped = Vec::new();
        loop {
            if !g.alive || g.stdin.is_none() || g.q.held || g.q.paused || g.q.flight.is_some() {
                break;
            }
            if !Self::idle(g, now) || !g.conv.ready(g.dialect) {
                break;
            }
            let Some(head) = g.q.items.front() else { break };
            let (origin, offered, declined, qid, cid) = (head.origin.clone(), head.offered, head.declined, head.qid.clone(), head.cid.clone());
            match origin {
                Origin::Phone | Origin::Kelpie => {
                    if !self.write_plain(g, now) {
                        break;
                    }
                }
                Origin::Desktop { client, rich } => {
                    let (orphaned, plain, retry_at, first) = {
                        let h = &g.q.items[0];
                        (h.orphaned, !rich && turns::plain(&h.text), h.retry_at.filter(|t| now < *t), h.first_offer)
                    };
                    let attached = g.subs.iter().any(|s| s.client == client && !s.observer);
                    let waited_long = first.is_some_and(|f| now.duration_since(f) > queue::OFFER_TIMEOUT);
                    if !orphaned && attached && !declined {
                        match offered {
                            Some(at) if now.duration_since(at) <= queue::OFFER_TIMEOUT => break,
                            Some(at) => {
                                // No answer. Plain text is built by the daemon below; the rest is asked again later.
                                g.q.items[0].offered = None;
                                if !plain {
                                    let h = &mut g.q.items[0];
                                    h.waiting_window = true;
                                    h.retry_at = Some(at + queue::REOFFER_EVERY);
                                    break;
                                }
                            }
                            None if retry_at.is_some() => {
                                // "Not now" (replaying, loading): asked again soon; plain text does not wait for ever.
                                if !plain || !waited_long {
                                    break;
                                }
                            }
                            None => {
                                let offer = json_out(&json!({"event": "chat.turn_ready", "params": {"handle": self.handle, "qid": qid, "cid": cid}}));
                                let sent = g.subs.iter().find(|s| s.client == client && !s.observer).is_some_and(|s| s.tx.send(offer).is_ok());
                                if sent {
                                    let h = &mut g.q.items[0];
                                    h.offered = Some(now);
                                    h.first_offer.get_or_insert(now);
                                    h.waiting_window = false;
                                    break;
                                }
                            }
                        }
                    }
                    // Its builder is gone, said it does not have it, or took too long. Plain text the daemon can write. Anything
                    // else needs the window: while the window's connection lives (and it has not said it does not have the
                    // message) it stays at the head, where everyone sees it and anyone can cancel it; once the connection is
                    // gone, or the window declined it, it is reported as not sent (in the log too, so the note is there for
                    // whoever looks next).
                    if plain {
                        if !self.write_plain(g, now) {
                            break;
                        }
                    } else if orphaned || declined {
                        let entry = g.q.items.pop_front().expect("the head");
                        g.q.mark(&entry, State::Dropped, now);
                        dropped.push(self.unsent(g, entry, if orphaned { "needs_window" } else { "declined" }, None));
                    } else {
                        let h = &mut g.q.items[0];
                        h.offered = None;
                        h.waiting_window = true;
                        break;
                    }
                }
            }
        }
        dropped
    }

    /// Writes the head of the queue as the turn the daemon builds from its text; false (and it stays
    /// where it is) when the line cannot be built because the conversation is not known.
    fn write_plain(&self, g: &mut Inner, now: Instant) -> bool {
        g.built += 1;
        let Some(text) = g.q.items.front().map(|e| e.text.clone()) else { return false };
        let Some(line) = turns::user_turn(g.dialect, &g.conv, &text, g.built, crate::session::now_millis()) else { return false };
        let entry = g.q.items.pop_front().expect("the head");
        self.commit_turn(g, entry, vec![line], true, now);
        true
    }

    /// A message that left the queue unsent, noted in the log (`kelpie_unsent`) so a window that was not attached when it went
    /// still sees why when it comes back. Returns what the live event lists.
    fn unsent(&self, g: &mut Inner, entry: Entry, reason: &'static str, cancelled_by: Option<By>) -> Dropped {
        let mut unsent = json!({
            "type": "kelpie_unsent", "qid": entry.qid, "cid": entry.cid, "by": kind(&entry.by), "name": entry.by.name,
            "text": queue::clip(&entry.text, SENT_TEXT_MAX), "images": entry.images, "reason": reason,
        });
        if let Some(c) = &cancelled_by {
            unsent["cancelled_by"] = json!({"id": c.id, "name": c.name});
        }
        self.append(g, unsent.to_string());
        Dropped { qid: entry.qid, cid: entry.cid, by: entry.by, text: entry.text, images: entry.images, reason, cancelled_by }
    }

    /// Logs a message (`kelpie_sent`, ahead of the write, so the log shows it whoever built the
    /// line and whether or not the agent echoes it), writes its lines and notes the turn it starts.
    fn commit_turn(&self, g: &mut Inner, entry: Entry, lines: Vec<String>, turn: bool, now: Instant) {
        let dialect = g.dialect;
        let lines: Vec<&str> = lines.iter().map(|l| l.trim_end_matches('\n')).collect();
        let (mut req, mut turn_line) = (None, false);
        for line in &lines {
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                g.conv.learn_written(dialect, &v);
                if let Some((skips, bypass)) = permission_skip(dialect, &v) {
                    g.perm_skip = skips;
                    g.perm_bypass = bypass;
                }
                if let Written::Turn { req: r } = turns::written(dialect, &v) {
                    if !turn_line {
                        g.steers.started(&v);
                        g.stop_asked = false;
                    }
                    turn_line = true;
                    req = req.or(r);
                }
            }
        }
        // A message that starts a turn is logged ahead of the write, so the log shows it whoever built the
        // line and whether or not the agent echoes it. A command the window runs itself is not a message.
        if turn || turn_line {
            g.turn_count += 1;
            Self::limit_over(g);
            let sent = json!({
                "type": "kelpie_sent", "qid": entry.qid, "cid": entry.cid, "by": kind(&entry.by), "name": entry.by.name,
                "text": queue::clip(&entry.text, SENT_TEXT_MAX), "images": entry.images,
            });
            self.append(g, sent.to_string());
        }
        if let Some(stdin) = &g.stdin {
            for line in &lines {
                let _ = stdin.send(Self::for_agent(g.acp_mcp.as_ref(), format!("{line}\n").as_bytes()));
            }
        }
        g.activity.last_input = Some(now);
        g.last_activity = crate::session::now_millis();
        if turn || turn_line {
            g.q.flight = Some(InFlight { qid: Some(entry.qid.clone()), req, since: now, output: false });
        }
        g.q.mark(&entry, State::Sent, now);
    }

    /// The queue is over (the process ended, or stdin was closed for a hand-off): what waits is
    /// reported as not sent.
    fn end_queue(&self, g: &mut Inner, reason: &'static str) {
        let dropped = g.q.drop_all(reason, Instant::now());
        g.q.flight = None;
        g.q.paused = false;
        self.announce(g, &dropped);
    }

    /// Adds a message to the queue (the desktop's `chat.send`, a phone's `chat_send`). A retry of
    /// a message the queue remembers makes no second entry: it learns what became of the first.
    pub fn enqueue(&self, new: NewEntry) -> Result<Queued, Refused> {
        self.enqueue_if(new, &|| true)
    }

    /// `enqueue`, if `allowed` still says yes once the queue is locked: a device revoked between its permission check and its
    /// message cannot leave one behind (a revoke drops what a device has queued after it has taken the permission away).
    pub fn enqueue_if(&self, new: NewEntry, allowed: &dyn Fn() -> bool) -> Result<Queued, Refused> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        if let Some((qid, state)) = g.q.lookup(&new.by.id, &new.cid, now) {
            return Ok(Queued { qid, state, dup: true, ahead: 0 });
        }
        if !allowed() {
            return Err(Refused::ReadOnly);
        }
        // Nothing to write to: the process is gone, or stdin was closed for a hand-off that then failed.
        if !g.alive || g.stdin.is_none() {
            return Err(Refused::Exited);
        }
        if new.origin == Origin::Phone && turns::needs_desktop(g.dialect, &new.text) {
            return Err(Refused::NeedsDesktop);
        }
        let (device, cid) = (new.by.id.clone(), new.cid.clone());
        // Mail from a session waits while the user holds the queue (a Stop, even with nothing queued); a person's message ends
        // that wait. One piece of mail at a time: more would only fill the queue the user types into.
        let mail = new.origin == Origin::Kelpie;
        if mail && (g.q.paused || g.q.mail_hold) {
            return Err(Refused::Paused);
        }
        if mail && g.q.items.iter().any(|e| e.origin == Origin::Kelpie) {
            return Err(Refused::QueueFull);
        }
        let (qid, ahead) = g.q.push(new, now, crate::session::now_millis())?;
        // A new message ends the wait a stop asked for, and goes before any mail that was waiting.
        if !mail {
            g.q.paused = false;
            g.q.mail_hold = false;
            g.q.mail_to_back();
        }
        let dropped = self.pump(&mut g, now);
        self.announce(&mut g, &dropped);
        let state = g.q.lookup(&device, &cid, now).map_or(State::Queued, |(_, s)| s);
        Ok(Queued { qid, state, dup: false, ahead })
    }

    /// What became of the message `cid` of `device`, if it is remembered.
    pub fn sent_state(&self, device: &str, cid: &str) -> Option<(String, State)> {
        self.inner.lock().q.lookup(device, cid, Instant::now())
    }

    /// Takes a message that waits out of the queue, whoever queued it. Once its builder was asked,
    /// or it was written, it is `TooLate`.
    pub fn cancel(&self, qid: &str) -> Result<(), TooLate> {
        self.cancel_by(qid, &By::desktop())
    }

    /// `cancel`, by `by`. When that is not the one who queued the message, the queue says so (`dropped` with the reason
    /// `cancelled`), so the sender's screen shows what became of it and keeps its text. That is also noted in the log
    /// (`kelpie_unsent`), whoever sent it: the sender may not be there to hear the live event (a closed chat pane, a phone that
    /// is offline), and must still learn it was cancelled, not sent, when it comes back.
    pub fn cancel_by(&self, qid: &str, by: &By) -> Result<(), TooLate> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let entry = g.q.cancel(qid, now)?;
        let mut dropped = if entry.by.id == by.id { Vec::new() } else { vec![self.unsent(&mut g, entry, "cancelled", Some(by.clone()))] };
        // The one that held the head may have been all that stood in the way.
        dropped.extend(self.pump(&mut g, now));
        self.announce(&mut g, &dropped);
        Ok(())
    }

    /// Like `cancel`, for a message the desktop puts into the running turn itself (it counts as sent).
    pub fn take(&self, qid: &str) -> Result<(), TooLate> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let entry = g.q.cancel(qid, now)?;
        g.q.mark(&entry, State::Sent, now);
        self.announce(&mut g, &[]);
        Ok(())
    }

    /// "Send now": the message goes next, and the queue is not waiting any more. `interrupt`: the
    /// caller stops the running turn right after, which must not pause the queue again.
    pub fn front(&self, qid: &str, interrupt: bool) -> Result<(), TooLate> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.q.front(qid)?;
        g.q.paused = false;
        if interrupt {
            g.q.spare_next_interrupt(now);
        }
        let dropped = self.pump(&mut g, now);
        self.announce(&mut g, &dropped);
        Ok(())
    }

    /// Ends the wait a stop asked for.
    pub fn resume(&self) {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.q.paused = false;
        g.q.mail_hold = false;
        let dropped = self.pump(&mut g, now);
        self.announce(&mut g, &dropped);
    }

    /// The chat is being handed to a terminal (`held`), or the hand-off failed (`!held`).
    pub fn hold(&self, held: bool) {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.q.held = held;
        let dropped = if held { Vec::new() } else { self.pump(&mut g, now) };
        self.announce(&mut g, &dropped);
    }

    /// The window built the lines of the message it was offered (`lines`), or cannot (`None`). They
    /// are written unless the agent started something meanwhile. `turn`: they start a turn.
    pub fn write_turn(&self, client: u64, qid: &str, lines: Option<Vec<String>>, turn: bool) -> Result<(), WriteRefused> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let at = g
            .q
            .items
            .iter()
            .position(|e| e.qid == qid && e.offered.is_some() && matches!(e.origin, Origin::Desktop { client: c, .. } if c == client))
            .ok_or(WriteRefused::TooLate)?;
        if g.q.held {
            return Err(WriteRefused::Switching);
        }
        let Some(lines) = lines else {
            drop(g);
            return self.decline_turn(client, qid, false);
        };
        if !g.alive {
            return Err(WriteRefused::TooLate);
        }
        // A stop since the offer changes nothing: the offer was a promise to write it. Another turn started since is a different matter.
        if g.q.flight.is_some() {
            g.q.items[at].offered = None;
            return Err(WriteRefused::Busy);
        }
        let entry = g.q.items.remove(at).expect("found above");
        self.commit_turn(&mut g, entry, lines, turn, now);
        self.announce(&mut g, &[]);
        Ok(())
    }

    /// The window cannot build the message it was offered. `retry`: not now (it is replaying the log, loading history, not attached
    /// yet): it is asked again soon. Otherwise it does not have the message at all (a reload lost it, or building it failed): plain
    /// text is written by the daemon, anything else is dropped and noted in the log (`declined`). Nothing is announced when
    /// what clients see did not change (a "not now" once a second would otherwise be an event a second to everyone).
    pub fn decline_turn(&self, client: u64, qid: &str, retry: bool) -> Result<(), WriteRefused> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let before = Self::shape(&g);
        let at = g
            .q
            .items
            .iter()
            .position(|e| e.qid == qid && e.offered.is_some() && matches!(e.origin, Origin::Desktop { client: c, .. } if c == client))
            .ok_or(WriteRefused::TooLate)?;
        let entry = &mut g.q.items[at];
        if retry {
            entry.offered = None;
            entry.retry_at = Some(now + queue::RETRY_AFTER);
        } else {
            entry.offered = None;
            entry.declined = true;
        }
        let dropped = self.pump(&mut g, now);
        self.announce_if(&mut g, before, &dropped);
        Ok(())
    }

    /// What the window built for the message it was offered is more than can be written, so it cannot go, whoever builds it: it
    /// leaves the queue, the person is told (the log and the event, `too_large`) and what waits behind it moves on.
    pub fn turn_too_large(&self, client: u64, qid: &str) -> Result<(), WriteRefused> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let at = g
            .q
            .items
            .iter()
            .position(|e| e.qid == qid && e.offered.is_some() && matches!(e.origin, Origin::Desktop { client: c, .. } if c == client))
            .ok_or(WriteRefused::TooLate)?;
        let entry = g.q.items.remove(at).expect("found above");
        g.q.mark(&entry, State::Dropped, now);
        let mut dropped = vec![self.unsent(&mut g, entry, "too_large", None)];
        dropped.extend(self.pump(&mut g, now));
        self.announce(&mut g, &dropped);
        Ok(())
    }

    /// The connection of window `client` is gone (it was closed, or crashed): what it queued can no longer be built by it. Plain
    /// text is written by the daemon, the rest is dropped (and noted in the log).
    pub fn client_gone(&self, client: u64) {
        let now = Instant::now();
        let mut g = self.inner.lock();
        let mut any = false;
        for e in g.q.items.iter_mut().filter(|e| matches!(e.origin, Origin::Desktop { client: c, .. } if c == client)) {
            e.orphaned = true;
            e.offered = None;
            any = true;
        }
        if any {
            let dropped = self.pump(&mut g, now);
            self.announce(&mut g, &dropped);
        }
    }

    /// Drops every phone's waiting messages (phone access was turned off).
    pub fn drop_phones(&self, reason: &'static str) {
        let mut g = self.inner.lock();
        let dropped = g.q.drop_where(|e| e.origin == Origin::Phone, reason, Instant::now());
        if !dropped.is_empty() {
            self.announce(&mut g, &dropped);
        }
    }

    /// Drops what `device` has waiting (it was revoked or lost its permission to write). A turn
    /// already written runs on.
    pub fn drop_device(&self, device: &str, reason: &'static str) {
        let mut g = self.inner.lock();
        let dropped = g.q.drop_where(|e| e.by.id == device, reason, Instant::now());
        if !dropped.is_empty() {
            self.announce(&mut g, &dropped);
        }
    }

    /// The agent may act without asking, in any way (broad), as far as the daemon saw (see `permission_skip`).
    pub fn skips_permissions(&self) -> bool {
        self.inner.lock().perm_skip
    }

    /// The agent runs in full bypass (strict): what a child may inherit.
    pub fn bypasses_permissions(&self) -> bool {
        self.inner.lock().perm_bypass
    }

    /// What the arguments the chat process is started with say, read when it is created (a chat switched to bypass is
    /// started again with the flag in its command line, and no line is ever written about it).
    pub fn set_launch_permissions(&self, skips: bool, bypass: bool) {
        let mut g = self.inner.lock();
        g.perm_skip = skips;
        g.perm_bypass = bypass;
    }

    /// What is written to the agent's stdin for the lines the window built: the same lines, with Kelpie's MCP server added to
    /// the calls that open an ACP conversation. Every writer of window-built lines (`input`, `commit_turn`: `/new` and `/clear`
    /// open a conversation inside a queued turn) goes through here.
    fn for_agent(server: Option<&Value>, bytes: &[u8]) -> Vec<u8> {
        match server {
            Some(server) => bytes.split_inclusive(|b| *b == b'\n').flat_map(|line| with_mcp_server(line, server).unwrap_or_else(|| line.to_vec())).collect(),
            None => bytes.to_vec(),
        }
    }

    /// How many user turns have been written to the agent so far.
    pub fn turn_count(&self) -> u64 {
        self.inner.lock().turn_count
    }

    /// Adds the MCP server `server` (ACP's stdio shape) to every `session/new`, `session/load` and `session/resume` written to
    /// this chat's agent, whatever the window put in `mcpServers`. Only for an ACP agent; the others have their own way in.
    pub fn set_acp_mcp(&self, server: Option<Value>) {
        let mut g = self.inner.lock();
        g.acp_mcp = server.filter(|_| g.dialect == Dialect::Acp);
    }

    /// Stops the turn that runs: the dialect's interrupt line, and for ACP a cancelled answer to
    /// every question the agent has open (so every card closes). A queue with messages in it then
    /// waits. `by` is who asked.
    pub fn stop(&self, by: By) -> Stopped {
        let now = Instant::now();
        let mut g = self.inner.lock();
        if !g.alive || !(g.q.flight.is_some() || !Self::idle(&g, now)) {
            return Stopped::Nothing;
        }
        // The user wants it to stop: no mail starts it again until they send something or resume.
        g.q.mail_hold = true;
        g.built += 1;
        let dialect = g.dialect;
        let Some(line) = turns::interrupt(dialect, &g.conv, g.built) else {
            // Nothing to address it to (Codex before its turn started): stopping still means wait.
            if !g.q.items.is_empty() && !g.q.paused {
                g.q.paused = true;
                self.announce(&mut g, &[]);
            }
            return Stopped::Nothing;
        };
        if !g.q.stop_now(now) {
            return Stopped::Done;
        }
        g.q.stopped_at = Some(now);
        g.q.released = false;
        g.stop_asked = true;
        if let Some(stdin) = &g.stdin {
            let _ = stdin.send(format!("{line}\n").into_bytes());
        }
        if dialect == Dialect::Acp {
            let open: Vec<(String, Pending)> = g
                .pending
                .items
                .iter()
                .filter(|(k, p)| k.starts_with("rpc:") && (p.method == "session/request_permission" || p.method.contains("elicitation")))
                .map(|(k, p)| (k.clone(), p.clone()))
                .collect();
            let session = self.spec.lock().id.clone();
            for (key, p) in open {
                let answer = if p.method == "session/request_permission" {
                    json!({"jsonrpc": "2.0", "id": p.id, "result": {"outcome": {"outcome": "cancelled"}}})
                } else {
                    json!({"jsonrpc": "2.0", "id": p.id, "result": {"action": "cancel"}})
                };
                let who = Self::resolve(&mut g, self.handle, &session, key, p.id.clone(), by.clone());
                if let Some(stdin) = &g.stdin {
                    let _ = stdin.send(format!("{answer}\n").into_bytes());
                }
                // In the log like any answer that counted; `answer_line` leaves out what is nobody's answer.
                if let Some(line) = who.filter(|_| g.stdin.is_some()).and_then(|who| answer_line(&p.id, &answer, &who)) {
                    self.append(&mut g, line);
                }
            }
        }
        // Stopping means wait.
        g.q.paused |= !g.q.items.is_empty();
        self.announce(&mut g, &[]);
        Stopped::Done
    }

    /// The desktop's queue methods: `chat.send {cid, text, rich, images?}`, `chat.write_turn
    /// {qid, lines|null, turn, retry?, too_large?}` and `chat.queue_op {op, qid?}` (`cancel`, `front`, `take`, `resume`,
    /// `hold`). A message that cannot be queued is answered `{refused, message}`, not an error: the
    /// window has the text and knows what to do with it.
    pub fn queue_rpc(&self, client: u64, method: &str, params: &Value) -> Result<Value> {
        let text = |key: &str| params.get(key).and_then(Value::as_str);
        match method {
            "chat.send" => {
                let cid = text("cid").filter(|c| !c.is_empty() && c.len() <= 64).context("cid must be 1-64 characters")?;
                let images = params
                    .get("images")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).take(20).map(|n| queue::clip(n, 256).to_string()).collect())
                    .unwrap_or_default();
                let rich = params.get("rich").and_then(Value::as_bool).unwrap_or(false);
                let new = NewEntry { cid: cid.to_string(), by: By::desktop(), text: text("text").unwrap_or_default().to_string(), images, origin: Origin::Desktop { client, rich } };
                Ok(match self.enqueue(new) {
                    Ok(q) => json!({"qid": q.qid, "state": q.state.name(), "dup": q.dup, "ahead": q.ahead}),
                    Err(r) => json!({"refused": r.code(), "message": r.message()}),
                })
            }
            "chat.write_turn" => {
                let qid = text("qid").context("missing qid")?;
                let lines = match params.get("lines") {
                    Some(Value::Array(a)) => {
                        let lines: Vec<String> = a.iter().filter_map(Value::as_str).map(str::to_string).collect();
                        anyhow::ensure!(lines.len() == a.len() && lines.len() <= 16, "lines must be a few strings");
                        Some(lines)
                    }
                    _ => None,
                };
                let refusal = |e| {
                    anyhow::anyhow!(match e {
                        WriteRefused::TooLate => "too_late",
                        WriteRefused::Busy => "busy",
                        WriteRefused::Switching => "switching",
                    })
                };
                // Nothing changes yet: the window undoes what building them did, then says so (next), so the next message is offered only after that.
                if lines.as_ref().is_some_and(|l| l.iter().map(String::len).sum::<usize>() > TURN_MAX) {
                    anyhow::bail!("too_large");
                }
                // The lines cannot go: they are over the limit above, or the window could not even hand them over (over the frame limit).
                if lines.is_none() && params.get("too_large").and_then(Value::as_bool) == Some(true) {
                    self.turn_too_large(client, qid).map_err(refusal)?;
                    return Ok(json!(true));
                }
                let turn = params.get("turn").and_then(Value::as_bool).unwrap_or(false);
                let retry = params.get("retry").and_then(Value::as_bool).unwrap_or(false);
                let done = match lines {
                    Some(_) => self.write_turn(client, qid, lines, turn),
                    None => self.decline_turn(client, qid, retry),
                };
                done.map_err(refusal)?;
                Ok(json!(true))
            }
            "chat.queue_op" => {
                let qid = || text("qid").context("missing qid");
                let late = |_: TooLate| anyhow::anyhow!("too_late");
                match text("op").unwrap_or_default() {
                    "cancel" => self.cancel(qid()?).map_err(late)?,
                    "take" => self.take(qid()?).map_err(late)?,
                    "front" => self.front(qid()?, params.get("interrupt").and_then(Value::as_bool) == Some(true)).map_err(late)?,
                    "resume" => self.resume(),
                    "hold" => self.hold(params.get("held").and_then(Value::as_bool).unwrap_or(true)),
                    other => anyhow::bail!("unknown queue op {other:?}"),
                }
                Ok(json!(true))
            }
            other => anyhow::bail!("unknown method {other}"),
        }
    }

    /// The queue as it is told to clients (for tests and the attach reply).
    #[cfg(test)]
    fn queue_view(&self) -> Value {
        let g = self.inner.lock();
        g.q.view(self.handle, &self.spec.lock().id, &[])
    }

    pub fn attach(&self, client: u64, tx: &ClientTx, req_id: &Value) {
        let mut g = self.inner.lock();
        g.subs.retain(|s| s.client != client);
        let mut data = Vec::with_capacity(g.log_bytes);
        for line in g.pinned.iter().map(|(_, l)| l).chain(g.log.iter()) {
            data.extend_from_slice(line);
        }
        let reply = json!({"id": req_id, "result": {
            "mode": "reset", "raw": true, "seq": g.seq, "cols": 0, "rows": 0,
            "data": base64::engine::general_purpose::STANDARD.encode(&data),
        }});
        let _ = tx.send(json_out(&reply));
        // What waits to be sent comes with the log.
        let queue = json_out(&json!({"event": "chat.queue", "params": g.q.view(self.handle, &self.spec.lock().id, &[])}));
        let _ = tx.send(queue);
        g.subs.push(Sub { client, tx: tx.clone(), credit: Arc::new(AtomicUsize::new(0)), stalled: false, observer: false });
        g.focused = true;
        g.unread = false;
        // A window that comes back is offered what waited for it (not what it said it does not have).
        let mut waiting = false;
        for e in g.q.items.iter_mut().filter(|e| matches!(e.origin, Origin::Desktop { client: c, .. } if c == client)) {
            e.retry_at = None;
            e.offered = None;
            waiting |= e.waiting_window;
        }
        if waiting {
            let dropped = self.pump(&mut g, Instant::now());
            self.announce(&mut g, &dropped);
        }
    }

    /// Attaches `client` to watch: the log after `since_seq` when that is still there, else the
    /// end of it (capped) behind the handshake answers. Unlike `attach` it does not focus the
    /// chat or mark it read: a phone looking at it is not the window the user works in. The reply
    /// is small and the log follows as one output frame (no encoding under the lock). `waiting` is
    /// what this connection has not yet taken of any chat's output: it is the budget of every chat
    /// the connection watches, and while a lot of it is still waiting (a log nobody has read) there is
    /// no new start-over, so a client that does not read cannot make the daemon queue more.
    pub fn observe(&self, client: u64, tx: &ClientTx, req_id: &Value, since_seq: Option<u64>, waiting: &Arc<AtomicUsize>) -> Result<(), Busy> {
        let mut g = self.inner.lock();
        if waiting.load(Ordering::Relaxed) >= RESET_WAITING_MAX {
            return Err(Busy);
        }
        g.subs.retain(|s| s.client != client);
        let (mode, data) = match since_seq.and_then(|s| g.since(s)) {
            Some(delta) => ("delta", delta),
            None => ("reset", g.recent()),
        };
        let reply = json!({"id": req_id, "result": {"mode": mode, "raw": true, "seq": g.seq, "handle": self.handle, "observer": true}});
        let _ = tx.send(json_out(&reply));
        let frame: Arc<[u8]> = Frame::Output { handle: self.handle, seq: g.seq, data }.encode().into();
        waiting.fetch_add(frame.len(), Ordering::Relaxed);
        let _ = tx.send(Outgoing { data: frame, credit: Some(waiting.clone()) });
        let queue = json_out(&json!({"event": "chat.queue", "params": g.q.view(self.handle, &self.spec.lock().id, &[])}));
        let _ = tx.send(queue);
        g.subs.push(Sub { client, tx: tx.clone(), credit: waiting.clone(), stalled: false, observer: true });
        // The requests still open, behind the log they are in, for this phone alone.
        let (session, worktree) = {
            let spec = self.spec.lock();
            (spec.id.clone(), spec.cwd.clone())
        };
        for pending in g.pending.items.values() {
            let _ = tx.send(json_out(&request_info(&session, &worktree, pending)));
        }
        Ok(())
    }

    /// Tells the phones watching what a request is about: the daemon's label and the command.
    fn tell_request(&self, g: &mut Inner, pending: &Pending) {
        if !g.subs.iter().any(|s| s.observer) {
            return;
        }
        let (session, worktree) = {
            let spec = self.spec.lock();
            (spec.id.clone(), spec.cwd.clone())
        };
        let event = json_out(&request_info(&session, &worktree, pending));
        for sub in g.subs.iter().filter(|s| s.observer) {
            let _ = sub.tx.send(Outgoing { data: event.data.clone(), credit: None });
        }
    }

    /// The shell command an answer line in `bytes` (the window's) approves for a request this chat has open: the command gate
    /// may hold that answer until the computer has room for the command.
    pub fn approved_command(&self, bytes: &[u8]) -> Option<String> {
        let g = self.inner.lock();
        bytes.split_inclusive(|b| *b == b'\n').find_map(|line| {
            let (key, _, parsed) = answered_key(line)?;
            let p = g.pending.get(&key)?;
            answer_approves(&p.allows, &parsed).then(|| p.request.command.clone()).flatten()
        })
    }

    /// The same for an answer `line` to `request_id` (a phone's).
    pub fn approved_command_for(&self, request_id: &Value, line: &str) -> Option<String> {
        let (key, clean) = exact_answer(line.trim(), request_id)?;
        let g = self.inner.lock();
        let p = g.pending.get(&key)?;
        answer_approves(&p.allows, &clean).then(|| p.request.command.clone()).flatten()
    }

    /// The command behind an approval of request `request_id`, when `line` approves it and the daemon's label calls it dangerous. An approval that rewrites what the agent asked for is judged by
    /// what would then run, and an assertion has to be over that. Anything else needs no second look here: `answer` still judges the line.
    pub fn dangerous_approval(&self, request_id: &Value, line: &str) -> Option<String> {
        use crate::mobile::risk::{from_tool, label, Level};
        let (key, clean) = exact_answer(line.trim(), request_id)?;
        let worktree = self.spec.lock().cwd.clone();
        let pending = self.inner.lock().pending.get(&key)?;
        if !answer_approves(&pending.allows, &clean) {
            return None;
        }
        let rewritten = clean.pointer("/response/response/updatedInput").filter(|input| !input.is_null()).map(|input| from_tool(pending.request.tool.as_deref().unwrap_or_default(), input, pending.request.cwd.as_deref()));
        if let Some(rewritten) = rewritten.filter(|r| (&r.command, &r.paths) != (&pending.request.command, &pending.request.paths)) {
            if label(&rewritten, &worktree).level == Level::Dangerous {
                return Some(rewritten.shown);
            }
        }
        (label(&pending.request, &worktree).level == Level::Dangerous).then_some(pending.request.shown)
    }

    /// What a Telegram button could answer in this chat (`notify::telegram_poll`): the one request open, when the daemon labels it low, it
    /// changes no file, and the daemon can write its one-time yes and its no in the agent's dialect. Claude's yes repeats the tool's input, so a request whose input was not kept has
    /// none. Each line is one `answer` takes as a one-shot answer to that very request, or nothing is offered.
    pub fn telegram_approval(&self) -> Option<(crate::notify::telegram_poll::Target, String)> {
        use crate::mobile::risk::{label, Level};
        let worktree = self.spec.lock().cwd.clone();
        let pending = {
            let g = self.inner.lock();
            // Nothing could take an answer.
            g.stdin.as_ref()?;
            let mut open = g.pending.items.values();
            let (Some(one), None) = (open.next(), open.next()) else { return None };
            one.clone()
        };
        // A file edit, write or patch shows its path alone, not what it writes: the alert and its link only.
        if label(&pending.request, &worktree).level != Level::Low || pending.request.shown.is_empty() || crate::mobile::risk::changes_files(&pending.request) {
            return None;
        }
        let (allow, deny) = Self::telegram_lines(&pending)?;
        Some((crate::notify::telegram_poll::Target::Chat { request_id: pending.id.clone(), allow, deny }, pending.request.shown))
    }

    /// The lines in the agent's dialect that approve `pending` once and refuse it, when the daemon can write both: each one `answer` takes as
    /// a one-shot answer to that very request, the yes read as a yes and the no as a no. Whether a button may carry them is
    /// `telegram_approval`'s to say.
    fn telegram_lines(pending: &Pending) -> Option<(String, String)> {
        let id = &pending.id;
        let decided = |yes: &str, no: &str| (json!({"id": id, "result": {"decision": yes}}), json!({"id": id, "result": {"decision": no}}));
        let (allow, deny) = match pending.method.as_str() {
            "can_use_tool" => {
                let input = pending.input.clone()?;
                let line = |response: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": response}});
                (line(json!({"behavior": "allow", "updatedInput": input})), line(json!({"behavior": "deny", "message": "The user denied this action."})))
            }
            "item/commandExecution/requestApproval" => decided("accept", "decline"),
            "execCommandApproval" | "applyPatchApproval" => decided("approved", "denied"),
            "session/request_permission" => {
                let [yes] = pending.allows.as_slice() else { return None };
                let no = pending.once.iter().find(|o| !pending.allows.contains(o)).map_or_else(|| json!({"outcome": "cancelled"}), |o| json!({"outcome": "selected", "optionId": o}));
                let outcome = |o: Value| json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": o}});
                (outcome(json!({"outcome": "selected", "optionId": yes})), outcome(no))
            }
            _ => return None,
        };
        let (allow, deny) = (allow.to_string(), deny.to_string());
        let takes = |line: &str| exact_answer(line, id).is_some_and(|(_, clean)| answer_is_one_shot(&pending.method, &pending.once, &clean));
        if !takes(&allow) || !takes(&deny) || !answer_approves(&pending.allows, &serde_json::from_str(&allow).unwrap_or_default()) || answer_approves(&pending.allows, &serde_json::from_str(&deny).unwrap_or_default()) {
            return None;
        }
        Some((allow, deny))
    }

    /// Who answered the request whose answer `line` would be, while that is remembered.
    pub fn resolution(&self, request_id: &Value, line: &str) -> Option<Resolution> {
        let (key, _) = exact_answer(line, request_id)?;
        self.inner.lock().answered.get(&key)
    }

    pub fn detach(&self, client: u64) {
        let mut g = self.inner.lock();
        g.subs.retain(|s| s.client != client);
        if !g.subs.iter().any(|s| !s.observer) {
            g.focused = false;
        }
    }

    /// Changes what a chat runs with, as the window's own pickers do (`setSetting` in the adapters): `model`, `effort`, `mode`, or what an ACP
    /// agent offers. The agent's answer is in the log, so everyone who follows the chat sees the change, or why there is none. Codex takes it with
    /// its next turn and answers nothing: a line of ours in the log tells the window, whose turns then carry it as well.
    pub fn choose(&self, setting: &str, value: &str, legacy: bool, effort: Option<&str>) -> Result<()> {
        let line = {
            let mut g = self.inner.lock();
            anyhow::ensure!(g.alive, "this chat has ended");
            if g.dialect == Dialect::Codex {
                anyhow::ensure!(g.conv.pick(setting, value, effort), "no such setting");
                self.append(&mut g, json!({"type": "kelpie_setting", "setting": setting, "value": value, "effort": effort}).to_string());
                return Ok(());
            }
            g.built += 1;
            anyhow::ensure!(g.conv.ready(g.dialect), "the agent is still starting");
            turns::setting_line(g.dialect, &g.conv, setting, value, legacy, g.built)
        };
        let line = line.ok_or_else(|| anyhow::anyhow!("no such setting"))?;
        self.input(format!("{line}\n").into_bytes());
        Ok(())
    }

    /// Writes raw bytes (normally one JSON line) to the agent's stdin. A line that answers a
    /// request already answered (from the desktop or a phone) is dropped: the first answer wins,
    /// and everyone attached is told which answer that was. The answers that counted go in the log.
    pub fn input(&self, bytes: Vec<u8>) {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.activity.last_input = Some(now);
        g.last_activity = crate::session::now_millis();
        let before = Self::shape(&g);
        let bytes = Self::for_agent(g.acp_mcp.as_ref(), &bytes);
        let (bytes, answers) = Self::keep_unanswered(&mut g, self.handle, &self.spec.lock().id, bytes);
        self.observe_written(&mut g, &bytes, now);
        if let Some(stdin) = g.stdin.as_ref().filter(|_| !bytes.is_empty()) {
            let _ = stdin.send(bytes);
        }
        for line in answers {
            self.append(&mut g, line);
        }
        self.announce_if(&mut g, before, &[]);
    }

    /// A phone's answer to the agent's request `request_id`: `line` must be exactly that request's
    /// answer in the agent's dialect (see `exact_answer`) and the request one the agent made and
    /// nobody has answered. What reaches the agent is the line parsed and written again.
    pub fn answer(&self, request_id: &Value, line: &str, by: By) -> Result<(), NotAnswered> {
        self.answer_as(request_id, line, false, by)
    }

    /// The same; `lasting`: also one that makes a rule beyond this request ("allow for session"), which the person chose as such.
    pub fn answer_as(&self, request_id: &Value, line: &str, lasting: bool, by: By) -> Result<(), NotAnswered> {
        let Some((key, clean)) = exact_answer(line.trim(), request_id) else { return Err(NotAnswered::NotAnAnswer) };
        let mut g = self.inner.lock();
        if let Some(resolution) = g.answered.get(&key) {
            return Err(NotAnswered::AlreadyAnswered(resolution));
        }
        let Some(pending) = g.pending.get(&key) else {
            return Err(NotAnswered::NotAnAnswer);
        };
        if !lasting && !answer_is_one_shot(&pending.method, &pending.once, &clean) {
            return Err(NotAnswered::Lasting);
        }
        let who = Self::resolve(&mut g, self.handle, &self.spec.lock().id, key, request_id.clone(), by);
        g.activity.last_input = Some(Instant::now());
        g.last_activity = crate::session::now_millis();
        if let Some(stdin) = &g.stdin {
            let _ = stdin.send(format!("{clean}\n").into_bytes());
        }
        // With no agent to take it, it was not given: a card left open after the exit stays unanswered.
        if let Some(line) = who.filter(|_| g.stdin.is_some()).and_then(|who| answer_line(request_id, &clean, &who)) {
            self.append(&mut g, line);
        }
        Ok(())
    }

    /// Notes the answer to request `key` and tells every attached client (`chat.resolved`, with
    /// who answered). If it was answered before, nothing changes except that they are told whose
    /// answer stood (`dropped`), so a view that showed this one's click can correct itself.
    /// Returns who and when when this answer is the one that counts.
    fn resolve(g: &mut Inner, handle: u32, session: &str, key: String, id: Value, by: By) -> Option<Resolution> {
        let winner = g.answered.get(&key);
        let first = winner.clone().unwrap_or_else(|| Resolution { by, at: crate::session::now_millis() });
        if winner.is_none() {
            g.answered.insert(key.clone(), first.clone());
            g.pending.remove(&key);
        }
        let event = json_out(&json!({"event": "chat.resolved", "params": {
            "handle": handle, "id": session, "request_id": id, "by": kind(&first.by), "dropped": winner.is_some(),
            "answered_by": first.by.name, "at": first.at,
        }}));
        g.subs.retain(|s| s.tx.send(Outgoing { data: event.data.clone(), credit: None }).is_ok());
        winner.is_none().then_some(first)
    }

    /// `bytes` without the lines that answer a request answered before, and the log lines for those
    /// that answered a question the agent had open and can still take it (not every response is one:
    /// the ACP adapter's "not implemented" to a request it does not know, say).
    fn keep_unanswered(g: &mut Inner, handle: u32, session: &str, bytes: Vec<u8>) -> (Vec<u8>, Vec<String>) {
        let mut kept = Vec::with_capacity(bytes.len());
        let mut answers = Vec::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            if let Some((key, id, parsed)) = answered_key(line) {
                let asked = g.pending.get(&key).is_some();
                let Some(who) = Self::resolve(g, handle, session, key, id.clone(), By::desktop()) else { continue };
                if asked && g.stdin.is_some() {
                    answers.extend(answer_line(&id, &parsed, &who));
                }
            }
            kept.extend_from_slice(line);
        }
        (kept, answers)
    }

    pub fn close_stdin(&self) {
        let mut g = self.inner.lock();
        g.stdin = None;
        // Hand-off to a terminal: nothing more is written, and what waits is reported.
        self.end_queue(&mut g, "closed");
    }

    pub fn kill(&self) {
        let mut g = self.inner.lock();
        g.stopped = true;
        if let Some(tree) = &g.tree {
            tree.kill();
        } else if let Some(pid) = g.pid {
            kill_pid(pid);
        }
    }

    pub fn set_unread(&self, unread: bool) {
        let mut g = self.inner.lock();
        g.unread = unread;
        g.last_broadcast = None;
    }

    /// See `Session::priority`. Chat view types into its own field, so a shown chat needs no
    /// boost; one nobody looks at still yields.
    pub fn priority(&self, prioritize: bool) -> Option<(Arc<ProcTree>, Priority)> {
        let g = self.inner.lock();
        Some((g.tree.clone()?, if prioritize && !g.focused { Priority::Background } else { Priority::Normal }))
    }

    /// See `Session::proc_root`.
    pub fn proc_root(&self) -> Option<crate::procs::Root> {
        let g = self.inner.lock();
        if !g.alive {
            return None;
        }
        Some(crate::procs::Root { pid: g.pid?, start: g.pid_start, tree: g.tree.clone() })
    }

    /// Whether a view shows it now.
    pub fn focused(&self) -> bool {
        self.inner.lock().focused
    }

    pub fn set_focus(&self, focused: bool) {
        let mut g = self.inner.lock();
        g.focused = focused;
        if focused {
            g.unread = false;
        }
    }

    fn info_locked(&self, g: &Inner, status: Status) -> SessionInfo {
        SessionInfo {
            handle: self.handle,
            spec: self.spec.lock().clone(),
            title: g.title.clone(),
            status,
            unread: g.unread,
            alive: g.alive,
            exit_code: g.exit_code,
            limited: g.alive && g.exit_code.is_none() && g.activity.failed && g.activity.limited,
            failed: match g.exit_code {
                Some(code) => !g.stopped && exit_failed(code),
                None => g.activity.failed,
            },
            pid: g.pid,
            cols: 0,
            rows: 0,
            seq: g.seq,
            chat: true,
            last_activity: g.last_activity,
            interrupted: g.interrupted,
            waiting_since: g.waiting_since,
            waits_for_window: g.q.items.front().is_some_and(|e| e.waiting_window),
            last_prompt: None,
            doing: None,
        }
    }

    /// Restored (without a process) after the daemon stopped while this chat ran.
    pub fn mark_interrupted(&self, last_activity: u64) {
        let mut g = self.inner.lock();
        g.interrupted = true;
        g.last_activity = last_activity;
    }

    pub fn info(&self) -> SessionInfo {
        let g = self.inner.lock();
        self.info_locked(&g, g.last_status)
    }

    pub fn tick(&self, now: Instant) -> Option<SessionInfo> {
        let mut g = self.inner.lock();
        let before = Self::shape(&g);
        // A turn that was written, drew no output and left the agent idle is not coming: the
        // queue must not wait for it for ever.
        if g.q.flight.as_ref().is_some_and(|f| now.duration_since(f.since) > queue::FLIGHT_WATCHDOG && !f.output) && Self::idle(&g, now) {
            let qid = g.q.flight.as_ref().and_then(|f| f.qid.clone()).unwrap_or_default();
            tracing::warn!("chat {}: the turn written for {qid:?} drew no answer; the queue goes on", self.spec.lock().id);
            g.q.flight = None;
            g.steers.clear();
        }
        // A stop the agent never answered with anything at all: it is not running a turn any more (what it was doing was over, or
        // it went quiet); the queue must not wait for it for ever. This is the queue's view only: the session's status, turns and
        // notifications stay as the agent's own lines made them. A stopped turn that printed anything is left to its own end
        // (its result, an error answer, the watchdogs), as any other turn.
        if let Some(stopped) = g.q.stopped_at.filter(|t| now.duration_since(*t) > queue::STOP_GRACE) {
            g.q.stopped_at = None;
            let silent = g.activity.last_output.is_none_or(|o| o <= stopped);
            let running = g.q.flight.is_some() || matches!(g.activity.hook, Some((s, _)) if s != Status::Idle);
            if silent && running {
                tracing::warn!("chat {}: a stopped turn printed nothing for {} s; the queue goes on", self.spec.lock().id, queue::STOP_GRACE.as_secs());
                g.q.flight = None;
                g.q.released = true;
                g.steers.clear();
            }
        }
        // A `result` held for a line Claude had not read, and no run or work followed it: it did not go on after all.
        if let Some(failed) = g.steers.expired(now) {
            tracing::warn!("chat {}: Claude did not go on after a result that left a message unread; the turn is over", self.spec.lock().id);
            g.steers.clear();
            g.q.flight = None;
            g.activity.on_hook(Status::Idle, failed, now);
            Self::note_limit(&mut g, failed);
        }
        // Offers that timed out, and a queue that can go on.
        let dropped = self.pump(&mut g, now);
        self.announce_if(&mut g, before, &dropped);
        let status = g.activity.status(now);
        g.waiting_since = match (status, g.waiting_since) {
            (Status::Waiting, Some(t)) => Some(t),
            (Status::Waiting, None) => Some(crate::session::now_millis()),
            _ => None,
        };
        if status == Status::Working && g.last_status != Status::Working {
            g.working_since = Some(now);
        }
        if g.last_status == Status::Working && matches!(status, Status::Idle | Status::Waiting) && !g.focused {
            // A shell printing its prompt is not "work finished"; require a real stretch.
            let worked = g.working_since.is_some_and(|t| now.duration_since(t) >= MIN_WORK_FOR_UNREAD);
            g.unread |= worked || status == Status::Waiting || g.activity.hook.is_some();
        }
        g.last_status = status;
        let mut info = self.info_locked(&g, status);
        info.seq = 0;
        info.last_activity = 0;
        if g.last_broadcast.as_ref() == Some(&info) && g.last_activity < g.broadcast_activity + crate::session::ACTIVITY_REBROADCAST_MS {
            return None;
        }
        g.last_broadcast = Some(info.clone());
        g.broadcast_activity = g.last_activity;
        info.seq = g.seq;
        info.last_activity = g.last_activity;
        Some(info)
    }
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    unsafe {
        libc::kill(pid as i32, libc::SIGTERM);
    }
}

#[cfg(windows)]
fn kill_pid(pid: u32) {
    let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
}

/// The title an ACP agent gives the conversation (`session_info_update`), shown as the session's.
fn conversation_title(line: &str) -> Option<String> {
    if !line.contains("session_info_update") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let u = v.pointer("/params/update")?;
    if u.get("sessionUpdate").and_then(Value::as_str) != Some("session_info_update") {
        return None;
    }
    let title = u.get("title").and_then(Value::as_str)?.trim();
    (!title.is_empty()).then(|| title.chars().take(120).collect())
}

/// The model a Claude run says it uses (`system/init`, sent at the start of every run). A chat has no
/// `SessionStart` hook to say it, so without this the session's model stays unknown.
fn claude_run_model(line: &str) -> Option<String> {
    if !line.contains("\"init\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("system") || v.get("subtype").and_then(Value::as_str) != Some("init") {
        return None;
    }
    let model = v.get("model").and_then(Value::as_str)?.trim();
    // Claude names a turn it made up itself `<synthetic>`: that is no model.
    (!model.is_empty() && model != "<synthetic>").then(|| model.chars().take(120).collect())
}

/// Cheap, dialect-aware status hint from one stdout line.
fn classify(line: &str) -> Option<Status> {
    // Avoid a full parse for the bulk of streaming deltas.
    if line.len() > 512 * 1024 {
        return Some(Status::Working);
    }
    let v: Value = serde_json::from_str(line).ok()?;
    // Claude stream-json
    if let Some(t) = v.get("type").and_then(Value::as_str) {
        return match t {
            "result" => Some(Status::Idle),
            "control_request" => {
                let sub = v.pointer("/request/subtype").and_then(Value::as_str);
                (sub == Some("can_use_tool")).then_some(Status::Waiting)
            }
            "assistant" | "stream_event" | "user" => Some(Status::Working),
            _ => None,
        };
    }
    // Codex app-server / ACP (JSON-RPC)
    let method = v.get("method").and_then(Value::as_str).unwrap_or("");
    if method.contains("requestApproval") || method == "session/request_permission" || method.ends_with("requestUserInput") || method.contains("elicitation") {
        return Some(Status::Waiting);
    }
    // ACP: only the turn's own content means work; usage, title, plan, mode and command-list
    // updates also arrive between turns (often right after the stop reason) and change nothing.
    if method == "session/update" {
        return match v.pointer("/params/update/sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update") => Some(Status::Working),
            _ => None,
        };
    }
    match method {
        "turn/started" => return Some(Status::Working),
        "turn/completed" => return Some(Status::Idle),
        m if m.starts_with("item/") => return Some(Status::Working),
        _ => {}
    }
    if v.pointer("/result/stopReason").is_some() {
        return Some(Status::Idle);
    }
    // ACP: the answer to Kelpie's `session/new` / `session/load` ends a replayed history (its
    // chunks counted as work) and no turn is running then.
    if v.get("result").is_some() && v.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("kelpie-session")) {
        return Some(Status::Idle);
    }
    // Codex app-server / ACP: a JSON-RPC error answer to a turn request ends that turn immediately.
    if v.get("method").is_none()
        && v.get("error").is_some()
        && v.get("id").and_then(Value::as_str).is_some_and(|id| {
            id.starts_with("kelpie-turn-") || id.starts_with("kelpie-prompt-") || id.starts_with("kelpie-compact-") || id.starts_with("kelpie-review-")
        })
    {
        return Some(Status::Idle);
    }
    None
}

/// Whether a Claude `result` is how a stopped run ends (`error_during_execution`): with a stop seen, that is no failure.
fn stop_result(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v.get("subtype").and_then(Value::as_str) == Some("error_during_execution"))
}

/// Whether a turn-ending line reports an error (Claude `result.is_error`, Codex failed turn, or JSON-RPC turn error).
fn turn_failed(line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return false };
    v.get("is_error").and_then(Value::as_bool) == Some(true)
        || v.pointer("/params/turn/status").and_then(Value::as_str) == Some("failed")
        || (v.get("method").is_none()
            && v.get("error").is_some()
            && v.get("id").and_then(Value::as_str).is_some_and(|id| {
                id.starts_with("kelpie-turn-") || id.starts_with("kelpie-prompt-") || id.starts_with("kelpie-compact-") || id.starts_with("kelpie-review-")
            }))
}

#[cfg(test)]
mod tests;
