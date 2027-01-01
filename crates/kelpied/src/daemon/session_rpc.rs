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

    /// Sets `auto_continue` directly when `reset_at` is known, or probes the local agent's rollout / usage CLI
    /// off the async loop when the stop message named no clock time (e.g. Antigravity's quota stop, or Codex without a time).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn auto_continue_with_probe(
        &self,
        session: &str,
        kind: &str,
        acct: &str,
        env: BTreeMap<String, String>,
        model: Option<String>,
        remote: bool,
        generation: u64,
        conversation: Option<String>,
        turn: u64,
        reset_at: Option<u64>,
    ) {
        if reset_at.is_some() || remote || !self.auto_continue.load(Ordering::Relaxed) || !matches!(kind, "codex" | "agy") {
            self.auto_continue(session, generation, conversation, turn, reset_at);
            return;
        }
        let (me, sid, kind, acct) = (self.me.clone(), session.to_string(), kind.to_string(), acct.to_string());
        let _ = std::thread::Builder::new().name("kelpie-limit-probe".into()).spawn(move || {
            let probed = crate::limit_reset::probe_external_reset_ms(&kind, &env, model.as_deref(), now_millis());
            if let Some(d) = me.upgrade() {
                if let Some(at) = probed {
                    d.agent_limits.lock().set_account(&kind, &acct, Some(at), now_millis());
                }
                d.auto_continue(&sid, generation, conversation, turn, probed);
            }
        });
    }

    /// A terminal whose turn ended on a screen-detected usage limit (agents without `StopFailure` hooks: Codex, Antigravity…).
    pub(super) fn term_limit(&self, session: &Session) {
        if let Some(limit) = session.take_limit() {
            let (sid, kind, acct, env, model, remote) = {
                let spec = session.spec.lock();
                (
                    spec.id.clone(),
                    spec.kind.clone(),
                     crate::agent_limits::account_key(&spec.kind, &spec.env),
                    spec.env.clone(),
                    spec.model.clone(),
                    spec.remote.is_some(),
                )
            };
            if !remote {
                self.agent_limits.lock().set_account(&kind, &acct, limit.reset_at, now_millis());
            }
            self.auto_continue_with_probe(&sid, &kind, &acct, env, model, remote, limit.run, limit.conversation, limit.turn, limit.reset_at);
        }
    }

    /// A chat whose turn ended on the usage limit (read from its lines; a terminal's comes from its hook or screen).
    pub(super) fn chat_limit(&self, chat: &ChatSession) {
        if let Some(limit) = chat.take_limit() {
            let (sid, kind, acct, env, model, remote) = {
                let spec = chat.spec.lock();
                (
                    spec.id.clone(),
                    spec.kind.clone(),
                    crate::agent_limits::account_key(&spec.kind, &spec.env),
                    spec.env.clone(),
                    spec.model.clone(),
                    spec.remote.is_some(),
                )
            };
            if !remote {
                self.agent_limits.lock().set_account(&kind, &acct, limit.reset_at, now_millis());
            }
            self.auto_continue_with_probe(&sid, &kind, &acct, env, model, remote, limit.run, limit.conversation, limit.turn, limit.reset_at);
        }
    }

    /// Until when `agent`'s currently configured launch account is usage-limited, for the roster's pick.
    pub(crate) fn agent_limited_until(&self, agent: &str) -> Option<u64> {
        let acct = self
            .mobile
            .catalogue_agent(agent)
            .map(|(_, env)| crate::agent_limits::account_key(agent, &env))
            .unwrap_or_else(|| "default".into());
        self.agent_limits.lock().limited_account_until(agent, &acct, now_millis())
    }

    /// The session's timer goes (it was closed or is starting again): the app is told why.
    pub(super) fn drop_timer(&self, session: &str, reason: &str) {
        if self.scheduled.cancel(session) {
            self.broadcast("scheduled.updated", json!({"session": session, "at": null, "result": "cancelled", "reason": reason}));
        }
    }

    /// `session.set_env_restart`: gives a stopped coding-CLI terminal session another account's
    /// config home (`claude`/`codex`/`omp`) or swap-account tag (`agy`/`devin`) and starts it again.
    /// `carry_on`: the usage limit stopped it, so `continue` goes with the resumed conversation.
    pub(super) fn set_env_restart(&self, handle: u32, env: &Value, carry_on: bool) -> Result<SessionInfo> {
        let Entry::Term(session) = self.entry(handle)? else { bail!("only terminal sessions can change account") };
        anyhow::ensure!(!session.is_alive(), "stop the session first");
        let (kind, var, remote) = {
            let spec = session.spec.lock();
            let var = match spec.kind.as_str() {
                "claude" => "CLAUDE_CONFIG_DIR",
                "codex" => "CODEX_HOME",
                "omp" => "OMP_PROFILE",
                "agy" | "devin" => "KELPIE_ACCOUNT",
                other => bail!("{other} sessions have no account to switch"),
            };
            (spec.kind.clone(), var, spec.remote.is_some())
        };
        anyhow::ensure!(!remote, "a session on another machine keeps its account");
        let map = env.as_object().ok_or_else(|| anyhow!("env must be an object"))?;
        anyhow::ensure!(
            map.keys().all(|k| k == var || (matches!(kind.as_str(), "claude" | "codex" | "omp") && k == "KELPIE_ACCOUNT")),
            "only {var} can change"
        );
        let valid_tag = |s: &str| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let valid_omp = |s: &str| {
            let ok = !s.is_empty()
                && s.len() <= 64
                && s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
            let stem = s.split('.').next().unwrap_or_default().to_uppercase();
            let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || ((stem.starts_with("COM") || stem.starts_with("LPT")) && !stem[3..].is_empty() && stem[3..].chars().all(|c| c.is_ascii_digit()));
            ok && !reserved
        };
        let value = match map.get(var) {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) if matches!(kind.as_str(), "claude" | "codex") => {
                anyhow::ensure!(std::path::Path::new(v).is_absolute() && std::path::Path::new(v).is_dir(), "{var} must be an existing folder");
                Some(v.clone())
            }
            Some(Value::String(v)) if kind == "omp" => {
                if v.is_empty() {
                    None
                } else {
                    anyhow::ensure!(valid_omp(v), "invalid OMP_PROFILE");
                    Some(v.clone())
                }
            }
            Some(Value::String(v)) => {
                if v.is_empty() {
                    None
                } else {
                    anyhow::ensure!(valid_tag(v), "invalid KELPIE_ACCOUNT");
                    Some(v.clone())
                }
            }
            Some(_) => bail!("invalid {var}"),
        };
        let tag_update: Option<Option<String>> = if var != "KELPIE_ACCOUNT" && map.contains_key("KELPIE_ACCOUNT") {
            match map.get("KELPIE_ACCOUNT") {
                None | Some(Value::Null) => Some(None),
                Some(Value::String(t)) if t.is_empty() => Some(None),
                Some(Value::String(t)) => {
                    anyhow::ensure!(valid_tag(t), "invalid KELPIE_ACCOUNT");
                    Some(Some(t.clone()))
                }
                Some(_) => bail!("invalid KELPIE_ACCOUNT"),
            }
        } else {
            None
        };
        let (prev_env, prev_conv) = {
            let spec = session.spec.lock();
            (spec.env.clone(), spec.agent_session_id.clone())
        };
        {
            let mut spec = session.spec.lock();
            match value {
                Some(v) => {
                    spec.env.insert(var.into(), v);
                }
                None => {
                    spec.env.remove(var);
                }
            }
            if let Some(tag) = tag_update {
                match tag {
                    Some(t) => {
                        spec.env.insert("KELPIE_ACCOUNT".into(), t);
                    }
                    None => {
                        spec.env.remove("KELPIE_ACCOUNT");
                    }
                }
            }
            // Switching CODEX_HOME to an account folder that does not hold this thread's rollout
            // cannot run `codex resume <id>` there; start fresh instead of exiting with an error.
            if kind == "codex" {
                if let Some(id) = spec.agent_session_id.as_deref() {
                    if !agents::codex_thread_saved_in_env(id, &spec.env) {
                        spec.agent_session_id = None;
                    }
                }
            }
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
        // A restart that fails leaves the session as it was.
        self.restart_saying(handle, carry_on.then_some(CONTINUE_TEXT)).inspect_err(|_| {
            let mut spec = session.spec.lock();
            spec.env = prev_env;
            spec.agent_session_id = prev_conv;
        })
    }
}

