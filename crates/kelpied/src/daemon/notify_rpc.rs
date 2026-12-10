use super::*;

impl Daemon {
    // ---------- notifications (see notify.rs) ----------

    /// An event the user should hear about. The app gets it for its inbox and desktop notification
    /// (`tell_app`), and the channels carry it off the computer. What a focused window already
    /// shows is not raised at all, so the desktop and the phone always agree.
    pub(super) fn raise(&self, ev: Raised, tell_app: bool) {
        use notify::Kind;
        let seen = ev.session.as_deref().is_some_and(|s| self.notifier.looking_at(s));
        if seen && matches!(ev.kind, Kind::Waiting | Kind::Finished | Kind::Error) {
            return;
        }
        if tell_app {
            self.broadcast("notify.event", ev.to_json());
        }
        if seen && ev.kind == Kind::Cost {
            return;
        }
        if self.notifier.wants_push(&ev, Instant::now()) {
            let ctx = self.push_context(&ev);
            self.notifier.send(&ev, &ctx);
        }
    }

    /// What a message needs to know around an event; read only for one that is being sent.
    pub(super) fn push_context(&self, ev: &Raised) -> notify::Context {
        let config = self.notifier.config();
        let telegram_link = config.telegram.enabled && config.telegram.mode != notify::TelegramMode::Alert;
        let mut ctx = notify::Context {
            phone_url: config.phone_link.then(|| self.mobile.running_url()).flatten(),
            telegram_url: telegram_link.then(|| self.mobile.running_url()).flatten(),
            ..Default::default()
        };
        ctx.project = ev.project_id.as_deref().and_then(|p| self.mobile.project_name(p));
        let Some(entry) = ev.session.as_deref().and_then(|s| self.by_id(s)) else { return ctx };
        let info = entry.info();
        let spec = &info.spec;
        let kind_label = agents::preset_for(&spec.kind).map_or(spec.kind.as_str(), |p| p.label);
        ctx.title = Some(notify::session_label(spec.name.as_deref(), info.title.as_deref(), &spec.kind, kind_label, spec.remote.as_ref().map(|r| r.dest.as_str())));
        if self.notifier.config().include_screen {
            if let Entry::Term(s) = &entry {
                let tail = s.text_tail(40);
                let lines: Vec<&str> = tail.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
                ctx.screen = Some(lines[lines.len().saturating_sub(14)..].join("\n"));
            }
        }
        ctx
    }

    /// One status change of a session, from the ticker or a spec update.
    pub(super) fn observe(&self, info: &SessionInfo, now: Instant) {
        if info.spec.side {
            return;
        }
        if let Some(ev) = self.notifier.observe(info, now) {
            self.raise(ev, true);
        }
    }

    /// A run's tasks that just began waiting for the user's approval.
    pub(super) fn announce_approvals(&self, run: &runs::Run) {
        let tasks: Vec<(String, String, bool)> = run.tasks.iter().map(|t| (t.id.clone(), t.title.clone(), t.status == TaskStatus::WaitingApproval)).collect();
        for ev in self.notifier.new_approvals(&run.id, &run.name, run.project_id.as_deref(), &tasks) {
            self.raise(ev, true);
        }
    }
}

impl Daemon {
    pub(super) fn notify_rpc(self: &Arc<Self>, client: u64, tx: &ClientTx, id: &Value, method: &str, params: Value) -> Result<Option<Value>> {
        Ok(Some(match method {
            "notify.get" => self.notifier.describe(params.get("reveal_topic").and_then(Value::as_bool) == Some(true)),
            "notify.set" => {
                let config = match params.get("config") {
                    Some(c) if !c.is_null() => Some(serde_json::from_value(c.clone()).context("notify config")?),
                    _ => None,
                };
                // `end_binding`: the person chose another Telegram mode than approvals, so a code shown for them binds nothing.
                let ends_binding = params.get("end_binding").and_then(Value::as_bool) == Some(true);
                self.notifier.update_choosing(config, params.get("secrets").unwrap_or(&Value::Null), ends_binding)?;
                self.notifier.describe(false)
            }
            // The verified app only (`auth::APP_ONLY`), then the person: it lets a Telegram account approve low-risk requests with no Face ID.
            // Turning it off is `notify.set` with another mode, which anyone of the user's may ask for.
            "notify.telegram_bind" => {
                self.after_verifying(client, tx, id, &params, crate::user_presence::Prompt::TelegramApprovals, |me| {
                    let v = me.notifier.telegram_bind()?;
                    me.mobile.audit("telegram", "telegram_bind_started", "a code to bind a Telegram account was shown");
                    Ok(v)
                })?;
                return Ok(None);
            }
            "notify.rotate_topic" => json!({"topic": self.notifier.rotate_topic()?}),
            "notify.clear" => {
                self.notifier.clear()?;
                self.notifier.describe(false)
            }
            // Sends on a thread of its own: a slow server holds no other request.
            "notify.test" => {
                let channel = notify::Channel::parse(param(&params, "channel")?.as_str().unwrap_or_default()).ok_or_else(|| anyhow!("unknown channel"))?;
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                std::thread::Builder::new().name("kelpie-notify-test".into()).spawn(move || {
                    let reply = match me.notifier.test(channel) {
                        Ok(()) => json!({"id": id, "result": true}),
                        Err(e) => json!({"id": id, "error": {"message": e}}),
                    };
                    let _ = tx.send(json_out(&reply));
                })?;
                return Ok(None);
            }
            // Only the app reads usage, so only it knows a session passed its cost cap: the
            // channels carry that on (the app shows it itself).
            "notify.report" => {
                anyhow::ensure!(param(&params, "kind")?.as_str() == Some("cost"), "unknown report");
                let sid = param(&params, "session")?.as_str().unwrap_or_default();
                let project = self.by_id(sid).and_then(|e| e.spec().project_id);
                let detail = params.get("detail").and_then(Value::as_str).map(|s| s.chars().take(200).collect());
                self.raise(Raised::cost(sid, project, detail), false);
                json!(true)
            }
            other => bail!("unknown method {other}"),
        }))
    }
}
