use super::*;

impl Daemon {
    // ---------- turn checkpoints (see checkpoints.rs) ----------

    /// Agents on this computer get snapshots; shells and sessions on another host do not.
    pub(super) fn checkpoint_eligible(spec: &SessionSpec) -> bool {
        spec.remote.is_none() && spec.kind != "shell"
    }

    /// Why a session has no snapshots when it never will (`None`: it can have them).
    pub(super) fn checkpoint_why(&self, sid: &str) -> Option<&'static str> {
        let spec = self.by_id(sid)?.spec();
        if spec.side {
            Some("side")
        } else if spec.remote.is_some() {
            Some("remote")
        } else if spec.kind == "shell" {
            Some("shell")
        } else if checkpoints::find_top(std::path::Path::new(&spec.cwd)).is_none() {
            Some("not-git")
        } else {
            None
        }
    }

    /// Where a session's history starts: its spawn or restart.
    pub(super) fn checkpoint_baseline(&self, spec: &SessionSpec, source: &str) {
        if !Self::checkpoint_eligible(spec) {
            return;
        }
        let now = now_millis();
        self.checkpoints.submit(checkpoints::Job { sid: spec.id.clone(), cwd: spec.cwd.clone(), kind: checkpoints::Kind::Baseline, source: source.into(), approximate: false, started: now, at: now });
    }

    /// A turn ended: Claude `Stop`, Codex `agent-turn-complete`, a chat's result, or (for agents
    /// that report nothing) the output going quiet after input. The status the ticker sees is
    /// the one boundary for all of them, so a hook report alone never starts a snapshot. A turn
    /// that ends waiting on the user or with the agent exiting counts too. For a guessed boundary
    /// (`typed`: something was typed since the last one) a repaint of a quiet screen is not a turn.
    pub(super) fn checkpoint_turn_end(&self, info: &SessionInfo, hooks: bool, typed: bool, started: u64) {
        if !Self::checkpoint_eligible(&info.spec) {
            return;
        }
        let at = now_millis();
        let (source, approximate) = if info.chat {
            ("chat", false)
        } else if hooks && matches!(info.spec.kind.as_str(), "claude" | "codex") {
            ("hook", false)
        } else {
            ("idle", true)
        };
        if approximate && !typed {
            return;
        }
        self.checkpoints.submit(checkpoints::Job { sid: info.spec.id.clone(), cwd: info.spec.cwd.clone(), kind: checkpoints::Kind::Turn, source: source.into(), approximate, started, at });
    }

    /// A turn is starting (Idle -> Working: a typed prompt, a chat message): a detection-only look at
    /// the folder, so what changed between turns is known even if the agent edits it too. A guessed
    /// boundary needs typing since the last one, as the end of a turn does.
    pub(super) fn checkpoint_turn_start(&self, info: &SessionInfo, hooks: bool, typed: bool) {
        if !Self::checkpoint_eligible(&info.spec) {
            return;
        }
        let guessed = !info.chat && !(hooks && matches!(info.spec.kind.as_str(), "claude" | "codex"));
        if guessed && !typed {
            return;
        }
        let now = now_millis();
        self.checkpoints.submit(checkpoints::Job { sid: info.spec.id.clone(), cwd: info.spec.cwd.clone(), kind: checkpoints::Kind::Start, source: "start".into(), approximate: false, started: now, at: now });
    }

    /// At startup, off the main path: snapshots of sessions that no longer exist go.
    pub fn collect_checkpoints(self: &Arc<Self>) {
        let known: std::collections::HashSet<String> = self.sessions.read().values().map(|e| e.spec().id).collect();
        let me = self.clone();
        let _ = std::thread::Builder::new().name("kelpie-checkpoint-gc".into()).spawn(move || {
            let removed = me.checkpoints.gc(&known);
            if removed > 0 {
                tracing::info!(removed, "removed checkpoints of sessions that no longer exist");
            }
        });
    }

    pub(super) fn session_label(&self, sid: &str) -> String {
        match self.by_id(sid) {
            Some(e) => label_of(&e.spec()),
            None => format!("a closed session ({})", sid.chars().take(6).collect::<String>()),
        }
    }

    /// What undo needs to know about the sessions around `sid`.
    pub(super) fn undo_ctx(&self, sid: &str) -> checkpoints::UndoCtx {
        // Output within the window status uses for "working" counts whatever a hook last said: a
        // report without the session's token (any program that knows its id) must not make a busy
        // agent look idle.
        let busy = |e: &Entry| {
            matches!(e.info().status, Status::Working | Status::Waiting) || matches!(e, Entry::Term(s) if s.output_within(Duration::from_millis(1500), Instant::now()))
        };
        let owner_working = self.by_id(sid).is_some_and(|e| busy(&e));
        let key = self.checkpoints.session_repo_key(sid);
        let others: Vec<String> = self
            .sessions
            .read()
            .values()
            .filter(|e| busy(e))
            .map(|e| e.spec())
            .filter(|spec| spec.id != sid && key.is_some() && checkpoints::find_top(std::path::Path::new(&spec.cwd)).map(|t| checkpoints::repo_key(&t)) == key)
            .map(|spec| spec.id)
            .collect();
        let working_others = others.into_iter().map(|id| { let name = self.session_label(&id); (id, name) }).collect();
        checkpoints::UndoCtx { owner_working, working_others }
    }

    pub(super) fn checkpoint_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        let sid = || param(params, "session").map(|v| v.as_str().unwrap_or_default().to_string());
        let n = || param(params, "n").and_then(|v| v.as_u64().map(|n| n as u32).ok_or_else(|| anyhow!("bad checkpoint number")));
        let name = |s: &str| self.session_label(s);
        Ok(match method {
            "checkpoint.status" => self.checkpoints.status(),
            "checkpoint.set_enabled" => {
                self.checkpoints.set_enabled(params.get("enabled").and_then(Value::as_bool), params.get("repo").and_then(Value::as_str));
                self.checkpoints.status()
            }
            "checkpoint.list" => {
                let sid = sid()?;
                self.checkpoints.list(&sid, self.checkpoint_why(&sid))
            }
            "checkpoint.owners" => self.checkpoints.owners(&sid()?, &name),
            "checkpoint.diff" => self.checkpoints.diff(&sid()?, n()?)?,
            "checkpoint.blob" => {
                let path = param(params, "path")?.as_str().unwrap_or_default();
                let flag = |k: &str| params.get(k).and_then(Value::as_bool).unwrap_or(false);
                self.checkpoints.blob(&sid()?, n()?, path, flag("base64"), flag("before"))?
            }
            "checkpoint.undo_plan" => {
                let sid = sid()?;
                self.checkpoints.undo_plan(&sid, n()?, &self.undo_ctx(&sid), &name)?
            }
            "checkpoint.undo" => {
                let sid = sid()?;
                let list = |k: &str| params.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>());
                let (paths, confirm) = (list("paths"), list("confirm").unwrap_or_default());
                let req = checkpoints::UndoRequest { n: n()?, paths: paths.as_deref(), confirm: &confirm, at: now_millis() };
                self.checkpoints.undo(&sid, &req, &self.undo_ctx(&sid), &name)?
            }
            "checkpoint.drop" => {
                let worktree = param(params, "worktree")?.as_str().unwrap_or_default();
                json!({"dropped": self.checkpoints.drop_worktree(worktree, params.get("root").and_then(Value::as_str))})
            }
            other => bail!("unknown method {other}"),
        })
    }
}