impl Daemon {
    /// `session.side_question`: opens the one temporary read-only agent a main session may have.
    /// It shares the main session's folder and project, gets no Kelpie sub-session tools, and is hidden
    /// from sub-session behaviour by `spec.side`; the window finds it by its parent id.
    pub fn side_question(&self, params: &Value) -> Result<SessionInfo> {
        let parent_id = params.get("parent_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("session.side_question needs parent_id"))?;
        let kind = params.get("kind").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("session.side_question needs kind"))?;
        let prompt = params.get("prompt").and_then(Value::as_str).unwrap_or("");
        anyhow::ensure!(!prompt.trim().is_empty(), "ask something first");
        anyhow::ensure!(prompt.len() <= 32_000, "the question is too long");
        let parent = self.by_id(parent_id).ok_or_else(|| anyhow!("the session no longer exists"))?;
        let parent_spec = parent.spec();
        anyhow::ensure!(parent.info().alive, "the session is not running");
        anyhow::ensure!(parent_spec.remote.is_none(), "side questions are not available for sessions on another machine");
        anyhow::ensure!(!parent_spec.side, "a side question cannot have another side question");
        anyhow::ensure!(agents::preset_for(&parent_spec.kind).is_some(), "side questions are only available for agent sessions");
        let preset = agents::preset_for(kind).ok_or_else(|| anyhow!("unknown agent {kind}"))?;
        anyhow::ensure!(!preset.read_only.is_empty(), "{kind} has no read-only mode Kelpie trusts");
        anyhow::ensure!(
            !self.sessions.read().values().any(|e| {
                let spec = e.spec();
                spec.side && spec.parent.as_deref() == Some(parent_id) && e.info().alive
            }),
            "this session already has a side question"
        );
        // The same machine/run admission and the same sub-session caps as a child, although a side
        // question is not a sub-session the parent can see or control.
        self.admit_sub_session(parent_id, &parent_spec, &parent_spec.cwd, Some(kind))?;
        let _slot = self.reserve_slot(parent_id, &parent_spec)?;
        let mut args: Vec<String> = preset.read_only.iter().map(|a| (*a).to_string()).collect();
        if let Some(model) = params.get("model").and_then(Value::as_str).filter(|m| !m.trim().is_empty()) {
            args.extend(crate::subs::model_args(kind, model).map_err(anyhow::Error::msg)?);
        }
        let depth = parent_spec.depth.saturating_add(1);
        let create = json!({
            "project_id": parent_spec.project_id,
            "name": params.get("name").and_then(Value::as_str).map(str::to_string).or(Some("Side question".to_string())),
            "kind": kind,
            "cwd": parent_spec.cwd,
            "args": args,
            "env": side_question_env(params, &parent_spec, kind),
            "prompt": prompt,
            "restricted": parent_spec.restricted,
            "side": true,
        });
        self.create_inner(create, Some((parent_id.to_string(), depth)), true)
    }

