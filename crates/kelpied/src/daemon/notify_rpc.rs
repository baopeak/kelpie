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
