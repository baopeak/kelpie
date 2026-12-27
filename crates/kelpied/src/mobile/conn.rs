use super::*;

/// A terminal session a phone follows.
pub(super) struct Followed {
    task: tokio::task::JoinHandle<()>,
    /// The one the phone is looking at; the others are paced harder when the machine is busy.
    focused: Arc<AtomicBool>,
}

/// One phone's connection.
pub(super) struct Conn {
    pub(super) daemon: Arc<Daemon>,
    pub(super) device: String,
    /// The device's name, for the other side of an answer to say who answered.
    pub(super) name: String,
    /// This connection as a client of the daemon (it hears the daemon's events, and attaches to chats).
    pub(super) id: u64,
    pub(super) tx: ClientTx,
    /// Where screen frames and chat messages (JSON text) wait for the socket, and where what must not
    /// wait behind them does.
    pub(super) out: mpsc::Sender<String>,
    /// Where a screen's binary media waits for the socket, behind everything else (`screen`).
    pub(super) media: mpsc::Sender<Vec<u8>>,
    /// Where a screen's cursor waits for the socket: its latest place only, ahead of the media (`lanes::CursorSlot`).
    pub(super) cursor: lanes::CursorSlot,
    /// Where a screen's own messages wait: the writer's control queue, ahead of the bulk lane and media (`lanes::Lanes::ctl`).
    pub(super) ctl: mpsc::Sender<String>,
    /// Whether this phone is locked, for the wire's writer: set wherever `locked` is, so not one media message follows the `locked` message.
    pub(super) media_locked: Arc<AtomicBool>,
    /// Terminal sessions followed, by session id.
    pub(super) followed: HashMap<String, Followed>,
    /// Chat sessions watched.
    pub(super) watched: HashSet<String>,
    /// Chats a phone asked for and was told `busy`: it is told when to ask again (`chat_resync`).
    pub(super) owed: HashSet<String>,
    /// When each chat was last asked for (`chat_sub`).
    pub(super) chat_at: HashMap<String, Instant>,
    /// Chat output sent to this connection and not yet taken by its socket.
    pub(super) waiting: Arc<AtomicUsize>,
    /// The daemon had more to say than the queue holds: the next look at the list is a full one.
    pub(super) overflowed: Arc<AtomicBool>,
    /// The most this connection may do whatever the device's record says (`transport_cap`).
    pub(super) cap: Permission,
    /// How it reaches this computer (`link::route_of`).
    pub(super) route: &'static str,
    pub(super) list: Option<(Value, Value)>,
    pub(super) rev: u64,
    /// The `Origin` this connection came with, if it is a page.
    pub(super) page_origin: Option<String>,
    /// The phone does not acknowledge frames or answer heartbeats (see `acknowledges`).
    pub(super) legacy: bool,
    /// Which lock this connection goes by.
    pub(super) lock_path: LockPath,
    /// This page's origin when it is a secure one: where a passkey can be set up from.
    pub(super) secure_page: Option<String>,
    /// The secret of the window this page opened (`lock`), if it says it holds one.
    pub(super) resume: Option<String>,
    /// The phone was last told it is locked: nothing about a session goes out.
    pub(super) locked: bool,
    /// How its lock stands, as it was last told.
    pub(super) lock_told: &'static str,
    /// Whether it was last told that its request for the computer's button waits (`lock_ask`).
    pub(super) lock_asked: bool,
    /// A token for the relay, sent once after the hello (`relay`).
    pub(super) relay_offer: Option<String>,
    /// A recording coming in to be turned into text (`voice`).
    pub(super) voice: Option<voice::Upload>,
    /// A picture coming in for an agent (`photo`).
    pub(super) photo: Option<photo::Upload>,
    pub(super) _phone: Option<crate::load::PhoneGuard>,
    /// Where the live keyboard was last noted as typing, and when (`note`).
    pub(super) live_noted: parking_lot::Mutex<Option<(String, std::time::Instant)>>,
}

/// The live keyboard's typing is noted this often at most, and a text longer than this (a paste) is noted as any other.
const LIVE_NOTE_EVERY: Duration = Duration::from_secs(60);
const LIVE_TEXT_MAX: usize = 64;

