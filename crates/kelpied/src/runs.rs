//! Orchestration runs: a set of agent tasks with dependencies, run by the daemon.
//!
//! A task starts once every task it depends on is done (and, with an approval gate, once the
//! user approves it). It runs as an ordinary agent session — in the run's folder or its own git
//! worktree — with a prompt that carries the run's objective, the results of the tasks it
//! depends on and how to report back: `kelpied run report done|failed "<summary>"` (the session's
//! `KELPIE_SESSION_ID` identifies the task). A task also finishes when its session exits, and,
//! after it worked and then sat idle for `idle_done_secs`, as done. A task that fails or is
//! skipped skips the tasks depending on it; the run ends when every task has.
//!
//! This module is the state machine and storage; the daemon executes its `Action`s.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::persist::save_state;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting for the tasks it depends on.
    Pending,
    /// Ready, waiting for the user to approve the start.
    WaitingApproval,
    /// Being started (worktree, session).
    Starting,
    Running,
    Done,
    Failed,
    /// Not run: a task it depends on failed or was skipped.
    Skipped,
    Cancelled,
}

impl TaskStatus {
    pub fn finished(self) -> bool {
        matches!(self, TaskStatus::Done | TaskStatus::Failed | TaskStatus::Skipped | TaskStatus::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    /// Short id unique in the run (`t1`, `tests`…); dependencies refer to it.
    pub id: String,
    pub title: String,
    pub prompt: String,
    /// Agent session kind (claude, codex, …).
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub deps: Vec<String>,
    /// Ask the user before starting.
    #[serde(default)]
    pub approve: bool,
    /// Run in its own git worktree (a new branch from the run folder's HEAD).
    #[serde(default)]
    pub worktree: bool,
    /// Run on a saved SSH host, in a folder there, instead of on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<TaskHost>,
    /// The task this one reviews (a lead reviewing its sidekick's work): when this review fails, its findings go back to that
    /// task once, which runs again with them, and then this review again. A second failure is the person's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviews: Option<String>,
    /// The findings were sent back once already.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revised: bool,
    /// The roster role this task works in (`plan`, `implement`, `review`, `research`) when it was made from one —
    /// the board's templates set it; the cost record of its session is kept per seat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The model its seat asked for (the cost record keys on it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The task's agent reported how it ended (`run.report`), rather than its session closing, crashing or not starting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reported: bool,
    #[serde(default = "pending")]
    pub status: TaskStatus,
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    /// When the task, ready, was first held back for room (0: never): its wait counts toward its place in the queue.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waiting_since: u64,
    /// Folder the task ran in (its worktree, or the run folder).
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The branch the worktree was created from (what Finish merges into).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub started_at: u64,
    #[serde(default)]
    pub finished_at: u64,
    /// What the agent reported (or the end of its output).
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// The session has been seen working (idle afterwards may mean done).
    #[serde(default)]
    pub worked: bool,
    /// What its worktree was given from the repository's ignored files (see `Materialize`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brought: Option<kelpie_proto::materialize::Materialized>,
    /// Why a ready task has not started (the sub-session limits are full): shown on the task, gone when it starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The attempt the running session belongs to (`d-` + hex). Fresh at every start; a report naming another is the
    /// answer of an earlier attempt and changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    /// How many times the task's session was started (the first start counts).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub attempts: u32,
    /// Reports that arrived from earlier attempts, newest last ("attempt d-…: done — summary"), at most 5.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub late_reports: Vec<String>,
    /// The dispatch ids of attempts before the current one, at most 10: a late report naming one is still known as such.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub past_dispatches: Vec<String>,
    /// The last progress note the agent reported (`run report progress`), at most 300 characters; the status is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    /// The question the agent is blocked on (`run report needs_user`); the task is not finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_user: Option<String>,
    /// Since when the session has waited at a prompt without a break (0: it is not); the board's runs ask the
    /// person after a minute of it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub prompt_since: u64,
}

/// What a board run task's `needs_user` starts with when its agent waits at a prompt rather than reporting the
/// question itself; the daemon completes it with the screen's last line, and it clears when the agent works again.
pub const PROMPT_WAITING: &str = "The agent waits at a prompt";

/// A dispatch id of a new attempt: `d-` plus ten lowercase hex characters.
pub fn new_dispatch_id() -> String {
    format!("d-{}", &uuid::Uuid::new_v4().simple().to_string()[..10])
}

/// A fresh dispatch id for the attempt that is about to start: the one it replaces moves to `past_dispatches`
/// (at most 10), so a late report of it is still known as an earlier attempt's.
pub fn redispatch(t: &mut Task) {
    if let Some(old) = t.dispatch_id.take() {
        t.past_dispatches.push(old);
        while t.past_dispatches.len() > 10 {
            t.past_dispatches.remove(0);
        }
    }
    t.dispatch_id = Some(new_dispatch_id());
    t.attempts += 1;
    t.progress = None;
    t.needs_user = None;
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// Ignored files and folders of the repository a run's worktrees get (`.kelpie.yaml` `copy:` and
/// `link:`). The app sends the lists the user approved for that repository; none are brought
/// without them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Materialize {
    #[serde(default)]
    pub copy: Vec<String>,
    #[serde(default)]
    pub link: Vec<String>,
}

/// Where a task's agent runs when not on this computer: an ssh destination (a saved host's alias or
/// `user@host`) and the project's folder there. The session is started the way any remote session is
/// (`agents::build_remote_launch`), but never in tmux: the task ends when the ssh session does, and with
/// tmux that exit says nothing about the agent (a detach and a crash both exit 0, a dropped connection
/// leaves the agent running while the task would be retried). Without it the agent ends with its connection once the
/// host notices that it is gone, which can take minutes: a task that failed with its connection may still have an agent
/// running there for a while (the app asks before starting it again).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TaskHost {
    pub dest: String,
    #[serde(default)]
    pub port: Option<u16>,
    /// `ssh -F` config file (Kelpie's generated one, which holds the saved hosts).
    #[serde(default)]
    pub config: Option<String>,
    /// The absolute folder on the host the agent starts in.
    pub path: String,
}

impl TaskHost {
    /// What `ssh` will be handed: nothing that could be read as an option, a second word or a quote.
    pub fn validate(&self) -> Result<()> {
        let d = &self.dest;
        anyhow::ensure!(kelpie_proto::ssh::valid_dest(d), "invalid ssh destination `{d}`");
        anyhow::ensure!(self.port != Some(0), "invalid ssh port");
        anyhow::ensure!(self.path.starts_with('/') && !self.path.chars().any(char::is_control), "a task on a host needs the absolute folder there");
        if let Some(c) = &self.config {
            anyhow::ensure!(!c.is_empty() && !c.starts_with('-') && !c.chars().any(char::is_control), "invalid ssh config path");
        }
        Ok(())
    }

