//! The cross-project task board: filing and owner actions (`task.*`), and the dispatcher that turns a ready board
//! task into a run. Locking discipline: the board is never locked while a pick or a run creation is worked out, and
//! where both are held the order is board → runs, never the other way.

use super::*;
use crate::board::{BoardResult, BoardStatus, BoardTask, Dispatch};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

/// `task.add` from one session: at most this many an hour.
const AGENT_ADDS_PER_HOUR: usize = 10;

impl Daemon {
    /// The catalogue project `key` names, or — for the owner and the CLI — an absolute folder as its own project.
    /// Agents may name the catalogue id or the project's name.
    fn board_project(&self, key: &str, agent: bool) -> Result<(String, String, String)> {
        if let Some(p) = self.mobile.find_project(key) {
            return Ok(p);
        }
        if !agent {
            let path = std::path::Path::new(key);
            if path.is_absolute() && path.is_dir() {
                let cwd = crate::daemon::sub_rpc::existing_folder(key, key).unwrap_or_else(|_| key.to_string());
                if let Some(p) = self.mobile.find_project(&cwd) {
                    return Ok(p);
                }
                let name = std::path::Path::new(&cwd).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| cwd.clone());
                return Ok((cwd.clone(), name, cwd));
            }
        }
        bail!("no project {key}: open Kelpie's window once so the daemon knows the projects")
    }

    /// `task.*`: the board's filing, reading and the owner's actions on it. Agents file and read; approving,
    /// editing, retrying and cancelling are the person's (the auth layer never lets a session reach them).
    pub(crate) fn task_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        let now = now_millis();
        match method {
            "task.list" => {
                let project = params.get("project").and_then(Value::as_str);
                let board = self.board.lock();
                if let Some(reason) = board.disabled_reason() {
                    bail!("{reason}");
                }
                let tasks: Vec<&BoardTask> = board.tasks.iter().filter(|t| project.is_none_or(|p| t.project_id == p || t.project_name == p)).collect();
                Ok(json!(tasks))
            }
            "task.add" => {
                let caller = params.get("session_id").and_then(Value::as_str).map(str::to_string);
                let agent = caller.is_some();
                if let Some(sid) = &caller {
                    let mut adds = self.task_adds.lock();
                    let recent = adds.entry(sid.clone()).or_default();
                    recent.retain(|at| now.saturating_sub(*at) < 3_600_000);
                    if recent.len() >= AGENT_ADDS_PER_HOUR {
                        bail!("a session files at most {AGENT_ADDS_PER_HOUR} tasks an hour; ask the person to file the rest");
                    }
                    recent.push(now);
                }
                let key = params.get("project").and_then(Value::as_str).ok_or_else(|| anyhow!("task.add takes a project"))?;
                let title = params.get("title").and_then(Value::as_str).unwrap_or_default().trim().to_string();
                let spec = params.get("spec").and_then(Value::as_str).unwrap_or_default().trim().to_string();
                anyhow::ensure!(!title.is_empty(), "task.add takes a title");
                anyhow::ensure!(!spec.is_empty(), "task.add takes a spec");
                let (project_id, project_name, cwd) = self.board_project(key, agent)?;
                let hold = params.get("approve").and_then(Value::as_bool).unwrap_or(false);
                let deps: Vec<String> = params.get("deps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                let task = BoardTask {
                    id: String::new(),
                    project_id,
                    project_name,
                    cwd,
                    title,
                    spec,
                    template: params.get("template").and_then(Value::as_str).unwrap_or("plan_implement_review").to_string(),
                    priority: params.get("priority").and_then(Value::as_str).unwrap_or("normal").to_string(),
                    deps,
                    race: params.get("race").and_then(Value::as_bool).unwrap_or(false),
                    race_runs: vec![],
                    approve: if agent { true } else { hold },
                    approved: false,
                    created_by: caller.map(|s| format!("session:{s}")).unwrap_or_else(|| "person".into()),
                    status: BoardStatus::Inbox,
                    run_id: None,
                    dispatches: vec![],
                    result: None,
                    created_at: 0,
                    updated_at: 0,
                    note: None,
                };
                let id = self.board.lock().add(task, !agent, now).map_err(|e| anyhow!(e))?;
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(self.board.lock().get(&id)))
            }
            "task.approve" => {
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.approve takes an id"))?;
                self.board.lock().approve(id, now).map_err(|e| anyhow!(e))?;
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(true))
            }
            "task.update" => {
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.update takes an id"))?.to_string();
                let title = params.get("title").and_then(Value::as_str).map(str::to_string);
                let spec = params.get("spec").and_then(Value::as_str).map(str::to_string);
                let priority = params.get("priority").and_then(Value::as_str).map(str::to_string);
                let deps = params.get("deps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
                self.board.lock().update(&id, title, spec, priority, deps, now).map_err(|e| anyhow!(e))?;
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(true))
            }
            "task.retry" => {
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.retry takes an id"))?;
                // A task retried while its run is still going (one waiting for an answer) loses that run first:
                // the retry means starting over, not two runs of the same task.
                let run = self.board.lock().get(id).and_then(|t| t.run_id.clone());
                if let Some(rid) = run {
                    let live = self.runs.lock().get(&rid).is_some_and(|r| r.status == runs::RunStatus::Running);
                    if live {
                        let _ = self.run_rpc("run.cancel", &json!({"id": rid}));
                    }
                }
                self.board.lock().retry(id, now).map_err(|e| anyhow!(e))?;
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(true))
            }
            "task.cancel" => {
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.cancel takes an id"))?;
                let run = self.board.lock().cancel(id, now).map_err(|e| anyhow!(e))?;
                if let Some(run) = run {
                    // The run goes too, through the same path as run.cancel.
                    let _ = self.run_rpc("run.cancel", &json!({"id": run}));
                }
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(true))
            }
            "task.pick" => {
                // The winner of a race: its summary and branch are the result; the loser is cancelled when it still
                // runs (its worktree and branch stay as they are).
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.pick takes an id"))?.to_string();
                let run_id = params.get("run_id").and_then(Value::as_str).ok_or_else(|| anyhow!("task.pick takes a run_id"))?.to_string();
                let loser = {
                    let mut board = self.board.lock();
                    let runs = self.runs.lock();
                    let t = board.get_mut(&id).ok_or_else(|| anyhow!("no task {id}"))?;
                    anyhow::ensure!(t.race, "task {id} is not a race");
                    anyhow::ensure!(matches!(t.status, BoardStatus::Dispatched | BoardStatus::NeedsYou), "task {id} is {}: a race is picked while it runs or waits for the pick", t.status.name());
                    let mut all: Vec<String> = t.race_runs.clone();
                    if let Some(r) = &t.run_id {
                        all.insert(0, r.clone());
                    }
                    anyhow::ensure!(all.contains(&run_id), "run {run_id} is not one of task {id}'s race runs");
                    let winner = runs.get(&run_id).and_then(|run| {
                        let implement = run.tasks.iter().find(|t| t.id == "implement")?;
                        Some((implement.summary.clone().unwrap_or_default(), implement.branch.clone()))
                    });
                    let Some((summary, branch)) = winner else { anyhow::bail!("run {run_id} has no result to pick") };
                    t.status = BoardStatus::Done;
                    t.note = None;
                    t.result = Some(BoardResult { summary, branch, owed: vec![] });
                    t.updated_at = now;
                    for d in t.dispatches.iter_mut() {
                        if d.run_id == run_id {
                            d.status = "done".into();
                        }
                    }
                    let _ = board.save();
                    all.into_iter().find(|r| *r != run_id)
                };
                if let Some(loser) = loser {
                    let live = self.runs.lock().get(&loser).is_some_and(|r| r.status == runs::RunStatus::Running);
                    if live {
                        let _ = self.run_rpc("run.cancel", &json!({"id": loser}));
                        let mut board = self.board.lock();
                        if let Some(t) = board.get_mut(&id) {
                            for d in t.dispatches.iter_mut() {
                                if d.run_id == loser {
                                    d.status = "failed".into();
                                }
                            }
                            let _ = board.save();
                        }
                    }
                }
                self.broadcast("task.changed", json!({"id": id}));
                Ok(json!(true))
            }
            _ => bail!("unknown method {method}"),
        }
    }

    /// The board's half of the run tick: stranded dependencies and dispatched tasks follow their runs, then ready
    /// tasks are dispatched within the gates.
    pub(crate) fn board_tick(self: &Arc<Self>) {
        let now = now_millis();
        self.board_follow_runs(now);
        self.board_dispatch(now);
    }

    /// Dispatched tasks take their run's ending: done with its result, failed or cancelled with it, waiting for the
    /// person when one of its tasks is. A dependency that failed strands what needed it.
    fn board_follow_runs(&self, now: u64) {
        let mut changed = false;
        {
            let mut board = self.board.lock();
            if board.disabled_reason().is_some() {
                return;
            }
            let runs = self.runs.lock();
            // Watched: every task with a run, while its board status is the run's to end. A NeedsYou one is live too:
            // its question may clear, and its run's end is still its own.
            // A race is followed as its pair of runs below, not as its first run alone.
            let racing: Vec<(String, Vec<String>)> = board
                .tasks
                .iter()
                .filter(|t| t.race && matches!(t.status, BoardStatus::Dispatched | BoardStatus::NeedsYou))
                .filter_map(|t| t.run_id.clone().map(|r| (t.id.clone(), std::iter::once(r).chain(t.race_runs.iter().cloned()).collect::<Vec<_>>())))
                .collect();
            for (tid, rids) in racing {
                changed |= follow_race(&mut board, &runs, &tid, &rids, now);
            }
            let watching: Vec<(String, String)> = board
                .tasks
                .iter()
                .filter(|t| !t.race && matches!(t.status, BoardStatus::Dispatched | BoardStatus::NeedsYou))
                .filter_map(|t| t.run_id.clone().map(|r| (t.id.clone(), r)))
                .collect();
            for (tid, rid) in watching {
                let Some(run) = runs.get(&rid) else {
                    continue;
                };
                let mark = |board: &mut crate::board::Board, status: BoardStatus, note: Option<String>, result: Option<BoardResult>| {
                    if let Some(t) = board.get_mut(&tid) {
                        t.status = status;
                        t.note = note;
                        t.result = result;
                        t.updated_at = now;
                        if let Some(d) = t.dispatches.last_mut() {
                            d.status = match status {
                                BoardStatus::Done => "done",
                                BoardStatus::Failed | BoardStatus::Cancelled => "failed",
                                BoardStatus::NeedsYou => "needs_you",
                                _ => "running",
                            }
                            .into();
                        }
                    }
                };
                match run.status {
                    runs::RunStatus::Done => {
                        let review = run.tasks.iter().find(|t| t.id == "review");
                        let implement = run.tasks.iter().find(|t| t.id == "implement");
                        let summary = review
                            .and_then(|t| t.summary.clone())
                            .filter(|s| !s.trim().is_empty())
                            .or_else(|| implement.and_then(|t| t.summary.clone()))
                            .unwrap_or_default();
                        let branch = implement.and_then(|t| t.branch.clone());
                        mark(&mut board, BoardStatus::Done, None, Some(BoardResult { summary, branch, owed: vec![] }));
                        changed = true;
                    }
                    runs::RunStatus::Failed => {
                        let why = run.tasks.iter().find_map(|t| t.error.clone()).unwrap_or_else(|| "the run failed".into());
                        mark(&mut board, BoardStatus::Failed, Some(why), None);
                        changed = true;
                    }
                    runs::RunStatus::Cancelled => {
                        mark(&mut board, BoardStatus::Cancelled, None, None);
                        changed = true;
                    }
                    runs::RunStatus::Running => {
                        let question = run.tasks.iter().filter(|t| !t.status.finished()).find_map(|t| t.needs_user.clone());
                        let now_is = board.get(&tid).map(|t| (t.status, t.note.clone()));
                        match (question, now_is) {
                            (Some(q), Some((BoardStatus::Dispatched, _))) => {
                                mark(&mut board, BoardStatus::NeedsYou, Some(q), None);
                                changed = true;
                            }
                            (Some(q), Some((BoardStatus::NeedsYou, note))) if note.as_deref() != Some(q.as_str()) => {
                                mark(&mut board, BoardStatus::NeedsYou, Some(q), None);
                                changed = true;
                            }
                            // The question was answered or the run moved past it: back to running.
                            (None, Some((BoardStatus::NeedsYou, _))) => {
                                mark(&mut board, BoardStatus::Dispatched, None, None);
                                changed = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            // Stranding follows the mapping: a dep whose run failed this tick strands its dependents in the same pass.
            if !board.fail_stranded(now).is_empty() {
                changed = true;
            }
            if changed {
                if let Err(e) = board.save() {
                    tracing::warn!("save the task board: {e}");
                }
            }
        }
        if changed {
            self.broadcast("task.changed", json!({}));
        }
    }

    /// Ready tasks in order, within the gates: dependencies done, one dispatch per project, at most `board_parallel`
    /// across the machine, the project's budget not spent. The first that passes becomes a run of its template.
    fn board_dispatch(self: &Arc<Self>, now: u64) {
        // Nothing to dispatch without a ready task — the common case of every idle tick — and the installed scan is
        // expensive (a PATH probe per agent, a login shell on unix), so it never runs for an empty board.
        if !self.board.lock().tasks.iter().any(|t| t.status == BoardStatus::Ready) {
            return;
        }
        let installed = crate::agents::installed_presets_cached();
        for _ in 0..8 {
            match self.board_dispatch_one(now, &installed) {
                Ok(true) => continue,
                _ => return,
            }
        }
    }

    /// One dispatch, when a ready task passes the gates. false: nothing more to dispatch this tick.
    fn board_dispatch_one(self: &Arc<Self>, now: u64, installed: &[&str]) -> Result<bool> {
        let parallel = self.subs.policy.read().board_parallel.max(1);
        // The ordered candidates and the gate facts, read under the board lock and then worked on without it.
        let (order, mut notes): (Vec<String>, Vec<(String, String)>) = {
            let board = self.board.lock();
            if board.disabled_reason().is_some() {
                return Ok(false);
            }
            // The sort keys first, then the lock is let go: the budget's standing reads the policy too, and these
            // mutexes do not nest.
            let keys: std::collections::HashMap<String, (u8, u32)> = {
                let priorities = self.priorities.lock();
                board.tasks
                    .iter()
                    .map(|t| {
                        let p = priorities.file.projects.get(&t.project_id);
                        let tier = match p.map(|p| p.tier).unwrap_or_default() {
                            crate::resource_policy::Tier::Critical => 0u8,
                            crate::resource_policy::Tier::Normal => 1,
                            crate::resource_policy::Tier::Background => 2,
                        };
                        (t.project_id.clone(), (tier, p.map(|p| p.rank).unwrap_or(0)))
                    })
                    .collect()
            };
            let order = board.dispatch_order(&|pid: &str| keys.get(pid).copied().unwrap_or((1, 0)));
            let mut notes = Vec::new();
            let mut per_project: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut global = 0usize;
            // A run that is still going holds its slots whatever the board status says: a task waiting for an answer
            // is not a free slot for a second dispatch of its project.
            let runs_guard = self.runs.lock();
            let running = |r: &str| runs_guard.get(r).is_some_and(|run| run.status == runs::RunStatus::Running);
            let live = |t: &BoardTask| t.run_id.as_ref().is_some_and(|r| running(r)) || t.race_runs.iter().any(|r| running(r));
            for t in board.tasks.iter().filter(|t| t.status == BoardStatus::Dispatched || live(t)) {
                per_project.insert(t.project_id.clone());
                // Each run of a race holds a slot of its own; a race whose runs are both gone holds none.
                global += if t.race { 2 } else { 1 };
            }
            let mut left = parallel as usize - global.min(parallel as usize);
            let mut candidates = Vec::new();
            for tid in order {
                let t = board.get(&tid).expect("ready task");
                if !t.deps.iter().all(|d| board.get(d).is_some_and(|dep| dep.status == BoardStatus::Done)) {
                    continue; // waits for its dependencies, no note: that is the normal state of things
                }
                if per_project.contains(&t.project_id) {
                    continue; // one dispatch per project at a time
                }
                let need = if t.race { 2 } else { 1 };
                if left < need {
                    if t.race && left == 1 {
                        notes.push((tid.clone(), "a race needs two free slots".into()));
                        continue;
                    }
                    break;
                }
                if self.budget_standing(&t.project_id).is_some_and(|s| s.level == "over") {
                    notes.push((tid.clone(), "budget reached".into()));
                    continue;
                }
                candidates.push(tid);
                per_project.insert(t.project_id.clone());
                left = left.saturating_sub(need);
            }
            (candidates, notes)
        };
        // The budget notes land even when nothing is dispatched.
        if !notes.is_empty() {
            let mut board = self.board.lock();
            let mut touched = false;
            for (tid, note) in notes.drain(..) {
                if let Some(t) = board.get_mut(&tid) {
                    if t.note.as_deref() != Some(note.as_str()) {
                        t.note = Some(note);
                        t.updated_at = now;
                        touched = true;
                    }
                }
            }
            if touched {
                let _ = board.save();
                self.broadcast("task.changed", json!({}));
            }
        }
        let Some(tid) = order.into_iter().next() else {
            return Ok(false);
        };
        let task = match self.board.lock().get(&tid) {
            Some(t) if t.status == BoardStatus::Ready => t.clone(),
            _ => return Ok(false),
        };
        // A race picks its two seats itself.
        if task.race {
            return self.board_dispatch_race(task, installed, now);
        }
        // The roster picks for the template's roles, outside every lock but the ones the picks themselves take.
        let roles: Vec<crate::resource_policy::Role> = if task.template == "single" {
            vec![crate::resource_policy::Role::Implement]
        } else {
            vec![crate::resource_policy::Role::Plan, crate::resource_policy::Role::Implement, crate::resource_policy::Role::Review]
        };
        let mut picks = Vec::new();
        for role in roles {
            let (seats, source) = crate::resource_policy::role_seats(&self.priorities.lock().file, &task.project_id, role);
            let pick = self.roster_pick(role, &seats, source, &task.project_id, installed);
            match pick.seat {
                Some(seat) => picks.push((role, seat)),
                None => {
                    let reasons: Vec<String> = pick.skipped.iter().map(|s| s.reason.clone()).collect();
                    let note = format!("no {} seat is available: {}", role.name(), reasons.join("; "));
                    let mut board = self.board.lock();
                    if let Some(t) = board.get_mut(&tid) {
                        if t.status == BoardStatus::Ready {
                            t.status = BoardStatus::NeedsYou;
                            t.note = Some(note);
                            t.updated_at = now;
                            let _ = board.save();
                            self.broadcast("task.changed", json!({"id": tid}));
                        }
                    }
                    return Ok(true);
                }
            }
        }
        // Each pick's agent starts as the person starts it from the window: the launch catalogue's arguments and
        // environment (a phone's `new_session` does the same), the seat's model and effort after them. Without the
        // catalogue the daemon would start the agents bare, and they would stop at their first permission prompt.
        let mut launches: std::collections::HashMap<String, (Vec<String>, std::collections::BTreeMap<String, String>)> = std::collections::HashMap::new();
        for (_, seat) in &picks {
            if launches.contains_key(&seat.agent) {
                continue;
            }
            match self.mobile.catalogue_agent(&seat.agent) {
                Some(a) => {
                    launches.insert(seat.agent.clone(), a);
                }
                None => {
                    let label = crate::agents::preset_for(&seat.agent).map(|p| p.label).unwrap_or(seat.agent.as_str());
                    let note = format!("Open Kelpie's window once so the board knows how you start {label}.");
                    let mut board = self.board.lock();
                    if let Some(t) = board.get_mut(&tid) {
                        if t.status == BoardStatus::Ready {
                            t.status = BoardStatus::NeedsYou;
                            t.note = Some(note);
                            t.updated_at = now;
                            let _ = board.save();
                            self.broadcast("task.changed", json!({"id": tid}));
                        }
                    }
                    return Ok(true);
                }
            }
        }
        // The run of the template: each role's task with its pick's kind, model and effort.
        let seat_args = |seat: &crate::resource_policy::Seat| -> Vec<String> {
            let mut args: Vec<String> = launches.get(&seat.agent).map(|a| a.0.clone()).unwrap_or_default();
            if let Some(model) = &seat.model {
                args.extend(crate::subs::model_args(&seat.agent, model).unwrap_or_default());
            }
            if let Some(effort) = &seat.effort {
                args.extend(crate::subs::effort_args(&seat.agent, effort).unwrap_or_default());
            }
            args
        };
        let seat_env = |seat: &crate::resource_policy::Seat| serde_json::to_value(launches.get(&seat.agent).map(|a| a.1.clone()).unwrap_or_default()).unwrap_or(json!({}));
        let spec = task.spec.clone();
        let mut run_tasks: Vec<Value> = Vec::new();
        let pick_of = |role: crate::resource_policy::Role| picks.iter().find(|(r, _)| *r == role).map(|(_, s)| s.clone()).expect("picked");
        if task.template == "single" {
            let seat = pick_of(crate::resource_policy::Role::Implement);
            run_tasks.push(json!({
                "id": "implement",
                "title": task.title,
                "prompt": format!("{spec}\n\nCommit your work on this task's branch (git add and git commit) before you report done; the review reads the branch, not your working copy."),
                "kind": seat.agent,
                "args": seat_args(&seat),
                "env": seat_env(&seat),
                "role": "implement",
                "model": seat.model,
                "worktree": true,
                "approve": false,
            }));
        } else {
            let plan = pick_of(crate::resource_policy::Role::Plan);
            let implement = pick_of(crate::resource_policy::Role::Implement);
            let review = pick_of(crate::resource_policy::Role::Review);
            run_tasks.push(json!({
                "id": "plan",
                "title": format!("Plan: {}", task.title),
                "prompt": format!("Plan this task. Do not change files. Report the plan as your summary.\n\n{spec}"),
                "kind": plan.agent,
                "args": seat_args(&plan),
                "env": seat_env(&plan),
                "role": "plan",
                "model": plan.model,
                "approve": false,
            }));
            run_tasks.push(json!({
                "id": "implement",
                "title": format!("Implement: {}", task.title),
                "prompt": format!("Implement this task following the plan you are given.\n\n{spec}\n\nCommit your work on this task's branch (git add and git commit) before you report done; the review reads the branch, not your working copy."),
                "kind": implement.agent,
                "args": seat_args(&implement),
                "env": seat_env(&implement),
                "role": "implement",
                "model": implement.model,
                "deps": ["plan"],
                "worktree": true,
                "approve": false,
            }));
            run_tasks.push(json!({
                "id": "review",
                "title": format!("Review: {}", task.title),
                "prompt": format!("Review the implementation on its branch against the task and the plan. Run the checks. Report done if it is correct, failed with concrete findings if not. If the work is not committed on the branch, report failed and say so.\n\n{spec}"),
                "kind": review.agent,
                "args": seat_args(&review),
                "env": seat_env(&review),
                "role": "review",
                "model": review.model,
                "deps": ["implement"],
                "reviews": "implement",
                "approve": false,
            }));
        }
        let new: runs::NewRun = serde_json::from_value(json!({
            "name": task.title,
            "objective": task.spec,
            "cwd": task.cwd,
            "project_id": task.project_id,
            "tasks": run_tasks,
            "idle_done_secs": 0,
            "report_required": true,
        }))
        .context("board dispatch run")?;
        let run = runs::build_run(new, uuid::Uuid::new_v4().to_string(), now)?;
        let run_id = run.id.clone();
        self.insert_run(run);
        // The task leaves the ready queue: it is dispatched until the run's ending says otherwise.
        let mut board = self.board.lock();
        if let Some(t) = board.get_mut(&tid) {
            if t.status != BoardStatus::Ready {
                return Ok(false);
            }
            t.status = BoardStatus::Dispatched;
            t.run_id = Some(run_id.clone());
            t.note = None;
            t.updated_at = now;
            t.dispatches.push(Dispatch { run_id, at: now, status: "running".into() });
            if t.dispatches.len() > crate::board::MAX_DISPATCHES {
                let drop = t.dispatches.len() - crate::board::MAX_DISPATCHES;
                t.dispatches.drain(..drop);
            }
            let _ = board.save();
        }
        self.broadcast("task.changed", json!({"id": tid}));
        Ok(true)
    }

    /// A race dispatch: the first two available implement seats, preferring two different agents, each a run of one
    /// implement task in its own worktree. One seat only → a single run and the note says so; none → needs_you with
    /// the reasons, like any pick. Both runs are the task's: `run_id` the first, `race_runs` the second.
    fn board_dispatch_race(self: &Arc<Self>, task: BoardTask, installed: &[&str], now: u64) -> Result<bool> {
        let tid = task.id.clone();
        let (seats, source) = crate::resource_policy::role_seats(&self.priorities.lock().file, &task.project_id, crate::resource_policy::Role::Implement);
        let first = self.pick_plain(crate::resource_policy::Role::Implement, &seats, source, installed, None);
        let no_seat = |d: &Arc<Self>, reasons: Vec<String>| {
            let note = format!("no implement seat is available: {}", reasons.join("; "));
            let mut board = d.board.lock();
            if let Some(t) = board.get_mut(&tid) {
                if t.status == BoardStatus::Ready {
                    t.status = BoardStatus::NeedsYou;
                    t.note = Some(note);
                    t.updated_at = now;
                    let _ = board.save();
                    d.broadcast("task.changed", json!({"id": tid}));
                }
            }
        };
        let Some(first_seat) = first.seat else {
            no_seat(self, first.skipped.iter().map(|s| s.reason.clone()).collect());
            return Ok(true);
        };
        let second = self.pick_plain(crate::resource_policy::Role::Implement, &seats, source, installed, Some(&first_seat.agent));
        let pair: Vec<crate::resource_policy::Seat> = match second.seat {
            Some(s) if s.agent != first_seat.agent || s.model != first_seat.model => vec![first_seat.clone(), s],
            _ => vec![first_seat.clone()],
        };
        // As in the template dispatch: the catalogue's arguments and environment for each seat's agent first.
        let mut launches: std::collections::HashMap<String, (Vec<String>, std::collections::BTreeMap<String, String>)> = std::collections::HashMap::new();
        for seat in &pair {
            if launches.contains_key(&seat.agent) {
                continue;
            }
            match self.mobile.catalogue_agent(&seat.agent) {
                Some(a) => {
                    launches.insert(seat.agent.clone(), a);
                }
                None => {
                    let label = crate::agents::preset_for(&seat.agent).map(|p| p.label).unwrap_or(seat.agent.as_str());
                    let note = format!("Open Kelpie's window once so the board knows how you start {label}.");
                    let mut board = self.board.lock();
                    if let Some(t) = board.get_mut(&tid) {
                        if t.status == BoardStatus::Ready {
                            t.status = BoardStatus::NeedsYou;
                            t.note = Some(note);
                            t.updated_at = now;
                            let _ = board.save();
                            self.broadcast("task.changed", json!({"id": tid}));
                        }
                    }
                    return Ok(true);
                }
            }
        }
        let seat_args = |seat: &crate::resource_policy::Seat| -> Vec<String> {
            let mut args: Vec<String> = launches.get(&seat.agent).map(|a| a.0.clone()).unwrap_or_default();
            if let Some(model) = &seat.model {
                args.extend(crate::subs::model_args(&seat.agent, model).unwrap_or_default());
            }
            if let Some(effort) = &seat.effort {
                args.extend(crate::subs::effort_args(&seat.agent, effort).unwrap_or_default());
            }
            args
        };
        let solo = pair.len() == 1;
        let mut run_ids = Vec::new();
        for seat in &pair {
            let run_tasks = vec![json!({
                "id": "implement",
                "title": task.title,
                "prompt": task.spec,
                "kind": seat.agent,
                "args": seat_args(seat),
                "env": serde_json::to_value(launches.get(&seat.agent).map(|a| a.1.clone()).unwrap_or_default()).unwrap_or(json!({})),
                "role": "implement",
                "model": seat.model,
                "worktree": true,
                "approve": false,
            })];
            let new: runs::NewRun = serde_json::from_value(json!({
                "name": if solo { task.title.clone() } else { format!("{} (race {})", task.title, seat.agent) },
                "objective": task.spec,
                "cwd": task.cwd,
                "project_id": task.project_id,
                "tasks": run_tasks,
                "idle_done_secs": 0,
                "report_required": true,
            }))
            .context("board race run")?;
            let run = runs::build_run(new, uuid::Uuid::new_v4().to_string(), now)?;
            let run_id = run.id.clone();
            self.insert_run(run);
            run_ids.push(run_id);
        }
        let mut board = self.board.lock();
        if let Some(t) = board.get_mut(&tid) {
            if t.status != BoardStatus::Ready {
                return Ok(false);
            }
            t.status = BoardStatus::Dispatched;
            t.run_id = Some(run_ids[0].clone());
            t.race_runs = run_ids.iter().skip(1).cloned().collect();
            t.note = if solo { Some("only one seat was available".into()) } else { None };
            t.updated_at = now;
            for run_id in &run_ids {
                t.dispatches.push(Dispatch { run_id: run_id.clone(), at: now, status: "running".into() });
            }
            if t.dispatches.len() > crate::board::MAX_DISPATCHES {
                let drop = t.dispatches.len() - crate::board::MAX_DISPATCHES;
                t.dispatches.drain(..drop);
            }
            let _ = board.save();
        }
        self.broadcast("task.changed", json!({"id": tid}));
        Ok(true)
    }
}

/// A race's pair of runs, followed together. While either is still going the task is live (its question rules are the
/// single-run ones); when both have ended, two done results are the person's to pick between, one survivor of a failure
/// wins outright, and two failures fail the task. true when the board changed.
fn follow_race(board: &mut crate::board::Board, runs: &runs::Runs, tid: &str, rids: &[String], now: u64) -> bool {
    struct Row {
        run_id: String,
        status: runs::RunStatus,
        summary: Option<String>,
        branch: Option<String>,
        agent: String,
        error: Option<String>,
    }
    let row_of = |rid: &str, run: &runs::Run| {
        let implement = run.tasks.iter().find(|t| t.id == "implement");
        Row {
            run_id: rid.to_string(),
            status: run.status,
            summary: implement.and_then(|t| t.summary.clone()),
            branch: implement.and_then(|t| t.branch.clone()),
            agent: implement.map(|t| t.kind.clone()).unwrap_or_default(),
            error: implement.and_then(|t| t.error.clone()),
        }
    };
    let rows: Vec<Row> = rids.iter().filter_map(|rid| runs.get(rid).map(|run| row_of(rid, run))).collect();
    if rows.is_empty() {
        return false;
    }
    // Compares before writing: a race waiting for its pick is followed every tick, and a mark that writes the same
    // state again must say nothing changed — or every tick costs a save and a broadcast.
    let mark = |board: &mut crate::board::Board, status: BoardStatus, note: Option<String>, result: Option<BoardResult>, rows: &[Row]| -> bool {
        let dispatch_status = |row: &Row| match row.status {
            runs::RunStatus::Done => "done",
            runs::RunStatus::Failed | runs::RunStatus::Cancelled => "failed",
            runs::RunStatus::Running => "running",
        };
        let Some(t) = board.get_mut(tid) else { return false };
        let dispatches_differ = rows.iter().any(|row| t.dispatches.iter().find(|d| d.run_id == row.run_id).is_some_and(|d| d.status != dispatch_status(row)));
        if t.status == status && t.note == note && t.result == result && !dispatches_differ {
            return false;
        }
        t.status = status;
        t.note = note;
        t.result = result;
        t.updated_at = now;
        for row in rows {
            if let Some(d) = t.dispatches.iter_mut().find(|d| d.run_id == row.run_id) {
                d.status = dispatch_status(row).into();
            }
        }
        true
    };
    if rows.iter().any(|r| r.status == runs::RunStatus::Running) {
        // Still racing: the question rules of a single run hold (any racer's question is the task's).
        let question = runs.get(rids.iter().find(|rid| runs.get(*rid).is_some_and(|r| r.status == runs::RunStatus::Running)).map(String::as_str).unwrap_or_default());
        let question = question.and_then(|run| run.tasks.iter().filter(|t| !t.status.finished()).find_map(|t| t.needs_user.clone()));
        let now_is = board.get(tid).map(|t| (t.status, t.note.clone()));
        match (question, now_is) {
            (Some(q), Some((BoardStatus::Dispatched, _))) => {
                if let Some(t) = board.get_mut(tid) {
                    t.status = BoardStatus::NeedsYou;
                    t.note = Some(q);
                    t.updated_at = now;
                }
                return true;
            }
            (None, Some((BoardStatus::NeedsYou, _))) => {
                if let Some(t) = board.get_mut(tid) {
                    t.status = BoardStatus::Dispatched;
                    t.note = if t.race_runs.is_empty() { Some("only one seat was available".into()) } else { None };
                    t.updated_at = now;
                }
                return true;
            }
            _ => return false,
        }
    }
    // Both runs have ended.
    let done: Vec<&Row> = rows.iter().filter(|r| r.status == runs::RunStatus::Done).collect();
    if done.len() >= 2 {
        let branch = |r: &Row| r.branch.clone().unwrap_or_else(|| "no branch".into());
        let note = format!("pick the result: {} ({}) or {} ({})", branch(done[0]), done[0].agent, branch(done[1]), done[1].agent);
        let summary = format!("{} ({}): {}\n{} ({}): {}", branch(done[0]), done[0].agent, done[0].summary.clone().unwrap_or_default(), branch(done[1]), done[1].agent, done[1].summary.clone().unwrap_or_default());
        return mark(board, BoardStatus::NeedsYou, Some(note), Some(BoardResult { summary, branch: None, owed: vec![] }), &rows);
    }
    if let Some(winner) = done.first() {
        let failed_other = rows.iter().any(|r| r.status != runs::RunStatus::Done);
        return mark(
            board,
            BoardStatus::Done,
            if failed_other { Some("the other race run failed".into()) } else { None },
            Some(BoardResult { summary: winner.summary.clone().unwrap_or_default(), branch: winner.branch.clone(), owed: vec![] }),
            &rows,
        );
    }
    let why = rows.iter().find_map(|r| r.error.clone()).unwrap_or_else(|| "both race runs failed".into());
    mark(board, BoardStatus::Failed, Some(why), None, &rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify;
    use std::path::PathBuf;

    fn daemon_with_board(name: &str) -> (Arc<Daemon>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("kelpie-boardrpc-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
        // The window's launch catalogue, as tests need it: without one the board refuses to dispatch (it would
        // start the agents bare, and they would stop at their first prompt).
        d.mobile
            .set_launch(&json!({
                "projects": [],
                "agents": [
                    {"kind": "claude", "label": "Claude", "args": ["--dangerously-skip-permissions"], "env": {"CLAUDE_TEST": "1"}},
                    {"kind": "codex", "label": "Codex", "args": ["--yolo"], "env": {}},
                    {"kind": "agy", "label": "Antigravity", "args": ["--dangerously-skip-permissions"], "env": {}},
                    {"kind": "fakea", "label": "Fake A", "args": [], "env": {}},
                    {"kind": "fakeb", "label": "Fake B", "args": [], "env": {}},
                ],
            }))
            .unwrap();
        (d, dir)
    }

    fn blank(title: &str, project: &str) -> BoardTask {
        BoardTask {
            id: String::new(),
            project_id: project.into(),
            project_name: project.into(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            title: title.into(),
            spec: format!("spec of {title}"),
            template: "plan_implement_review".into(),
            priority: "normal".into(),
            deps: vec![],
            approve: false,
            approved: false,
            created_by: "person".into(),
            status: BoardStatus::Inbox,
            race: false,
            run_id: None,
            race_runs: vec![],
            dispatches: vec![],
            result: None,
            created_at: 0,
            updated_at: 0,
            note: None,
        }
    }

    fn file(d: &Arc<Daemon>, title: &str, project: &str) -> String {
        d.board.lock().add(blank(title, project), true, 1).unwrap()
    }

    const TWO: &[&str] = &["claude", "codex"];

    #[test]
    fn the_template_builds_plan_implement_review_from_the_picks() {
        let (d, dir) = daemon_with_board("template");
        let tid = file(&d, "the work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let runs = d.runs.lock();
        let run = runs.list.iter().find(|r| r.name == "the work").expect("a run of the task");
        assert_eq!(run.project_id.as_deref(), Some("web"));
        assert_eq!(run.tasks.len(), 3);
        let plan = &run.tasks[0];
        assert_eq!(plan.id, "plan");
        assert!(plan.prompt.starts_with("Plan this task. Do not change files."), "{}", plan.prompt);
        assert!(plan.prompt.contains("spec of the work"));
        let implement = &run.tasks[1];
        assert_eq!(implement.id, "implement");
        assert_eq!(implement.deps, vec!["plan".to_string()]);
        assert!(implement.worktree, "the implementation works on its own branch");
        let review = &run.tasks[2];
        assert_eq!(review.id, "review");
        assert_eq!(review.deps, vec!["implement".to_string()]);
        assert_eq!(review.reviews.as_deref(), Some("implement"));
        assert_eq!(plan.kind, "claude", "opus plans in the builtin roster");
        assert_eq!(implement.kind, "codex");
        assert_eq!(review.kind, "claude", "never the implementer reviewing its own work");
        assert!(plan.args.iter().any(|a| a.contains("opus")), "the plan seat's model: {:?}", plan.args);
        assert!(run.tasks.iter().all(|t| !t.approve), "the board's approval already happened");
        // The implementer is handed the plan: a dependency's summary is in the brief it starts with.
        let mut planned = run.clone();
        planned.tasks[0].summary = Some("the plan: first the parser, then the wire".into());
        let brief = runs::task_prompt(&planned, &planned.tasks[1], std::path::Path::new("kelpied"), 10);
        assert!(brief.contains("the plan: first the parser, then the wire"), "the implement brief carries the plan: {brief}");
        drop(runs);
        let board = d.board.lock();
        let t = board.get(&tid).unwrap();
        assert_eq!(t.status, BoardStatus::Dispatched);
        assert_eq!(t.dispatches.len(), 1);
        assert_eq!(t.dispatches[0].status, "running");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_single_template_is_one_implement_task() {
        let (d, dir) = daemon_with_board("single");
        let tid = file(&d, "just do it", "web");
        d.board.lock().get_mut(&tid).unwrap().template = "single".into();
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let runs = d.runs.lock();
        let run = runs.list.iter().find(|r| r.name == "just do it").unwrap();
        assert_eq!(run.tasks.len(), 1);
        assert_eq!(run.tasks[0].id, "implement");
        assert!(run.tasks[0].worktree);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_gates_one_per_project_and_the_dependencies() {
        let (d, dir) = daemon_with_board("gates");
        file(&d, "a1", "web");
        let b = file(&d, "a2", "web");
        file(&d, "b1", "docs");
        assert!(d.board_dispatch_one(10, TWO).unwrap(), "the first of web");
        assert!(d.board_dispatch_one(10, TWO).unwrap(), "the first of docs");
        assert!(!d.board_dispatch_one(10, TWO).unwrap(), "web's second waits: one per project");
        assert_eq!(d.board.lock().get(&b).unwrap().status, BoardStatus::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_global_cap_holds_everything_else_back() {
        let (d, dir) = daemon_with_board("cap");
        d.subs.policy.write().board_parallel = 1;
        file(&d, "one", "web");
        file(&d, "two", "docs");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        assert!(!d.board_dispatch_one(10, TWO).unwrap(), "one dispatch at a time across the machine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dependency_not_done_waits_and_a_failed_one_strands() {
        let (d, dir) = daemon_with_board("deps");
        let a = file(&d, "base", "web");
        file(&d, "dependent", "docs");
        let bid = "k-2".to_string();
        d.board.lock().update(&bid, None, None, None, Some(vec![a.clone()]), 3).unwrap();
        // The base dispatches first (it is older); the dependent never outruns it.
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        assert_eq!(d.board.lock().get(&a).unwrap().status, BoardStatus::Dispatched);
        assert!(!d.board_dispatch_one(10, TWO).unwrap(), "the dependent waits for its dependency");
        assert_eq!(d.board.lock().get(&bid).unwrap().status, BoardStatus::Ready);
        // The dependency fails: the dependent needs the person.
        let rid = d.board.lock().get(&a).unwrap().run_id.clone().unwrap();
        d.runs.lock().get_mut(&rid).unwrap().status = runs::RunStatus::Failed;
        d.board_follow_runs(20);
        let board = d.board.lock();
        assert_eq!(board.get(&a).unwrap().status, BoardStatus::Failed);
        let t = board.get(&bid).unwrap();
        assert_eq!(t.status, BoardStatus::NeedsYou, "stranded by the failed dependency");
        assert!(t.note.as_deref().unwrap().contains("failed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_question_marks_needs_you_its_answer_reverts_and_the_runs_end_still_lands() {
        let (d, dir) = daemon_with_board("live");
        let tid = file(&d, "work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let rid = d.board.lock().get(&tid).unwrap().run_id.clone().unwrap();
        // The run asks the person: the board task waits, with the question as its note.
        d.runs.lock().get_mut(&rid).unwrap().tasks.iter_mut().find(|t| t.id == "implement").unwrap().needs_user = Some("which database?".into());
        d.board_follow_runs(20);
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!((t.status, t.note.as_deref()), (BoardStatus::NeedsYou, Some("which database?")));
        // The question clears (answered, or the run moved past it): the task is dispatched again, the note gone.
        d.runs.lock().get_mut(&rid).unwrap().tasks.iter_mut().find(|t| t.id == "implement").unwrap().needs_user = None;
        d.board_follow_runs(21);
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!((t.status, t.note.as_deref()), (BoardStatus::Dispatched, None), "back to running: {t:?}");
        // And the run's end is still the task's end, question or no question.
        {
            let mut runs = d.runs.lock();
            let run = runs.get_mut(&rid).unwrap();
            run.tasks.iter_mut().find(|t| t.id == "implement").unwrap().summary = Some("built".into());
            run.tasks.iter_mut().find(|t| t.id == "implement").unwrap().branch = Some("b/x".into());
            run.status = runs::RunStatus::Done;
        }
        d.board_follow_runs(22);
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!(t.status, BoardStatus::Done);
        assert_eq!(t.result.as_ref().map(|r| r.summary.as_str()), Some("built"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_live_run_waiting_for_an_answer_still_holds_its_projects_slot() {
        let (d, dir) = daemon_with_board("livecap");
        let tid = file(&d, "first", "web");
        file(&d, "second", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let rid = d.board.lock().get(&tid).unwrap().run_id.clone().unwrap();
        d.runs.lock().get_mut(&rid).unwrap().tasks.iter_mut().find(|t| t.id == "implement").unwrap().needs_user = Some("q?".into());
        d.board_follow_runs(20);
        assert_eq!(d.board.lock().get(&tid).unwrap().status, BoardStatus::NeedsYou);
        // NeedsYou or not, the run is still going: the project's second task waits.
        assert!(!d.board_dispatch_one(21, TWO).unwrap(), "no second dispatch while the first run lives");
        assert_eq!(d.board.lock().get("k-2").unwrap().status, BoardStatus::Ready);
        // Once the run is over the slot is free.
        d.runs.lock().get_mut(&rid).unwrap().status = runs::RunStatus::Done;
        d.board_follow_runs(22);
        assert!(d.board_dispatch_one(23, TWO).unwrap(), "the end of the run frees the project");
        assert_eq!(d.board.lock().get("k-2").unwrap().status, BoardStatus::Dispatched);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retry_of_a_task_whose_run_still_lives_cancels_that_run_first() {
        let (d, dir) = daemon_with_board("liveretry");
        let tid = file(&d, "work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let rid = d.board.lock().get(&tid).unwrap().run_id.clone().unwrap();
        d.runs.lock().get_mut(&rid).unwrap().tasks.iter_mut().find(|t| t.id == "implement").unwrap().needs_user = Some("q?".into());
        d.board_follow_runs(20);
        assert_eq!(d.board.lock().get(&tid).unwrap().status, BoardStatus::NeedsYou);
        d.task_rpc("task.retry", &json!({"id": tid})).unwrap();
        assert_eq!(d.runs.lock().get(&rid).unwrap().status, runs::RunStatus::Cancelled, "the live run was cancelled");
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!((t.status, t.run_id.is_none()), (BoardStatus::Ready, true), "ready for a fresh dispatch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_seat_means_needs_you_with_the_reasons() {
        let (d, dir) = daemon_with_board("nopick");
        let tid = file(&d, "work", "web");
        assert!(d.board_dispatch_one(10, &[]).unwrap(), "the tick keeps going past it");
        let board = d.board.lock();
        let t = board.get(&tid).unwrap();
        assert_eq!(t.status, BoardStatus::NeedsYou);
        assert!(t.note.as_deref().unwrap().contains("no plan seat is available"), "{}", t.note.as_deref().unwrap());
        assert!(t.note.as_deref().unwrap().contains("is not installed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_run_maps_back_done_failed_and_needs_you() {
        let (d, dir) = daemon_with_board("mapping");
        let tid = file(&d, "work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let rid = d.board.lock().get(&tid).unwrap().run_id.clone().unwrap();
        {
            let mut runs = d.runs.lock();
            let run = runs.get_mut(&rid).unwrap();
            for t in run.tasks.iter_mut() {
                t.status = runs::TaskStatus::Done;
                t.finished_at = 20;
            }
            run.tasks.iter_mut().find(|t| t.id == "review").unwrap().summary = Some("looks right".into());
            run.tasks.iter_mut().find(|t| t.id == "implement").unwrap().branch = Some("kelpie/x".into());
            run.status = runs::RunStatus::Done;
        }
        d.board_follow_runs(30);
        let board = d.board.lock();
        let t = board.get(&tid).unwrap();
        assert_eq!(t.status, BoardStatus::Done);
        let result = t.result.as_ref().unwrap();
        assert_eq!(result.summary, "looks right");
        assert_eq!(result.branch.as_deref(), Some("kelpie/x"));
        assert_eq!(t.dispatches[0].status, "done");
        drop(board);
        let tid2 = file(&d, "work2", "web");
        assert!(d.board_dispatch_one(40, TWO).unwrap());
        let rid2 = d.board.lock().get(&tid2).unwrap().run_id.clone().unwrap();
        d.runs.lock().get_mut(&rid2).unwrap().status = runs::RunStatus::Failed;
        d.board_follow_runs(50);
        assert_eq!(d.board.lock().get(&tid2).unwrap().status, BoardStatus::Failed);
        // needs_user on an unfinished task of a running run means needs_you.
        let tid3 = file(&d, "work3", "web");
        assert!(d.board_dispatch_one(60, TWO).unwrap());
        let rid3 = d.board.lock().get(&tid3).unwrap().run_id.clone().unwrap();
        d.runs.lock().get_mut(&rid3).unwrap().tasks[0].needs_user = Some("which one?".into());
        d.board_follow_runs(70);
        let t3 = d.board.lock().get(&tid3).unwrap().clone();
        assert_eq!(t3.status, BoardStatus::NeedsYou);
        assert_eq!(t3.note.as_deref(), Some("which one?"));
        // A retry puts it back on the ready queue and the next dispatch takes it.
        d.board.lock().retry(&tid3, 80).unwrap();
        assert!(d.board_dispatch_one(90, TWO).unwrap());
        assert_eq!(d.board.lock().get(&tid3).unwrap().dispatches.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn race_task(d: &Arc<Daemon>, title: &str, project: &str) -> String {
        let mut t = blank(title, project);
        t.template = "single".into();
        t.race = true;
        d.board.lock().add(t, true, 1).unwrap()
    }

    fn finish_race_run(d: &Arc<Daemon>, rid: &str, status: runs::RunStatus, summary: Option<&str>, branch: Option<&str>) {
        let mut runs = d.runs.lock();
        let run = runs.get_mut(rid).unwrap();
        for t in run.tasks.iter_mut() {
            t.status = if status == runs::RunStatus::Done { runs::TaskStatus::Done } else { runs::TaskStatus::Failed };
            t.finished_at = 20;
        }
        let implement = run.tasks.iter_mut().find(|t| t.id == "implement").unwrap();
        implement.summary = summary.map(str::to_string);
        implement.branch = branch.map(str::to_string);
        run.status = status;
    }

    #[test]
    fn a_race_dispatches_two_runs_of_two_different_agents() {
        let (d, dir) = daemon_with_board("race-two");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let (run_id, race_runs) = {
            let board = d.board.lock();
            let t = board.get(&tid).unwrap();
            assert_eq!(t.status, BoardStatus::Dispatched);
            (t.run_id.clone().unwrap(), t.race_runs.clone())
        };
        assert_eq!(race_runs.len(), 1, "a second run");
        let runs = d.runs.lock();
        let first = runs.get(&run_id).unwrap();
        let second = runs.get(&race_runs[0]).unwrap();
        assert_ne!(first.tasks[0].kind, second.tasks[0].kind, "two different agents race");
        assert!(first.tasks[0].worktree && second.tasks[0].worktree);
        assert_eq!(first.tasks[0].role.as_deref(), Some("implement"));
        assert_eq!(first.tasks.len(), 1, "the single template is one implement task");
        drop(runs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_race_with_only_one_seat_falls_back_to_one_run_and_says_so() {
        let (d, dir) = daemon_with_board("race-solo");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, &["claude"]).unwrap());
        let board = d.board.lock();
        let t = board.get(&tid).unwrap();
        assert_eq!(t.status, BoardStatus::Dispatched);
        assert!(t.race_runs.is_empty(), "one seat is one run");
        assert_eq!(t.note.as_deref(), Some("only one seat was available"));
        drop(board);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_race_counts_two_slots_of_the_global_cap() {
        let (d, dir) = daemon_with_board("race-cap");
        d.subs.policy.write().board_parallel = 2;
        race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        // The race takes both slots; a plain task of another project finds none left.
        let other = file(&d, "elsewhere", "api");
        assert!(!d.board_dispatch_one(20, TWO).unwrap(), "no slot is left for a second dispatch");
        let board = d.board.lock();
        assert_eq!(board.get(&other).unwrap().status, BoardStatus::Ready);
        drop(board);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_done_race_runs_wait_for_the_pick_and_one_wins() {
        let (d, dir) = daemon_with_board("race-pick");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let (run_id, other) = {
            let board = d.board.lock();
            let t = board.get(&tid).unwrap();
            (t.run_id.clone().unwrap(), t.race_runs[0].clone())
        };
        finish_race_run(&d, &run_id, runs::RunStatus::Done, Some("first way"), Some("kelpie/first"));
        d.board_follow_runs(20);
        assert_eq!(d.board.lock().get(&tid).unwrap().status, BoardStatus::Dispatched, "one finisher alone decides nothing yet");
        finish_race_run(&d, &other, runs::RunStatus::Done, Some("second way"), Some("kelpie/second"));
        d.board_follow_runs(30);
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!(t.status, BoardStatus::NeedsYou);
        let note = t.note.clone().unwrap();
        assert!(note.starts_with("pick the result: kelpie/first"), "{note}");
        assert!(note.contains("kelpie/second"), "{note}");
        let summary = t.result.unwrap().summary;
        assert!(summary.contains("first way") && summary.contains("second way"), "{summary}");
        d.task_rpc("task.pick", &json!({"id": tid, "run_id": other})).unwrap();
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!(t.status, BoardStatus::Done);
        let result = t.result.unwrap();
        assert_eq!(result.summary, "second way");
        assert_eq!(result.branch.as_deref(), Some("kelpie/second"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pick_cancels_a_loser_that_still_runs() {
        let (d, dir) = daemon_with_board("race-cancel");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let (run_id, other) = {
            let board = d.board.lock();
            let t = board.get(&tid).unwrap();
            (t.run_id.clone().unwrap(), t.race_runs[0].clone())
        };
        finish_race_run(&d, &run_id, runs::RunStatus::Done, Some("first way"), Some("kelpie/first"));
        d.task_rpc("task.pick", &json!({"id": tid, "run_id": run_id})).unwrap();
        assert_eq!(d.board.lock().get(&tid).unwrap().status, BoardStatus::Done);
        assert_eq!(d.runs.lock().get(&other).unwrap().status, runs::RunStatus::Cancelled, "the loser is cancelled");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_failed_race_run_waits_for_the_other_and_two_failures_fail() {
        let (d, dir) = daemon_with_board("race-fail");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let (run_id, other) = {
            let board = d.board.lock();
            let t = board.get(&tid).unwrap();
            (t.run_id.clone().unwrap(), t.race_runs[0].clone())
        };
        finish_race_run(&d, &run_id, runs::RunStatus::Failed, None, None);
        d.board_follow_runs(20);
        assert_eq!(d.board.lock().get(&tid).unwrap().status, BoardStatus::Dispatched, "the other run still races");
        finish_race_run(&d, &other, runs::RunStatus::Done, Some("survivor"), Some("kelpie/survivor"));
        d.board_follow_runs(30);
        let t = d.board.lock().get(&tid).unwrap().clone();
        assert_eq!(t.status, BoardStatus::Done, "the survivor wins outright");
        assert_eq!(t.result.unwrap().summary, "survivor");
        // Both failing fails the task.
        let tid2 = race_task(&d, "raced again", "web");
        assert!(d.board_dispatch_one(40, TWO).unwrap());
        let (a, b) = {
            let board = d.board.lock();
            let t = board.get(&tid2).unwrap();
            (t.run_id.clone().unwrap(), t.race_runs[0].clone())
        };
        finish_race_run(&d, &a, runs::RunStatus::Failed, None, None);
        finish_race_run(&d, &b, runs::RunStatus::Failed, None, None);
        d.board_follow_runs(50);
        assert_eq!(d.board.lock().get(&tid2).unwrap().status, BoardStatus::Failed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_race_waiting_for_its_pick_is_not_remarked_every_tick() {
        let (d, dir) = daemon_with_board("race-idempotent");
        let tid = race_task(&d, "raced work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let (run_id, other) = {
            let board = d.board.lock();
            let t = board.get(&tid).unwrap();
            (t.run_id.clone().unwrap(), t.race_runs[0].clone())
        };
        finish_race_run(&d, &run_id, runs::RunStatus::Done, Some("first way"), Some("kelpie/first"));
        finish_race_run(&d, &other, runs::RunStatus::Done, Some("second way"), Some("kelpie/second"));
        // The first tick marks the pick pending; a second changes nothing, so nothing is saved or broadcast.
        {
            let mut board = d.board.lock();
            let runs = d.runs.lock();
            assert!(follow_race(&mut board, &runs, &tid, &[run_id.clone(), other.clone()], 20), "the first end marks");
            assert_eq!(board.get(&tid).unwrap().status, BoardStatus::NeedsYou);
            assert!(!follow_race(&mut board, &runs, &tid, &[run_id.clone(), other.clone()], 30), "the same end again is no change");
            assert!(!follow_race(&mut board, &runs, &tid, &[run_id, other], 40), "nor any later tick");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_race_is_only_run_with_the_single_template() {
        let (d, dir) = daemon_with_board("race-validation");
        let mut t = blank("raced", "web");
        t.race = true;
        t.template = "plan_implement_review".into();
        let err = d.board.lock().add(t, true, 1).unwrap_err();
        assert!(err.contains("single"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_boards_run_tasks_start_with_the_catalogues_arguments_and_environment() {
        let (d, dir) = daemon_with_board("catalogue");
        let _tid = file(&d, "the work", "web");
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        let runs = d.runs.lock();
        let run = runs.list.iter().find(|r| r.name == "the work").expect("a run");
        // The board's runs end only on a report or the session's exit, and an exit without a report fails.
        assert_eq!(run.idle_done_secs, 0, "no idle completion for the board's runs");
        assert!(run.report_required);
        let implement = run.tasks.iter().find(|t| t.id == "implement").unwrap();
        assert_eq!(implement.kind, "codex");
        let args = &implement.args;
        assert_eq!(args.first().map(String::as_str), Some("--yolo"), "the catalogue's arguments first: {args:?}");
        assert_eq!(implement.env.len(), 0, "codex carries no environment in the test catalogue");
        let plan = run.tasks.iter().find(|t| t.id == "plan").unwrap();
        assert_eq!(plan.args.first().map(String::as_str), Some("--dangerously-skip-permissions"), "{:?}", plan.args);
        assert!(plan.args.iter().any(|a| a.contains("opus")), "the seat's model after them: {:?}", plan.args);
        assert_eq!(plan.env.get("CLAUDE_TEST").map(String::as_str), Some("1"), "the catalogue's environment");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_a_launch_catalogue_the_board_waits_for_the_window_to_open_once() {
        let dir = std::env::temp_dir().join(format!("kelpie-boardrpc-nocat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
        let tid = file(&d, "the work", "web");
        // Nothing dispatched: the agents would start bare and stop at their first prompt.
        assert!(d.board_dispatch_one(10, TWO).unwrap());
        assert!(d.runs.lock().list.is_empty(), "no run without the catalogue");
        let board = d.board.lock();
        let t = board.get(&tid).unwrap();
        assert_eq!(t.status, BoardStatus::NeedsYou);
        assert_eq!(t.note.as_deref(), Some("Open Kelpie's window once so the board knows how you start Claude Code."), "{}", t.note.as_deref().unwrap_or(""));
        drop(board);
        // The catalogue arriving with the kinds missing is the same wait; with them, the dispatch goes.
        d.mobile.set_launch(&json!({"projects": [], "agents": [{"kind": "fakea", "label": "Fake A", "args": [], "env": {}}]})).unwrap();
        d.board.lock().get_mut(&tid).unwrap().status = BoardStatus::Ready;
        assert!(d.board_dispatch_one(11, TWO).unwrap());
        assert!(d.runs.lock().list.is_empty(), "a kind the catalogue does not start is the same wait");
        d.mobile
            .set_launch(&json!({
                "projects": [],
                "agents": [
                    {"kind": "claude", "label": "Claude", "args": [], "env": {}},
                    {"kind": "codex", "label": "Codex", "args": [], "env": {}},
                ],
            }))
            .unwrap();
        d.board.lock().get_mut(&tid).unwrap().status = BoardStatus::Ready;
        assert!(d.board_dispatch_one(12, TWO).unwrap());
        assert_eq!(d.runs.lock().list.len(), 1, "dispatched once the catalogue starts every picked kind");
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[test]
    fn an_idle_board_never_scans_the_installed_agents() {
        use std::sync::atomic::Ordering;
        let (d, _dir) = daemon_with_board("idle-no-scan");
        let before = crate::agents::INSTALLED_SCANS.load(Ordering::SeqCst);
        d.board_dispatch(1);
        // An inbox task is not ready either: still no scan.
        let mut t = blank("inbox only", "p1");
        t.status = BoardStatus::Inbox;
        t.id = "k-991".into();
        d.board.lock().tasks.push(t);
        d.board_dispatch(2);
        assert_eq!(crate::agents::INSTALLED_SCANS.load(Ordering::SeqCst), before, "no ready task, never a scan");
    }
}

