//! `sub.*`: sessions opening, steering and messaging other sessions (rules and state in `subs.rs`).
//!
//! Programs in a session reach these through the scripting surface (`auth`): `auth::authorize` puts the
//! caller's own id into `session_id`, so a program can only act as itself. The user's app answers
//! the requests (`sub.answer`) and sees them (`sub.request`); nothing a program sends ever stands for that answer.
//!
//! `session.create` from a program in a session is a sub-session too (`session_create_from_session`): it goes through
//! the same gates as `sub.spawn`, so the policy and the caps cannot be got around by the older door.

use super::*;
use crate::chat::{MessageOrigin, NewMessage};
use crate::session::{By, SubReport};
use crate::mail_channel::Taken;
use crate::subs::{self, Added, Auto, CapsInput, Decision, MailKind, Mode, NewMail, Named, Request, SubPolicy, Waited};

/// Which call opened the child, and so how it is answered and what it is started with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// `sub.spawn`: the agent gets the brief and may be given a model; the reply is `{id, handle, name, kind, cwd, worktree?}`.
    Sub,
    /// `session.create`: the reply is the session's info, as ever.
    Create,
}

/// A spawn as asked for and checked: nothing is started from it until the caps and the user agree.
struct SpawnPlan {
    shape: Shape,
    agent: String,
    /// What the child is to do (`sub.spawn`), or the first prompt `session.create` gave (may be empty).
    task: String,
    name: Option<String>,
    /// Absolute, an existing folder.
    cwd: String,
    worktree: bool,
    /// The model asked for, and the agent's flag for it. The only argument a program in a session chooses.
    model: Option<String>,
    model_args: Vec<String>,
    /// Its role in the project's lead/sidekick pair, when it was opened for one.
    role: Option<crate::resource_policy::Role>,
    /// `cols`, `rows` and `restricted` of `session.create`, passed on as given.
    extra: serde_json::Map<String, Value>,
}

#[cfg(test)]
mod tests;

/// What a program in a session writes to another lands in that session's context, and is paid for there.
fn short_enough(text: &str) -> Result<()> {
    let n = text.chars().count();
    anyhow::ensure!(n <= subs::MAX_SENT_TEXT, "{n} characters is too long (at most {}): say the outcome, the proof and what is left, and name a file for the details", subs::MAX_SENT_TEXT);
    Ok(())
}

/// `session_id` as `auth::authorize` sets it: the calling session.
fn caller_of(method: &str, params: &Value) -> Result<String> {
    params.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).ok_or_else(|| anyhow!("{method} is for programs running in a Kelpie session"))
}

/// A folder as the rest of Kelpie compares them: canonical, without Windows' `\\?\` prefix (`\\?\UNC\server\share` is `\\server\share`).
pub(crate) fn existing_folder(base: &str, given: &str) -> Result<String> {
    let path = std::path::Path::new(given);
    let full = if path.is_absolute() { path.to_path_buf() } else { std::path::Path::new(base).join(path) };
    let real = std::fs::canonicalize(&full).map_err(|_| anyhow!("cwd `{given}` does not exist"))?;
    anyhow::ensure!(real.is_dir(), "cwd `{given}` is not a folder");
    let text = real.to_string_lossy().into_owned();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(share) if share.starts_with("UNC\\") => format!(r"\\{}", &share[4..]),
        Some(plain) => plain.to_string(),
        None => text,
    })
}

/// The first line of the task as a name, when the program gave none.
fn name_from_task(task: &str) -> String {
    let line = task.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("sub-session");
    subs::cut(line, 40)
}

/// The longest address `page.open` takes.
pub(crate) const MAX_PAGE_URL: usize = 4096;

/// How many pages one session may ask for in a minute (`page.open`).
const PAGE_OPENS_PER_MINUTE: usize = 10;