    pub fn create(&self, params: Value) -> Result<SessionInfo> {
        self.create_inner(params, None, false)
    }

    /// `create`, for a session the phone `device` (named `name`) started from the launch catalogue (`mobile`'s `new_session`). The audit log
    /// gets `summary` of the new session's id (`session_new`), and only then the app hears `mobile.session_started` and says which phone
    /// started what: an app that heard it has already seen its audit line go by, and does not show it again when it reads back the starts it
    /// missed while closed. Phones see the new session in their list, as any other.
    pub fn create_for_phone(&self, params: Value, device: &str, name: &str, summary: impl FnOnce(&str) -> String) -> Result<SessionInfo> {
        let info = self.create_inner(params, None, false)?;
        self.mobile.audit(device, "session_new", &summary(&info.spec.id));
        self.broadcast("mobile.session_started", json!({"id": info.spec.id, "device": device, "name": name, "kind": info.spec.kind, "project_id": info.spec.project_id}));
        Ok(info)
    }

    /// `create`, for a session a program opened with `sub.spawn`: `lineage` is its parent's id and its own depth.
    /// Only the daemon sets it; `session.create` has no such parameter.
    pub(super) fn create_inner(&self, params: Value, lineage: Option<(String, u8)>, side: bool) -> Result<SessionInfo> {
        let p: CreateParams = serde_json::from_value(params).context("session.create params")?;
        let model = model_from_args(&p.args);
        let chat_argv = p.chat_argv;
        let fork_from = p.fork_from;
        // What the replaced session was among the sub-sessions: the daemon's own lineage for a spawn wins, and an id it does not
        // know carries nothing.
        let replaced = p.lineage_from.as_deref().filter(|_| lineage.is_none()).and_then(|id| self.by_id(id)).map(|e| e.spec());
        let place = place_among_subs(lineage, replaced.as_ref());
        let mut spec = SessionSpec {
            id: p.id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            project_id: p.project_id,
            name: p.name,
            kind: p.kind,
            cwd: p.cwd,
            args: p.args,
            env: p.env,
            model,
            agent_session_id: p.agent_session_id,
            created_at: now_millis(),
            remote: p.remote,
            restricted: p.restricted,
            parent: place.0,
            depth: place.1,
            report: place.2,
            switching: false,
            dispatch_id: p.dispatch_id,
            forked_from: None,
            side,
            task: None,
        };
        if self.by_id(&spec.id).is_some() {
            bail!("session id {} already exists", spec.id);
        }
        // A closed parent's id stays on its children as history: a new session must not take it over (it would
        // be taken for that parent by `sub.close` and receive its children's reports).
        if self.sessions.read().values().any(|e| e.spec().parent.as_deref() == Some(spec.id.as_str())) {
            bail!("session id {} belongs to the history of a sub-session", spec.id);
        }
        // A fork of another session's conversation: the original must be a local session of the same agent, one whose
        // conversation id is known and saved. The copy's own conversation id is arranged here (`resume` below).
        let mut fork_conv: Option<String> = None;
        if let Some(from_id) = fork_from.as_deref() {
            fork_conv = Some(self.prepare_fork(&mut spec, chat_argv.is_some(), from_id)?);
        }
        // A session that replaces another (a conversation moved between views) keeps the fork lineage of the replaced one.
        if spec.forked_from.is_none() {
            spec.forked_from = replaced.as_ref().and_then(|r| r.forked_from.clone());
        }
        let handle = self.next_handle.fetch_add(1, Ordering::Relaxed);
        let entry = if let Some(argv) = chat_argv {
            anyhow::ensure!(!argv.is_empty(), "chat_argv is empty");
            let argv = if spec.kind == "claude" && spec.remote.is_none() { agents::claude_chat_argv(argv, &spec.env) } else { argv };
            // A fork's chat argv carries no resume flag of the app's own: the daemon adds the fork flags.
            let argv = match fork_conv.as_deref() {
                Some(conv) => {
                    let mut argv = argv;
                    argv.extend(agents::resume_args(&spec.kind, &Resume::Fork { from: conv, new: spec.agent_session_id.as_deref() }, agents::preset_for(&spec.kind)));
                    argv
                }
                None => argv,
            };
            // A chat switched to bypass is started again with the flag in this command line, not in `args`.
            let yolo = agents::preset_for(&spec.kind).map_or(&[][..], |p| p.yolo);
            let (skips, bypass) = crate::subs::launch_permissions(&spec.kind, yolo, &argv);
            // Kelpie's tools, while sub-sessions or browser control are allowed. The permission check above looks at the command line as
            // the app sent it: what is added here is not a permission.
            let tools = self.agent_tools_on() && spec.remote.is_none() && !spec.side;
            let argv = if tools { agents::chat_with_sub_tools(argv, &self.exe, &self.data_dir)? } else { argv };
            let env = if tools { vec![("KELPIE_CLI".to_string(), self.exe.to_string_lossy().into_owned())] } else { Vec::new() };
            let spec_id = spec.id.clone();
            let chat = ChatSession::new(handle, spec);
            chat.set_launch_permissions(skips, bypass);
            // An ACP agent is told about Kelpie's tools in the conversation it opens: the daemon adds the server to that call.
            if tools {
                let token = crate::auth::session_token(&spec_id);
                let key = kelpie_proto::endpoint_key(&kelpie_proto::endpoint());
                chat.set_acp_mcp(Some(agents::acp_mcp_server(&self.exe, &spec_id, &token, &key, &agents::daemon_location_env())));
            }
            chat.spawn(&agents::platform_argv(argv)?, &env)?;
            Entry::Chat(chat)
        } else {
            let fresh = Self::preset_conversation(&mut spec);
            let resume = match fork_conv.as_deref() {
                Some(conv) => Resume::Fork { from: conv, new: spec.agent_session_id.as_deref() },
                None => match spec.agent_session_id.as_deref() {
                    Some(id) if fresh => Resume::New(id),
                    Some(_) => Self::resume_for(&spec),
                    None => Resume::None,
                },
            };
            let launch = Self::launch_for(&spec, resume, p.prompt.as_deref(), &self.exe, &self.data_dir, self.agent_tools_on() && !spec.side)?;
            let session = Session::new(handle, spec, p.cols, p.rows);
            session.spawn(&launch)?;
            Entry::Term(session)
        };
        let info = entry.info();
        self.sessions.write().insert(handle, entry);
        if let Some(old) = &replaced {
            self.hand_over_lineage(&old.id, &info);
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
        if !info.spec.side {
            self.notifier.seed(&info);
            self.checkpoint_baseline(&info.spec, "spawn");
        }
        self.broadcast("session.updated", serde_json::to_value(&info)?);
        Ok(info)
    }

    /// Session `new` replaces `old` (the same conversation, in the other view): its sub-sessions now belong to `new`, its mail and
    /// its "allow for this session" follow, and `old` is no longer anybody's sub-session (its own end must not be reported to its
    /// parent, nor count as a sub-session's end). The next tick tells the apps about the children's new parent.
    pub(super) fn hand_over_lineage(&self, old: &str, new_info: &SessionInfo) {
        let new = new_info.spec.id.as_str();
        let entries: Vec<Entry> = self.sessions.read().values().cloned().collect();
        let mut was: Option<(u32, Option<String>)> = None;
        for entry in entries {
            let (lock, handle) = match &entry {
                Entry::Term(s) => (&s.spec, s.handle),
                Entry::Chat(c) => (&c.spec, c.handle),
            };
            let mut spec = lock.lock();
            if spec.id == old {
                was = Some((handle, spec.parent.take()));
                spec.depth = 0;
                spec.report = None;
                spec.switching = false;
            } else {
                if spec.parent.as_deref() == Some(old) && spec.id != new {
                    spec.parent = Some(new.to_string());
                }
                // Forks of the replaced session point at the one that continues its conversation.
                if spec.id != new && spec.forked_from.as_ref().is_some_and(|ff| ff.session == old) {
                    spec.forked_from.as_mut().unwrap().session = new.to_string();
                }
            }
        }
        // Runs the old session made go on with the new one as their creator (their gate looks the creator up).
        let moved: Vec<String> = {
            let mut runs = self.runs.lock();
            runs.list.iter_mut().filter(|r| r.creator.as_deref() == Some(old)).map(|r| {
                r.creator = Some(new.to_string());
                r.id.clone()
            }).collect()
        };
        self.runs_changed(&moved);
        self.subs.transfer(old, new);
        self.subs.end_handover(old);
        // The parent is told once, and in words: its handle for this child is the old one, which is closed now.
        if let Some((old_handle, Some(parent))) = was {
            if let Some(parent) = self.by_id(&parent) {
                let view = if new_info.chat { "chat view" } else { "terminal" };
                let text = format!("continues in the {view} as #{} (the same conversation); #{old_handle} is closed. Use #{} or its name from now on.", new_info.handle, new_info.handle);
                let mail = crate::subs::NewMail { from_id: new.to_string(), from_label: self.session_tag(new_info), kind: crate::subs::MailKind::Report, status: Some("continues".into()), text };
                if let Err(e) = self.subs.mail.lock().add(&parent.spec().id, mail, Instant::now(), now_millis(), false) {
                    tracing::debug!("hand-over note not queued: {e}");
                }
            }
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
    }

    /// Resolves a local Devin session's exact `agent_session_id` from `<devin_cli_dir>/session_locks/<slug>.lock`
    /// by PID (and optionally from `devin list --format json` on restart), skipping IDs owned by sibling panes.
    pub(super) fn sync_devin_session_id(&self, session: &Arc<Session>, allow_cli_fallback: bool) -> bool {
        let (kind, remote, current, cwd, env) = {
            let spec = session.spec.lock();
            (spec.kind.clone(), spec.remote.is_some(), spec.agent_session_id.clone(), spec.cwd.clone(), spec.env.clone())
        };
        if remote || kind != "devin" {
            return false;
        }
        let pids = session.active_or_last_pids();
        let cli_dir = crate::devin::cli_dir(&env);
        if let Some(cur) = current.as_deref() {
            // While alive, keep the known slug as long as its `.lock` still belongs to this process tree
            // (re-scan only if the user ran `/new` or `/resume` inside Devin and moved the lock).
            if !session.is_alive() || cli_dir.as_deref().is_none_or(|d| crate::devin::lock_matches_pids(d, cur, &pids)) {
                return false;
            }
        }
        let excluded: HashSet<String> = self
            .sessions
            .read()
            .iter()
            .filter(|(h, _)| **h != session.handle)
            .filter_map(|(_, e)| e.spec().agent_session_id)
            .collect();
        let found = cli_dir
            .as_deref()
            .and_then(|d| crate::devin::session_id_for_pids(d, &pids, &excluded))
            .or_else(|| if allow_cli_fallback && current.is_none() { crate::devin::discover_from_cli_list(&cwd, &excluded) } else { None });
        let Some(slug) = found else { return false };
        let mut spec = session.spec.lock();
        if spec.agent_session_id.as_deref() == Some(slug.as_str()) {
            return false;
        }
        spec.agent_session_id = Some(slug);
        self.meta_dirty.store(true, Ordering::Relaxed);
        true
    }

    pub fn restart(&self, handle: u32) -> Result<SessionInfo> {
        self.restart_saying(handle, None)
    }

    /// Whether a prompt sent with `resume` reaches the conversation this session had. "The folder's latest" is that one only
    /// while no other session of the same agent runs in the folder.
    pub(super) fn resumes_own_conversation(&self, spec: &SessionSpec, resume: &Resume) -> bool {
        match resume {
            Resume::Id(_) => true,
            Resume::Latest => !self.sessions.read().values().any(|e| {
                let info = e.info();
                info.alive && info.spec.id != spec.id && info.spec.kind == spec.kind && info.spec.cwd == spec.cwd
            }),
            _ => false,
        }
    }

    /// [`Self::restart`], with a first message for the resumed conversation. It is left out when that conversation cannot be
    /// resumed for certain: nothing is ever said to a new or another one.
    fn restart_saying(&self, handle: u32, prompt: Option<&str>) -> Result<SessionInfo> {
        let Entry::Term(session) = self.entry(handle)? else { bail!("chat sessions cannot be restarted") };
        anyhow::ensure!(!session.spec.lock().side, "a side question is temporary; ask it again");
        anyhow::ensure!(!session.is_alive(), "session is still running");
        self.sync_devin_session_id(&session, true);
        // A local session from before ids were preset, whose conversation the app could not
        // find either, starts a new one with a known id. One over SSH keeps resuming the
        // folder's latest conversation, which is the one it had.
        let spec = {
            let mut spec = session.spec.lock();
            if spec.remote.is_none() && Self::preset_conversation(&mut spec) {
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
            spec.clone()
        };
        if spec.remote.is_none() && spec.kind == "devin" {
            if let (Some(cli_dir), Some(id)) = (crate::devin::cli_dir(&spec.env), spec.agent_session_id.as_deref()) {
                crate::devin::clean_stale_lock(&cli_dir, id);
            }
        }
        let resume = Self::resume_for(&spec);
        let prompt = prompt.filter(|_| self.resumes_own_conversation(&spec, &resume));
        let launch = Self::launch_for(&spec, resume, prompt, &self.exe, &self.data_dir, self.agent_tools_on())?;
        // `switched`: its `continue` went with this start, so the app has nothing to report as not sent.
        self.drop_timer(&spec.id, if prompt.is_some() { "switched" } else { "restarted" });
        // The program starts below the old output, which stays readable above it. A resumed agent
        // redraws only the latest part of its conversation (Claude Code shows about a screenful),
        // so clearing the scrollback here would lose everything said before the restart.
        if matches!(spec.kind.as_str(), "shell" | "custom") {
            session.ingest(b"\x1b[0m\r\n\x1b[2m--- restarted ---\x1b[0m\r\n");
        } else {
            session.ingest(b"\x1b[0m\r\n\x1b[2m--- resumed ---\x1b[0m\r\n");
        }
        session.spawn(&launch)?;
        self.checkpoint_baseline(&spec, "restart");
        Ok(session.info())
    }

    /// Side questions whose main session ended or went away. Called once a second by the ticker:
    /// natural exits take the temporary side session with them just as an explicit close does.
    pub(super) fn close_ended_sides(&self) {
        let sides: Vec<(u32, String)> = self
            .sessions
            .read()
            .iter()
            .filter_map(|(h, e)| {
                let spec = e.spec();
                spec.side.then(|| spec.parent.clone()).flatten().map(|parent| (*h, parent))
            })
            .collect();
        for (handle, parent) in sides {
            let gone = self.by_id(&parent).is_none_or(|p| !p.info().alive);
            if gone {
                let _ = self.close(handle);
            }
        }
    }

    pub fn close(&self, handle: u32) -> Result<()> {
        // A side question belongs to its main session's lifetime: closing the main session closes it first.
        let parent_id = self.sessions.read().get(&handle).map(|entry| entry.spec().id);
        let side_handles: Vec<u32> = parent_id
            .map(|id| {
                self.sessions
                    .read()
                    .iter()
                    .filter_map(|(h, e)| (e.spec().side && e.spec().parent.as_deref() == Some(id.as_str())).then_some(*h))
                    .collect()
            })
            .unwrap_or_default();
        for side in side_handles {
            let _ = self.close(side);
        }
        let entry = self.sessions.write().remove(&handle).ok_or_else(|| anyhow!("no session {handle}"))?;
        self.notifier.forget(handle);
        self.record_sub_close(&entry);
        // Boards are memory only: a lead's own board goes with it, and a parent board goes once its last live child closes.
        let closed = entry.spec();
        {
            let mut boards = self.subs.boards.lock();
            boards.drop_board(&closed.id);
            if let Some(parent) = closed.parent.as_deref() {
                let has_live_child = self.sessions.read().values().any(|e| e.info().alive && e.spec().parent.as_deref() == Some(parent));
                if !has_live_child {
                    boards.drop_board(parent);
                }
            }
        }
        // Its mail, grants and the requests it was waiting on go; its children stay (they keep `parent` as history).
        for request in self.subs.forget(&entry.spec().id) {
            self.broadcast("sub.request_done", json!({"id": request, "decision": "cancelled"}));
        }
        self.drop_timer(&entry.spec().id, "exited");
        entry.kill();
        self.store.remove_snapshot(&entry.spec().id);
        // Waits for a snapshot of its repository that is running: not on this request's worker.
        let (checkpoints, id, now) = (self.checkpoints.clone(), entry.spec().id, now_millis());
        let _ = std::thread::Builder::new().name("kelpie-checkpoint-drop".into()).spawn(move || checkpoints.close_session(&id, now));
        // The windows of the programs it started are asked to close; the helper runs on a thread of its own, never on this request's worker.
        if self.window.has_session(&entry.spec().id) {
            let (window, id) = (self.window.clone(), entry.spec().id);
            let _ = std::thread::Builder::new().name("kelpie-window-close".into()).spawn(move || crate::window_agent::end_session(&window, &id));
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
        self.broadcast_event("session.closed", json!({"handle": handle}), Some((&entry.spec().id, entry.spec().side)));
        Ok(())
    }

    pub fn update_spec(&self, handle: u32, params: &Value) -> Result<SessionInfo> {
        let entry = self.entry(handle)?;
        let spec_lock = match &entry {
            Entry::Term(s) => &s.spec,
            Entry::Chat(c) => &c.spec,
        };
        {
            let mut spec = spec_lock.lock();
            if let Some(name) = params.get("name") {
                spec.name = name.as_str().map(str::to_string);
            }
            if let Some(project) = params.get("project_id") {
                spec.project_id = project.as_str().map(str::to_string);
            }
            if let Some(id) = params.get("agent_session_id") {
                spec.agent_session_id = id.as_str().map(str::to_string);
            }
            // The app is about to stop this session to continue its conversation in the other view (see `SessionSpec::switching`).
            if let Some(on) = params.get("handover").and_then(Value::as_bool) {
                spec.switching = on;
                self.subs.set_handover(&spec.id, on, Instant::now());
            }
            if let Some(args) = params.get("args").and_then(Value::as_array) {
                spec.args = args.iter().filter_map(|a| a.as_str().map(str::to_string)).collect();
            }
            if let Some(model) = params.get("model") {
                spec.model = model.as_str().map(str::to_string);
            }
            if let Some(acct) = params.get("kelpie_account") {
                match acct.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(tag) if tag.len() <= 64 && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') => {
                        spec.env.insert("KELPIE_ACCOUNT".into(), tag.to_string());
                    }
                    None => {
                        spec.env.remove("KELPIE_ACCOUNT");
                    }
                    Some(_) => {}
                }
            }
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
        // Spec changes are user-visible: broadcast now (via tick, so the 250 ms ticker does not
        // send the same change a second time).
        let ticked = match &entry {
            Entry::Term(s) => s.tick(Instant::now()),
            Entry::Chat(c) => c.tick(Instant::now()),
        };
        if let Some(info) = &ticked {
            self.observe(info, Instant::now());
        }
        if let Some(v) = ticked.and_then(|i| serde_json::to_value(&i).ok()) {
            self.broadcast("session.updated", v);
        }
        Ok(entry.info())
    }

    /// Learns what a session was asked to do from the hooks that have a prompt behind them, and names it (`SessionSpec::task`). Sessions
    /// of one project that were sent the same brief are named again together, by what differs.
    fn task_hook(&self, session: &Arc<Session>, event: &str, payload: &Value, conversation: Option<&str>) {
        if !matches!(event, "UserPromptSubmit" | "PreToolUse" | "Stop" | "SessionStart") {
            return;
        }
        let spec = session.spec.lock().clone();
        // A remote agent's file is on its own computer.
        let path = payload.get("transcript_path").and_then(Value::as_str).filter(|_| spec.remote.is_none());
        let file = task_label::conversation_file(path, conversation);
        let prompt = payload.get("prompt").and_then(Value::as_str).filter(|_| event == "UserPromptSubmit");
        if !session.learn_prompts(prompt, file) {
            return;
        }
        let place = |s: &SessionSpec| s.project_id.clone().unwrap_or_else(|| s.cwd.clone());
        let here = place(&spec);
        let peers: Vec<(Arc<Session>, String)> = self
            .sessions
            .read()
            .values()
            .filter_map(|e| if let Entry::Term(s) = e { Some(s.clone()) } else { None })
            .filter(|s| place(&s.spec.lock()) == here)
            .filter_map(|s| s.first_prompt().map(|p| (s, p)))
            .collect();
        for (i, (peer, prompt)) in peers.iter().enumerate() {
            let others: Vec<&str> = peers.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, (_, p))| p.as_str()).collect();
            let mut spec = peer.spec.lock();
            // A name that already tells it apart stays, also when the others are gone: agents and the person know it by that.
            if spec.task.as_ref().is_some_and(|t| *t != task_label::short(prompt)) {
                continue;
            }
            let label = task_label::label(prompt, &others);
            if !label.is_empty() && spec.task.as_ref() != Some(&label) {
                spec.task = Some(label);
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
        }
    }

    /// `kelpied hook` reports from Claude Code / Codex running inside a session.
    pub fn hook(&self, params: &Value) -> Result<()> {
        let session_id = param(params, "session_id")?.as_str().unwrap_or_default();
        let agent = params.get("agent").and_then(Value::as_str).unwrap_or("");
        let payload = params.get("payload").cloned().unwrap_or(Value::Null);
        let Some(Entry::Term(session)) = self.by_id(session_id) else { return Ok(()) };
        // `auth` adds `verified`: true when the caller proved it is this session (its token), false for a
        // claimed id. Only a proof makes the session strict; a caller with the user's token proves nothing
        // about the agent. Once strict, unproven reports change nothing, not even the conversation id.
        let (proven, claimed) = (params.get("verified") == Some(&Value::Bool(true)), params.get("verified") == Some(&Value::Bool(false)));
        if !session.accepts_report(!claimed, proven) {
            return Ok(());
        }
        let event = payload
            .get("hook_event_name")
            .or_else(|| payload.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        tracing::debug!(session_id, agent, event, keys = ?payload.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()), "hook");
        let agent_conv = match agent {
            "claude" => payload.get("session_id"),
            "codex" => payload.get("thread-id").or_else(|| payload.get("thread_id")),
            _ => None,
        }
        .and_then(Value::as_str);
        if let Some(conv) = agent_conv {
            let before = session.spec.lock().agent_session_id.replace(conv.to_string());
            if before.as_deref() != Some(conv) {
                if before.is_some() {
                    session.forget_prompts();
                }
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
        }
        self.task_hook(&session, event, &payload, agent_conv);
        // Claude's SessionStart carries the model (string or {id, display_name}).
        let model = payload.get("model").and_then(|m| m.as_str().map(str::to_string).or_else(|| {
            m.get("display_name").or_else(|| m.get("id")).and_then(Value::as_str).map(str::to_string)
        }));
        if let Some(model) = model {
            let mut spec = session.spec.lock();
            if spec.model.as_deref() != Some(model.as_str()) {
                spec.model = Some(model);
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
        }
        // What a hook says is about to run is what an approval card labels.
        session.request_hook(event, &payload);
        self.usage_hook(session_id, &payload);
        let project = { let spec = session.spec.lock(); spec.project_id.clone().unwrap_or_else(|| spec.cwd.clone()) };
        self.resource_hook(session_id, agent, event, &payload, &project);
        if let Some(status) = hook_event_status(agent, event, &payload) {
            let payload_limited = crate::status::hook_payload_limited(agent, event, &payload);
            // Claude announces a turn that a background message began like a prompt, with the notice as its text.
            let woken = event == "UserPromptSubmit" && payload.get("prompt").and_then(Value::as_str).is_some_and(|p| p.trim_start().starts_with("<task-notification>"));
            session.set_hook_status_by(status, hook_event_failed(event) || payload_limited, woken);
            if hook_event_limited(event, &payload) || payload_limited {
                session.set_limited();
                if session.info().limited {
                    let text: Vec<&str> = ["last_assistant_message", "last-assistant-message", "error_details"]
                        .iter()
                        .filter_map(|k| payload.get(*k).and_then(Value::as_str))
                        .collect();
                    let (conversation, acct, env, model, remote) = {
                        let spec = session.spec.lock();
                        (
                            spec.agent_session_id.clone(),
                            crate::agent_limits::account_key(agent, &spec.env),
                            spec.env.clone(),
                            spec.model.clone(),
                            spec.remote.is_some(),
                        )
                    };
                    // Another computer's agent prints that computer's clock, which this one cannot read.
                    let reset_at = if remote { None } else { crate::limit_reset::reset_at_ms(&text.join("\n")) };
                    if !remote {
                        self.agent_limits.lock().set_account(agent, &acct, reset_at, now_millis());
                    }
                    self.auto_continue_with_probe(session_id, agent, &acct, env, model, remote, session.generation(), conversation, session.turn_seq(), reset_at);
                }
            }
            // The one signal that a sub-session's turn really ended.
            if matches!((agent, event), ("claude", "Stop" | "StopFailure") | ("codex", "agent-turn-complete")) && !session.spec.lock().side {
                self.sub_turn_ended(&Entry::Term(session.clone()), Instant::now());
            }
        }
        // The app reads the conversation's usage when a turn moves on (it debounces).
        if !event.is_empty() {
            self.broadcast("session.turn", turn_event(session_id, event, &payload, agent_conv));
        }
        Ok(())
    }
}

impl Daemon {
    pub(super) fn session_rpc(self: &Arc<Self>, client: u64, tx: &ClientTx, id: &Value, method: &str, params: Value) -> Result<Option<Value>> {
        Ok(Some(match method {
            "session.schedule_continue" => {
                let at = param(&params, "at")?.as_u64().ok_or_else(|| anyhow!("bad reset time"))?;
                let source = param(&params, "source")?.as_str().unwrap_or_default();
                // The limit message's time is the daemon's own reading: the app gives the meter's or the person's.
                anyhow::ensure!(source != "message", "the reset time comes from the usage meter or is confirmed by the user");
                // The app fills in the meter's time by itself only while the person lets Kelpie continue by itself.
                anyhow::ensure!(source != "meter-auto" || self.auto_continue.load(Ordering::Relaxed), "continuing by itself is turned off");
                let (sid, generation, conversation, turn) = match self.entry(handle_of(&params)?)? {
                    Entry::Term(s) => {
                        anyhow::ensure!(s.info().limited, "the session is not stopped by a usage limit");
                        let spec = s.spec.lock();
                        (spec.id.clone(), s.generation(), spec.agent_session_id.clone(), s.turn_seq())
                    }
                    Entry::Chat(c) => {
                        let limit = c.limited_now().ok_or_else(|| anyhow!("the session is not stopped by a usage limit"))?;
                        (c.spec.lock().id.clone(), limit.run, limit.conversation, limit.turn)
                    }
                };
                let item = self.scheduled.schedule(&sid, generation, conversation, turn, at, source, now_millis())?;
                self.broadcast("scheduled.updated", json!({"session": sid, "at": item.fire_at, "source": item.source}));
                json!(item)
            }
            "session.cancel_scheduled" => {
                let sid = self.session_id_of(handle_of(&params)?).ok_or_else(|| anyhow!("no such session"))?;
                let cancelled = self.scheduled.decline(&sid);
                if cancelled {
                    self.broadcast("scheduled.updated", json!({"session": sid, "at": null, "result": "cancelled", "reason": "user"}));
                }
                json!(cancelled)
            }
            // The timers now, and the ones a daemon that stopped left behind (reported once).
            "session.scheduled" => json!({"timers": self.scheduled.list(), "lost": self.scheduled.take_lost()}),
            "session.set_env_restart" => serde_json::to_value(self.set_env_restart(handle_of(&params)?, params.get("env").unwrap_or(&Value::Null), params.get("continue").and_then(Value::as_bool).unwrap_or(false))?)?,
            "session.list" => serde_json::to_value(self.list())?,
            "session.side_question" => serde_json::to_value(self.side_question(&params)?)?,
            "session.create" => {
                // A program in a session opens a sub-session of it, through the same gates as `sub.spawn`. The user's
                // connections (app, scripts with the user token) create as ever.
                let caller = match self.client_roles.lock().get(&client) {
                    Some(crate::auth::Role::Session(caller)) => Some(caller.clone()),
                    _ => None,
                };
                if let Some(caller) = caller {
                    return self.session_create_from_session(tx, id, &caller, &params);
                }
                serde_json::to_value(self.create(params)?)?
            }
            "session.attach" => {
                let handle = handle_of(&params)?;
                match self.entry(handle)? {
                    Entry::Term(s) => {
                        let since = params.get("since_seq").and_then(Value::as_u64);
                        let interactive = params.get("interactive").and_then(Value::as_bool).unwrap_or(true);
                        s.attach(client, tx, id, since, interactive);
                    }
                    Entry::Chat(c) => c.attach(client, tx, id),
                }
                return Ok(None);
            }
            "session.detach" => {
                self.entry(handle_of(&params)?)?.detach(client);
                json!(true)
            }
            "session.input" => {
                let data = param(&params, "data")?.as_str().unwrap_or_default();
                self.input_gated(self.entry(handle_of(&params)?)?, data.as_bytes().to_vec());
                json!(true)
            }
            // An answer to the prompt a session waits on, from a quick-answer popover: typed only
            // while it still waits on that same prompt (`waiting_since`), so an answer given
            // elsewhere meanwhile (phone, terminal) or a prompt that changed never gets stray keys.
            "session.answer" => {
                let Entry::Term(s) = self.entry(handle_of(&params)?)? else { bail!("session.answer is for terminal sessions") };
                let since = params.get("waiting_since").and_then(Value::as_u64);
                // `key`: Esc or Enter alone (text goes through `typed_text`, which drops controls).
                let answer = match params.get("key").and_then(Value::as_str) {
                    Some(key) => Answer::Key(key),
                    None => Answer::Text(param(&params, "data")?.as_str().unwrap_or_default()),
                };
                let enter = params.get("enter").and_then(Value::as_bool) == Some(true);
                match s.answer(since, answer, enter) {
                    Ok(()) => json!(true),
                    Err(AnswerError::UnknownKey) => bail!("unknown key"),
                    Err(_) => bail!("the session no longer waits on that prompt"),
                }
            }
            "session.resize" => {
                let cols = param(&params, "cols")?.as_u64().unwrap_or(80) as u16;
                let rows = param(&params, "rows")?.as_u64().unwrap_or(24) as u16;
                if let Entry::Term(s) = self.entry(handle_of(&params)?)? {
                    s.resize(cols.clamp(2, 1000), rows.clamp(1, 500));
                }
                json!(true)
            }
            "session.focus" => {
                let focused = params.get("focused").and_then(Value::as_bool).unwrap_or(true);
                match self.entry(handle_of(&params)?)? {
                    Entry::Term(s) => s.set_focus(focused),
                    Entry::Chat(c) => c.set_focus(focused),
                }
                // A session brought on screen gets back what the contention ladder took at once.
                self.resources.wake();
                json!(true)
            }
            "session.set_unread" => {
                let unread = params.get("unread").and_then(Value::as_bool).unwrap_or(true);
                match self.entry(handle_of(&params)?)? {
                    Entry::Term(s) => s.set_unread(unread),
                    Entry::Chat(c) => c.set_unread(unread),
                }
                json!(true)
            }
            "session.kill" => {
                self.entry(handle_of(&params)?)?.kill();
                json!(true)
            }
            "session.close" => {
                self.close(handle_of(&params)?)?;
                json!(true)
            }
            "session.restart" => serde_json::to_value(self.restart(handle_of(&params)?)?)?,
            "session.update" => serde_json::to_value(self.update_spec(handle_of(&params)?, &params)?)?,
            "session.read" => match self.entry(handle_of(&params)?)? {
                Entry::Term(s) => {
                    // `lines`: that many lines including scrollback; default the visible screen.
                    let text = match params.get("lines").and_then(Value::as_u64) {
                        Some(n) => s.text_tail(n.clamp(1, crate::session::SCROLLBACK as u64) as usize),
                        None => s.screen_text(),
                    };
                    // `waiting_since` with the screen: an answer names the prompt it was shown.
                    json!({"text": text, "title": s.title(), "prompt": s.screen_prompt(), "waiting_since": s.info().waiting_since})
                }
                Entry::Chat(_) => bail!("session.read is for terminal sessions"),
            },
            other => bail!("unknown method {other}"),
        }))
    }
}
