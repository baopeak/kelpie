use super::*;

/// Turns what the daemon tells this connection (a client like any other) into messages for the
/// phone: a changed session list wakes the connection to publish it, a chat's log arrives as
/// `chat` messages, and a request answered elsewhere as `chat_resolved`.
pub(super) async fn adapt(daemon: Arc<Daemon>, mut rx: mpsc::Receiver<Outgoing>, bulk: mpsc::Sender<String>, slow: Arc<Notify>, dirty: Arc<Notify>, device: String) {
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
pub(super) fn latest_queue_only(messages: &mut Vec<Value>) {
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
pub(super) struct Translator {
    /// The device this connection is for: its own queued messages are marked `mine`.
    pub(super) device: String,
    /// Session id of each handle seen.
    pub(super) ids: HashMap<u32, String>,
    /// Chats whose attach reply came: the next output frame of that handle is the log it promised,
    /// in this mode.
    pub(super) awaiting: HashMap<u32, String>,
}

impl Translator {
    pub(super) fn session_of(&mut self, daemon: &Daemon, handle: u32) -> Option<String> {
        if let Some(id) = self.ids.get(&handle) {
            return Some(id.clone());
        }
        let id = daemon.session_id_of(handle)?;
        self.ids.insert(handle, id.clone());
        Some(id)
    }

    pub(super) fn translate(&mut self, daemon: &Daemon, frame: &[u8], dirty: &Notify) -> Vec<Value> {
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
pub(super) fn queue_message(p: &Value, device: &str) -> Value {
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
pub(super) fn phone_line(line: &[u8]) -> String {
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
pub(super) fn chat_messages(id: &str, mode: &str, seq: u64, data: &[u8]) -> Vec<Value> {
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