    /// The `remote` of the task's session.
    pub fn remote(&self) -> crate::session::RemoteSpec {
        crate::session::RemoteSpec { dest: self.dest.clone(), port: self.port, config: self.config.clone(), tmux: false }
    }
}

fn default_kind() -> String {
    "claude".into()
}
fn pending() -> TaskStatus {
    TaskStatus::Pending
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Run {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub objective: String,
    pub cwd: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub tasks: Vec<Task>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialize: Option<Materialize>,
    /// The session whose program created this run (not the user): its tasks' sessions are sub-sessions of it, and start only
    /// where the sub-session limits allow. Set by the daemon, never taken from a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    pub status: RunStatus,
    pub created_at: u64,
    #[serde(default)]
    pub finished_at: u64,
    /// A running task whose agent worked and then stayed idle this long counts as done
    /// (0 = only a report or the session exiting ends it).
    #[serde(default = "default_idle")]
    pub idle_done_secs: u64,
    /// The board's runs: a task whose session exits without ever reporting fails rather than passing on an exit
    /// code, and a task whose agent waits at a prompt for a minute asks the person (`needs_user`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report_required: bool,
}

/// The longest review findings added to the prompt of the task they send back.
const MAX_FINDINGS: usize = 4000;

/// A review that failed for the first time sends its findings back to the task it reviews, when that task is done: the task
/// runs again with them added to its prompt (in its own folder and branch), and the review waits for it again. Only a review
/// that reported its failure has findings: one whose session closed, crashed or did not start is the person's. The two
/// sessions that ended go, so they hold no place in the limits.
fn send_back_review(run: &mut Run, now: u64, actions: &mut Vec<Action>) {
    let failed: Vec<(usize, String, String)> = run
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.status == TaskStatus::Failed && !t.revised && t.reported)
        .filter_map(|(i, t)| Some((i, t.reviews.clone()?, t.summary.clone().filter(|s| !s.trim().is_empty())?)))
        .collect();
    for (review, target, findings) in failed {
        let Some(work) = run.tasks.iter().position(|t| t.id == target && t.status == TaskStatus::Done) else { continue };
        let findings: String = findings.chars().take(MAX_FINDINGS).collect();
        let t = &mut run.tasks[work];
        t.prompt.push_str(&format!("\n\nA review of this work found problems. Fix them, then report again:\n{findings}"));
        actions.extend(t.session_id.clone().map(|session| Action::Close { session }));
        reset(t);
        let r = &mut run.tasks[review];
        actions.extend(r.session_id.clone().map(|session| Action::Close { session }));
        reset(r);
        r.revised = true;
        let _ = now;
    }
}

/// A task back to waiting, as a retry leaves it (its folder and branch stay: it goes on where it was).
fn reset(t: &mut Task) {
    t.status = TaskStatus::Pending;
    t.session_id = None;
    t.error = None;
    t.summary = None;
    t.finished_at = 0;
    t.worked = false;
    t.approved = false;
    t.reported = false;
}

fn default_idle() -> u64 {
    300
}

/// What the daemon must do for the run engine.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Prepare the folder and start the task's session.
    Start { run: String, task: String },
    /// The task ended: keep the end of its output as its summary if it reported none.
    Capture { run: String, task: String, session: String },
    /// The session is not to be resumed by the app: it belonged to a task on a host that was already marked failed.
    Release { session: String },
    /// A task of a run made by a program in a session began to wait for the sub-session limits (said once).
    Waiting { run: String, task: String, reason: String },
    /// A finished task's session is done with: its work runs again in a new one (a review sent it back).
    Close { session: String },
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A task that is ready to start, as the gate is asked about it.
#[derive(Debug, Clone, Copy)]
pub struct Ready<'a> {
    pub run: &'a str,
    pub task: &'a str,
}

/// A task that is ready, for the daemon's admission queue (what it runs, where, and since when it waits).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadyTask {
    pub run: String,
    pub task: String,
    pub creator: Option<String>,
    pub project: Option<String>,
    pub cwd: String,
    pub kind: String,
    /// When it was first held back (0: not yet).
    pub waiting_since: u64,
    /// It runs on another computer (an SSH host): this one's resources are not its to wait for.
    pub remote: bool,
}

/// Whether a task may start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// No room yet (the sub-session limits, or the admission queue): it waits, ready, and the reason is shown on the task.
    Wait(String),
    /// Not asked about yet (it became ready while the step ran): it stays ready, silently, for the next step.
    Later,
    /// It never can (sub-sessions were turned off, or the session that made the run is gone).
    Fail(String),
}

/// A task's session as the engine needs it.
#[derive(Debug, Clone)]
pub struct SessionView {
    pub alive: bool,
    pub working: bool,
    pub idle: bool,
    pub exit_code: Option<i32>,
    pub last_activity: u64,
    /// Restored after the daemon stopped while it ran (the app resumes such sessions).
    pub interrupted: bool,
    /// The agent waits at a prompt for the person (the attention state the inbox uses).
    pub waiting: bool,
}

pub struct Runs {
    path: PathBuf,
    pub list: Vec<Run>,
}

/// A run as created by the user, a coordinator agent or `kelpied run create`.
#[derive(Debug, Deserialize)]
pub struct NewRun {
    pub name: String,
    #[serde(default)]
    pub objective: String,
    pub cwd: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub tasks: Vec<NewTask>,
    #[serde(default)]
    pub idle_done_secs: Option<u64>,
    #[serde(default)]
    pub materialize: Option<Materialize>,
    #[serde(default)]
    pub report_required: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct NewTask {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub approve: bool,
    #[serde(default)]
    pub worktree: bool,
    /// Run on an SSH host (API level 14). Programs in a session cannot create runs that name one (see `auth`);
    /// they can still start an ssh session of their own through `session.create`.
    #[serde(default)]
    pub host: Option<TaskHost>,
    /// The task this one reviews; it must depend on it (see [`Task::reviews`]).
    #[serde(default)]
    pub reviews: Option<String>,
    /// The roster role it works in (`plan`, `implement`, `review` or `research`); the cost of its session is kept per seat.
    #[serde(default)]
    pub role: Option<String>,
    /// The model its seat asked for (the cost record keys on it).
    #[serde(default)]
    pub model: Option<String>,
}

/// Validates ids and dependencies (known, no cycles) of a new run.
pub fn build_run(new: NewRun, id: String, now: u64) -> Result<Run> {
    if new.name.trim().is_empty() || new.cwd.trim().is_empty() {
        bail!("a run needs a name and a folder");
    }
    if new.tasks.is_empty() {
        bail!("a run needs at least one task");
    }
    let mut tasks = Vec::new();
    let mut seen = HashSet::new();
    for (i, t) in new.tasks.into_iter().enumerate() {
        let tid = t.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| format!("t{}", i + 1));
        if !tid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') || tid.len() > 40 {
            bail!("task id `{tid}`: letters, digits, - and _ only");
        }
        if !seen.insert(tid.clone()) {
            bail!("two tasks have the id `{tid}`");
        }
        if t.title.trim().is_empty() || t.prompt.trim().is_empty() {
            bail!("task `{tid}` needs a title and a prompt");
        }
        if let Some(h) = &t.host {
            h.validate().map_err(|e| anyhow::anyhow!("task `{tid}`: {e}"))?;
            if t.worktree {
                bail!("task `{tid}`: a worktree is made on this computer, so a task on a host cannot have one of its own");
            }
        }
        tasks.push(Task {
            id: tid,
            title: t.title.trim().to_string(),
            prompt: t.prompt,
            kind: t.kind.filter(|k| !k.is_empty()).unwrap_or_else(default_kind),
            args: t.args,
            env: t.env,
            deps: t.deps,
            approve: t.approve,
            worktree: t.worktree,
            host: t.host,
            reviews: t.reviews.filter(|r| !r.is_empty()),
            role: t.role.filter(|r| !r.is_empty()),
            model: t.model.filter(|m| !m.is_empty()),
            revised: false,
            reported: false,
            status: TaskStatus::Pending,
            approved: false,
            waiting_since: 0,
            session_id: None,
            cwd: None,
            branch: None,
            base: None,
            started_at: 0,
            finished_at: 0,
            summary: None,
            error: None,
            worked: false,
            brought: None,
            note: None,
            dispatch_id: None,
            attempts: 0,
            late_reports: Vec::new(),
            past_dispatches: Vec::new(),
            progress: None,
            needs_user: None,
            prompt_since: 0,
        });
    }
    for t in &tasks {
        for d in &t.deps {
            if !seen.contains(d) {
                bail!("task `{}` depends on unknown task `{d}`", t.id);
            }
            if d == &t.id {
                bail!("task `{}` depends on itself", t.id);
            }
        }
        if let Some(role) = &t.role {
            anyhow::ensure!(crate::resource_policy::Role::parse(role).is_some(), "task `{}`: `role` is plan, implement, review or research", t.id);
        }
        if let Some(r) = &t.reviews {
            anyhow::ensure!(t.deps.contains(r), "task `{}` reviews `{r}`, so it must depend on it", t.id);
        }
    }
    if let Some(cycle) = find_cycle(&tasks) {
        bail!("tasks depend on each other in a circle: {}", cycle.join(" → "));
    }
    Ok(Run {
        id,
        name: new.name.trim().to_string(),
        objective: new.objective,
        cwd: new.cwd,
        project_id: new.project_id,
        tasks,
        materialize: new.materialize,
        creator: None,
        status: RunStatus::Running,
        created_at: now,
        finished_at: 0,
        idle_done_secs: new.idle_done_secs.unwrap_or_else(default_idle),
        report_required: new.report_required.unwrap_or(false),
    })
}

