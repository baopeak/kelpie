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
                SessionView { alive: i.alive, working: i.status == Status::Working, idle: i.status == Status::Idle, exit_code: i.exit_code, last_activity: i.last_activity, interrupted: i.interrupted }
            })
        };
        // The admission queue's answer for every ready task, worked out before the run list is locked for the step.
        let admission = self.admission_for_tasks();
        // A task that became ready inside this step (its dependency just finished) was not asked about: it waits for the next.
        let gate = |ready: runs::Ready<'_>, _: &HashSet<String>| admission.get(&format!("{}/{}", ready.run, ready.task)).cloned().unwrap_or(runs::Gate::Later);
        let (actions, changed) = self.runs.lock().step_gated(now_millis(), view, gate);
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
        // must find its task.
        let sid = uuid::Uuid::new_v4().to_string();
        if let Ok((t, _)) = self.runs.lock().task_mut(run_id, task_id) {
            t.session_id = Some(sid.clone());
        }
        let started = prepared.and_then(|wt| {
            // On a host the folder is the one there; the session starts like any remote one.
            let cwd = match &task.host {
                Some(h) => h.path.clone(),
                None => wt.as_ref().map_or_else(|| run.cwd.clone(), |w| w.path.clone()),
            };
            let prompt = runs::task_prompt(&run, &task, &self.exe);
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
                }),
                lineage,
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
                SessionView { alive: i.alive, working: i.status == Status::Working, idle: i.status == Status::Idle, exit_code: i.exit_code, last_activity: i.last_activity, interrupted: i.interrupted }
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
                let failed = params.get("status").and_then(Value::as_str) == Some("failed");
                let summary = params.get("summary").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let mut runs = self.runs.lock();
                let (r, i) = runs.by_session(&sid).ok_or_else(|| anyhow!("this session is not running a task of any run"))?;
                let t = &mut r.tasks[i];
                t.status = if failed { TaskStatus::Failed } else { TaskStatus::Done };
                t.reported = true;
                if failed {
                    t.error = summary.clone().or_else(|| Some("reported as failed".into()));
                }
                t.summary = summary;
                t.finished_at = now_millis();
                let mut out = json!({"run": r.id, "task": t.id});
                let rid = r.id.clone();
                let run_project = r.project_id.clone();
                drop(runs);
                self.runs_changed(&[rid]);
                // Checks the report says it owes are recorded once it stands: one that is refused is told, and loses nothing.
                if let Some(owes) = self.report_owes(&sid, params, run_project) {
                    out["owes"] = owes;
                }
                return Ok(out);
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
