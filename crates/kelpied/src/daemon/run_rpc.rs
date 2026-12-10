use super::*;

impl Daemon {
    // ---------- orchestration runs (see runs.rs) ----------

    /// Saves runs and tells clients about the ones that changed.
    pub(super) fn runs_changed(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let runs = self.runs.lock();
        if let Err(e) = runs.save() {
            tracing::warn!("save runs: {e:#}");
        }
        for id in ids {
            if let Some(r) = runs.get(id) {
                self.broadcast("run.updated", json!(r));
                self.announce_approvals(r);
            }
        }
    }

    /// One engine step: finish, skip and start tasks (called every second by the ticker).
    pub(super) fn run_tick(self: &Arc<Self>) {
        let view = |sid: &str| {
            self.by_id(sid).map(|e| {
                let i = e.info();
                SessionView { alive: i.alive, working: i.status == Status::Working, idle: i.status == Status::Idle, exit_code: i.exit_code, last_activity: i.last_activity, interrupted: i.interrupted, waiting: i.status == Status::Waiting }
            })
        };
        // The admission queue's answer for every ready task, worked out before the run list is locked for the step.
        let admission = self.admission_for_tasks();
        // A task that became ready inside this step (its dependency just finished) was not asked about: it waits for the next.
        let gate = |ready: runs::Ready<'_>, _: &HashSet<String>| admission.get(&format!("{}/{}", ready.run, ready.task)).cloned().unwrap_or(runs::Gate::Later);
        let (actions, changed) = self.runs.lock().step_gated(now_millis(), view, gate);
        // A board run task whose agent has waited at a prompt for a minute asks the person: the step only knows that
        // it waits; what it asks is the screen's last line, read here where the sessions are (once per task — the
        // step's bare marker is the tell that the line has not been put yet).
        let waiting_bare: Vec<(String, String, String)> = {
            let runs = self.runs.lock();
            runs.list
                .iter()
                .filter(|r| r.status == runs::RunStatus::Running && r.report_required)
                .flat_map(|r| {
                    r.tasks
                        .iter()
                        .filter(|t| t.needs_user.as_deref() == Some(runs::PROMPT_WAITING))
                        .filter_map(|t| t.session_id.clone().map(|sid| (r.id.clone(), t.id.clone(), sid)))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        for (rid, tid, sid) in waiting_bare {
            let line = self.by_id(&sid).and_then(|e| match e {
                Entry::Term(s) => Some(s.screen_text()),
                Entry::Chat(_) => None,
            });
            let line = line.and_then(|text| text.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().chars().take(200).collect::<String>()));
            let Some(line) = line else { continue };
            let mut runs = self.runs.lock();
            if let Some(t) = runs.get_mut(&rid).and_then(|r| r.tasks.iter_mut().find(|t| t.id == tid)) {
                if t.needs_user.as_deref() == Some(runs::PROMPT_WAITING) {
                    t.needs_user = Some(format!("{}: {}", runs::PROMPT_WAITING, line));
                }
            }
        }
        self.runs_changed(&changed);
        for a in actions {
            // Said to the session that made the run, once; quick enough for the ticker.
            if let Action::Waiting { run, task, reason } = &a {
                self.announce_waiting(run, task, reason);
                continue;
            }
            let me = self.clone();
            // Worktrees and process starts take a moment: never on the ticker itself.
            tokio::task::spawn_blocking(move || match a {
                Action::Start { run, task } => me.start_task(&run, &task),
                Action::Capture { run, task, session } => me.capture_task(&run, &task, &session),
                Action::Release { session } => me.release_session(&session),
                Action::Waiting { .. } => {}
                Action::Close { session } => me.close_by_id(&session),
            });
        }
    }

    /// Closes session `id` if it is still there. Found under the read lock, closed after it is let go: closing takes the
    /// write lock.
    pub(super) fn close_by_id(&self, id: &str) {
        let handle = self.sessions.read().iter().find(|(_, e)| e.spec().id == id).map(|(h, _)| *h);
        if let Some(handle) = handle {
            let _ = self.close(handle);
        }
    }

    /// `args` of a run task of `kind` with the model the person set for its tier (its project's, never above the session
    /// that made the run), when the task names none. Only at its start: a model changed later would re-read the conversation.
    pub(super) fn with_tier_model(&self, mut args: Vec<String>, kind: &str, project: &str, creator: Option<&str>) -> Vec<String> {
        if args.iter().any(|a| a == "--model" || a == "-m" || a.starts_with("--model=")) {
            return args;
        }
        let mut tier = self.project_tier(project);
        if let Some(cap) = creator.and_then(|c| self.effective_priority(c)) {
            tier = tier.min(cap.tier);
        }
        if let Some(flag) = self.priorities.lock().tier_model(tier, kind).and_then(|m| crate::subs::model_args(kind, &m).ok()) {
            args.extend(flag);
        }
        args
    }

    /// Creates the task's worktree (when asked) and starts its agent with the task prompt.
/// Antigravity asks to trust every new folder — the worktrees the board's implementers run in included — and even its
/// skip-permissions flag does not answer that one. When the person already starts it skipping permissions, the run pre-trusts
/// exactly its own worktree for exactly its session (`--settings` is never saved), merged into a `--settings` the launch
/// already carries. Anything else — another agent (claude and codex key trust on the repository's main root, which the
/// person has typically trusted), no worktree, or a launch that still asks permissions — is left as it is.
pub(super) fn agy_trust_settings(mut args: Vec<String>, task: &crate::runs::Task, cwd: &str) -> Vec<String> {
    if task.kind != "agy" || !task.worktree {
        return args;
    }
    let Some(preset) = crate::agents::preset_for("agy") else { return args };
    if !crate::subs::args_skip_permissions("agy", preset.yolo, &args) {
        return args;
    }
    let mut settings = String::new();
    let mut at = None;
    for (i, arg) in args.iter().enumerate() {
        if arg == "--settings" {
            at = Some((i, args.get(i + 1).cloned()));
        } else if let Some(v) = arg.strip_prefix("--settings=") {
            at = Some((i, Some(v.to_string())));
        }
    }
    if let Some((i, Some(v))) = at {
        let inline = v.trim_start();
        if inline.starts_with('{') {
            settings = inline.to_string();
        } else if let Ok(read) = std::fs::read_to_string(&v) {
            settings = read.trim().to_string();
        } else {
            // A settings file that cannot be read is the person's own: the agent starts exactly as they launched it.
            return args;
        }
        if !settings.is_empty() && serde_json::from_str::<Value>(&settings).ok().and_then(|v| v.as_object().cloned()).is_none() {
            return args;
        }
        let takes_value = !args[i].contains('=');
        args.remove(i);
        if takes_value && args.len() > i {
            args.remove(i);
        }
    }
    let mut merged: serde_json::Map<String, Value> = serde_json::from_str::<Value>(&settings).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let trusted = merged.entry("trustedWorkspaces".to_string()).or_insert_with(|| json!([]));
    if !trusted.is_array() {
        *trusted = json!([]);
    }
    let path = cwd.replace('\\', "/");
    let arr = trusted.as_array_mut().expect("an array");
    if !arr.iter().any(|p| p.as_str() == Some(path.as_str())) {
        arr.push(json!(path));
    }
    args.push("--settings".to_string());
    args.push(Value::Object(merged).to_string());
    args
}

    pub(super) fn start_task(&self, run_id: &str, task_id: &str) {
        let Some((run, task)) = self.runs.lock().get(run_id).and_then(|r| r.tasks.iter().find(|t| t.id == task_id).cloned().map(|t| (r.clone(), t))) else { return };
        // A run a program in a session made: its tasks are that session's sub-sessions, within the limits. The place held
        // here counts until the session exists.
        let (lineage, task_args, _slot) = match run.creator.as_deref() {
            None => (None, task.args.clone(), None),
            Some(creator) => match self.task_lineage(creator, &task) {
                Ok((depth, args, slot)) => (Some((creator.to_string(), depth)), args, Some(slot)),
                Err(gate) => {
                    if let Ok((t, _)) = self.runs.lock().task_mut(run_id, task_id) {
                        match gate {
                            // Ready again: the engine asks at the next step.
                            runs::Gate::Open | runs::Gate::Wait(_) | runs::Gate::Later => t.status = TaskStatus::Pending,
                            runs::Gate::Fail(why) => {
                                t.status = TaskStatus::Failed;
                                t.error = Some(why);
                                t.finished_at = now_millis();
                            }
                        }
                    }
                    self.runs_changed(&[run_id.to_string()]);
                    return;
                }
            },
        };
        let task_args = self.with_tier_model(task_args, &task.kind, run.project_id.as_deref().unwrap_or(&run.cwd), run.creator.as_deref());
        let prepared = match (&task.cwd, &task.branch) {
            // Run again (a review sent it back): it goes on in the folder and branch it had.
            (Some(cwd), Some(branch)) if task.worktree && std::path::Path::new(cwd).is_dir() => Ok(Some(TaskWorktree { path: cwd.clone(), branch: branch.clone(), base: task.base.clone(), brought: task.brought.clone() })),
            // Its folder was removed meanwhile: the branch it worked on is checked out there again.
            (Some(cwd), Some(branch)) if task.worktree => run_git(&["-C", &run.cwd, "worktree", "prune"])
                .and_then(|_| run_git(&["-C", &run.cwd, "worktree", "add", cwd, branch]))
                .map(|_| Some(TaskWorktree { path: cwd.clone(), branch: branch.clone(), base: task.base.clone(), brought: None })),
            _ if task.worktree => create_task_worktree(&run, &task).map(Some),
            _ => Ok(None),
        };
        // The session id is the task's before its process starts: an agent that reports at once
        // must find its task. Every start is a new attempt: a fresh dispatch id, the old one remembered.
        let sid = uuid::Uuid::new_v4().to_string();
        let mut dispatch = String::new();
        if let Ok((t, _)) = self.runs.lock().task_mut(run_id, task_id) {
            crate::runs::redispatch(t);
            dispatch = t.dispatch_id.clone().unwrap_or_default();
            t.session_id = Some(sid.clone());
        }
        let started = prepared.and_then(|wt| {
            // On a host the folder is the one there; the session starts like any remote one.
            let cwd = match &task.host {
                Some(h) => h.path.clone(),
                None => wt.as_ref().map_or_else(|| run.cwd.clone(), |w| w.path.clone()),
            };
            let prompt = runs::task_prompt(&run, &task, &self.exe, self.subs.policy.read().heartbeat_minutes);
            let task_args = Self::agy_trust_settings(task_args, &task, &cwd);
            let info = self.create_inner(
                json!({
                    "id": sid,
                    "kind": task.kind,
                    "cwd": cwd,
                    "project_id": run.project_id,
                    "name": format!("{} · {}", run.name, task.title),
                    "args": task_args,
                    "env": task.env,
                    "remote": task.host.as_ref().map(runs::TaskHost::remote),
                    "prompt": prompt,
                    "dispatch_id": dispatch,
                }),
                lineage,
                false,
            )?;
            Ok((info.spec.id, cwd, wt))
        });
        {
            let mut runs = self.runs.lock();
            let Ok((t, _)) = runs.task_mut(run_id, task_id) else { return };
            match started {
                Ok((sid, cwd, wt)) => {
                    // A report may already have finished it.
                    if t.status == TaskStatus::Starting {
                        t.status = TaskStatus::Running;
                    }
                    t.session_id = Some(sid);
                    t.cwd = Some(cwd);
                    if let Some(w) = wt {
                        t.branch = Some(w.branch);
                        t.base = w.base;
                        t.brought = w.brought;
                    }
                    t.started_at = now_millis();
                }
                Err(e) => {
                    t.status = TaskStatus::Failed;
                    t.error = Some(format!("{e:#}"));
                    t.finished_at = now_millis();
                }
            }
        }
        self.runs_changed(&[run_id.to_string()]);
    }

    /// Called at the end of `restore`, before any client is served: the tasks on a host that were running when the daemon stopped
    /// fail and their sessions are released, so no app can resume them first.
    pub(super) fn settle_host_tasks(&self) {
        let view = |sid: &str| {
            self.by_id(sid).map(|e| {
                let i = e.info();
                SessionView { alive: i.alive, working: i.status == Status::Working, idle: i.status == Status::Idle, exit_code: i.exit_code, last_activity: i.last_activity, interrupted: i.interrupted, waiting: i.status == Status::Waiting }
            })
        };
        let (sessions, changed) = self.runs.lock().settle_interrupted_hosts(now_millis(), view);
        for s in &sessions {
            self.release_session(s);
        }
        self.runs_changed(&changed);
    }

    /// A session of a failed task on a host is not resumed by the app after a restart: tells the clients.
    pub(super) fn release_session(&self, session: &str) {
        if let Some(Entry::Term(s)) = self.by_id(session) {
            s.clear_interrupted();
            // Saved as it is now: a second stop must not bring it back as an interrupted session.
            self.meta_dirty.store(true, Ordering::Relaxed);
            self.broadcast("session.updated", json!(s.info()));
        }
    }

    /// Keeps the end of a finished task's output when its agent reported no summary.
    pub(super) fn capture_task(&self, run_id: &str, task_id: &str, session: &str) {
        self.record_task_outcome(run_id, task_id, session);
        let tail = match self.by_id(session) {
            Some(Entry::Term(s)) => s.text_tail(40),
            _ => return,
        };
        let text: Vec<&str> = tail.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
        let tail = text[text.len().saturating_sub(12)..].join("\n");
        {
            let mut runs = self.runs.lock();
            let Ok((t, _)) = runs.task_mut(run_id, task_id) else { return };
            if t.summary.is_some() || tail.is_empty() {
                return;
            }
            t.summary = Some(tail.chars().take(2000).collect());
        }
        self.runs_changed(&[run_id.to_string()]);
    }

    /// Adds a new run to the list, saves it and tells the clients.
    pub(super) fn insert_run(&self, run: runs::Run) -> Value {
        let out = json!(run);
        let rid = run.id.clone();
        self.runs.lock().list.insert(0, run);
        self.runs_changed(&[rid]);
        out
    }

    pub(super) fn run_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        let id = || params.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
        let task = || params.get("task").and_then(Value::as_str).unwrap_or_default().to_string();
        let mut kill: Vec<String> = Vec::new();
        let result = match method {
            "run.list" => return Ok(json!(self.runs.lock().list)),
            "run.get" => return Ok(json!(self.runs.lock().get(&id()).ok_or_else(|| anyhow!("no run {}", id()))?)),
            "run.create" => {
                let new: NewRun = serde_json::from_value(params.clone()).context("run.create params")?;
                let run = runs::build_run(new, uuid::Uuid::new_v4().to_string(), now_millis())?;
                return Ok(self.insert_run(run));
            }
            "run.approve" => {
                let mut runs = self.runs.lock();
                let (t, rid) = runs.task_mut(&id(), &task())?;
                t.approved = true;
                if t.status == TaskStatus::WaitingApproval {
                    t.status = TaskStatus::Pending;
                }
                rid
            }
            "run.retry" => {
                let mut runs = self.runs.lock();
                let r = runs.get_mut(&id()).ok_or_else(|| anyhow!("no run {}", id()))?;
                let tid = task();
                let t = r.tasks.iter_mut().find(|t| t.id == tid).ok_or_else(|| anyhow!("no task {tid}"))?;
                anyhow::ensure!(matches!(t.status, TaskStatus::Failed | TaskStatus::Skipped | TaskStatus::Cancelled), "only a failed, skipped or cancelled task can be retried");
                // It and the tasks skipped because of it run again.
                for t in r.tasks.iter_mut().filter(|t| t.id == tid || t.status == TaskStatus::Skipped) {
                    t.status = TaskStatus::Pending;
                    t.session_id = None;
                    t.error = None;
                    t.summary = None;
                    t.finished_at = 0;
                    t.worked = false;
                }
                r.status = runs::RunStatus::Running;
                r.finished_at = 0;
                r.id.clone()
            }
            "run.task_done" | "run.task_skip" => {
                let mut runs = self.runs.lock();
                let (t, rid) = runs.task_mut(&id(), &task())?;
                anyhow::ensure!(!t.status.finished(), "the task has already finished");
                if let Some(sid) = t.session_id.clone().filter(|_| t.status == TaskStatus::Running && method == "run.task_skip") {
                    kill.push(sid);
                }
                t.status = if method == "run.task_done" { TaskStatus::Done } else { TaskStatus::Skipped };
                if let Some(s) = params.get("summary").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    t.summary = Some(s.trim().to_string());
                }
                t.finished_at = now_millis();
                rid
            }
            "run.cancel" => {
                let mut runs = self.runs.lock();
                let r = runs.get_mut(&id()).ok_or_else(|| anyhow!("no run {}", id()))?;
                for t in r.tasks.iter_mut().filter(|t| !t.status.finished()) {
                    if let Some(sid) = t.session_id.clone().filter(|_| t.status == TaskStatus::Running) {
                        kill.push(sid);
                    }
                    t.status = TaskStatus::Cancelled;
                    t.finished_at = now_millis();
                }
                if r.status == runs::RunStatus::Running {
                    r.status = runs::RunStatus::Cancelled;
                    r.finished_at = now_millis();
                }
                r.id.clone()
            }
            "run.delete" => {
                let mut runs = self.runs.lock();
                let rid = runs.get(&id()).map(|r| r.id.clone()).ok_or_else(|| anyhow!("no run {}", id()))?;
                anyhow::ensure!(runs.get(&rid).is_some_and(|r| r.status != runs::RunStatus::Running), "cancel the run before deleting it");
                runs.list.retain(|r| r.id != rid);
                self.notifier.forget_run(&rid);
                runs.save()?;
                self.broadcast("run.deleted", json!({"id": rid}));
                return Ok(json!(true));
            }
            "run.report" => {
                let sid = params.get("session_id").and_then(Value::as_str).unwrap_or_default().to_string();
                let status = params.get("status").and_then(Value::as_str).unwrap_or_default();
                let dispatch = params.get("dispatch_id").and_then(Value::as_str).map(str::to_string);
                let summary = params.get("summary").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let mut runs = self.runs.lock();
                match runs.by_session(&sid) {
                    Some((r, i)) => {
                        let t = &mut r.tasks[i];
                        // A report of an earlier attempt changes nothing: it is noted on the task and the answer says why.
                        if let Some(d) = &dispatch {
                            if t.dispatch_id.as_deref() != Some(d.as_str()) {
                                let current = t.dispatch_id.clone().unwrap_or_default();
                                let note: String = format!("attempt {d}: {status} — {}", summary.as_deref().unwrap_or("")).chars().take(300).collect();
                                t.late_reports.push(note);
                                while t.late_reports.len() > 5 {
                                    t.late_reports.remove(0);
                                }
                                let rid = r.id.clone();
                                drop(runs);
                                self.runs_changed(&[rid]);
                                return Ok(json!({"ignored": true, "reason": format!("this report is from an earlier attempt of the task ({d}); the current one is {current}")}));
                            }
                        }
                        match status {
                            // Progress and the question it waits on do not end the task.
                            "progress" => {
                                t.progress = summary.map(|s| s.chars().take(300).collect());
                                let out = json!({"run": r.id, "task": t.id});
                                let rid = r.id.clone();
                                drop(runs);
                                self.runs_changed(&[rid]);
                                return Ok(out);
                            }
                            "needs_user" => {
                                t.needs_user = summary.map(|s| s.chars().take(300).collect());
                                let out = json!({"run": r.id, "task": t.id});
                                let rid = r.id.clone();
                                drop(runs);
                                self.runs_changed(&[rid]);
                                return Ok(out);
                            }
                            _ => {
                                let failed = status == "failed";
                                t.status = if failed { TaskStatus::Failed } else { TaskStatus::Done };
                                t.reported = true;
                                t.needs_user = None;
                                if failed {
                                    t.error = summary.clone().or_else(|| Some("reported as failed".into()));
                                }
                                t.summary = summary;
                                t.finished_at = now_millis();
                                let mut out = json!({"run": r.id, "task": t.id});
                                let rid = r.id.clone();
                                let tid = t.id.clone();
                                let run_project = r.project_id.clone();
                                drop(runs);
                                self.runs_changed(std::slice::from_ref(&rid));
                                // The report is the work's verdict: the seat's cost record. A session that only exits
                                // never reaches this (its end is recorded where the exit ends the task instead).
                                self.record_task_outcome(&rid, &tid, &sid);
                                // Checks the report says it owes are recorded once it stands: one that is refused is told, and loses nothing.
                                if let Some(owes) = self.report_owes(&sid, params, run_project) {
                                    out["owes"] = owes;
                                }
                                return Ok(out);
                            }
                        }
                    }
                    None => {
                        if let Some(d) = &dispatch {
                            // The attempt this report belongs to: finished (reported already) or replaced by a retry.
                            let mut found: Option<(usize, usize, bool)> = None;
                            'outer: for (ri, r) in runs.list.iter().enumerate() {
                                for (ti, t) in r.tasks.iter().enumerate() {
                                    if t.dispatch_id.as_deref() == Some(d.as_str()) {
                                        found = Some((ri, ti, true));
                                        break 'outer;
                                    }
                                    if t.past_dispatches.iter().any(|p| p == d) || t.late_reports.iter().any(|l| l.contains(d.as_str())) {
                                        found = Some((ri, ti, false));
                                        break 'outer;
                                    }
                                }
                            }
                            if let Some((ri, ti, current)) = found {
                                if current {
                                    let t = &runs.list[ri].tasks[ti];
                                    let status = match t.status {
                                        TaskStatus::Done => "done",
                                        TaskStatus::Failed => "failed",
                                        _ => "finished",
                                    };
                                        bail!("this attempt already reported {status}");
                                }
                                let rid = runs.list[ri].id.clone();
                                let t = &mut runs.list[ri].tasks[ti];
                                let note: String = format!("attempt {d}: {status} — {}", summary.as_deref().unwrap_or("")).chars().take(300).collect();
                                t.late_reports.push(note);
                                while t.late_reports.len() > 5 {
                                    t.late_reports.remove(0);
                                }
                                let current = t.dispatch_id.clone().unwrap_or_default();
                                drop(runs);
                                self.runs_changed(&[rid]);
                                return Ok(json!({"ignored": true, "reason": format!("this report is from an earlier attempt of the task ({d}); the current one is {current}")}));
                            }
                        }
                        bail!("this session is not running a task of any run");
                    }
                }
            }
            other => bail!("unknown method {other}"),
        };
        for sid in kill {
            if let Some(e) = self.by_id(&sid) {
                e.kill();
            }
        }
        self.runs_changed(std::slice::from_ref(&result));
        Ok(json!(self.runs.lock().get(&result)))
    }
}