fn find_cycle(tasks: &[Task]) -> Option<Vec<String>> {
    let deps: HashMap<&str, &[String]> = tasks.iter().map(|t| (t.id.as_str(), t.deps.as_slice())).collect();
    // 0 = unvisited, 1 = on the stack, 2 = done
    let mut state: HashMap<&str, u8> = HashMap::new();
    fn visit<'a>(n: &'a str, deps: &HashMap<&'a str, &'a [String]>, state: &mut HashMap<&'a str, u8>, path: &mut Vec<&'a str>) -> Option<Vec<String>> {
        match state.get(n) {
            Some(2) => return None,
            Some(1) => {
                let start = path.iter().position(|p| *p == n).unwrap_or(0);
                let mut c: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
                c.push(n.to_string());
                return Some(c);
            }
            _ => {}
        }
        state.insert(n, 1);
        path.push(n);
        for d in deps.get(n).copied().unwrap_or_default() {
            if let Some(c) = visit(d.as_str(), deps, state, path) {
                return Some(c);
            }
        }
        path.pop();
        state.insert(n, 2);
        None
    }
    for t in tasks {
        if let Some(c) = visit(t.id.as_str(), &deps, &mut state, &mut Vec::new()) {
            return Some(c);
        }
    }
    None
}

impl Runs {
    pub fn load(dir: &Path) -> Runs {
        let path = dir.join("runs.json");
        // Removed stays removed. Restored from its previous version (a save behind), a task that had not started there may have
        // started in the save that was lost: nothing more starts without the person's approval.
        let (mut list, restored): (Vec<Run>, bool) = match crate::persist::load_state_from(&path, |b| serde_json::from_slice::<Vec<Run>>(b), true) {
            Ok(Some(l)) => (l.value, l.source == kelpie_proto::durable::Source::Previous),
            _ => (Vec::new(), false),
        };
        if restored {
            for t in list.iter_mut().flat_map(|r| r.tasks.iter_mut()) {
                if t.session_id.is_none() && matches!(t.status, TaskStatus::Pending | TaskStatus::WaitingApproval | TaskStatus::Starting) {
                    t.approve = true;
                    t.approved = false;
                }
            }
        }
        // Tasks caught half-started by a daemon restart start again.
        for r in &mut list {
            for t in &mut r.tasks {
                if t.status == TaskStatus::Starting {
                    t.status = TaskStatus::Pending;
                }
                // Runs saved before dispatch ids: a task with a session gets one, so a report of it is its attempt's.
                if t.session_id.is_some() && t.dispatch_id.is_none() {
                    t.dispatch_id = Some(new_dispatch_id());
                    t.attempts = t.attempts.max(1);
                }
            }
        }
        Runs { path, list }
    }

    /// The sessions of tasks that are done, failed, skipped or cancelled.
    pub fn finished_sessions(&self) -> HashSet<String> {
        self.list
            .iter()
            .flat_map(|r| r.tasks.iter())
            .filter(|t| matches!(t.status, TaskStatus::Done | TaskStatus::Failed | TaskStatus::Skipped | TaskStatus::Cancelled))
            .filter_map(|t| t.session_id.clone())
            .collect()
    }

    pub fn save(&self) -> Result<()> {
        save_state(&self.path, &serde_json::to_vec_pretty(&self.list)?)
    }

    pub fn get(&self, id: &str) -> Option<&Run> {
        self.list.iter().find(|r| r.id == id || (id.len() >= 4 && r.id.starts_with(id)))
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Run> {
        self.list.iter_mut().find(|r| r.id == id || (id.len() >= 4 && r.id.starts_with(id)))
    }

    pub fn task_mut(&mut self, run: &str, task: &str) -> Result<(&mut Task, String)> {
        let r = self.get_mut(run).ok_or_else(|| anyhow::anyhow!("no run {run}"))?;
        let rid = r.id.clone();
        let t = r.tasks.iter_mut().find(|t| t.id == task).ok_or_else(|| anyhow::anyhow!("no task {task} in run {rid}"))?;
        Ok((t, rid))
    }

    /// The running task whose agent session is `session`.
    pub fn by_session(&mut self, session: &str) -> Option<(&mut Run, usize)> {
        for r in &mut self.list {
            if let Some(i) = r.tasks.iter().position(|t| t.session_id.as_deref() == Some(session) && !t.status.finished()) {
                return Some((r, i));
            }
        }
        None
    }

    /// Right after a restart, before any client is served: the running tasks on a host whose session came back interrupted fail
    /// now (see `fail_after_restart`), so that an app resuming sessions at once cannot restart their agents first. Returns the
    /// sessions to release and the ids of the runs that changed.
    pub fn settle_interrupted_hosts(&mut self, now: u64, view: impl Fn(&str) -> Option<SessionView>) -> (Vec<String>, Vec<String>) {
        let (mut sessions, mut changed) = (Vec::new(), Vec::new());
        for run in self.list.iter_mut().filter(|r| r.status == RunStatus::Running) {
            let mut touched = false;
            for t in run.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running && t.host.is_some()) {
                let Some(sid) = t.session_id.clone() else { continue };
                if view(&sid).is_some_and(|s| !s.alive && s.interrupted) {
                    fail_after_restart(t, now);
                    sessions.push(sid);
                    touched = true;
                }
            }
            if touched {
                changed.push(run.id.clone());
            }
        }
        (sessions, changed)
    }

    /// Advances every running run. Returns what to do and the ids of runs that changed.
    #[cfg(test)]
    pub fn step(&mut self, now: u64, view: impl Fn(&str) -> Option<SessionView>) -> (Vec<Action>, Vec<String>) {
        self.step_gated(now, view, |_, _| Gate::Open)
    }

    /// The tasks that are ready to start (their dependencies done, approved where asked), for the admission queue.
    pub fn ready(&self) -> Vec<ReadyTask> {
        let mut out = Vec::new();
        for run in self.list.iter().filter(|r| r.status == RunStatus::Running) {
            let status_of: HashMap<&str, TaskStatus> = run.tasks.iter().map(|t| (t.id.as_str(), t.status)).collect();
            for t in run.tasks.iter().filter(|t| t.status == TaskStatus::Pending && (!t.approve || t.approved)) {
                if t.deps.iter().all(|d| status_of.get(d.as_str()) == Some(&TaskStatus::Done)) {
                    out.push(ReadyTask {
                        run: run.id.clone(),
                        task: t.id.clone(),
                        creator: run.creator.clone(),
                        project: run.project_id.clone(),
                        cwd: run.cwd.clone(),
                        kind: t.kind.clone(),
                        waiting_since: t.waiting_since,
                        remote: t.host.is_some(),
                    });
                }
            }
        }
        out
    }