impl Conn {
    /// The session list and project names as they are now, with the next `rev`, when they differ
    /// from what this phone has (or `force`).
    pub(super) fn publish(&mut self, force: bool) -> Option<Value> {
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

    pub(super) async fn handle(&mut self, granted: Permission, req: &Value) -> Option<Value> {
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
            Some(v @ (Verb::Answer | Verb::ChatAnswer | Verb::NewSession | Verb::TaskAdd | Verb::TaskApprove)) if v.needs() <= granted => Some(ANSWER_DEDUPE),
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
    pub(super) fn note(&self, name: &str, req: &Value, reply: Option<&Value>) {
        // What a takeover sends never goes in the log: the broker notes its start and its end.
        if reply.is_some_and(|r| r["type"] == "error" || r["result"] == "dup") || !matches!(Verb::parse(name), Some(v) if v.needs() >= Permission::Write && !v.takeover()) {
            return;
        }
        // Looking at what may be started changes nothing, and a start is noted by its handler (`session_new`), which knows the agent and the project.
        // A challenge for a merge changes nothing either, and a merge is noted by its own handler (`pr_merge`), from the thread that carries it out.
        // Speech is noted by its handler (`voice`), once per recording and by its length only.
        if matches!(name, "new_options" | "new_session" | "pr_challenge" | "pr_merge" | "voice" | "photo" | "files" | "manage") {
            return;
        }
        // The live keyboard sends each key as it is typed (API 65): one line a minute says so, not one a letter, which would push everything
        // else out of the log and tell a password's length.
        if req["live"].as_bool() == Some(true) && name == "input" && req["text"].as_str().is_some_and(|t| t.len() <= LIVE_TEXT_MAX) {
            let at = req["id"].as_str().unwrap_or_default().to_string();
            let mut noted = self.live_noted.lock();
            if !noted.as_ref().is_some_and(|(was, when)| *was == at && when.elapsed() < LIVE_NOTE_EVERY) {
                self.daemon.mobile.audit(&self.device, name, &format!("{at}: live keyboard"));
                *noted = Some((at, std::time::Instant::now()));
            }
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

    pub(super) async fn reply(&mut self, granted: Permission, name: &str, req: &Value, tag: Option<Value>) -> Option<Value> {
        // A push service may take seconds to answer a test: its reply comes later, on the bulk lane.
        if name == "push_test" {
            return self.push_test(tag);
        }
        if name == "sc_text" {
            return self.screen_text(granted, req, tag);
        }
        if name == "voice" {
            return self.voice(granted, req, tag);
        }
        if name == "sc_rtc_offer" {
            return self.screen_offer(granted, req, tag);
        }
        if name == "sc_rtc_servers" {
            return self.screen_servers(granted, req, tag);
        }
        if name == "files" {
            return self.files(granted, req, tag);
        }
        if name == "manage" {
            return self.manage(granted, req, tag);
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
    pub(super) fn push_test(&self, tag: Option<Value>) -> Option<Value> {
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
    pub(super) fn secure_transport(&self) -> Result<(), Refusal> {
        if self.cap < Permission::Write {
            return Err(refuse("insecure", "Alerts need HTTPS: open Kelpie through Tailscale, or use ntfy."));
        }
        Ok(())
    }

    /// What the phone is told now and then: that it should ask again for a chat it was refused, and
    /// the whole picture after the daemon had more to say than the queue held.
    pub(super) fn housekeeping(&mut self) -> Vec<Value> {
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
    pub(super) fn chat_room(&self) -> Result<(), Refusal> {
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

    pub(super) fn entry(&self, req: &Value) -> Result<(String, Entry), Refusal> {
        let id = req["id"].as_str().filter(|i| !i.is_empty() && i.len() <= 128).ok_or_else(|| refuse("bad_request", "missing session id"))?;
        self.daemon.by_id(id).map(|e| (id.to_string(), e)).ok_or_else(|| refuse("no_session", "That session is gone."))
    }

    pub(super) fn terminal(&self, req: &Value) -> Result<(String, Arc<crate::session::Session>), Refusal> {
        match self.entry(req)? {
            (id, Entry::Term(s)) => Ok((id, s)),
            _ => Err(refuse("chat", "This is a chat session: watch it with chat_sub.")),
        }
    }

    pub(super) fn chat(&self, req: &Value) -> Result<(String, Arc<crate::chat::ChatSession>), Refusal> {
        match self.entry(req)? {
            (id, Entry::Chat(c)) => Ok((id, c)),
            _ => Err(refuse("not_chat", "This is a terminal session.")),
        }
    }

    /// Room for one more followed or watched session (finished ones do not count).
    pub(super) fn make_room(&mut self, id: &str) -> Result<(), Refusal> {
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
    pub(super) fn control_refused(&self, verb: Verb, granted: Permission) -> Result<(), Refusal> {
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
    pub(super) fn screen_text(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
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
    pub(super) fn screen_offer(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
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
    pub(super) fn screen_servers(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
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
    pub(super) fn reply_later(&self, tag: Option<Value>, answer: impl std::future::Future<Output = Result<Value, crate::takeover::Refused>> + Send + 'static) -> Option<Value> {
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
    pub(super) fn screen_refused(&self, verb: Verb, granted: Permission) -> Result<(), Refusal> {
        if self.route != "relay" {
            return self.control_refused(verb, granted);
        }
        let rule = if granted < Permission::Write { Err(screen_policy::Reason::Locked) } else { self.daemon.mobile.screen_allowed(&self.device, self.page_origin.is_some(), true) };
        rule.map_err(|r| Refusal { reason: Some(r.code()), ..refuse("no_control", r.message()) })
    }

    /// The screen broker's view of this connection.
    pub(super) fn screen_phone(&self) -> crate::screen::Phone<'_> {
        crate::screen::Phone { device: &self.device, name: &self.name, conn: self.id, out: &self.ctl, media: &self.media, cursor: &self.cursor, browser: self.page_origin.is_some(), relay: self.route == "relay" }
    }

    /// Whether `granted` is enough for `verb`, and whether a request that names a daemon run names this one.
    pub(super) fn verb_allowed(&self, verb: Verb, granted: Permission, req: &Value) -> Result<(), Refusal> {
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
    pub(super) async fn run(&mut self, granted: Permission, name: &str, req: &Value) -> Result<Option<Value>, Refusal> {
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
        // The person chose what outlasts this one prompt ("always", "don't ask again") on a button that says so, or confirmed it.
        let lasting = req["lasting"].as_bool() == Some(true);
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
            Verb::History => {
                let (_, session) = self.terminal(req)?;
                let before = req["before"].as_u64();
                let above: Vec<String> = req["above"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                if before.is_none() && (above.is_empty() || above.len() > 16 || above.iter().map(String::len).sum::<usize>() > 64 * 1024) {
                    return Err(refuse("bad_request", "missing the place to read from"));
                }
                let skip = req["skip"].as_u64().unwrap_or(0) as usize;
                let daemon = self.daemon.clone();
                let spec = session.spec.lock().clone();
                let page = tokio::task::spawn_blocking(move || {
                    if before.is_none() {
                        let above: Vec<&str> = above.iter().map(String::as_str).collect();
                        if let Some(rows) = history::rows_above(&session.kept_lines(), &above, skip) {
                            return Some(rows);
                        }
                    }
                    let (agent, file) = daemon.conversation_file(&spec)?;
                    history::conversation(agent, &file, before).ok()
                })
                .await
                .map_err(|_| refuse("failed", "The older text could not be read."))?;
                return Ok(Some(json!({"type": "history", "history": page.unwrap_or_else(|| json!({"source": "none"}))})));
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
                if !lasting && session.choice_lasts(text.trim()) {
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
                    if entered {
                        session.record_prompt(text, "phone");
                    }
                    return Ok((!entered || req.get("req").is_some()).then(|| json!({"type": "ack", "entered": entered})));
                }
            }
            Verb::Photo => return self.photo(granted, req).await,
            Verb::Key => {
                let (id, session) = self.terminal(req)?;
                self.daemon.mobile.views.boost(&id);
                let bytes = req["key"].as_str().and_then(verbs::key_bytes).ok_or_else(|| refuse("bad_request", "unknown key"))?;
                self.typing_allowed(&session, req["key"].as_str())?;
                if !lasting && req["key"].as_str().is_some_and(|k| session.choice_lasts(k)) {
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
                // What is typed goes in as it is, so on a prompt with a lasting choice only its plain choices are let through, unless it was meant.
                if !lasting && session.screen_prompt().is_some_and(|p| !p.plain_answer(req["key"].as_str(), req["text"].as_str())) {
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
            Verb::Tasks => {
                // What the phone's list needs of each task, and nothing else: never the folder or the spec.
                let tasks = self.daemon.task_rpc("task.list", &json!({})).map_err(|e| refuse("board", format!("{e:#}")))?;
                let rows: Vec<Value> = tasks
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| {
                        json!({
                            "id": t["id"], "project_id": t["project_id"], "project_name": t["project_name"],
                            "title": t["title"], "status": t["status"], "priority": t["priority"],
                            "note": t["note"], "dispatches": t["dispatches"].as_array().map_or(0, Vec::len),
                            "summary": t["result"]["summary"], "branch": t["result"]["branch"],
                        })
                    })
                    .collect();
                return Ok(Some(json!({"type": "tasks", "tasks": rows})));
            }
            Verb::TaskAdd => {
                req["cid"].as_str().filter(|c| !c.is_empty() && c.len() <= 64).ok_or_else(|| refuse("bad_request", "missing cid"))?;
                let project = req["project"].as_str().filter(|p| !p.is_empty() && p.len() <= 256).ok_or_else(|| refuse("bad_request", "missing project"))?;
                let title = req["title"].as_str().filter(|t| !t.trim().is_empty() && t.len() <= 200).ok_or_else(|| refuse("bad_request", "missing title"))?;
                let spec = req["spec"].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 8000).ok_or_else(|| refuse("bad_request", "missing spec"))?;
                // A phone's task is the person's own: ready at once, as filing it in the window is.
                let filed = self
                    .daemon
                    .task_rpc("task.add", &json!({"project": project, "title": title, "spec": spec}))
                    .map_err(|e| refuse("bad_request", format!("{e:#}").lines().next().unwrap_or("refused").to_string()))?;
                self.daemon.mobile.audit(&self.device, "task_add", &format!("{}: {}", filed["id"].as_str().unwrap_or_default(), crate::mobile::audit::text_summary(title)));
                return Ok(Some(json!({"type": "ack", "result": "ok", "id": filed["id"]})));
            }
            Verb::TaskApprove => {
                let id = req["task"].as_str().filter(|t| !t.is_empty() && t.len() <= 32).ok_or_else(|| refuse("bad_request", "missing task"))?;
                self.daemon.task_rpc("task.approve", &json!({"id": id})).map_err(|e| refuse("bad_request", format!("{e:#}").lines().next().unwrap_or("refused").to_string()))?;
                self.daemon.mobile.audit(&self.device, "task_approve", id);
                return Ok(Some(json!({"type": "ack", "result": "ok"})));
            }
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
            Verb::PrGet | Verb::PrChallenge | Verb::PrMerge | Verb::Voice | Verb::Files | Verb::Manage => return Err(refuse("bad_request", "not here")),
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
                let (resume, raised) = tokio::task::spawn_blocking(move || {
                    let resume = daemon.mobile.lock_enrol(&device, &req, page.as_deref())?;
                    Ok::<_, Refusal>((resume, daemon.mobile.raise_after_passkey(&device)))
                })
                .await
                .map_err(|_| refuse("not_kept", "That did not finish."))??;
                told.broadcast("mobile.device_changed", json!({"id": self.device, "name": self.name, "change": "lock_enrolled", "permission": null}));
                if let Some(event) = raised {
                    told.broadcast("mobile.device_changed", event.json());
                }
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
            // Asks the person at the desktop to open the window for a passkey: only where the computer is the one way on, and only asking (`Mobile::lock_ask`).
            Verb::LockAsk => {
                let m = &self.daemon.mobile;
                let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
                let state = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
                if !self.lock_path.passkey() || !matches!(state, "desktop" | "broken" | "unlock") {
                    return Err(refuse("not_needed", "This phone does not need the computer for its passkey now."));
                }
                if m.lock_ask(&self.device)? {
                    self.daemon.broadcast("mobile.lock_ask", json!({"id": self.device, "name": self.name, "change": "asked"}));
                    self.daemon.broadcast("mobile.updated", json!({}));
                }
                self.lock_asked = true;
                return Ok(Some(json!({"type": "ack", "result": "ok", "lock": m.lock_info(&self.device, state, self.secure_page.as_deref())})));
            }
            Verb::LockAskCancel => {
                let m = &self.daemon.mobile;
                if m.lock_ask_end(&self.device, true) {
                    self.daemon.broadcast("mobile.lock_ask", json!({"id": self.device, "name": self.name, "change": "cancelled"}));
                    self.daemon.broadcast("mobile.updated", json!({}));
                }
                self.lock_asked = false;
                let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
                let state = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
                return Ok(Some(json!({"type": "ack", "result": "ok", "lock": m.lock_info(&self.device, state, self.secure_page.as_deref())})));
            }
            Verb::LockNow => {
                if self.lock_path.passkey() {
                    self.daemon.mobile.lock_now(&self.device);
                }
            }
            Verb::LockTouch => self.daemon.mobile.lock_touch(&self.device, self.resume.as_deref()),
            // Carried out by the broker above.
            Verb::Panes | Verb::TkStart | Verb::TkInput | Verb::TkText | Verb::TkAck | Verb::TkStop | Verb::TkRebind => return Err(refuse("bad_request", "not here")),
            Verb::Screens | Verb::ScStart | Verb::ScStop | Verb::ScAck | Verb::ScInput | Verb::ScText | Verb::ScKey | Verb::ScRebind | Verb::ScResume | Verb::ScSharpen | Verb::ScView | Verb::ScCopied | Verb::ScRtcOffer | Verb::ScRtcIce | Verb::ScVia | Verb::ScRtcServers => return Err(refuse("bad_request", "not here")),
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
                        chat.answer_as(&request_id, &line, lasting, by).map_err(|e| tracing::info!("a held approval was not given: {e:?}")).is_ok()
                    });
                    return Ok(Some(json!({"type": "ack", "result": "ok"})));
                }
                chat.answer_as(request_id, line, lasting, by).map_err(|e| chat_answer_refusal(&self.device, e))?;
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
    pub(super) async fn new_session(&self, req: &Value) -> Result<Value, Refusal> {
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
        let mut params = params;
        let mut made = None;
        if planned.worktree {
            let (daemon, folder, hint) = (daemon.clone(), planned.project.path.clone(), planned.prompt.clone().unwrap_or_else(|| kind.clone()));
            match tokio::task::spawn_blocking(move || daemon.worktree_for_phone(&folder, &hint)).await {
                Ok(Ok(w)) => {
                    params["cwd"] = json!(w.path);
                    made = Some((planned.project.path.clone(), w));
                }
                failed => {
                    self.daemon.mobile.refund_start(&self.device);
                    let why = failed.map_or_else(|_| "that did not finish".into(), |r| r.err().map_or_else(String::new, |e| format!("{e:#}")));
                    return Err(refuse("no_worktree", format!("No worktree could be made: {why}")));
                }
            }
        }
        let started = tokio::task::spawn_blocking(move || {
            let r = daemon.create_for_phone(params, &device, &name, |id| planned.summary(id));
            if let Some((folder, w)) = made.filter(|_| r.is_err()) {
                crate::daemon::drop_phone_worktree(&folder, &w);
            }
            r
        });
        match started.await {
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
    pub(super) fn still_planned(&self, req: &Value, checked: &str) -> Result<launch::Planned, Refusal> {
        launch::plan(self.daemon.mobile.launch.lock().as_ref().map_err(|m| *m), req)
            .ok()
            .filter(|p| p.project.path == checked)
            .ok_or_else(|| refuse("launch_changed", "Your computer's settings changed; try again."))
    }

    /// Whether this phone may still start a session, read again after a wait: phone access is on, it is still paired, may type at this
    /// address and is not locked. What `handle` checked before the wait may have changed since.
    pub(super) fn may_still_start(&self) -> Result<(), Refusal> {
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
    pub(super) fn lock_down(&mut self) {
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
    pub(super) async fn hello(&mut self, device: &Device, record: Permission) -> Value {
        let daemon = self.daemon.clone();
        let m = &daemon.mobile;
        let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
        self.locked = gate == Gate::Locked;
        self.media_locked.store(self.locked, Ordering::SeqCst);
        self.lock_told = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
        self.lock_asked = m.lock_asked(&self.device).is_some();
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
    pub(super) async fn lock_change(&mut self, device: &Device, record: Permission) -> Option<Value> {
        let daemon = self.daemon.clone();
        let m = &daemon.mobile;
        let gate = m.lock_gate(&self.device, self.lock_path, self.resume.as_deref());
        let state = m.lock_state(&self.device, self.lock_path, gate, self.secure_page.as_deref());
        let asked = m.lock_asked(&self.device).is_some();
        if state == self.lock_told && asked == self.lock_asked {
            return None;
        }
        if gate != Gate::Locked {
            return Some(self.hello(device, record).await);
        }
        self.lock_told = state;
        self.lock_asked = asked;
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
    pub(super) fn typing_allowed(&self, session: &crate::session::Session, key: Option<&str>) -> Result<(), Refusal> {
        if self.lock_path.passkey() && !matches!(key, Some("esc" | "ctrl-c")) && self.daemon.mobile.recheck_on() && session.typing_may_approve_danger() {
            return Err(refuse("recheck", "This request is marked dangerous, so typing here could approve it with no passkey. Answer it on the computer, or on its card if one is showing. Esc and Ctrl+C still work."));
        }
        Ok(())
    }

    /// A dangerous approval carries its own assertion, or is refused as `recheck`. Only a connection the passkey is asked of: others have none to give.
    pub(super) async fn check_recheck(&self, req: &Value, request: String, command: String) -> Result<(), Refusal> {
        let (daemon, device, proof) = (self.daemon.clone(), self.device.clone(), req["recheck"].clone());
        tokio::task::spawn_blocking(move || daemon.mobile.lock_recheck(&device, &proof, &request, &command)).await.map_err(|_| refuse("not_kept", "That did not finish."))?
    }

    pub(super) fn end(&mut self) {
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
pub(super) async fn client(daemon: Arc<Daemon>, mut wire: Wire, generation: Arc<Generation>, device: Device, peer: Peer, browser: bool, first: Value) {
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
        cap, route, list: None, rev: 0, page_origin: peer.origin.clone(), legacy, lock_path, secure_page, resume: first["resume"].as_str().filter(|r| r.len() <= 64).map(str::to_string), locked: false, lock_told: "", lock_asked: false,
        relay_offer: daemon.mobile.relay_grant(&device, &first), voice: None, photo: None, _phone: Some(daemon.mobile.load.phone()), live_noted: Default::default(),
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
pub(super) struct OpenGuard {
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
pub(super) struct OpenConn {
    pub(super) conn: u64,
    /// How it hears that a newer connection of the same device took over.
    pub(super) replaced: Arc<Notify>,
    /// How it reaches this computer (`link::route_of`), and since when it has been connected that way.
    pub(super) route: &'static str,
    pub(super) since: u64,
}

/// `open` is now its device's connection; the older one, if any, is told it was replaced. The desktop hears of it (`mobile.connection`) unless the
/// device was connected the same way already: a connection that takes over from its older one is no gap, and keeps its `since`.
pub(super) fn connection_opened(daemon: &Daemon, device: &str, mut open: OpenConn) {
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
pub(super) fn connection_closed(daemon: &Daemon, device: &str, conn: u64) {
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
pub(super) fn acknowledges(first: Option<&Value>) -> bool {
    let caps = first.and_then(|v| v["caps"].as_array());
    ["ack", "hb"].iter().all(|c| caps.is_some_and(|caps| caps.iter().any(|x| x == c)))
}

/// What a connection waits on besides its socket.
pub(super) struct Wires {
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
pub(super) fn heartbeat(n: u64, level: Level) -> String {
    json!({"type": "hb", "n": n, "server_ts": now_millis(), "level": level.number()}).to_string()
}

/// What a phone is told about the machine's load: the level, why, since when.
pub(super) fn load_status(load: &Load) -> String {
    let mut msg = load.status().json();
    msg["type"] = json!("load.status");
    msg["server_ts"] = json!(now_millis());
    msg.to_string()
}

/// A QR code as the desktop shows it: pure black on white for maximum contrast under phone cameras.
pub(super) fn qr_svg(qr: &qrcode::QrCode) -> String {
    qr.render::<qrcode::render::svg::Color>()
        .min_dimensions(280, 280)
        .dark_color(qrcode::render::svg::Color("#000000"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build()
}

/// The pairing link and its QR code. Screen-displayed pairing links use error correction level L (7%),
/// keeping modules larger and easier for phone cameras to resolve than M on dense payloads. Addresses
/// that would not fit are left out from the end, as a page knows the address it came from. The secret stays in the fragment.
pub(super) fn pair_link(scheme: &str, host: &str, mut payload: kelpie_link::QrPayload) -> Result<(String, qrcode::QrCode)> {
    loop {
        let link = format!("{scheme}://{host}/#p={}", payload.encode());
        match qrcode::QrCode::with_error_correction_level(link.as_bytes(), qrcode::EcLevel::L) {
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
pub(super) fn device_hello(device: &Device, record: Permission, cap: Permission, control: &str) -> Value {
    let effective = record.min(cap);
    // `capped` says the address holds it back from typing; control held back by its lock is another matter, and its permission says so.
    json!({"id": device.id, "name": device.name, "can_write": effective >= Permission::Write, "permission": effective.name(), "kind": device.kind.name(), "capped": effective.min(Permission::Write) < record.min(Permission::Write), "control": control})
}

/// Where this computer can be reached, for a phone to dial next time (after an address change above all). `list` is what a page from
/// before `endpoints` reads: the direct addresses only. A page the relay hosts and a locked phone (`whole` false, see `addrs_whole`) hear
/// the relay alone, marked `partial`: it is what keeps such a phone reaching this computer when its room changes, and they are told
/// nothing of the Tailscale name, this network's addresses or this computer's hostname. A phone takes the relay from a `partial` one and
/// keeps the rest of what it knows.
pub(super) fn addrs_message(a: &Addrs, whole: bool) -> String {
    if !whole {
        let endpoints: Vec<kelpie_link::Endpoint> = a.relay.iter().cloned().collect();
        return json!({"type": "addrs", "seq": a.seq, "list": [], "endpoints": endpoints, "partial": true}).to_string();
    }
    let endpoints: Vec<kelpie_link::Endpoint> = a.ts.iter().map(|o| kelpie_link::Endpoint::tailscale(o)).chain(a.relay.clone()).chain(a.list.iter().map(|l| kelpie_link::Endpoint::lan(l))).collect();
    json!({"type": "addrs", "seq": a.seq, "list": a.list, "endpoints": endpoints, "hostname": listen::hostname()}).to_string()
}

/// The record allows nothing now: a phone whose record is gone is told so, one that is merely not let in now (phone access off)
/// connects again.
pub(super) async fn no_access(wire: &mut Wire, m: &Mobile, device: &Device) {
    if m.removed(&device.id) && m.key_paired(&device.pk) {
        wire.close(REPLACED, "replaced").await;
    } else if m.removed(&device.id) {
        wire.close(NOT_PAIRED, "revoked").await;
    } else {
        wire.close(RECONNECT, "off").await;
    }
}

/// Whether this connection may hear every address this computer has (`addrs_message`): not a page the relay hosts, and not while locked.
pub(super) fn addrs_whole(conn: &Conn, device: &Device) -> bool {
    !conn.locked && device.page_kind != Some(PageKind::Hosted)
}

/// Tells the phone how its lock now stands, if that changed. Unlocked, it then hears where this computer is, as much of it as this connection
/// may (`addrs_whole`), which it was not told while locked.
pub(super) async fn tell_lock_change(conn: &mut Conn, wire: &mut Wire, device: &Device, record: Permission, addrs: &watch::Receiver<Addrs>) -> bool {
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

pub(super) async fn serve(conn: &mut Conn, wire: &mut Wire, device: &Device, wires: &mut Wires, adapter: &mut tokio::task::JoinHandle<()>, generation: &Generation) {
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


