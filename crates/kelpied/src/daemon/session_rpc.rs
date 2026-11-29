use super::*;

impl Daemon {
    // ---------- continue at reset (see scheduled_input.rs) ----------

    /// A timer is due: type `continue` if the session is still stopped by the limit it was set
    /// for and nobody typed since; otherwise drop it and say why.
    pub(super) fn fire_scheduled(&self, item: crate::scheduled_input::Scheduled) {
        let result = match self.by_id(&item.session) {
            Some(Entry::Term(s)) => s
                .continue_if_limited(item.generation, item.agent_session_id.as_deref(), item.turn, crate::session::typed_text(CONTINUE_TEXT).into_bytes())
                .map(|written| (s, written)),
            // A chat gets it as a message, through its queue: nothing is left to confirm afterwards.
            Some(Entry::Chat(c)) => {
                let limit = crate::chat::ChatLimit { run: item.generation, conversation: item.agent_session_id.clone(), turn: item.turn, reset_at: None };
                let event = match c.continue_if_limited(&limit, CONTINUE_TEXT) {
                    Ok(()) => json!({"session": item.session, "at": null, "result": "sent"}),
                    Err(why) => json!({"session": item.session, "at": null, "result": "cancelled", "reason": why.code()}),
                };
                self.broadcast("scheduled.updated", event);
                return;
            }
            None => Err(crate::session::Refused::Exited),
        };
        match result {
            Ok((s, written)) => {
                // Enter is a separate write (a TUI takes one in the same write as text), and only
                // if nothing was typed in between; the app is told what happened.
                let (me, session) = (self.me.clone(), item.session.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(120));
                    let sent = s.input_if_last_typed_at(written, b"\r".to_vec());
                    if let Some(d) = me.upgrade() {
                        let event = if sent { json!({"session": session, "at": null, "result": "sent"}) } else { json!({"session": session, "at": null, "result": "cancelled", "reason": "input"}) };
                        d.broadcast("scheduled.updated", event);
                    }
                });
            }
            Err(why) => self.broadcast("scheduled.updated", json!({"session": item.session, "at": null, "result": "cancelled", "reason": why.code()})),
        }
    }

    /// A session just stopped on the usage limit. With `auto_continue` on and a reset time the agent named, the daemon sets
    /// the timer itself, with the same guards as one the person sets: it types only into that run, conversation and turn.
    /// Without a time nothing is set here (the app may fill one in from the usage meter).
    pub(super) fn auto_continue(&self, session: &str, generation: u64, conversation: Option<String>, turn: u64, reset_at: Option<u64>) {
        if !self.auto_continue.load(Ordering::Relaxed) {
            return;
        }
        let Some(at) = reset_at else {
            tracing::info!("session {session} stopped on the usage limit, and its message names no reset time");
            return;
        };
        match self.scheduled.schedule(session, generation, conversation, turn, at, "message", now_millis()) {
            Ok(item) => self.broadcast("scheduled.updated", json!({"session": session, "at": item.fire_at, "source": item.source})),
            Err(e) => tracing::info!("session {session}: no continue timer: {e:#}"),
        }
    }

    /// A chat whose turn ended on the usage limit (read from its lines; a terminal's comes from its hook).
    pub(super) fn chat_limit(&self, chat: &ChatSession) {
        if let Some(limit) = chat.take_limit() {
            let sid = chat.spec.lock().id.clone();
            self.auto_continue(&sid, limit.run, limit.conversation, limit.turn, limit.reset_at);
        }
    }

    /// The session's timer goes (it was closed or is starting again): the app is told why.
    pub(super) fn drop_timer(&self, session: &str, reason: &str) {
        if self.scheduled.cancel(session) {
            self.broadcast("scheduled.updated", json!({"session": session, "at": null, "result": "cancelled", "reason": reason}));
        }
    }

    /// `session.set_env_restart`: gives a stopped Claude Code / Codex session another account's
    /// config home and starts it again on the same conversation.
    pub(super) fn set_env_restart(&self, handle: u32, env: &Value) -> Result<SessionInfo> {
        let Entry::Term(session) = self.entry(handle)? else { bail!("only terminal sessions can change account") };
        anyhow::ensure!(!session.is_alive(), "stop the session first");
        let (var, remote) = {
            let spec = session.spec.lock();
            (match spec.kind.as_str() {
                "claude" => "CLAUDE_CONFIG_DIR",
                "codex" => "CODEX_HOME",
                other => bail!("{other} sessions have no account to switch"),
            }, spec.remote.is_some())
        };
        anyhow::ensure!(!remote, "a session on another machine keeps its account");
        let map = env.as_object().ok_or_else(|| anyhow!("env must be an object"))?;
        anyhow::ensure!(map.keys().all(|k| k == var), "only {var} can change");
        let value = match map.get(var) {
            None | Some(Value::Null) => None,
            Some(Value::String(dir)) if std::path::Path::new(dir).is_absolute() && std::path::Path::new(dir).is_dir() => Some(dir.clone()),
            Some(_) => bail!("{var} must be an existing folder"),
        };
        let set = |dir: Option<String>| {
            let mut spec = session.spec.lock();
            match dir {
                Some(dir) => spec.env.insert(var.into(), dir),
                None => spec.env.remove(var),
            }
        };
        let old = set(value);
        self.meta_dirty.store(true, Ordering::Relaxed);
        // A restart that fails leaves the session as it was.
        self.restart(handle).inspect_err(|_| {
            set(old);
        })
    }
}