    /// [`Self::step`], where a ready task starts only when the gate is open (for a run a program in a session made, the
    /// sub-session limits too). A task that must wait stays ready and is looked at again by the next step.
    pub fn step_gated(&mut self, now: u64, view: impl Fn(&str) -> Option<SessionView>, gate: impl Fn(Ready<'_>, &HashSet<String>) -> Gate) -> (Vec<Action>, Vec<String>) {
        let mut actions = Vec::new();
        // Sessions of tasks that ended (their agents may idle on): the sub-session limits count busy sessions only.
        let finished = self.finished_sessions();
        let mut changed = Vec::new();
        for run in self.list.iter_mut().filter(|r| r.status == RunStatus::Running) {
            let before = run.clone();
            for t in run.tasks.iter_mut().filter(|t| t.note.is_some() && t.status != TaskStatus::Pending) {
                t.note = None;
            }
            for t in run.tasks.iter_mut().filter(|t| t.status == TaskStatus::Running) {
                let Some(sid) = t.session_id.clone() else {
                    t.status = TaskStatus::Failed;
                    t.error = Some("no session".into());
                    t.finished_at = now;
                    continue;
                };
                match view(&sid) {
                    None => {
                        t.status = TaskStatus::Failed;
                        t.error = Some("its session was closed".into());
                        t.finished_at = now;
                    }
                    Some(s) if !s.alive && s.interrupted && t.host.is_some() => {
                        fail_after_restart(t, now);
                        actions.push(Action::Capture { run: run.id.clone(), task: t.id.clone(), session: sid.clone() });
                        actions.push(Action::Release { session: sid });
                    }
                    Some(s) if !s.alive => {
                        if run.report_required && !t.reported {
                            // The board's runs: an exit is never the work's verdict — an agent that stopped at a
                            // prompt (or crashed) and never reported did not finish anything.
                            t.status = TaskStatus::Failed;
                            t.error = Some("the agent exited without reporting".into());
                        } else if s.exit_code == Some(0) {
                            t.status = TaskStatus::Done;
                        } else {
                            t.status = TaskStatus::Failed;
                            t.error = Some(match (&t.host, s.exit_code) {
                                // ssh itself says 255 when the connection fails or drops; without tmux the agent ends with it, in time.
                                (Some(h), Some(255) | None) => format!("the agent on {} stopped with the connection", h.dest),
                                (Some(h), Some(c)) => format!("the agent on {} exited with code {c}", h.dest),
                                (None, Some(c)) => format!("the agent exited with code {c}"),
                                (None, None) => "the agent stopped".into(),
                            });
                        }
                        t.finished_at = now;
                        actions.push(Action::Capture { run: run.id.clone(), task: t.id.clone(), session: sid });
                    }
                    Some(s) => {
                        if s.working {
                            t.worked = true;
                        }
                        if run.report_required {
                            if s.waiting {
                                if t.prompt_since == 0 {
                                    t.prompt_since = now;
                                } else if now.saturating_sub(t.prompt_since) >= 60_000 && t.needs_user.is_none() {
                                    // The daemon puts the screen's last line to the person; the step only knows it waits.
                                    t.needs_user = Some(PROMPT_WAITING.into());
                                }
                            } else {
                                t.prompt_since = 0;
                                if t.needs_user.as_deref().is_some_and(|n| n.starts_with(PROMPT_WAITING)) {
                                    t.needs_user = None;
                                }
                            }
                        }
                        let quiet = now.saturating_sub(s.last_activity.max(t.started_at));
                        // A task on a host ends with its ssh session only: idle says nothing about an agent there, and a task
                        // that is "done" while its agent still runs would invite a second one.
                        if run.idle_done_secs > 0 && t.host.is_none() && t.worked && s.idle && quiet >= run.idle_done_secs * 1000 {
                            t.status = TaskStatus::Done;
                            t.finished_at = now;
                            actions.push(Action::Capture { run: run.id.clone(), task: t.id.clone(), session: sid });
                        }
                    }
                }
            }
            send_back_review(run, now, &mut actions);
            // Waiting tasks, until nothing changes: a failure skips its whole chain at once.
            loop {
                let status_of: HashMap<String, TaskStatus> = run.tasks.iter().map(|t| (t.id.clone(), t.status)).collect();
                let mut moved = false;
                for t in run.tasks.iter_mut().filter(|t| matches!(t.status, TaskStatus::Pending | TaskStatus::WaitingApproval)) {
                    let deps: Vec<TaskStatus> = t.deps.iter().filter_map(|d| status_of.get(d).copied()).collect();
                    if deps.iter().any(|s| matches!(s, TaskStatus::Failed | TaskStatus::Skipped | TaskStatus::Cancelled)) {
                        t.status = TaskStatus::Skipped;
                        t.error = Some("a task it depends on did not finish".into());
                        t.finished_at = now;
                        moved = true;
                    } else if deps.iter().all(|s| *s == TaskStatus::Done) {
                        if t.approve && !t.approved {
                            if t.status != TaskStatus::WaitingApproval {
                                t.status = TaskStatus::WaitingApproval;
                                moved = true;
                            }
                        } else {
                            match gate(Ready { run: &run.id, task: &t.id }, &finished) {
                                Gate::Later => {}
                                Gate::Open => {
                                    t.note = None;
                                    t.status = TaskStatus::Starting;
                                    actions.push(Action::Start { run: run.id.clone(), task: t.id.clone() });
                                    moved = true;
                                }
                                // Ready, and asked again at the next step; the reason is on the task, and said once.
                                Gate::Wait(reason) => {
                                    if t.waiting_since == 0 {
                                        t.waiting_since = now;
                                    }
                                    if t.note.as_deref() != Some(reason.as_str()) {
                                        if t.note.is_none() {
                                            actions.push(Action::Waiting { run: run.id.clone(), task: t.id.clone(), reason: reason.clone() });
                                        }
                                        t.note = Some(reason);
                                    }
                                }
                                Gate::Fail(why) => {
                                    t.note = None;
                                    t.status = TaskStatus::Failed;
                                    t.error = Some(why);
                                    t.finished_at = now;
                                    moved = true;
                                }
                            }
                        }
                    }
                }
                if !moved {
                    break;
                }
            }
            if run.tasks.iter().all(|t| t.status.finished()) {
                run.status = if run.tasks.iter().any(|t| t.status == TaskStatus::Failed) { RunStatus::Failed } else { RunStatus::Done };
                run.finished_at = now;
            }
            if *run != before {
                changed.push(run.id.clone());
            }
        }
        (actions, changed)
    }
}

/// The daemon stopped while the agent ran on the host. Resuming it would start a second agent that no task follows, while the
/// first may still run there: the task fails, and a retry is the user's to confirm.
fn fail_after_restart(t: &mut Task, now: u64) {
    let dest = t.host.as_ref().map_or("", |h| h.dest.as_str()).to_string();
    t.status = TaskStatus::Failed;
    t.error = Some(format!("Kelpie restarted while the agent ran on {dest}: it may still be running there for a few minutes; check before starting it again"));
    t.finished_at = now;
}

/// The prompt a task's agent starts with.
pub fn task_prompt(run: &Run, task: &Task, kelpied: &Path, heartbeat_minutes: u32) -> String {
    let mut p = task.prompt.trim().to_string();
    p.push_str("\n\n---\n");
    p.push_str(&format!("This is task \"{}\" ({}) of the run \"{}\"", task.title, task.id, run.name));
    if !run.objective.trim().is_empty() {
        p.push_str(&format!(", whose overall objective is: {}", run.objective.trim()));
    }
    p.push_str(".\n");
    let deps: Vec<&Task> = task.deps.iter().filter_map(|d| run.tasks.iter().find(|t| &t.id == d)).collect();
    if !deps.is_empty() {
        p.push_str("\nResults of the tasks this one builds on:\n");
        for d in deps {
            let summary = d.summary.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("done (no summary)");
            let place = d.branch.as_deref().map(|b| format!(" [branch {b}]")).unwrap_or_default();
            p.push_str(&format!("- {} ({}){place}: {}\n", d.title, d.id, summary));
        }
    }
    // The report command is a program of this computer: an agent on a host cannot run it. Its task ends when
    // its session does (or by hand): never on idle.
    if task.host.is_some() {
        return p;
    }
    let exe = kelpied.to_string_lossy().replace('\\', "/");
    p.push_str(&format!(
        "\nWhen the task is finished, report it by running this shell command (PowerShell needs `&` in front):\n  \"{exe}\" run report done \"<one-line summary of the result>\"\nIf you cannot complete it, run:\n  \"{exe}\" run report failed \"<the reason>\"\n"
    ));
    p.push_str(&worker_contract("run", heartbeat_minutes));
    p
}

/// The worker contract every dispatched agent works under, in its brief: report the end exactly once, with evidence;
/// say how it goes on long work (unless heartbeats are off); ask the person instead of waiting at a prompt.
pub fn worker_contract(kind: &str, heartbeat_minutes: u32) -> String {
    let mut out = String::from("Report done or failed exactly once, with evidence: what changed, the checks you ran and what they said.");
    if heartbeat_minutes > 0 {
        out.push_str(&format!(" On work that takes long, report progress at most every {heartbeat_minutes} minutes."));
    }
    if kind == "run" {
        out.push_str(" When you are blocked on a question for the person, run the report command with `needs_user` and the question instead of waiting at an interactive prompt.");
    }
    out.push('\n');
    out
}

/// `name` as a short branch / folder slug.
pub fn slug(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let s: String = s.chars().take(24).collect();
    if s.is_empty() { "run".into() } else { s.trim_end_matches('-').to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_task(id: &str, deps: &[&str]) -> NewTask {
        NewTask { id: Some(id.into()), title: id.into(), prompt: format!("do {id}"), kind: None, args: vec![], env: BTreeMap::new(), deps: deps.iter().map(|s| s.to_string()).collect(), approve: false, worktree: false, host: None, reviews: None, role: None, model: None }
    }

    fn run_of(tasks: Vec<NewTask>) -> Run {
        build_run(NewRun { name: "R".into(), objective: "obj".into(), cwd: ".".into(), project_id: None, tasks, idle_done_secs: Some(60), materialize: None, report_required: None, }, "r1".into(), 0).unwrap()
    }

    fn view(alive: bool, working: bool, exit: Option<i32>, last: u64) -> Option<SessionView> {
        Some(SessionView { alive, working, idle: !working && alive, exit_code: exit, last_activity: last, interrupted: false, waiting: false })
    }

    #[test]
    fn a_task_of_a_run_made_by_a_session_starts_only_where_the_gate_is_open() {
        let mut runs = Runs { path: std::env::temp_dir().join("kelpie-gate-runs.json"), list: vec![] };
        let mut made = run_of(vec![new_task("a", &[]), new_task("b", &["a"])]);
        made.creator = Some("p".into());
        runs.list.push(made);
        let none = |_: &str| None;
        // Full: ready, not started, not failed; asked again at the next step.
        let wait = || Gate::Wait("full".into());
        let (actions, _) = runs.step_gated(1, none, |ready, _| if ready.task == "a" { wait() } else { Gate::Open });
        assert_eq!(actions, vec![Action::Waiting { run: "r1".into(), task: "a".into(), reason: "full".into() }], "said once");
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Pending);
        assert_eq!(runs.list[0].tasks[0].waiting_since, 1, "its wait counts from here");
        assert_eq!(runs.ready().iter().map(|t| (t.task.as_str(), t.creator.as_deref())).collect::<Vec<_>>(), [("a", Some("p"))], "b waits on a");
        // Said once, shown on the task; a changed reason is shown without another notice.
        assert_eq!(runs.list[0].tasks[0].note.as_deref(), Some("full"));
        let (actions, _) = runs.step_gated(2, none, |_, _| Gate::Wait("still full".into()));
        assert!(actions.is_empty());
        assert_eq!(runs.list[0].tasks[0].note.as_deref(), Some("still full"));
        // Room: it starts.
        let (actions, _) = runs.step_gated(3, none, |_, _| Gate::Open);
        assert_eq!(actions, vec![Action::Start { run: "r1".into(), task: "a".into() }]);
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Starting);
        assert_eq!(runs.list[0].tasks[0].note, None, "the reason goes when it starts");
        assert_eq!(runs.list[0].tasks[0].waiting_since, 1, "kept: a start that fails puts it back in line where it was");
        // Never: the task fails and what depends on it is skipped.
        runs.list[0].tasks[0].status = TaskStatus::Pending;
        let (actions, _) = runs.step_gated(4, none, |_, _| Gate::Fail("turned off".into()));
        assert!(actions.is_empty());
        assert_eq!((runs.list[0].tasks[0].status, runs.list[0].tasks[0].error.as_deref()), (TaskStatus::Failed, Some("turned off")));
        assert_eq!(runs.list[0].tasks[1].status, TaskStatus::Skipped);
        // A run a person made is asked about too (the admission queue), with no creator; `step` opens every gate.
        let mut plain = Runs { path: std::env::temp_dir().join("kelpie-gate-runs2.json"), list: vec![run_of(vec![new_task("a", &[])])] };
        let (actions, _) = plain.step_gated(1, none, |_, _| Gate::Wait("queued".into()));
        assert_eq!(actions, vec![Action::Waiting { run: "r1".into(), task: "a".into(), reason: "queued".into() }]);
        let (actions, _) = Runs { path: plain.path.clone(), list: vec![run_of(vec![new_task("a", &[])])] }.step(1, none);
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn rejects_bad_graphs() {
        let bad = |tasks| build_run(NewRun { name: "R".into(), objective: String::new(), cwd: ".".into(), project_id: None, tasks, idle_done_secs: None, materialize: None, report_required: None, }, "x".into(), 0).unwrap_err().to_string();
        assert!(bad(vec![new_task("a", &["b"]), new_task("b", &["a"])]).contains("circle"));
        assert!(bad(vec![new_task("a", &["zzz"])]).contains("unknown"));
        assert!(bad(vec![new_task("a", &[]), new_task("a", &[])]).contains("two tasks"));
        assert!(bad(vec![]).contains("at least one"));
    }

    #[test]
    fn dependencies_gate_starts_and_failures_skip() {
        let mut runs = Runs { path: PathBuf::new(), list: vec![run_of(vec![new_task("a", &[]), new_task("b", &["a"]), new_task("c", &["b"])])] };
        let (acts, _) = runs.step(1000, |_| None);
        assert_eq!(acts, vec![Action::Start { run: "r1".into(), task: "a".into() }]);
        // The daemon started `a`.
        {
            let (t, _) = runs.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s-a".into());
            t.started_at = 1000;
        }
        let (acts, _) = runs.step(2000, |_| view(true, true, None, 2000));
        assert!(acts.is_empty());
        // `a` exits with an error: `b` and `c` are skipped, the run fails.
        let (acts, changed) = runs.step(3000, |_| view(false, false, Some(2), 2500));
        assert_eq!(acts, vec![Action::Capture { run: "r1".into(), task: "a".into(), session: "s-a".into() }]);
        assert_eq!(changed, vec!["r1".to_string()]);
        let _ = runs.step(3100, |_| None);
        let r = &runs.list[0];
        assert_eq!(r.tasks.iter().map(|t| t.status).collect::<Vec<_>>(), vec![TaskStatus::Failed, TaskStatus::Skipped, TaskStatus::Skipped]);
        assert_eq!(r.status, RunStatus::Failed);
    }

    #[test]
    fn a_run_restored_from_its_previous_version_starts_nothing_without_approval() {
        let dir = std::env::temp_dir().join(format!("kelpie-runs-restored-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut runs = Runs { path: dir.join("runs.json"), list: vec![run_of(vec![new_task("a", &[])])] };
        runs.save().unwrap();
        runs.list[0].tasks[0].status = TaskStatus::Running;
        runs.list[0].tasks[0].session_id = Some("s-a".into());
        runs.save().unwrap();
        // The file is damaged: the version from before `a` started comes back, and `a` may have started in the lost save.
        std::fs::write(dir.join("runs.json"), b"").unwrap();
        let mut back = Runs::load(&dir);
        assert!(back.list[0].tasks[0].approve && !back.list[0].tasks[0].approved);
        let (acts, _) = back.step(0, |_| None);
        assert!(acts.is_empty(), "{acts:?}");
        assert_eq!(back.list[0].tasks[0].status, TaskStatus::WaitingApproval);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn approval_gate_and_idle_completion() {
        let mut t2 = new_task("b", &["a"]);
        t2.approve = true;
        let mut runs = Runs { path: PathBuf::new(), list: vec![run_of(vec![new_task("a", &[]), t2])] };
        let _ = runs.step(0, |_| None);
        {
            let (t, _) = runs.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s".into());
            t.started_at = 0;
        }
        // Idle before it ever worked: not done.
        let _ = runs.step(120_000, |_| view(true, false, None, 0));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Running);
        let _ = runs.step(130_000, |_| view(true, true, None, 130_000));
        // Worked, then idle 59 s: still running; 60 s: done.
        let _ = runs.step(189_000, |_| view(true, false, None, 130_000));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Running);
        let (acts, _) = runs.step(190_000, |_| view(true, false, None, 130_000));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Done);
        assert_eq!(acts.len(), 1);
        // `b` waits for approval, then starts.
        let (acts, _) = runs.step(191_000, |_| None);
        assert!(acts.is_empty());
        assert_eq!(runs.list[0].tasks[1].status, TaskStatus::WaitingApproval);
        runs.task_mut("r1", "b").unwrap().0.approved = true;
        let (acts, _) = runs.step(192_000, |_| None);
        assert_eq!(acts, vec![Action::Start { run: "r1".into(), task: "b".into() }]);
    }

    #[test]
    fn prompt_carries_objective_dependency_results_and_report_command() {
        let mut r = run_of(vec![new_task("a", &[]), new_task("b", &["a"])]);
        r.tasks[0].summary = Some("added the parser".into());
        r.tasks[0].branch = Some("kelpie/r-a".into());
        let p = task_prompt(&r, &r.tasks[1], Path::new("C:\\bin\\kelpied.exe"), 10);
        assert!(p.starts_with("do b"));
        assert!(p.contains("objective is: obj"));
        assert!(p.contains("- a (a) [branch kelpie/r-a]: added the parser"));
        assert!(p.contains("\"C:/bin/kelpied.exe\" run report done"));
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Fix the Login bug!"), "fix-the-login-bug");
        assert_eq!(slug("***"), "run");
    }

    fn host() -> TaskHost {
        TaskHost { dest: "devbox".into(), port: Some(2222), config: Some("/cfg/ssh_config".into()), path: "/srv/app".into() }
    }

    #[test]
    fn a_failed_review_sends_its_findings_back_once_then_it_is_the_persons() {
        let mut runs = Runs { path: PathBuf::new(), list: vec![] };
        let mut review = new_task("review", &["impl"]);
        review.reviews = Some("impl".into());
        runs.list.push(run_of(vec![new_task("impl", &[]), review]));
        let r = &mut runs.list[0];
        r.tasks[0].status = TaskStatus::Done;
        r.tasks[1].status = TaskStatus::Failed;
        r.tasks[1].summary = Some("1. the parser drops the last line".into());
        r.tasks[1].error = r.tasks[1].summary.clone();
        r.tasks[1].reported = true;
        r.tasks[0].session_id = Some("old-impl".into());
        let (acts, _) = runs.step(10, |_| None);
        assert!(acts.iter().any(|a| matches!(a, Action::Close { session } if session == "old-impl")), "its old session goes");
        let r = &runs.list[0];
        assert!(!r.tasks[0].status.finished() && r.tasks[1].status == TaskStatus::Pending, "the work runs again, the review waits for it");
        assert!(r.tasks[0].prompt.contains("the parser drops the last line"));
        assert!(r.tasks[1].revised);
        // The second failure stays: the person decides.
        let r = &mut runs.list[0];
        r.tasks[0].status = TaskStatus::Done;
        r.tasks[1].status = TaskStatus::Failed;
        r.tasks[1].summary = Some("still wrong".into());
        r.tasks[1].error = r.tasks[1].summary.clone();
        r.tasks[1].reported = true;
        runs.step(20, |_| None);
        assert_eq!(runs.list[0].tasks[1].status, TaskStatus::Failed);
        assert_eq!(runs.list[0].tasks[0].prompt.matches("A review of this work found problems").count(), 1);
    }

    #[test]
    fn a_review_that_crashed_sends_nothing_back() {
        let mut runs = Runs { path: PathBuf::new(), list: vec![] };
        let mut review = new_task("review", &["impl"]);
        review.reviews = Some("impl".into());
        runs.list.push(run_of(vec![new_task("impl", &[]), review]));
        let r = &mut runs.list[0];
        r.tasks[0].status = TaskStatus::Done;
        r.tasks[1].status = TaskStatus::Failed;
        r.tasks[1].error = Some("its session was closed".into());
        runs.step(10, |_| None);
        assert_eq!((runs.list[0].tasks[0].status, runs.list[0].tasks[1].revised), (TaskStatus::Done, false));
    }

    #[test]
    fn a_review_must_depend_on_what_it_reviews() {
        let mut review = new_task("review", &[]);
        review.reviews = Some("impl".into());
        assert!(build_run(NewRun { name: "R".into(), objective: "o".into(), cwd: ".".into(), project_id: None, tasks: vec![new_task("impl", &[]), review], idle_done_secs: None, materialize: None, report_required: None, }, "r".into(), 0).unwrap_err().to_string().contains("must depend on it"));
    }

    fn hosted(id: &str) -> NewTask {
        NewTask { host: Some(host()), ..new_task(id, &[]) }
    }

    fn build(tasks: Vec<NewTask>) -> Result<Run> {
        build_run(NewRun { name: "R".into(), objective: String::new(), cwd: "C:/proj".into(), project_id: None, tasks, idle_done_secs: None, materialize: None, report_required: None, }, "r1".into(), 0)
    }

    #[test]
    fn a_task_keeps_its_host_and_runs_made_before_hosts_have_none() {
        let run = build(vec![hosted("a"), new_task("b", &[])]).unwrap();
        assert_eq!(run.tasks[0].host, Some(host()));
        assert_eq!(run.tasks[1].host, None);
        let json = serde_json::to_value(&run).unwrap();
        assert_eq!(json["tasks"][0]["host"]["dest"], "devbox");
        assert!(json["tasks"][1].get("host").is_none(), "a local task does not mention hosts");
        // runs.json written before hosts existed.
        let mut old = json.clone();
        old["tasks"][0].as_object_mut().unwrap().remove("host");
        let back: Run = serde_json::from_value(old).unwrap();
        assert!(back.tasks.iter().all(|t| t.host.is_none()));
        // A request that names a host in the app's own wording.
        let new: NewRun = serde_json::from_value(serde_json::json!({"name": "R", "cwd": "/p", "tasks": [{"title": "t", "prompt": "p", "host": {"dest": "h", "path": "/x"}}]})).unwrap();
        assert_eq!(new.tasks[0].host.as_ref().map(|h| (h.port, h.path.as_str())), Some((None, "/x")));
    }

    #[test]
    fn a_host_is_checked_before_ssh_is_handed_anything() {
        let bad = |edit: &dyn Fn(&mut TaskHost)| {
            let mut h = host();
            edit(&mut h);
            build(vec![NewTask { host: Some(h), ..new_task("a", &[]) }]).unwrap_err().to_string()
        };
        assert!(bad(&|h| h.dest = "-oProxyCommand=calc".into()).contains("invalid ssh destination"));
        assert!(bad(&|h| h.dest = String::new()).contains("invalid ssh destination"));
        assert!(bad(&|h| h.dest = "box; rm -rf /".into()).contains("invalid ssh destination"));
        assert!(bad(&|h| h.dest = "a b".into()).contains("invalid ssh destination"));
        assert!(bad(&|h| h.dest = "host\n".into()).contains("invalid ssh destination"));
        assert!(bad(&|h| h.port = Some(0)).contains("port"));
        assert!(bad(&|h| h.path = "relative/dir".into()).contains("absolute folder"));
        assert!(bad(&|h| h.path = "~/x".into()).contains("absolute folder"));
        assert!(bad(&|h| h.path = "/a\nb".into()).contains("absolute folder"));
        assert!(bad(&|h| h.config = Some("-F".into())).contains("config"));
        assert!(bad(&|h| h.config = Some(String::new())).contains("config"));
        for ok in ["devbox", "me@devbox.example.com", "[fe80::1]", "10.0.0.5", "kelpie-host_1"] {
            let mut h = host();
            h.dest = ok.into();
            assert!(build(vec![NewTask { host: Some(h), ..new_task("a", &[]) }]).is_ok(), "{ok}");
        }
    }

    #[test]
    fn a_task_on_a_host_cannot_have_a_worktree() {
        let err = build(vec![NewTask { worktree: true, ..hosted("a") }]).unwrap_err().to_string();
        assert!(err.contains("task `a`") && err.contains("cannot have one of its own"), "{err}");
    }

    #[test]
    fn the_prompt_of_a_task_on_a_host_has_no_report_command_of_this_computer() {
        let run = build(vec![hosted("a"), new_task("b", &[])]).unwrap();
        let exe = Path::new("C:\\bin\\kelpied.exe");
        let on_host = task_prompt(&run, &run.tasks[0], exe, 10);
        assert!(on_host.contains("This is task") && !on_host.contains("run report") && !on_host.contains("kelpied.exe"), "{on_host}");
        assert!(task_prompt(&run, &run.tasks[1], exe, 10).contains("run report done"));
    }

    #[test]
    fn a_task_on_a_host_starts_like_any_remote_session() {
        let h = host();
        let l = crate::agents::build_remote_launch("claude", &[], crate::agents::Resume::None, Some("do it"), &h.remote(), &h.path, "sess-1").unwrap();
        let line = l.argv.join(" ");
        assert!(l.argv.iter().any(|a| a.to_lowercase().contains("ssh")), "{line}");
        assert!(line.contains("-F /cfg/ssh_config") && line.contains("-p 2222") && line.contains("devbox"), "{line}");
        assert!(line.contains("/srv/app") && !line.contains("tmux"), "a task on a host never starts in tmux: {line}");
        assert!(line.contains("do it"), "the prompt goes on the host's command line: {line}");
    }

    #[test]
    fn a_task_on_a_host_ends_with_its_ssh_session() {
        let outcome = |exit: Option<i32>| {
            let mut runs = Runs { path: PathBuf::new(), list: vec![build(vec![hosted("a")]).unwrap()] };
            let _ = runs.step(0, |_| None);
            let (t, _) = runs.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s".into());
            let _ = runs.step(10, |_| view(false, false, exit, 5));
            let t = &runs.list[0].tasks[0];
            (t.status, t.error.clone())
        };
        assert_eq!(outcome(Some(0)), (TaskStatus::Done, None));
        // Idle after working is not an end for a task on a host.
        let mut runs = Runs { path: PathBuf::new(), list: vec![build(vec![hosted("a")]).unwrap()] };
        runs.list[0].idle_done_secs = 60;
        let _ = runs.step(0, |_| None);
        let (t, _) = runs.task_mut("r1", "a").unwrap();
        t.status = TaskStatus::Running;
        t.session_id = Some("s".into());
        let _ = runs.step(130_000, |_| view(true, true, None, 130_000));
        let _ = runs.step(400_000, |_| view(true, false, None, 130_000));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Running);
        let (status, error) = outcome(Some(255));
        assert_eq!(status, TaskStatus::Failed);
        assert!(error.as_deref().unwrap().contains("stopped with the connection") && error.unwrap().contains("devbox"));
        assert!(outcome(None).1.unwrap().contains("stopped with the connection"));
        let (status, error) = outcome(Some(2));
        assert_eq!(status, TaskStatus::Failed);
        assert!(error.unwrap().contains("exited with code 2"));
        // A local task keeps its wording.
        let mut local = Runs { path: PathBuf::new(), list: vec![run_of(vec![new_task("a", &[])])] };
        let _ = local.step(0, |_| None);
        let (t, _) = local.task_mut("r1", "a").unwrap();
        t.status = TaskStatus::Running;
        t.session_id = Some("s".into());
        let _ = local.step(10, |_| view(false, false, Some(255), 5));
        assert_eq!(local.list[0].tasks[0].error.as_deref(), Some("the agent exited with code 255"));
    }