/// The address an agent asked to show, checked and normalized: read by the WHATWG URL rules (the `url` crate), which the window's
/// `new URL()` follows too, so the daemon accepts nothing the window would refuse; then `http` or `https` with a host, no user name or
/// password, nothing that is not printed (control characters, spaces). What the window is sent is the normalized address.
pub(crate) fn page_url(given: &str) -> Result<String, String> {
    let given = given.trim();
    if given.is_empty() {
        return Err("missing `url`".into());
    }
    let too_long = |s: &str| s.chars().count() > MAX_PAGE_URL;
    if too_long(given) {
        return Err(format!("the address is longer than {MAX_PAGE_URL} characters"));
    }
    if given.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the address has spaces or control characters in it; encode them (%20) or leave them out".into());
    }
    let url = url::Url::parse(given).map_err(|e| match e {
        url::ParseError::RelativeUrlWithoutBase => format!("`{given}` is not a web address: give one that starts with http:// or https://"),
        e => format!("`{given}` is not an address a browser can open ({e})"),
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("only http:// and https:// pages can be opened, not {}:", url.scheme()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the address carries a user name or password (`user:pass@`); Kelpie does not open those, leave them out".into());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(format!("`{given}` names no host"));
    }
    let href = String::from(url);
    if too_long(&href) {
        return Err(format!("the address is longer than {MAX_PAGE_URL} characters"));
    }
    Ok(href)
}

/// Characters that are not shown but change how the text around them reads: bidirectional controls (an "evil.com" shown backwards)
/// and zero-width ones.
fn hidden_char(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// A page title as the notice shows it: one line, without control, bidirectional or zero-width characters, at most 120 characters.
fn page_title(given: &str) -> String {
    let line: String = given.chars().filter(|c| !hidden_char(*c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    subs::cut(&line.split_whitespace().collect::<Vec<_>>().join(" "), 120)
}

/// The part of a branch name that comes from a name: `runs::slug`, but a name with no letters it can keep is not "run".
fn branch_slug(name: &str) -> String {
    let slug = runs::slug(name);
    if slug == "run" && !name.to_lowercase().contains("run") { "task".into() } else { slug }
}

/// The branch a worktree `leaf` would use is taken (checked with git, not by what its error says).
fn branch_exists(cwd: &str, leaf: &str) -> bool {
    run_git(&["-C", cwd, "show-ref", "--verify", "--quiet", &format!("refs/heads/kelpie/{leaf}")]).is_ok()
}

/// The session runs without asking before it acts, as far as the daemon can tell: the one answer for D6 (a child has no more
/// permission than its parent) and for who may message whom. Its arguments, in every spelling `subs::args_skip_permissions`
/// knows, and for a chat the mode it was last told to run in (a mode chip). Best effort: a spelling or a way of changing the mode
/// the daemon does not know is not seen, and a chat's launch arguments are those the app passed as `args`.
fn skips_permissions(entry: &Entry) -> bool {
    let spec = entry.spec();
    let yolo = agents::preset_for(&spec.kind).map_or(&[][..], |p| p.yolo);
    subs::args_skip_permissions(&spec.kind, yolo, &spec.args) || matches!(entry, Entry::Chat(c) if c.skips_permissions())
}

/// The session runs in full bypass (nothing asked, no sandbox): the only state a child inherits from. Strict by design, since a
/// child must never have more permission than its parent; see `skips_permissions` for the broad question.
fn bypasses_permissions(entry: &Entry) -> bool {
    let spec = entry.spec();
    let yolo = agents::preset_for(&spec.kind).map_or(&[][..], |p| p.yolo);
    subs::args_full_bypass(&spec.kind, yolo, &spec.args) || matches!(entry, Entry::Chat(c) if c.bypasses_permissions())
}

/// A value a program put in a parameter that it may not: anything but null, false, empty text, list or object.
fn is_set(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

/// What the child is started with (`session.create`'s parameters) and its depth. The arguments are the daemon's, never the
/// program's: the model it chose and, when the caller runs without asking (`parent_skips`), the child agent's own flags for
/// that, so a child has no more permission than the session that opened it.
fn child_params(plan: &SpawnPlan, caller: &SessionSpec, parent_skips: bool, parent_label: &str, cwd: &str, name: Option<&str>, heartbeat_minutes: u32) -> (Value, u8) {
    let yolo = agents::preset_for(&plan.agent).map_or(&[][..], |p| p.yolo);
    let args = subs::child_args(yolo, parent_skips, plan.model_args.clone());
    let prompt = match plan.shape {
        Shape::Sub => Some(subs::child_brief(parent_label, &plan.task, heartbeat_minutes)),
        Shape::Create => (!plan.task.is_empty()).then(|| plan.task.clone()),
    };
    let mut params = json!({"kind": plan.agent, "cwd": cwd, "project_id": caller.project_id, "name": name, "args": args, "prompt": prompt});
    if let Some(obj) = params.as_object_mut() {
        obj.extend(plan.extra.clone());
    }
    (params, caller.depth.saturating_add(1))
}

impl Daemon {
    // ---------- policy ----------

    /// `daemon.policy`: what the user allows programs in sessions to do.
    pub(super) fn policy_json(&self) -> Value {
        let sub = *self.subs.policy.read();
        let browser = self.browser.policy.read().clone();
        let window = *self.window.policy.read();
        json!({
            "agents_control_others": self.agents_control_others(),
            "auto_continue": self.auto_continue.load(std::sync::atomic::Ordering::Relaxed),
            "sub_sessions": sub.mode.as_str(),
            "sub_max": sub.max,
            "sub_heartbeat": sub.heartbeat_minutes,
            "board_parallel": sub.board_parallel,
            "hint_min_tasks": sub.hint_min_tasks,
            // What 0 means on this computer, for the settings page to show.
            "sub_auto_max": subs::machine_cap(),
            "browser_agents": browser.mode.as_str(),
            "browser_eval": browser.eval,
            "browser_sites": browser.sites,
            "window_agents": window.mode.as_str(),
            "window_visible": window.visible,
        })
    }

    pub(super) fn persist_policy(&self) {
        // One writer at a time, each taking its snapshot inside the lock: the last write is the newest.
        let _writing = self.subs.policy_file.lock();
        save_policy(&self.data_dir, &Policy { agents_control_others: self.agents_control_others(), auto_continue: self.auto_continue.load(std::sync::atomic::Ordering::Relaxed), sub: *self.subs.policy.read(), browser: self.browser.policy.read().clone(), window: *self.window.policy.read() });
    }

    /// The sub-session policy `daemon.set_policy` asks for, checked as a whole; `None` when it names neither key.
    pub(super) fn requested_sub_policy(&self, params: &Value) -> Result<Option<SubPolicy>> {
        let given = |key: &str| params.get(key).filter(|v| !v.is_null());
        let mode = given("sub_sessions").map(|v| v.as_str().and_then(Mode::parse).ok_or_else(|| anyhow!("sub_sessions must be off, ask or allow"))).transpose()?;
        let max = given("sub_max")
            .map(|v| v.as_u64().filter(|n| *n <= u64::from(subs::MAX_SUB_CAP)).ok_or_else(|| anyhow!("sub_max must be a whole number from 0 (automatic) to {}", subs::MAX_SUB_CAP)))
            .transpose()?;
        let heartbeat = given("sub_heartbeat")
            .map(|v| v.as_u64().filter(|n| *n <= 1440).ok_or_else(|| anyhow!("sub_heartbeat must be a whole number of minutes from 0 (none) to 1440")))
            .transpose()?;
        let board_parallel = given("board_parallel")
            .map(|v| v.as_u64().filter(|n| (1..=10).contains(n)).ok_or_else(|| anyhow!("board_parallel must be a whole number from 1 to 10")))
            .transpose()?;
        let hint_min_tasks = given("hint_min_tasks")
            .map(|v| v.as_u64().filter(|n| (1..=100).contains(n)).ok_or_else(|| anyhow!("hint_min_tasks must be a whole number from 1 to 100")))
            .transpose()?;
        if mode.is_none() && max.is_none() && heartbeat.is_none() && board_parallel.is_none() && hint_min_tasks.is_none() {
            return Ok(None);
        }
        let now = *self.subs.policy.read();
        Ok(Some(SubPolicy {
            mode: mode.unwrap_or(now.mode),
            max: max.map_or(now.max, |n| n as u32),
            heartbeat_minutes: heartbeat.map_or(now.heartbeat_minutes, |n| n as u32),
            board_parallel: board_parallel.map_or(now.board_parallel, |n| n as u32),
            hint_min_tasks: hint_min_tasks.map_or(now.hint_min_tasks, |n| n as u32),
        }))
    }

    // ---------- naming ----------

    /// A session as another session's prompt names it: `sub-session "fix-1" (codex, #12)`.
    pub(super) fn session_tag(&self, info: &SessionInfo) -> String {
        let spec = &info.spec;
        let kind_label = agents::preset_for(&spec.kind).map_or(spec.kind.as_str(), |p| p.label);
        // The same words as the row in the window, so that what an agent calls a session leads the person to it.
        let task = spec.task.as_deref().filter(|_| notify::telling_title(info.title.as_deref(), &spec.kind, kind_label).is_none());
        let name = notify::session_label(spec.name.as_deref().filter(|n| !n.trim().is_empty()).or(task), info.title.as_deref(), &spec.kind, kind_label, spec.remote.as_ref().map(|r| r.dest.as_str()));
        let name = subs::label_text(&name);
        // A plugin agent's label is free text: like the name, it is typed into another agent, so no new lines or quotes.
        let kind_label = subs::label_text(kind_label);
        if spec.parent.is_some() {
            return format!("sub-session \"{name}\" ({kind_label}, #{})", info.handle);
        }
        match spec.project_id.as_deref().and_then(|p| self.mobile.project_name(p)) {
            Some(project) => format!("session \"{name}\" (project {}, #{})", subs::label_text(&project), info.handle),
            None => format!("session \"{name}\" ({kind_label}, #{})", info.handle),
        }
    }

    // ---------- spawn ----------

    /// The sessions of tasks that ended, as the run list says.
    pub(super) fn finished_task_sessions(&self) -> HashSet<String> {
        self.runs.lock().finished_sessions()
    }

    /// (busy children of `caller`, busy sub-sessions) from the session list. Busy: running and not finished. A session is
    /// finished when its run task is (`finished` holds those sessions) or when it last reported itself done or failed,
    /// and it is not working or waiting on the user now; a session that has done its work and sits idle does not hold a
    /// place that another task needs.
    fn live_sub_counts(&self, caller: &str, finished: &HashSet<String>) -> (usize, usize) {
        let (mut children, mut total) = (0, 0);
        for entry in self.sessions.read().values() {
            let info = entry.info();
            let reported_end = info.spec.report.as_ref().is_some_and(|r| !r.auto && matches!(r.status.as_str(), "done" | "failed"));
            // Finished counts only while it holds: a finished child that was given more work (a follow-up
            // message, a run task continued by hand) is busy again and takes its place back.
            let at_work = matches!(info.status, Status::Working | Status::Waiting);
            let finished_now = (reported_end || finished.contains(&info.spec.id)) && !at_work;
            if info.alive && info.spec.parent.is_some() && !finished_now {
                total += 1;
                if info.spec.parent.as_deref() == Some(caller) {
                    children += 1;
                }
            }
        }
        (children, total)
    }

    /// The gate every way a program opens a session passes: the policy and every cap, checked and held (a place in them) until
    /// the returned slot is dropped. `sub.spawn` and `session.create` from a session both go through it.
    pub(super) fn reserve_slot(&self, caller: &str, spec: &SessionSpec) -> Result<subs::Slot<'_>> {
        self.reserve_slot_with(caller, spec, &self.finished_task_sessions())
    }

    /// [`Self::reserve_slot`] with the finished task sessions already known (the run engine holds the run list's lock).
    fn reserve_slot_with(&self, caller: &str, spec: &SessionSpec, finished: &HashSet<String>) -> Result<subs::Slot<'_>> {
        let input = CapsInput { mode: self.subs.policy.read().mode, restricted: spec.restricted, caller_depth: spec.depth, caller_children: 0, live_total: 0, cap: self.subs.cap(), load: self.machine_load() };
        self.subs.reserve(caller, input, || self.live_sub_counts(caller, finished)).map_err(|e| anyhow!(e))
    }

    /// `known` and `installed` are the agents Kelpie can start and those on this computer.
    fn parse_spawn(&self, params: &Value, caller: &SessionSpec, known: &[&str], installed: &[&str]) -> Result<SpawnPlan> {
        anyhow::ensure!(caller.remote.is_none(), "a session on another machine cannot open sub-sessions");
        let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let role = text("role").map(|r| crate::resource_policy::Role::parse(r).ok_or_else(|| anyhow!("`role` is plan, implement, review or research"))).transpose()?;
        let tier = self.effective_priority(&caller.id).map_or(crate::resource_policy::Tier::Normal, |e| e.tier);
        let project = caller.project_id.clone().unwrap_or_else(|| caller.cwd.clone());
        let (seats, source, roster_only) = match role {
            Some(r) => {
                let policy = self.priorities.lock();
                let (seats, source) = crate::resource_policy::role_seats(&policy.file, &project, r);
                let only = policy.file.projects.get(&project).is_some_and(|p| p.roster_only);
                (seats, source, only)
            }
            None => (Vec::new(), "builtin", false),
        };
        // The roster's pick for the role, when the caller names no agent; a named agent is always allowed, unless the
        // project keeps to its roster and the agent is not on it.
        let mut picked: Option<crate::resource_policy::Seat> = None;
        let agent = match text("agent") {
            Some(a) => {
                if let Some(r) = role {
                    if roster_only && !seats.iter().any(|s| s.agent == a) {
                        bail!("{a} is not on this project's {} roster", r.name());
                    }
                }
                a.to_string()
            }
            None if role.is_some() => {
                let r = role.expect("role is some");
                let pick = self.roster_pick(r, &seats, source, &project, installed);
                match pick.seat {
                    Some(seat) => {
                        let agent = seat.agent.clone();
                        picked = Some(seat);
                        agent
                    }
                    None => bail!("no {} seat is available: {}", r.name(), pick.skipped.iter().map(|s| s.reason.clone()).collect::<Vec<_>>().join("; ")),
                }
            }
            None => bail!("missing param `agent`"),
        };
        let task = crate::session::typed_text(text("task").ok_or_else(|| anyhow!("missing param `task`: say what the sub-session is to do"))?);
        anyhow::ensure!(task.chars().count() <= subs::MAX_TASK, "the task is too long (at most {} characters); put the details in a file and name it in the task", subs::MAX_TASK);
        subs::check_agent(&agent, known, installed).map_err(|e| anyhow!(e))?;
        // The seat the agent was picked with, or the role's own for it when it was named.
        let seat = picked.or_else(|| seats.iter().find(|s| s.agent == agent).cloned());
        // The model asked for, else the seat's (for its own agent), else what the person set for the tier: only at the start.
        let model = text("model")
            .map(str::to_string)
            .or_else(|| seat.as_ref().filter(|s| s.agent == agent).and_then(|s| s.model.clone()))
            .or_else(|| self.priorities.lock().tier_model(tier, &agent));
        let mut model_args = match &model {
            Some(model) => subs::model_args(&agent, model).map_err(|e| anyhow!(e))?,
            None => Vec::new(),
        };
        // Effort after the model: the explicit one, else the seat's.
        let effort = text("effort").map(str::to_string).or_else(|| seat.as_ref().filter(|s| s.agent == agent).and_then(|s| s.effort.clone()));
        if let Some(effort) = effort {
            model_args.extend(subs::effort_args(&agent, &effort).map_err(|e| anyhow!(e))?);
        }
        let cwd = existing_folder(&caller.cwd, text("cwd").unwrap_or(&caller.cwd))?;
        let name = text("name").map(|n| subs::cut(&crate::session::typed_text(n).replace('\n', " "), 80));
        Ok(SpawnPlan {
            shape: Shape::Sub,
            agent,
            task,
            name,
            cwd,
            worktree: params.get("worktree").and_then(Value::as_bool).unwrap_or(false),
            model,
            model_args,
            role,
            extra: Default::default(),
        })
    }

    /// The roster's pick for `role` of `project` (seats and their source already read): installed agents only, skipping
    /// the limited and the unhealthy, and — for a review the project did not fix — preferring another agent than the
    /// implement pick's.
    pub(crate) fn roster_pick(&self, role: crate::resource_policy::Role, seats: &[crate::resource_policy::Seat], source: &str, project: &str, installed: &[&str]) -> crate::resource_policy::Pick {
        let prefer_not = if role == crate::resource_policy::Role::Review && source != "project" {
            let (impl_seats, impl_source) = crate::resource_policy::role_seats(&self.priorities.lock().file, project, crate::resource_policy::Role::Implement);
            self.pick_plain(crate::resource_policy::Role::Implement, &impl_seats, impl_source, installed, None).seat.map(|s| s.agent)
        } else {
            None
        };
        self.pick_plain(role, seats, source, installed, prefer_not.as_deref())
    }

    pub(crate) fn pick_plain(&self, role: crate::resource_policy::Role, seats: &[crate::resource_policy::Seat], _source: &str, installed: &[&str], prefer_not: Option<&str>) -> crate::resource_policy::Pick {
        let is_installed = |agent: &str| installed.contains(&agent);
        let label = |agent: &str| agents::all_presets().into_iter().find(|p| p.id == agent).map(|p| p.label.to_string()).unwrap_or_else(|| agent.to_string());
        let limited = |agent: &str| self.agent_limited_until(agent);
        let failed3 = |role: crate::resource_policy::Role, agent: &str| self.subs.stats.failed3(role.name(), agent);
        crate::resource_policy::pick(role, seats, &is_installed, &label, &limited, &failed3, prefer_not)
    }

    /// `sub.pair`: the lead/sidekick pair of the caller's project, if it has one.
    fn sub_pair(&self, params: &Value) -> Result<Value> {
        let caller = caller_of("sub.pair", params)?;
        let spec = self.by_id(&caller).ok_or_else(|| anyhow!("the calling session no longer exists"))?.spec();
        let project = spec.project_id.clone().unwrap_or_else(|| spec.cwd.clone());
        let pair = self.priorities.lock().file.projects.get(&project).and_then(|p| p.pair.clone());
        Ok(json!({"pair": pair}))
    }

    /// `sub.roster`: the effective roster of the caller's project, its sources and what each role would pick now.
    fn sub_roster(&self, params: &Value) -> Result<Value> {
        let caller = caller_of("sub.roster", params)?;
        let spec = self.by_id(&caller).ok_or_else(|| anyhow!("the calling session no longer exists"))?.spec();
        let project = spec.project_id.clone().unwrap_or_else(|| spec.cwd.clone());
        Ok(self.roster_json(&project))
    }

    /// The effective roster of `project` per role with where each list comes from, what the pick would be now and why
    /// the other seats were passed over (`policy.roster` for the app, `sub.roster` for a program's own project).
    pub(crate) fn roster_json(&self, project: &str) -> Value {
        self.roster_json_with(project, &agents::installed_presets())
    }

    /// `roster_json` with the installed-agent list given, so tests do not depend on what the machine has.
    pub(crate) fn roster_json_with(&self, project: &str, installed: &[&str]) -> Value {
        let installed = installed.to_vec();
        let (per_role, roster_only) = {
            let policy = self.priorities.lock();
            let per_role: Vec<(crate::resource_policy::Role, Vec<crate::resource_policy::Seat>, &str)> =
                crate::resource_policy::ROLES.iter().map(|r| (*r, crate::resource_policy::role_seats(&policy.file, project, *r))).map(|(r, (seats, source))| (r, seats, source)).collect();
            (per_role, policy.file.projects.get(project).is_some_and(|p| p.roster_only))
        };
        let mut roster = serde_json::Map::new();
        let mut sources = serde_json::Map::new();
        let mut picks = serde_json::Map::new();
        let mut costs = serde_json::Map::new();
        let mut hints = serde_json::Map::new();
        let project_costs = self.subs.stats.costs(Some(project));
        let machine_costs = self.subs.stats.costs(None);
        let min_tasks = self.subs.policy.read().hint_min_tasks as usize;
        let label = |agent: &str| agents::preset_for(agent).map_or(agent.to_string(), |p| p.label.to_string());
        for (role, seats, source) in &per_role {
            roster.insert(role.name().into(), json!(seats));
            sources.insert(role.name().into(), json!(source));
            let pick = self.roster_pick(*role, seats, source, project, &installed);
            // What the seats of this role have cost in this project, and a hint when another seat does it cheaper
            // without doing it worse (the machine-wide figures speak for a pick with too few of its own here).
            costs.insert(role.name().into(), json!(project_costs.iter().filter(|c| c.role.as_deref() == Some(role.name())).collect::<Vec<_>>()));
            if let Some(seat) = &pick.seat {
                if let Some(hint) = crate::sub_stats::cost_hint(role.name(), &(seat.agent.clone(), seat.model.clone()), &project_costs, &machine_costs, min_tasks, &label) {
                    hints.insert(role.name().into(), json!([hint]));
                }
            }
            picks.insert(role.name().into(), json!({"seat": pick.seat, "skipped": pick.skipped}));
        }
        json!({"roster": roster, "sources": sources, "roster_only": roster_only, "picks": picks, "costs": costs, "hints": hints})
    }

    /// `session.create` from a program in a session, as a plan. Only an installed agent can be opened this way, and only with what
    /// has no way past the gates: no id, environment, remote host, command line (`chat_argv`) or conversation to resume, and
    /// no arguments but a model.
    fn parse_create(&self, params: &Value, caller: &SessionSpec, known: &[&str], installed: &[&str]) -> Result<SpawnPlan> {
        anyhow::ensure!(caller.remote.is_none(), "a session on another machine cannot open sessions");
        let obj = params.as_object().ok_or_else(|| anyhow!("session.create: params must be an object"))?;
        for key in ["id", "env", "chat_argv", "remote", "agent_session_id", "lineage_from"] {
            if obj.get(key).is_some_and(is_set) {
                bail!("session.create from a program in a session cannot set `{key}`");
            }
        }
        let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("shell").to_string();
        if matches!(kind.as_str(), "shell" | "custom") {
            bail!("a program in a session can open agent sessions only, not `{kind}`: a {kind} session could start any program, with any permission, outside the sub-session limits and your approval");
        }
        subs::check_agent(&kind, known, installed).map_err(|e| anyhow!(e))?;
        let given = obj.get("cwd").and_then(Value::as_str).filter(|c| !c.trim().is_empty()).ok_or_else(|| anyhow!("missing param `cwd`"))?;
        let cwd = existing_folder(&caller.cwd, given.trim())?;
        let given_args = match obj.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| anyhow!("args must be a list of text"))).collect::<Result<Vec<_>>>()?,
            Some(_) => bail!("args must be a list of text"),
        };
        // Only a model: what else an agent may be started with decides what it may do, and is the user's to choose.
        let model_args = subs::only_model(&kind, &given_args).map_err(|e| anyhow!(e))?;
        let model = model_args.get(1).cloned();
        let task = crate::session::typed_text(obj.get("prompt").and_then(Value::as_str).unwrap_or_default().trim());
        anyhow::ensure!(task.chars().count() <= subs::MAX_TASK, "the prompt is too long (at most {} characters)", subs::MAX_TASK);
        let name = obj.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(|n| subs::cut(&crate::session::typed_text(n).replace('\n', " "), 80));
        let mut extra = serde_json::Map::new();
        for key in ["cols", "rows", "restricted"] {
            if let Some(v) = obj.get(key).filter(|v| !v.is_null()) {
                extra.insert(key.into(), v.clone());
            }
        }
        Ok(SpawnPlan { shape: Shape::Create, agent: kind, task, name, cwd, worktree: false, model, model_args, role: None, extra })
    }

    /// `sub.spawn`.
    pub(super) fn sub_spawn(self: &Arc<Self>, tx: &ClientTx, id: &Value, params: &Value) -> Result<Option<Value>> {
        let caller_id = caller_of("sub.spawn", params)?;
        let caller = self.by_id(&caller_id).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
        let caller_spec = caller.spec();
        // Refused before the user is asked about something that cannot happen.
        self.budget_refusal(&caller_spec)?;
        drop(self.reserve_slot(&caller_id, &caller_spec)?);
        let installed = agents::installed_presets();
        let known: Vec<&str> = agents::all_presets().into_iter().map(|p| p.id).collect();
        let plan = self.parse_spawn(params, &caller_spec, &known, &installed)?;
        self.admit_sub_session(&caller_id, &caller_spec, &plan.cwd, Some(&plan.agent))?;
        self.open_child(tx, id, &caller_id, &caller, plan)
    }

    /// `session.create` called by a program in session `caller_id`: a sub-session of it, through the same gates. The reply keeps
    /// the shape it always had.
    pub(super) fn session_create_from_session(self: &Arc<Self>, tx: &ClientTx, id: &Value, caller_id: &str, params: &Value) -> Result<Option<Value>> {
        let caller = self.by_id(caller_id).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
        let caller_spec = caller.spec();
        self.budget_refusal(&caller_spec)?;
        drop(self.reserve_slot(caller_id, &caller_spec)?);
        let installed = agents::installed_presets();
        let known: Vec<&str> = agents::all_presets().into_iter().map(|p| p.id).collect();
        let plan = self.parse_create(params, &caller_spec, &known, &installed)?;
        self.admit_sub_session(caller_id, &caller_spec, &plan.cwd, Some(&plan.agent))?;
        self.open_child(tx, id, caller_id, &caller, plan)
    }

    /// Answers at once when the policy (or an earlier "allow for this session") lets the child open, else when the user has
    /// decided. The wait is on a thread of its own, so nothing else of the daemon waits.
    fn open_child(self: &Arc<Self>, tx: &ClientTx, id: &Value, caller_id: &str, caller: &Entry, plan: SpawnPlan) -> Result<Option<Value>> {
        if self.subs.policy.read().mode == Mode::Allow || self.subs.granted(caller_id) {
            return Ok(Some(self.spawn_child(caller_id, plan)?));
        }
        let request = Request {
            id: uuid::Uuid::new_v4().to_string(),
            session: caller_id.to_string(),
            from_label: self.session_tag(&caller.info()),
            agent: plan.agent.clone(),
            cwd: plan.cwd.clone(),
            worktree: plan.worktree,
            name: plan.name.clone(),
            task: subs::cut(&plan.task, subs::TASK_PREVIEW),
            model: plan.model.clone(),
            skips_prompts: bypasses_permissions(caller) && agents::preset_for(&plan.agent).is_some_and(|p| !p.yolo.is_empty()),
            at: now_millis(),
        };
        let rx = self.subs.pending.lock().open(request.clone()).map_err(|e| anyhow!(e))?;
        self.broadcast("sub.request", serde_json::to_value(&request)?);
        let (me, tx, id, request_id, caller_id) = (self.clone(), tx.clone(), id.clone(), request.id.clone(), caller_id.to_string());
        let started = std::thread::Builder::new().name("kelpie-sub-ask".into()).spawn(move || {
            let outcome = subs::wait_for_answer(&me.subs.pending, &request_id, &rx, subs::ASK_TIMEOUT, &|| tx.is_closed());
            let result = match outcome {
                // Interrupted by its program: the card goes away and nothing is started, whatever the user does next.
                Waited::CallerGone => {
                    me.broadcast("sub.request_done", json!({"id": request_id, "decision": "cancelled"}));
                    return;
                }
                Waited::Decided(Decision::Deny) => Err(anyhow!("the user denied this sub-session in Kelpie")),
                // The caller hung up while waiting: starting a session nobody can learn about would only cost.
                Waited::Decided(_) if tx.is_closed() => Err(anyhow!("the program that asked is gone")),
                Waited::Decided(_) => me.spawn_child(&caller_id, plan),
                Waited::TimedOut => {
                    me.broadcast("sub.request_done", json!({"id": request_id, "decision": "timeout"}));
                    Err(anyhow!("nobody answered in Kelpie; ask the user to open Kelpie and allow it, then try again"))
                }
                Waited::Cancelled => Err(anyhow!("the session that asked was closed before the user answered")),
            };
            // A call sent without an id wants no answer (the connection code sends none either).
            if !id.is_null() {
                let _ = tx.send(json_out(&rpc_answer(&id, result)));
            }
        });
        if let Err(e) = started {
            self.subs.pending.lock().cancel(&request.id);
            self.broadcast("sub.request_done", json!({"id": request.id, "decision": "cancelled"}));
            bail!("could not wait for the user's answer: {e}");
        }
        Ok(None)
    }

    /// Account environment inherited by a sub-session or session-spawned run task:
    /// same-kind children inherit their parent session's exact account; cross-kind children pick
    /// the user's configured active / auto-picked account from the launch catalogue.
    fn child_account_env(&self, child_kind: &str, caller: &SessionSpec) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        if child_kind == caller.kind {
            for key in crate::agent_limits::ACCOUNT_ENV_KEYS {
                if let Some(v) = caller.env.get(*key).filter(|s| !s.is_empty()) {
                    out.insert((*key).to_string(), v.clone());
                }
            }
        } else if let Some((_, cat_env)) = self.mobile.catalogue_agent(child_kind) {
            for key in crate::agent_limits::ACCOUNT_ENV_KEYS {
                if let Some(v) = cat_env.get(*key).filter(|s| !s.is_empty()) {
                    out.insert((*key).to_string(), v.clone());
                }
            }
        }
        out
    }

    /// Opens the child: checks the caps again (the world moved while the user decided), makes the worktree when asked,
    /// and starts the agent. The child never has more permission than the caller (`child_params`).
    fn spawn_child(&self, caller_id: &str, plan: SpawnPlan) -> Result<Value> {
        let caller = self.by_id(caller_id).ok_or_else(|| anyhow!("the calling session was closed"))?;
        let caller_spec = caller.spec();
        // The machine again, now that the agent is known: the world moved while the user decided. Asked before this spawn
        // claims its place, which would count it twice.
        self.admit_sub_session(caller_id, &caller_spec, &plan.cwd, Some(&plan.agent))?;
        let _slot = self.reserve_slot(caller_id, &caller_spec)?;
        let name = plan.name.clone().or_else(|| (!plan.task.is_empty()).then(|| name_from_task(&plan.task)));
        let worktree = if plan.worktree {
            let slug = branch_slug(name.as_deref().unwrap_or("task"));
            let mut tries = 0;
            loop {
                let tag = uuid::Uuid::new_v4().simple().to_string();
                let leaf = format!("sub-{slug}-{}", &tag[..4]);
                match create_worktree(&plan.cwd, &leaf, None, "a sub-session worktree needs the folder") {
                    Ok(w) => break Some(w),
                    // The same four letters twice: another try with others.
                    Err(e) if tries < 2 && branch_exists(&plan.cwd, &leaf) => {
                        let _ = e;
                        tries += 1;
                    }
                    Err(e) => return Err(e),
                }
            }
        } else {
            None
        };
        let cwd = worktree.as_ref().map_or_else(|| plan.cwd.clone(), |w| w.path.clone());
        let heartbeat = self.subs.policy.read().heartbeat_minutes;
        let (mut params, depth) = child_params(&plan, &caller_spec, bypasses_permissions(&caller), &self.session_tag(&caller.info()), &cwd, name.as_deref(), heartbeat);
        let acct_env = self.child_account_env(&plan.agent, &caller_spec);
        if !acct_env.is_empty() {
            params["env"] = serde_json::to_value(acct_env)?;
        }
        params["dispatch_id"] = json!(crate::runs::new_dispatch_id());
        let info = match self.create_inner(params, Some((caller_id.to_string(), depth)), false) {
            Ok(info) => info,
            Err(e) => {
                // The worktree was made for this session only and nothing is in it: it goes, or the error says it stayed.
                return Err(match worktree.as_ref().and_then(|w| discard_worktree(&plan.cwd, w)) {
                    Some(left) => e.context(left),
                    None => e,
                });
            }
        };
        self.subs.seats.lock().insert(info.spec.id.clone(), (plan.role.map(|r| r.name().to_string()), plan.model.clone()));
        if plan.shape == Shape::Create {
            let mut out = serde_json::to_value(&info)?;
            if let Some(o) = out.as_object_mut() {
                o.remove("env");
            }
            return Ok(out);
        }
        let mut out = json!({"id": info.spec.id, "handle": info.handle, "name": info.spec.name, "kind": info.spec.kind, "cwd": info.spec.cwd});
        if let Some(w) = worktree {
            out["worktree"] = json!({"path": w.path, "branch": w.branch, "base": w.base});
        }
        Ok(out)
    }

    // ---------- the other sub.* methods ----------

    pub(super) fn sub_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "sub.pending" => Ok(json!(self.subs.pending.lock().list())),
            "sub.answer" => self.sub_answer(params),
            "sub.message" => self.sub_message(params),
            "sub.report" => self.sub_report(params),
            "sub.inbox" => self.sub_inbox(params),
            "sub.close" => self.sub_close(params),
            "sub.pair" => self.sub_pair(params),
            "sub.roster" => self.sub_roster(params),
            "sub.board_post" => self.sub_board_post(params),
            "sub.board_read" => self.sub_board_read(params),
            "sub.board" => self.sub_board(params),
            // The person's: what waits for a session idle past its cache goes now.
            "sub.deliver_now" => {
                let to = param(params, "to")?.as_str().unwrap_or_default().to_string();
                Ok(json!({"mails": self.subs.mail.lock().deliver_now(&to)}))
            }
            other => bail!("unknown method {other}"),
        }
    }

    /// The user's answer to a request (the user's connections only: `auth`).
    fn sub_answer(&self, params: &Value) -> Result<Value> {
        let id = param(params, "id")?.as_str().unwrap_or_default();
        let decision = param(params, "decision")?.as_str().and_then(Decision::parse).ok_or_else(|| anyhow!("decision must be once, session, always or deny"))?;
        let request = self.subs.pending.lock().answer(id, decision).map_err(|e| anyhow!(e))?;
        match decision {
            Decision::Session => self.subs.grant(&request.session),
            Decision::Always => {
                self.subs.policy.write().mode = Mode::Allow;
                self.persist_policy();
            }
            Decision::Once | Decision::Deny => {}
        }
        self.broadcast("sub.request_done", json!({"id": id, "decision": decision.as_str()}));
        Ok(json!(true))
    }

    /// The row of a session (handle, id, name) to pick one by what a program wrote.
    fn pick_session(&self, target: &str) -> Result<SessionInfo> {
        let list = self.list();
        let named: Vec<Named> = list.iter().map(|i| Named { handle: i.handle, id: &i.spec.id, name: i.spec.name.as_deref().unwrap_or("") }).collect();
        let at = subs::find_session(&named, target).map_err(|e| anyhow!(e))?;
        Ok(list[at].clone())
    }

    /// `sub.message {to, text}`: mail for another session's agent, or from the user (no `session_id`).
    fn sub_message(&self, params: &Value) -> Result<Value> {
        let target = self.pick_session(param(params, "to")?.as_str().unwrap_or_default())?;
        anyhow::ensure!(target.alive, "{} is not running", self.session_tag(&target));
        // A shell would run the text as a command; only an agent reads it as a message.
        anyhow::ensure!(agents::preset_for(&target.spec.kind).is_some(), "{} is not an agent; messages are for agent sessions", self.session_tag(&target));
        let text = param(params, "text")?.as_str().unwrap_or_default();
        if params.get("session_id").is_some() {
            short_enough(text)?;
        }
        // A session's message may wait for a recipient idle past its cache, unless its sender is critical or boosted, or says now.
        let now_asked = params.get("now").and_then(Value::as_bool).unwrap_or(false);
        let mut may_wait = false;
        let (from_id, from_label) = match params.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(sender) => {
                anyhow::ensure!(sender != target.spec.id, "a session cannot message itself");
                let sender_entry = self.by_id(sender).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
                let info = sender_entry.info();
                // A session that asks before it acts cannot make one that does not ask act for it. (The user always may.)
                let target_entry = self.by_id(&target.spec.id).ok_or_else(|| anyhow!("{} is not running", self.session_tag(&target)))?;
                anyhow::ensure!(
                    !skips_permissions(&target_entry) || skips_permissions(&sender_entry),
                    "{} runs with permission checks off and this session does not; a message from here could make it act with nobody asked. Ask the user to tell it instead",
                    self.session_tag(&target)
                );
                let urgent = self.effective_priority(sender).is_some_and(|e| e.boosted || e.tier == crate::resource_policy::Tier::Critical);
                // Between a session and its own sub-session one may be waiting on the other: never held.
                let family = target.spec.parent.as_deref() == Some(sender) || info.spec.parent.as_deref() == Some(target.spec.id.as_str());
                may_wait = !now_asked && !urgent && !family;
                (sender.to_string(), self.session_tag(&info))
            }
            None => ("user".to_string(), "a program run by the user".to_string()),
        };
        let mail = NewMail { from_id, from_label, kind: MailKind::Message, status: None, text: text.to_string() };
        let added = {
            let mut boxes = self.subs.mail.lock();
            let added = boxes.add(&target.spec.id, mail, Instant::now(), now_millis(), true).map_err(|e| anyhow!(e))?;
            if added == Added::Queued && may_wait {
                boxes.let_wait(&target.spec.id);
            }
            added
        };
        let held = added == Added::Queued && may_wait && Self::cache_cold(&target, now_millis());
        Ok(json!({"queued": added == Added::Queued, "held": held, "to": {"id": target.spec.id, "handle": target.handle, "label": self.session_tag(&target)}}))
    }

    /// `sub.report {status, summary}`: what the caller says about its own work; its row shows it and its parent is mailed.
    fn sub_report(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("sub.report", params)?;
        let status = param(params, "status")?.as_str().unwrap_or_default();
        anyhow::ensure!(matches!(status, "progress" | "blocked" | "needs_user" | "done" | "failed"), "status must be progress, blocked, needs_user, done or failed");
        short_enough(params.get("summary").and_then(Value::as_str).unwrap_or_default())?;
        let summary = subs::clean_text(params.get("summary").and_then(Value::as_str).unwrap_or_default(), subs::MAX_MAIL_TEXT);
        let entry = self.by_id(&sid).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
        let info = entry.info();
        // A report naming another dispatch than the session's own is an earlier attempt's: the parent still hears of it,
        // prefixed, but neither the row nor the outcomes move.
        let stale = params
            .get("dispatch_id")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty() && info.spec.dispatch_id.as_deref().is_some_and(|mine| mine != *d))
            .map(str::to_string);
        // The parent's mail first: a report refused for going too fast changes nothing, not even the row.
        let parent_info = info.spec.parent.as_deref().and_then(|p| self.by_id(p)).map(|p| p.info());
        if let Some(parent_info) = &parent_info {
            let text = match &stale {
                Some(d) => format!("(earlier attempt {d}) {summary}"),
                None => summary.clone(),
            };
            let mail = NewMail { from_id: sid.clone(), from_label: self.session_tag(&info), kind: MailKind::Report, status: Some(status.to_string()), text };
            let mut boxes = self.subs.mail.lock();
            let added = boxes.add(&parent_info.spec.id, mail, Instant::now(), now_millis(), true).map_err(|e| anyhow!(e))?;
            // A progress note is never worth waking a parent idle past its prompt cache.
            if added == crate::subs::Added::Queued && status == "progress" {
                boxes.let_wait(&parent_info.spec.id);
            }
        }
        if stale.is_some() {
            return Ok(json!({"delivered_to": parent_info.map(|p| self.session_tag(&p)), "earlier_attempt": true}));
        }
        // First: a turn that began since the last look clears an old question from the row, and must not clear this report.
        self.sync_turn(&entry, Instant::now());
        self.set_report(&entry, SubReport { status: status.to_string(), summary: subs::cut(&summary, subs::MAX_ROW_SUMMARY), at: now_millis(), auto: false });
        if matches!(status, "done" | "failed") {
            self.record_sub_outcome(&info.spec, status, true);
        }
        // Anything but a progress note says where the turn stands (done, failed, blocked, needs_user): the row keeps it and the
        // quiet report that would follow stays silent until the next input or turn.
        if status != "progress" {
            self.subs.watch.lock().explicit(&sid);
        }
        let mut out = json!({"delivered_to": parent_info.map(|p| self.session_tag(&p))});
        // Checks the report says it owes are recorded once it stands: one that is refused is told, and loses nothing.
        if let Some(owes) = self.report_owes(&sid, params, None) {
            out["owes"] = owes;
        }
        Ok(out)
    }

    /// `sub.inbox {take?}`: the caller's mail, which it may remove.
    fn sub_inbox(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("sub.inbox", params)?;
        let mut mail = self.subs.mail.lock();
        if params.get("take").and_then(Value::as_bool) == Some(true) {
            let (mails, dropped) = mail.take(&sid);
            return Ok(json!({"mails": mails, "dropped": dropped}));
        }
        let (mails, dropped) = mail.peek(&sid);
        Ok(json!({"mails": mails, "dropped": dropped}))
    }

    /// `sub.mail_wait`: the caller's agent waits for its mail in the background (`kelpied hook claude-mail`). Answered when there is
    /// some, `{text}`, or with `{}` when nothing will come this way: a later wait took its place, the session ended or is a chat.
    pub(super) fn sub_mail_wait(&self, client: u64, tx: &ClientTx, id: &Value, params: &Value) -> Result<Option<Value>> {
        let sid = caller_of("sub.mail_wait", params)?;
        let Some(Entry::Term(_)) = self.by_id(&sid) else { return Ok(Some(json!({}))) };
        // It may wait for days and reads nothing but its answer: no events for it.
        self.client_roles.lock().remove(&client);
        self.subs.silent.lock().wait(&sid, tx.clone(), id.clone());
        Ok(None)
    }

    /// Which board the caller means: its lead's (`parent`) or the one its own children share (`own`). The default is
    /// the lead's for a child, else the caller's own.
    fn board_lead(&self, sid: &str, params: &Value) -> Result<String> {
        let caller = self.by_id(sid).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
        let spec = caller.spec();
        let which = params.get("board").and_then(Value::as_str).unwrap_or(if spec.parent.is_some() { "parent" } else { "own" });
        match which {
            "parent" => {
                let parent = spec.parent.clone().ok_or_else(|| anyhow!("this session has no lead"))?;
                if self.by_id(&parent).is_none() {
                    bail!("the lead session no longer exists");
                }
                Ok(parent)
            }
            "own" => {
                let has_children = self.sessions.read().values().any(|e| e.info().alive && e.spec().parent.as_deref() == Some(sid));
                if !has_children && !self.subs.boards.lock().has_board(sid) {
                    bail!("this session has no sub-sessions, so it has no board");
                }
                Ok(sid.to_string())
            }
            _ => bail!("board must be parent or own"),
        }
    }

    fn board_post_json(post: &crate::subs::Post, mine: bool) -> Value {
        let mut v = serde_json::to_value(post).unwrap_or_else(|_| json!({}));
        v["mine"] = json!(mine);
        v
    }

    /// `sub.board_post {text, paths?, board?}`: an advisory note and path claim for the sessions sharing a board.
    fn sub_board_post(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("sub.board_post", params)?;
        let lead = self.board_lead(&sid, params)?;
        let entry = self.by_id(&sid).ok_or_else(|| anyhow!("the calling session no longer exists"))?;
        let label = self.session_tag(&entry.info());
        let text = params.get("text").and_then(Value::as_str).unwrap_or_default();
        let paths = params.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let (post, overlaps) = self.subs.boards.lock().post(&lead, &sid, &label, text, paths, Instant::now(), now_millis()).map_err(|e| anyhow!(e))?;
        let live: std::collections::HashSet<String> = self.sessions.read().values().filter(|e| e.info().alive).map(|e| e.spec().id).collect();
        let overlaps: Vec<Value> = overlaps.into_iter().filter(|p| live.contains(&p.from_id)).map(|p| Self::board_post_json(&p, false)).collect();
        self.broadcast("sub.board_changed", json!({"lead_id": lead}));
        Ok(json!({"seq": post.seq, "overlaps": overlaps}))
    }

    /// `sub.board_read {since?, board?}`: posts after the cursor, oldest first.
    fn sub_board_read(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("sub.board_read", params)?;
        let lead = self.board_lead(&sid, params)?;
        let since = params.get("since").and_then(Value::as_u64).unwrap_or(0);
        let (posts, cursor, more, dropped) = self.subs.boards.lock().read(&lead, since);
        let posts: Vec<Value> = posts.iter().map(|p| Self::board_post_json(p, p.from_id == sid)).collect();
        Ok(json!({"posts": posts, "cursor": cursor, "more": more, "dropped": dropped}))
    }

    /// `sub.board {lead_id}`: the app's read-only view of a lead's board.
    fn sub_board(&self, params: &Value) -> Result<Value> {
        let lead = params.get("lead_id").and_then(Value::as_str).unwrap_or_default();
        anyhow::ensure!(!lead.is_empty(), "missing param `lead_id`");
        let posts = self.subs.boards.lock().posts(lead);
        Ok(json!({"lead_id": lead, "posts": posts}))
    }

    /// `sub.close {session}`: a session closes its own descendants, nobody else's.
    fn sub_close(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("sub.close", params)?;
        let target = self.pick_session(param(params, "session")?.as_str().unwrap_or_default())?;
        anyhow::ensure!(self.is_descendant(&sid, &target.spec), "{} is not one of your sub-sessions; a session can close only the sub-sessions it opened", self.session_tag(&target));
        self.close(target.handle)?;
        Ok(json!(true))
    }

    /// `page.open {url, title?}`: the calling session asks the person's window to show a web page in a background tab of the session's
    /// project. Only the app's windows hear of it (`page.open` event); with none open the agent is told so, to tell the person itself.
    pub(super) fn page_open(&self, params: &Value) -> Result<Value> {
        let sid = caller_of("page.open", params)?;
        let url = page_url(params.get("url").and_then(Value::as_str).unwrap_or_default()).map_err(|e| anyhow!(e))?;
        let title = params.get("title").and_then(Value::as_str).map(page_title).filter(|t| !t.is_empty());
        let spec = self.by_id(&sid).ok_or_else(|| anyhow!("the calling session no longer exists"))?.spec();
        let project = spec.project_id.filter(|p| !p.is_empty()).ok_or_else(|| anyhow!("this session belongs to no project in Kelpie's window, so there is no tab to open the page in; give the person the address instead: {url}"))?;
        self.count_page_open(&sid, Instant::now())?;
        let told = self.tell_apps("page.open", json!({"session_id": sid, "project_id": project, "url": url, "title": title}));
        anyhow::ensure!(told > 0, "Kelpie's window is not open, so the page cannot be shown; tell the person the address instead: {url}");
        Ok(json!({"url": url, "title": title, "project_id": project}))
    }

    /// Counts a page that session `sid` asks for at `now`, or refuses it once the session asked for `PAGE_OPENS_PER_MINUTE` in the last
    /// minute. A refused one does not count, nor one refused before it (a bad address, no project).
    fn count_page_open(&self, sid: &str, now: Instant) -> Result<()> {
        let minute = Duration::from_secs(60);
        let mut opens = self.page_opens.lock();
        // Sessions that asked for nothing for a minute, closed ones among them, are forgotten.
        opens.retain(|_, at| {
            at.retain(|t| now.saturating_duration_since(*t) < minute);
            !at.is_empty()
        });
        let at = opens.entry(sid.to_string()).or_default();
        anyhow::ensure!(
            at.len() < PAGE_OPENS_PER_MINUTE,
            "this session already asked for {PAGE_OPENS_PER_MINUTE} pages in the last minute; open no more for now, and tell the person the address instead if they need it"
        );
        at.push(now);
        Ok(())
    }

    /// Sends an event to the app's windows alone (not to scripts holding the user token, nor to sessions); how many got it.
    fn tell_apps(&self, event: &str, params: Value) -> usize {
        let msg = json_out(&json!({"event": event, "params": params}));
        let apps = self.app_clients();
        let clients = self.clients.lock();
        apps.iter().filter_map(|id| clients.get(id)).filter(|tx| tx.send(crate::session::Outgoing { data: msg.data.clone(), credit: None }).is_ok()).count()
    }

    /// `spec` is a child, grandchild… of `ancestor`, through sessions that are still open: once a middle session is closed the
    /// chain is broken, and the user alone closes what is below it. A chain is as long as the depth cap allows, and no longer.
    fn is_descendant(&self, ancestor: &str, spec: &SessionSpec) -> bool {
        let mut parent = spec.parent.clone();
        for _ in 0..=subs::MAX_DEPTH {
            let Some(p) = parent else { return false };
            if p == ancestor {
                return true;
            }
            parent = self.by_id(&p).and_then(|e| e.spec().parent);
        }
        false
    }

    /// Records what a session reported (the next tick tells the apps: the spec changed).
    fn set_report(&self, entry: &Entry, report: SubReport) {
        match entry {
            Entry::Term(s) => s.spec.lock().report = Some(report),
            Entry::Chat(c) => c.spec.lock().report = Some(report),
        }
        self.meta_dirty.store(true, Ordering::Relaxed);
    }

    /// Whether the policy allows sub-sessions at all.
    pub(super) fn sub_tools_on(&self) -> bool {
        self.subs.policy.read().mode != Mode::Off
    }

    /// Whether a new session gets Kelpie's tools (the MCP server, `KELPIE_CLI`): while sub-sessions, browser control or window control are
    /// allowed. The server lists each group of tools only while its own policy allows it (`browser.policy`, `window.policy`).
    pub(super) fn agent_tools_on(&self) -> bool {
        self.sub_tools_on() || self.browser.policy.read().mode != crate::browser_agent::Mode::Off || self.window.policy.read().mode != crate::window_agent::Mode::Off
    }

    /// How a sub-session ended, for the routing hints. The first end counts (a session closed after it reported done is `done`);
    /// a session no one opened is not a sub-session. `judged`: the work itself gave a verdict (a report of done or failed, a run
    /// task's end). Its time is what the daemon watched it work; a restart's downtime is not in it.
    pub(super) fn record_sub_outcome(&self, spec: &SessionSpec, status: &str, judged: bool) {
        if spec.parent.is_some() && !spec.side {
            let minutes = self.subs.births.lock().get(&spec.id).map(|born| born.elapsed().as_secs_f64() / 60.0);
            let (role, model) = self.subs.seats.lock().get(&spec.id).cloned().unwrap_or_default();
            let t = self.usage.session_totals(&spec.id);
            let project = spec.project_id.clone().or(Some(spec.cwd.clone()));
            let spent = crate::sub_stats::Spent { model, role, tokens: Some(t.tokens_in + t.tokens_out).filter(|n| *n > 0), usd: Some(t.cost).filter(|c| *c > 0.0), project, review_rounds: None };
            self.subs.stats.record(&spec.id, &spec.kind, status, judged, minutes, spent);
        }
    }

    /// A run task's end, with what the task itself knows: its roster role and model (a board template sets them), the
    /// run's project, and for an implement task how often a review sent it back. Unlike a bare sub-session, a run
    /// task's session counts without a parent: the run is the work's own verdict, whoever started it.
    pub(super) fn record_run_task_outcome(&self, spec: &SessionSpec, status: &str, run: &runs::Run, task: &runs::Task) {
        // The report that ends the task comes before the turn's end: read what the transcript has first, or the
        // seat's cost line misses the turn the report closes.
        self.usage_read_now(spec);
        let minutes = self.subs.births.lock().get(&spec.id).map(|born| born.elapsed().as_secs_f64() / 60.0);
        let (seat_role, seat_model) = self.subs.seats.lock().get(&spec.id).cloned().unwrap_or_default();
        let t = self.usage.session_totals(&spec.id);
        let review_rounds = if task.role.as_deref() == Some("implement") {
            run.tasks.iter().find(|r| r.reviews.as_deref() == Some(task.id.as_str())).map(|r| r.revised as u32)
        } else {
            None
        };
        let spent = crate::sub_stats::Spent {
            model: task.model.clone().or(seat_model).or(spec.model.clone()),
            role: task.role.clone().or(seat_role),
            tokens: Some(t.tokens_in + t.tokens_out).filter(|n| *n > 0),
            usd: Some(t.cost).filter(|c| *c > 0.0),
            project: run.project_id.clone().or(Some(run.cwd.clone())),
            review_rounds,
        };
        self.subs.stats.record(&spec.id, &spec.kind, status, true, minutes, spent);
    }

    /// A sub-session is being closed. Its agent having exited or the user closing it says nothing about the work, so it has no
    /// verdict unless it gave one before. An exit alone is not recorded: a restart or a daemon update makes one too.
    pub(super) fn record_sub_close(&self, entry: &Entry) {
        let info = entry.info();
        let status = if info.status == crate::status::Status::Exited { "exited" } else { "closed" };
        self.record_sub_outcome(&info.spec, status, false);
    }

    /// A run task ended: done or failed is a verdict on the sub-session it ran in.
    pub(super) fn record_task_outcome(&self, run_id: &str, task_id: &str, session: &str) {
        let found = self.runs.lock().get(run_id).and_then(|r| {
            let task = r.tasks.iter().find(|t| t.id == task_id)?;
            Some((r.clone(), task.clone()))
        });
        let Some((run, task)) = found else { return };
        let status = match task.status {
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            _ => return,
        };
        if let Some(entry) = self.by_id(session) {
            self.record_run_task_outcome(&entry.spec(), status, &run, &task);
        }
    }

    // ---------- reports the daemon works out ----------

    /// A sub-session's status changed (from the ticker): waiting for the user, idle after work, or exited
    /// goes to its row and, while the parent is there, to the parent's mail. No model is asked.
    pub(super) fn sub_status_changed(&self, entry: &Entry, info: &SessionInfo, now: Instant) {
        let sid = &info.spec.id;
        self.subs.births.lock().entry(sid.clone()).or_insert(now);
        self.sync_turn(entry, now);
        let Some(auto) = self.subs.watch.lock().observe(sid, info.status, now) else { return };
        // Stopped by the app to continue in the other view: the new session says what it is, and nothing it does on the way out
        // (going idle as it stops, exiting) is reported. If the switch does not happen, `flush_handovers` reports the exit later.
        if info.spec.switching {
            return;
        }
        self.report_auto(entry, info, auto, now);
    }

    /// Tells the watch what the session has taken as input and how many turns its hooks began: a new turn begins there, and not
    /// on a screen that flickers (see `ChildWatch::sync_turn`). Done before anything is decided about the session, and before its
    /// own report is noted, so an input that came earlier cannot wipe the report.
    fn sync_turn(&self, entry: &Entry, now: Instant) {
        let (input, turns) = match entry {
            Entry::Term(s) => (s.last_submit(), s.turn_seq()),
            Entry::Chat(c) => (None, c.turn_count()),
        };
        let began = self.subs.watch.lock().sync_turn(&entry.spec().id, input, turns, now);
        if began {
            self.subs.mail.lock().drop_hints(&entry.spec().id);
        }
        // A question the session put to its parent (blocked, needs_user) was answered, or at least a new turn is under way: that is no
        // longer news. A verdict (done, failed) stays until it is replaced.
        if began {
            let lock = match entry {
                Entry::Term(s) => &s.spec,
                Entry::Chat(c) => &c.spec,
            };
            let mut spec = lock.lock();
            if spec.report.as_ref().is_some_and(|r| matches!(r.status.as_str(), "blocked" | "needs_user")) {
                spec.report = None;
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Agents that announce the end of a turn themselves (Claude's hooks, Codex's notify): their idleness is reported on that
    /// signal only; for the others it is a guess (`sub_quiet_check`).
    fn has_turn_end_signal(kind: &str) -> bool {
        matches!(kind, "claude" | "codex")
    }

    /// A hook report said a turn ended (`Stop`, `StopFailure`, `agent-turn-complete`) in a sub-session.
    pub(super) fn sub_turn_ended(&self, entry: &Entry, now: Instant) {
        let info = entry.info();
        if info.spec.parent.is_none() || info.spec.switching {
            return;
        }
        self.sync_turn(entry, now);
        let Some(auto) = self.subs.watch.lock().turn_ended(&info.spec.id, now) else { return };
        self.report_auto(entry, &info, auto, now);
    }

    /// Called every second: a sub-session of an agent without a turn-end signal that has been idle long enough, without a break,
    /// is reported as gone quiet, once. Not while its first prompt is still to be typed. Nothing but one lock when none is quiet.
    pub(super) fn sub_quiet_check(&self, now: Instant) {
        let candidates = self.subs.watch.lock().quiet_candidates(now);
        for sid in candidates {
            let Some(entry) = self.by_id(&sid) else { continue };
            let info = entry.info();
            if info.spec.parent.is_none() {
                self.subs.watch.lock().settle_quiet(&sid);
                continue;
            }
            // An agent that announces its turns does so through hooks. One whose hooks have not been heard from (turned off, timed
            // out, or Codex before its first turn ends) is judged by its quiet like the others; Codex, which may be silent for
            // long while it thinks before it announces anything, is given four times as long.
            let hooked = matches!(&entry, Entry::Term(s) if s.hooks_seen());
            if Self::has_turn_end_signal(&info.spec.kind) && hooked {
                self.subs.watch.lock().settle_quiet(&sid);
                continue;
            }
            let times = if Self::has_turn_end_signal(&info.spec.kind) && info.spec.kind == "codex" { 4 } else { 1 };
            let hold = matches!(&entry, Entry::Term(s) if s.first_prompt_pending());
            if info.status != Status::Idle || info.spec.switching {
                continue;
            }
            self.sync_turn(&entry, now);
            let quiet = self.subs.watch.lock().quiet(&sid, now, hold, times);
            if let Some(auto) = quiet {
                self.report_auto(&entry, &info, auto, now);
            }
        }
    }

    /// Puts an automatic report on the row of `info` and, while the parent is there, in the parent's mail.
    fn report_auto(&self, entry: &Entry, info: &SessionInfo, auto: Auto, now: Instant) {
        let sid = &info.spec.id;
        let detail = match (&auto, entry) {
            (Auto::NeedsUser, Entry::Term(s)) => s.screen_prompt().and_then(|p| p.question).filter(|q| !q.trim().is_empty()).unwrap_or_else(|| subs::tail_lines(&s.text_tail(40), 3)),
            _ => String::new(),
        };
        let text = subs::clean_text(&subs::auto_text(&auto, &detail, info.exit_code), subs::MAX_MAIL_TEXT);
        // What the agent said itself in this turn stays on the row when it only went idle; a wait for the user or an exit is news.
        if auto != Auto::Idle || !self.subs.watch.lock().explicit_this_turn(sid) {
            self.set_report(entry, SubReport { status: auto.status().to_string(), summary: subs::cut(&text, subs::MAX_ROW_SUMMARY), at: now_millis(), auto: true });
        }
        let Some(parent) = info.spec.parent.as_deref().and_then(|p| self.by_id(p)) else { return };
        let mail = NewMail { from_id: sid.clone(), from_label: self.session_tag(info), kind: MailKind::Report, status: Some(auto.status().to_string()), text };
        // The daemon's own reports are not held to the rate a program is: they follow the child's status, which changes slowly.
        if let Err(e) = self.subs.mail.lock().add(&parent.spec().id, mail, now, now_millis(), false) {
            tracing::debug!("sub-session report not queued: {e}");
        }
    }

    /// Switches between views that were not completed in time (called every second by the ticker): the session stays as it is,
    /// and if it did stop, its exit is reported now, as it would have been.
    pub(super) fn flush_handovers(&self) {
        for id in self.subs.due_handovers(Instant::now()) {
            let Some(entry) = self.by_id(&id) else { continue };
            match &entry {
                Entry::Term(s) => s.spec.lock().switching = false,
                Entry::Chat(c) => c.spec.lock().switching = false,
            }
            let info = entry.info();
            if !info.alive && info.spec.parent.is_some() {
                self.report_auto(&entry, &info, Auto::Exited, Instant::now());
            }
        }
    }

    // ---------- runs made by a program in a session ----------

    /// The session that made a run, if it can still have sub-sessions at all: sub-sessions on, and not nested too deep.
    fn run_creator(&self, creator: &str) -> Result<(Entry, SessionSpec), runs::Gate> {
        if self.subs.policy.read().mode == Mode::Off {
            return Err(runs::Gate::Fail("sub-sessions were turned off after this run was made".into()));
        }
        let Some(entry) = self.by_id(creator) else {
            return Err(runs::Gate::Fail("the session that made this run was closed".into()));
        };
        let spec = entry.spec();
        if spec.depth >= subs::MAX_DEPTH {
            return Err(runs::Gate::Fail(format!("sub-sessions nest at most {} levels deep", subs::MAX_DEPTH)));
        }
        Ok((entry, spec))
    }

    /// The run engine asks before it starts a task of a run made by a session (the check that holds nothing). `finished` are
    /// the sessions of tasks that ended: they no longer count against the limits.
    pub(super) fn run_gate(&self, creator: &str, finished: &HashSet<String>) -> runs::Gate {
        match self.run_creator(creator) {
            Err(gate) => gate,
            Ok((_, spec)) => match self.reserve_slot_with(creator, &spec, finished) {
                Ok(_) => runs::Gate::Open,
                Err(_) => runs::Gate::Wait(self.wait_reason(creator, finished)),
            },
        }
    }

    /// What is shown on a task that waits for room.
    fn wait_reason(&self, creator: &str, finished: &HashSet<String>) -> String {
        let (children, total) = self.live_sub_counts(creator, finished);
        if self.machine_load() >= crate::load::Level::L3 {
            "waiting: this computer is under heavy load".into()
        } else if children >= subs::MAX_CHILDREN {
            format!("waiting for a free sub-session slot ({children} of {} of this session's busy)", subs::MAX_CHILDREN)
        } else {
            format!("waiting for a free sub-session slot ({total} of {} busy)", self.subs.cap())
        }
    }

    /// A task of a session's run began to wait for room: the session is told once (not at every tick).
    pub(super) fn announce_waiting(&self, run_id: &str, task_id: &str, reason: &str) {
        let (creator, run_name, title) = {
            let runs = self.runs.lock();
            let Some(run) = runs.get(run_id) else { return };
            let Some(creator) = run.creator.clone() else { return };
            let title = run.tasks.iter().find(|t| t.id == task_id).map_or_else(|| task_id.to_string(), |t| t.title.clone());
            (creator, run.name.clone(), title)
        };
        if self.by_id(&creator).is_none() {
            return;
        }
        let mail = NewMail {
            from_id: format!("run:{run_id}"),
            from_label: format!("run \"{}\"", subs::label_text(&run_name)),
            kind: MailKind::Report,
            status: Some("waiting".into()),
            text: format!("task \"{}\": {reason}; it starts by itself when a sub-session finishes", subs::label_text(&title)),
        };
        if let Err(e) = self.subs.mail.lock().add(&creator, mail, Instant::now(), now_millis(), false) {
            tracing::debug!("run notice not queued: {e}");
        }
    }

    /// The user retries a run whose session is gone: the run is the user's from then on (no parent, no sub-session limits).
    pub(super) fn adopt_orphaned_run(&self, params: &Value) {
        let id = params.get("id").and_then(Value::as_str).unwrap_or_default();
        let mut runs = self.runs.lock();
        if let Some(run) = runs.get_mut(id) {
            if run.creator.as_deref().is_some_and(|c| self.by_id(c).is_none()) {
                run.creator = None;
            }
        }
    }

    /// What a task of a run made by a session starts with: its sub-session depth, its arguments (the model it asked for, and the
    /// agent's own skip-prompts flags only when the session that made the run skips them) and the place held in the limits.
    /// `Err(Wait)` when the limits are full: the task waits.
    pub(super) fn task_lineage(&self, creator: &str, task: &runs::Task) -> Result<(u8, Vec<String>, subs::Slot<'_>), runs::Gate> {
        let (entry, spec) = self.run_creator(creator)?;
        let slot = self.reserve_slot(creator, &spec).map_err(|_| runs::Gate::Wait(self.wait_reason(creator, &self.finished_task_sessions())))?;
        let yolo = agents::preset_for(&task.kind).map_or(&[][..], |p| p.yolo);
        Ok((spec.depth.saturating_add(1), subs::child_args(yolo, bypasses_permissions(&entry), task.args.clone()), slot))
    }

    /// `run.create` from a program in a session. Refused when sub-sessions are off; when they ask, every task waits for the user's
    /// approval on the Runs page; the tasks start as sub-sessions of the session, within the limits.
    pub(super) fn run_create_from_session(&self, caller: &str, params: &Value) -> Result<Value> {
        let spec = self.by_id(caller).ok_or_else(|| anyhow!("the calling session no longer exists"))?.spec();
        let installed = agents::installed_presets();
        let known: Vec<&str> = agents::all_presets().into_iter().map(|p| p.id).collect();
        let new: NewRun = serde_json::from_value(params.clone()).context("run.create params")?;
        let new = self.prepare_session_run(caller, &spec, new, &known, &installed)?;
        let mut run = runs::build_run(new, uuid::Uuid::new_v4().to_string(), now_millis())?;
        run.creator = Some(caller.to_string());
        Ok(self.insert_run(run))
    }

    /// A run as a program in a session may ask for it: a folder that exists, agents Kelpie can start and that are installed,
    /// a model and nothing else for arguments, no environment, no host.
    fn prepare_session_run(&self, caller: &str, spec: &SessionSpec, mut new: NewRun, known: &[&str], installed: &[&str]) -> Result<NewRun> {
        let mode = self.subs.policy.read().mode;
        anyhow::ensure!(mode != Mode::Off, "sub-sessions are turned off; the user can allow them in Kelpie → Settings → Agents");
        anyhow::ensure!(spec.remote.is_none(), "a session on another machine cannot make runs");
        anyhow::ensure!(spec.depth < subs::MAX_DEPTH, "sub-sessions nest at most {} levels deep and this session is already at level {}; its tasks could not start", subs::MAX_DEPTH, spec.depth);
        let ask = mode == Mode::Ask && !self.subs.granted(caller);
        new.cwd = existing_folder(&spec.cwd, &new.cwd)?;
        new.project_id = spec.project_id.clone();
        new.materialize = None;
        for task in &mut new.tasks {
            anyhow::ensure!(task.host.is_none(), "a program cannot start a task on an SSH host");
            anyhow::ensure!(task.env.is_empty(), "a task made by a program in a session cannot set `env`");
            let kind = task.kind.clone().unwrap_or_else(|| "claude".into());
            subs::check_agent(&kind, known, installed).map_err(|e| anyhow!(e))?;
            task.args = subs::only_model(&kind, &task.args).map_err(|e| anyhow!(e))?;
            task.env = self.child_account_env(&kind, spec);
            task.kind = Some(kind);
            // The user approves on the Runs page what they would have been asked about when the session opened it directly.
            task.approve |= ask;
        }
        Ok(new)
    }

    // ---------- delivery ----------

    /// Whether the agent of a session has Kelpie's tools, and with them the guide that says how to answer a message.
    fn has_tools(spec: &SessionSpec) -> bool {
        spec.remote.is_none() && matches!(spec.kind.as_str(), "claude" | "codex" | "agy")
    }

    /// Hands `delivery` to a terminal session in the background, without its prompt line. True when there is nothing more to do
    /// now: it was handed over (and committed), is being sent, or a way for it is about to be there. False: it has to be typed.
    fn hand_over(self: &Arc<Self>, s: &Arc<Session>, delivery: &subs::Delivery) -> bool {
        let spec = s.spec.lock().clone();
        let now = Instant::now();
        let mut silent = self.subs.silent.lock();
        if spec.kind == "claude" {
            // Mail handed over leaves the mailbox once the session began a turn with it, and not before.
            match silent.taken(&spec.id, s.turn_seq(), now) {
                Taken::Yes(mail) => {
                    drop(silent);
                    self.subs.mail.lock().commit(&spec.id, &mail, now);
                    return true;
                }
                Taken::Pending => return true,
                Taken::No => tracing::warn!("a Claude session did not take its mail; it is tried again"),
                Taken::Nothing => {}
            }
            if !silent.has_waiter(&spec.id) {
                return silent.just_woken(&spec.id, now);
            }
            if s.ready_for_mail() {
                silent.wake(&spec.id, delivery, s.turn_seq(), now);
            }
            return true;
        }
        let Some(conversation) = spec.agent_session_id.filter(|c| !c.is_empty() && spec.remote.is_none() && crate::mail_channel::has_command(&spec.kind)) else { return false };
        if !silent.may_send(&spec.id, now) {
            return silent.is_sending(&spec.id);
        }
        if !s.ready_for_mail() {
            return true;
        }
        silent.sending(&spec.id);
        drop(silent);
        let message = crate::mail_channel::Send { kind: spec.kind, conversation, text: delivery.text.clone(), env: spec.env.into_iter().collect(), cwd: spec.cwd, pids: s.active_or_last_pids() };
        let (me, session, sid, sent) = (self.clone(), s.clone(), spec.id.clone(), subs::Delivery { text: String::new(), ids: delivery.ids.clone(), ..*delivery });
        let started = std::thread::Builder::new().name("kelpie-sub-send".into()).spawn(move || {
            let result = crate::mail_channel::send(&message);
            if let Err(e) = &result {
                tracing::warn!(agent = message.kind, "mail is typed for a while instead: {e:#}");
            } else {
                me.subs.mail.lock().commit(&sid, &sent, Instant::now());
                session.mail_handed_over();
            }
            me.subs.silent.lock().sent(&sid, result.is_ok(), Instant::now());
        });
        if started.is_err() {
            self.subs.silent.lock().sent(&spec.id, false, now);
        }
        started.is_ok()
    }

    /// Gives the waiting mail to the sessions that sit idle (called every second by the ticker): in the background where the agent
    /// has a way for it, else typed. A recipient that waits on a prompt, works or is gone is left alone, and so is one that would
    /// have to be typed into while somebody uses it: the mail stays queued.
    pub(super) fn deliver_mail(self: &Arc<Self>) {
        // Looked up without the lock: closing a session takes the two in the other order.
        let waiting = self.subs.silent.lock().waiting();
        if !waiting.is_empty() {
            let gone: Vec<String> = waiting.into_iter().filter(|id| !matches!(self.by_id(id), Some(Entry::Term(s)) if s.is_alive())).collect();
            self.subs.silent.lock().sweep(&gone);
        }
        let recipients = self.subs.mail.lock().recipients();
        for to in recipients {
            let Some(entry) = self.by_id(&to) else {
                self.subs.mail.lock().forget(&to);
                continue;
            };
            let info = entry.info();
            // A Claude that works now may be at the turn its mail began: that mail is delivered.
            if let (Entry::Term(s), Status::Working) = (&entry, info.status) {
                let taken = self.subs.silent.lock().taken(&to, s.turn_seq(), Instant::now());
                if let Taken::Yes(mail) = taken {
                    self.subs.mail.lock().commit(&to, &mail, Instant::now());
                }
            }
            // Only an agent reads a paste as a message: a shell would run it. Its mail waits for `sub.inbox`.
            if !info.alive || info.status != Status::Idle || agents::preset_for(&info.spec.kind).is_none() {
                continue;
            }
            // Idle past its cache, with only mail that may wait: it gets it once it has worked again, not now.
            if Self::cache_cold(&info, now_millis()) && self.subs.mail.lock().all_may_wait(&to) {
                continue;
            }
            let Some(delivery) = self.subs.mail.lock().plan_delivery(&to, Instant::now(), Self::has_tools(&info.spec)) else { continue };
            let delivered = match &entry {
                Entry::Term(s) if self.hand_over(s, &delivery) => continue,
                Entry::Term(s) => match s.type_mail_when_idle(&delivery.text, subs::QUIET) {
                    Some(written) => {
                        // Enter is a separate write, and only if nothing was typed in between (as for a continue timer).
                        let s = s.clone();
                        let _ = std::thread::Builder::new().name("kelpie-sub-enter".into()).spawn(move || {
                            std::thread::sleep(subs::ENTER_AFTER);
                            s.input_if_last_typed_at(written, b"\r".to_vec());
                        });
                        true
                    }
                    None => false,
                },
                // A chat has a message queue the daemon owns, and builds a line from its own origin without any window. Mail
                // waits behind the user's messages and never ends the wait a Stop asked for (the queue refuses it while
                // paused), is not a phone's, and is not dropped when phone access goes off.
                Entry::Chat(c) => c
                    .enqueue(NewMessage {
                        cid: format!("kelpie-mail-{}", delivery.ids.last().copied().unwrap_or_default()),
                        by: By::kelpie(),
                        text: delivery.text.clone(),
                        images: Vec::new(),
                        origin: MessageOrigin::Kelpie,
                    })
                    .is_ok(),
            };
            if delivered {
                self.subs.mail.lock().commit(&to, &delivery, Instant::now());
            }
        }
    }
}