    #[test]
    fn a_task_on_a_host_never_asks_for_tmux() {
        let mut h = host();
        h.config = None;
        assert!(!h.remote().tmux);
        // An older app that still sends the field is understood, and it changes nothing.
        let h: TaskHost = serde_json::from_value(serde_json::json!({"dest": "d", "path": "/x", "tmux": true})).unwrap();
        assert!(!h.remote().tmux);
    }

    #[test]
    fn a_host_task_interrupted_by_a_restart_fails_and_is_not_resumed() {
        let run_with = |host: bool| {
            let mut runs = Runs { path: PathBuf::new(), list: vec![build(vec![if host { hosted("a") } else { new_task("a", &[]) }]).unwrap()] };
            let _ = runs.step(0, |_| None);
            let (t, _) = runs.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s".into());
            let restored = |_: &str| Some(SessionView { alive: false, working: false, idle: false, exit_code: None, last_activity: 5, interrupted: true, waiting: false });
            let (actions, _) = runs.step(10, restored);
            (runs, actions)
        };
        let (runs, actions) = run_with(true);
        let t = &runs.list[0].tasks[0];
        assert_eq!(t.status, TaskStatus::Failed);
        assert!(t.error.as_deref().unwrap().contains("still be running there") && t.error.as_deref().unwrap().contains("devbox"));
        assert!(actions.contains(&Action::Release { session: "s".into() }));
        // A local task keeps the old behaviour: the app may resume its session.
        let (runs, actions) = run_with(false);
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Failed);
        assert!(!actions.iter().any(|a| matches!(a, Action::Release { .. })));
    }

    #[test]
    fn settling_after_a_restart_fails_only_the_host_tasks_whose_session_came_back_interrupted() {
        let mut runs = Runs { path: PathBuf::new(), list: vec![build(vec![hosted("a"), hosted("b"), new_task("c", &[])]).unwrap()] };
        let _ = runs.step(0, |_| None);
        for (id, sid) in [("a", "sa"), ("b", "sb"), ("c", "sc")] {
            let (t, _) = runs.task_mut("r1", id).unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some(sid.into());
        }
        // `a` came back interrupted; `b` is somehow alive; `c` is local and interrupted (the app may resume it).
        let view = |sid: &str| Some(SessionView { alive: sid == "sb", working: false, idle: false, exit_code: None, last_activity: 5, interrupted: sid != "sb", waiting: false });
        let (sessions, changed) = runs.settle_interrupted_hosts(10, view);
        assert_eq!((sessions, changed), (vec!["sa".to_string()], vec!["r1".to_string()]));
        let status = |id: &str| runs.list[0].tasks.iter().find(|t| t.id == id).map(|t| t.status).unwrap();
        assert_eq!((status("a"), status("b"), status("c")), (TaskStatus::Failed, TaskStatus::Running, TaskStatus::Running));
        assert!(runs.list[0].tasks[0].error.as_deref().unwrap().contains("Kelpie restarted"));
        // Nothing left to settle: the next tick has nothing to release.
        assert_eq!(runs.settle_interrupted_hosts(11, view), (vec![], vec![]));
    }

    #[test]
    fn a_task_started_before_dispatch_ids_gets_one_on_load() {
        let dir = std::env::temp_dir().join(format!("kelpie-runs-migration-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut run = run_of(vec![new_task("a", &[])]);
        run.tasks[0].status = TaskStatus::Running;
        run.tasks[0].session_id = Some("s1".into());
        std::fs::write(dir.join("runs.json"), serde_json::to_vec(&vec![&run]).unwrap()).unwrap();
        // Written without the new fields, as an older daemon would save it.
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("runs.json")).unwrap()).unwrap();
        assert!(raw[0]["tasks"][0].get("dispatch_id").is_none() || raw[0]["tasks"][0]["dispatch_id"].is_null());
        let runs = Runs::load(&dir);
        let t = &runs.list[0].tasks[0];
        assert!(t.dispatch_id.as_deref().is_some_and(|d| d.starts_with("d-")), "{:?}", t.dispatch_id);
        assert_eq!(t.attempts, 1);
        // A task without a session gets none: nothing can report for it yet.
        let mut run2 = run_of(vec![new_task("b", &[])]);
        run2.tasks[0].session_id = None;
        std::fs::write(dir.join("runs.json"), serde_json::to_vec(&vec![&run2]).unwrap()).unwrap();
        let runs = Runs::load(&dir);
        assert!(runs.list[0].tasks[0].dispatch_id.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redispatch_is_a_fresh_id_counts_attempts_and_remembers_the_old() {
        let mut t = run_of(vec![new_task("a", &[])]).tasks.remove(0);
        redispatch(&mut t);
        let first = t.dispatch_id.clone().unwrap();
        assert!(first.starts_with("d-") && first.len() == 12);
        assert_eq!(t.attempts, 1);
        assert!(t.past_dispatches.is_empty());
        t.progress = Some("half".into());
        t.needs_user = Some("which?".into());
        redispatch(&mut t);
        let second = t.dispatch_id.clone().unwrap();
        assert_ne!(first, second);
        assert_eq!(t.attempts, 2);
        assert_eq!(t.past_dispatches, vec![first]);
        // A new attempt clears what the old one reported while working.
        assert!(t.progress.is_none() && t.needs_user.is_none());
        for _ in 0..12 {
            redispatch(&mut t);
        }
        assert!(t.past_dispatches.len() <= 10, "past dispatches are capped");
    }

    #[test]
    fn the_prompt_carries_the_worker_contract() {
        let r = run_of(vec![new_task("a", &[])]);
        let p = task_prompt(&r, &r.tasks[0], Path::new("k"), 10);
        assert!(p.contains("Report done or failed exactly once"), "{p}");
        assert!(p.contains("at most every 10 minutes"), "{p}");
        assert!(p.contains("needs_user"), "{p}");
        // Heartbeats off: no progress sentence.
        let p = task_prompt(&r, &r.tasks[0], Path::new("k"), 0);
        assert!(!p.contains("at most every"), "{p}");
        assert!(p.contains("Report done or failed exactly once"), "{p}");
    }


    fn board_run(tasks: Vec<NewTask>) -> Run {
        build_run(NewRun { name: "B".into(), objective: "o".into(), cwd: ".".into(), project_id: None, tasks, idle_done_secs: Some(0), materialize: None, report_required: Some(true) }, "rb".into(), 0).unwrap()
    }

    fn waiting_view(alive: bool, waiting: bool, exit: Option<i32>, last: u64) -> Option<SessionView> {
        Some(SessionView { alive, working: alive && !waiting, idle: false, exit_code: exit, last_activity: last, interrupted: false, waiting })
    }

    #[test]
    fn a_board_run_tasks_exit_without_a_report_fails_it_whatever_the_exit_code() {
        // The board's runs: even a clean exit is no verdict — an agent stopped at its trust prompt exits 0 having done nothing.
        let mut runs = Runs { path: PathBuf::new(), list: vec![board_run(vec![new_task("a", &[])])] };
        let _ = runs.step(1000, |_| None);
        {
            let (t, _) = runs.task_mut("rb", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s-a".into());
            t.started_at = 1000;
        }
        let (_, _) = runs.step(2000, |_| waiting_view(false, false, Some(0), 2000));
        let t = &runs.list[0].tasks[0];
        assert_eq!((t.status, t.error.as_deref()), (TaskStatus::Failed, Some("the agent exited without reporting")));
        // A report makes the difference: the agent that reported done and then exits stays done.
        let mut runs = Runs { path: PathBuf::new(), list: vec![board_run(vec![new_task("a", &[])])] };
        let _ = runs.step(1000, |_| None);
        {
            let (t, _) = runs.task_mut("rb", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s-a".into());
            t.started_at = 1000;
            t.reported = true;
        }
        let (_, _) = runs.step(2000, |_| waiting_view(false, false, Some(0), 2000));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Done);
        // A person's run keeps the old reading: exit 0 is done.
        let mut runs = Runs { path: PathBuf::new(), list: vec![run_of(vec![new_task("a", &[])])] };
        assert!(!runs.list[0].report_required);
        let _ = runs.step(1000, |_| None);
        {
            let (t, _) = runs.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s-a".into());
            t.started_at = 1000;
        }
        let (_, _) = runs.step(2000, |_| view(false, false, Some(0), 2000));
        assert_eq!(runs.list[0].tasks[0].status, TaskStatus::Done);
    }

    #[test]
    fn a_board_run_task_waiting_at_a_prompt_asks_the_person_after_a_minute_and_clears() {
        let mut runs = Runs { path: PathBuf::new(), list: vec![board_run(vec![new_task("a", &[])])] };
        let _ = runs.step(1_000, |_| None);
        {
            let (t, _) = runs.task_mut("rb", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s-a".into());
            t.started_at = 1_000;
        }
        // Waiting at a prompt: the clock starts; at 59 s nothing is asked yet.
        let _ = runs.step(2_000, |_| waiting_view(true, true, None, 2_000));
        assert_eq!(runs.list[0].tasks[0].prompt_since, 2_000);
        let _ = runs.step(60_900, |_| waiting_view(true, true, None, 60_900));
        assert!(runs.list[0].tasks[0].needs_user.is_none(), "not yet a minute");
        // A minute of it: the person is asked; the daemon puts the screen's line where the bare marker is.
        let _ = runs.step(62_100, |_| waiting_view(true, true, None, 62_100));
        assert_eq!(runs.list[0].tasks[0].needs_user.as_deref(), Some(PROMPT_WAITING));
        // Working again: the question goes (it was never the agent's own), the clock resets.
        let _ = runs.step(63_000, |_| waiting_view(true, false, None, 63_000));
        assert!(runs.list[0].tasks[0].needs_user.is_none());
        assert_eq!(runs.list[0].tasks[0].prompt_since, 0);
        // A question the agent itself reported is never overwritten nor cleared by the prompt watch.
        let _ = runs.step(64_000, |_| waiting_view(true, true, None, 64_000));
        runs.task_mut("rb", "a").unwrap().0.needs_user = Some("which file?".into());
        let _ = runs.step(130_000, |_| waiting_view(true, true, None, 130_000));
        assert_eq!(runs.list[0].tasks[0].needs_user.as_deref(), Some("which file?"));
        // A person's run never asks this way.
        let mut plain = Runs { path: PathBuf::new(), list: vec![run_of(vec![new_task("a", &[])])] };
        let _ = plain.step(1_000, |_| None);
        {
            let (t, _) = plain.task_mut("r1", "a").unwrap();
            t.status = TaskStatus::Running;
            t.session_id = Some("s".into());
            t.started_at = 1_000;
        }
        let _ = plain.step(2_000, |_| waiting_view(true, true, None, 2_000));
        let _ = plain.step(120_000, |_| waiting_view(true, true, None, 120_000));
        assert!(plain.list[0].tasks[0].needs_user.is_none() && plain.list[0].tasks[0].prompt_since == 0);
    }

}
