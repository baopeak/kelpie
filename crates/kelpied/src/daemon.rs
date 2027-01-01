//! Session registry, client registry, RPC methods and the periodic status/persistence ticker.

use kelpie_proto::command::NoWindow as _;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::agents::{self, Resume};
use crate::automations::{Automation, Automations, DELIVER_REVIEW};
use crate::awake::{self, Awake};
use crate::chat::ChatSession;
use crate::checkpoints::{self, Checkpoints};
use crate::meta::MetaStore;
use crate::notes::{self, Note, NoteStore};
use crate::notify::destinations::{Destinations, Host};
use crate::notify::telegram_poll::{Answered, Approval, Target};
use crate::notify::{self, Notifier, Raised};
use crate::status::Status;
use crate::task_label;
use crate::persist::{SavedSession, Store};
use kelpie_proto::durable::LoadError;
use crate::runs::{self, Action, NewRun, Runs, SessionView, TaskStatus};
use crate::scheduled_input::{ScheduledInputs, CONTINUE_TEXT};
use crate::session::{json_out, now_millis, Answer, AnswerError, By, ClientTx, Session, SessionInfo, SessionSpec};
use crate::status::{hook_event_failed, hook_event_limited, hook_event_status, turn_event};

mod admission_gate;
mod board_rpc;
mod automation;
mod gate_rpc;
mod manage;
pub(crate) use manage::drop_phone_worktree;
mod browser_rpc;
mod owed_rpc;
mod pr_rpc;
mod process;
mod priority_rpc;
mod resource_rpc;
mod sub_rpc;
mod usage_rpc;
mod window_rpc;
mod worktree;
mod run_rpc;
mod checkpoint_rpc;
mod notify_rpc;
mod mobile_rpc;
mod session_rpc;

use worktree::{create_task_worktree, create_worktree, discard_worktree, run_git, TaskWorktree};
#[cfg(test)]
mod auto_continue_tests;

pub(crate) use sub_rpc::{existing_folder, page_url, MAX_PAGE_URL};

/// What delivery of alerts asks of the daemon, from the destinations' own threads.
struct NotifyHost(std::sync::Weak<Daemon>);

impl Host for NotifyHost {
    /// A daemon on its way down cannot say: what is on disk is looked at again by the next.
    fn still_waiting(&self, session: &str, wait: Option<u64>) -> bool {
        let Some(d) = self.0.upgrade() else { return true };
        d.by_id(session).is_some_and(|e| {
            let info = e.info();
            info.status == Status::Waiting && (wait.is_none() || info.waiting_since == wait)
        })
    }

    fn load_level(&self) -> crate::load::Level {
        self.0.upgrade().map_or(crate::load::Level::L0, |d| d.mobile.load.level())
    }

    /// A daemon on its way down cannot say, as above. A run that is gone waits for nobody.
    fn task_waiting(&self, run: &str, task: &str) -> bool {
        let Some(d) = self.0.upgrade() else { return true };
        let runs = d.runs.lock();
        runs.get(run).is_some_and(|r| r.tasks.iter().any(|t| t.id == task && t.status == TaskStatus::WaitingApproval))
    }

    fn phone_url(&self) -> Option<String> {
        self.0.upgrade()?.mobile.alert_url()
    }

    fn subscription_gone(&self, device: &str, endpoint: Option<&str>) {
        if let Some(d) = self.0.upgrade() {
            d.mobile.push_gone(device, endpoint);
            d.broadcast("mobile.updated", json!({}));
        }
    }

    fn telegram_approval(&self, session: &str, wait: Option<u64>) -> Option<Approval> {
        let found = match self.0.upgrade()?.by_id(session)? {
            // On a destination's or the polling thread: a menu drawn just after the hook said what is asked is waited for, a few seconds at most.
            Entry::Term(s) => {
                let wait = wait?;
                let until = Instant::now() + Duration::from_secs(3);
                loop {
                    if let Some(found) = s.telegram_approval(wait) {
                        break Some(found);
                    }
                    if Instant::now() >= until || !s.telegram_menu_due(wait) {
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            Entry::Chat(c) => c.telegram_approval(),
        };
        found.map(|(target, command)| Approval { session: session.to_string(), target, command })
    }

    /// Only for the request the button was sent for, still as it was: then the session's own answer path decides, and the first answer wins.
    fn telegram_answer(&self, approval: &Approval, allow: bool, go: &dyn Fn() -> bool) -> Answered {
        let Some(entry) = self.0.upgrade().and_then(|d| d.by_id(&approval.session)) else { return Answered::Gone };
        let still = self.telegram_still(approval);
        match (&entry, &approval.target) {
            (Entry::Term(s), Target::Term { wait, yes, no }) => {
                if !still {
                    return s.resolution(*wait).map_or(Answered::Gone, |r| Answered::Already(r.by.id));
                }
                if !go() {
                    return Answered::Off;
                }
                match s.answer_by(Some(*wait), Answer::Text(if allow { yes } else { no }), false, By::telegram()) {
                    Ok(()) => Answered::Done,
                    Err(AnswerError::Answered(r)) => Answered::Already(r.by.id),
                    Err(_) => Answered::Gone,
                }
            }
            (Entry::Chat(c), Target::Chat { request_id, allow: yes, deny: no }) => {
                if !still {
                    return c.resolution(request_id, yes).map_or(Answered::Gone, |r| Answered::Already(r.by.id));
                }
                if !go() {
                    return Answered::Off;
                }
                match c.answer(request_id, if allow { yes } else { no }, By::telegram()) {
                    Ok(()) => Answered::Done,
                    Err(crate::chat::NotAnswered::AlreadyAnswered(r)) => Answered::Already(r.by.id),
                    Err(_) => Answered::Gone,
                }
            }
            _ => Answered::Gone,
        }
    }

    fn telegram_audit(&self, action: &str, summary: &str) {
        if let Some(d) = self.0.upgrade() {
            d.mobile.audit("telegram", action, summary);
        }
    }

    fn telegram_changed(&self, what: &str) {
        if let Some(d) = self.0.upgrade() {
            d.broadcast("notify.telegram", json!({"change": what}));
        }
    }
}

#[derive(Clone)]
pub enum Entry {
    Term(Arc<Session>),
    Chat(Arc<ChatSession>),
}

impl Entry {
    fn info(&self) -> SessionInfo {
        match self {
            Entry::Term(s) => s.info(),
            Entry::Chat(c) => c.info(),
        }
    }
    fn spec(&self) -> SessionSpec {
        match self {
            Entry::Term(s) => s.spec.lock().clone(),
            Entry::Chat(c) => c.spec.lock().clone(),
        }
    }
    fn detach(&self, client: u64) {
        match self {
            Entry::Term(s) => s.detach(client),
            Entry::Chat(c) => c.detach(client),
        }
    }
    pub fn input(&self, bytes: Vec<u8>) {
        match self {
            Entry::Term(s) => s.input(bytes),
            Entry::Chat(c) => c.input(bytes),
        }
    }
    fn kill(&self) {
        match self {
            Entry::Term(s) => s.kill(),
            Entry::Chat(c) => c.kill(),
        }
    }
    fn focused(&self) -> bool {
        match self {
            Entry::Term(s) => s.focused(),
            Entry::Chat(c) => c.focused(),
        }
    }
    /// The process the session runs and its job (see `procs`); `None` once it has ended.
    fn proc_root(&self) -> Option<crate::procs::Root> {
        match self {
            Entry::Term(s) => s.proc_root(),
            Entry::Chat(c) => c.proc_root(),
        }
    }
}

pub struct Daemon {
    sessions: RwLock<BTreeMap<u32, Entry>>,
    next_handle: AtomicU32,
    clients: Mutex<HashMap<u64, ClientTx>>,
    /// Who each authenticated connection is (see `set_client_role`).
    client_roles: Mutex<HashMap<u64, crate::auth::Role>>,
    /// When each session last asked for a web page (`page.open`), within the last minute: an agent that loops cannot fill the window.
    page_opens: Mutex<HashMap<String, Vec<Instant>>>,
    store: Store,
    pub data_dir: PathBuf,
    /// Path of this executable; agents call it back as `kelpied hook …`.
    pub exe: PathBuf,
    meta_dirty: AtomicBool,
    /// Held while sessions and snapshots are written: one save at a time, so an older one never lands after a newer
    /// one (the shutdown's last save waits for the ticker's), and the ticker skips a round while one is under way.
    persisting: Mutex<()>,
    pub shutdown: tokio::sync::Notify,
    workspace_meta: Mutex<MetaStore>,
    /// Review notes on worktrees' diffs (see `notes.rs`).
    notes: Mutex<NoteStore>,
    /// Real-world checks a change still owes (see `owed.rs`).
    owed: Mutex<crate::owed::OwedStore>,
    automations: Mutex<Automations>,
    /// What the automations that events set off need to remember (see `daemon/automation.rs`).
    auto_rt: automation::Runtime,
    runs: Mutex<Runs>,
    /// The cross-project task board (`board.rs`), stepped in the same tick as the runs.
    /// Lock order: `board` is always the outermost — `board` may be held while `runs`, `priorities` or the usage
    /// ledger are taken (the dispatcher's gates read them), never the other way round; nothing that holds `runs`,
    /// `priorities` or the ledger may take `board`.
    board: Mutex<crate::board::Board>,
    /// `task.add` per session in the last hour (the agent rate limit), in memory only.
    task_adds: Mutex<std::collections::HashMap<String, Vec<u64>>>,
    pub mobile: crate::mobile::Mobile,
    /// The OS verification of the person (one prompt at a time).
    pub presence: crate::user_presence::Presence,
    awake: Awake,
    awake_mode: Mutex<awake::Mode>,
    /// Sessions no view shows run below normal CPU priority (`daemon.set_priority`).
    prioritize: AtomicBool,
    /// Programs in a session may script other sessions (`daemon.set_policy`, saved in
    /// `policy.json` so it holds while the app is closed).
    agents_control_others: AtomicBool,
    /// A session the usage limit stops gets its "continue" timer by itself, from the reset its limit message names
    /// (`daemon.set_policy` `auto_continue`, saved in `policy.json` so it holds while the app is closed; on unless turned off).
    auto_continue: AtomicBool,
    /// Per-turn snapshots of the sessions' working folders (see `checkpoints.rs`).
    checkpoints: Arc<Checkpoints>,
    /// Sessions of automations that deliver to review: session id -> folder, until their turn ends.
    deliver_review: Mutex<HashMap<String, String>>,
    /// Events for the user (inbox, desktop, phone) and the channels that carry them away.
    pub notifier: Notifier,
    /// "Continue at reset" timers.
    scheduled: ScheduledInputs,
    /// Sub-sessions: their policy, mail, requests and caps (see `subs.rs`).
    subs: crate::subs::Subs,
    /// What the sessions run, looked at when the app asks (`process.*`).
    procs: crate::procs::Procs,
    /// The machine's CPU, memory, disks and GPUs, sampled always, and what each command cost (`resources.*`).
    pub resources: Arc<crate::resources::Resources>,
    /// What each agent conversation spent, read from its transcript when a turn ends (`usage.*`, `usage_ledger.rs`).
    pub usage: Arc<crate::usage_ledger::UsageLedger>,
    /// Where a hook last said a session's transcript is (Claude's `transcript_path`), for the ledger.
    transcripts: Mutex<HashMap<String, String>>,
    /// The person's ranking of projects and sessions, boosts and reservations (`policy.resources.*`, `resource-policy.json`).
    priorities: Mutex<crate::resource_policy::Policy>,
    /// Which agents are at their usage limit until when (memory only; the roster's pick skips them).
    agent_limits: Mutex<crate::agent_limits::AgentLimits>,
    /// Heavy commands the command gate let through and that have not ended, by `session/call` (`gate.acquire`).
    gate: Mutex<HashMap<String, gate_rpc::Granted>>,
    /// Browsing hosts and this computer, and the transfer queue (`sftp.*`, `local.*`, `xfer.*`).
    pub files: Arc<crate::files::service::Files>,
    /// The app's connection, asked for what only the window can do (`provider`).
    pub providers: crate::provider::Providers,
    /// Agents using browser panes: the policy, a rate per session, the audit (`browser.*`, `browser_agent`).
    pub browser: crate::browser_agent::State,
    /// Agents using the windows of programs they started: the policy, the rates, the audit (`window.*`, `window_agent`).
    pub window: Arc<crate::window_agent::State>,
    /// Phones that took over a browser pane (`takeover`).
    pub takeover: crate::takeover::Broker,
    /// Phones that see this computer's screen (`screen`).
    pub screen: crate::screen::Broker,
    /// Phones' speech turned into text (`speech`, the phone's `voice`).
    pub speech: crate::speech::Speech,
    /// This daemon, for threads that outlive a call.
    me: std::sync::Weak<Daemon>,
}

#[derive(Deserialize)]
struct CreateParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "default_kind")]
    kind: String,
    cwd: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    agent_session_id: Option<String>,
    #[serde(default = "default_cols")]
    cols: u16,
    #[serde(default = "default_rows")]
    rows: u16,
    /// Chat mode: spawn this argv with piped stdio instead of a PTY.
    #[serde(default)]
    chat_argv: Option<Vec<String>>,
    /// First message for an agent (as an argument, or typed once it is ready).
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    remote: Option<crate::session::RemoteSpec>,
    /// Its programs may act only on this session through `kelpied` (see `auth`).
    #[serde(default)]
    restricted: bool,
    /// The dispatch this session works under (the daemon's own: a run task's attempt, a sub-session's spawn).
    #[serde(default)]
    dispatch_id: Option<String>,
    /// The session this one replaces (a conversation moved between terminal and chat view): it takes over that session's place
    /// among the sub-sessions. Only the user's connections can set it (a program in a session cannot, see `parse_create`).
    #[serde(default)]
    lineage_from: Option<String>,
    /// Fork of this Kelpie session's conversation (daemon API 63): the new session continues a copy of it.
    #[serde(default)]
    fork_from: Option<String>,
}

/// Where a new session stands among the sub-sessions (parent, depth, last report): the lineage the daemon gives a spawn, else that
/// of the session it replaces, else none.
fn place_among_subs(lineage: Option<(String, u8)>, replaced: Option<&SessionSpec>) -> (Option<String>, u8, Option<crate::session::SubReport>) {
    match (lineage, replaced) {
        (Some((parent, depth)), _) => (Some(parent), depth, None),
        // Only what the agent said itself: an automatic report (an exit from the stop of the switch, say) describes the old process.
        (None, Some(old)) => (old.parent.clone(), old.depth, old.report.clone().filter(|r| !r.auto)),
        (None, None) => (None, 0, None),
    }
}

/// Environment a side question may inherit: only an account's config home or slot tag, never the rest
/// of a caller-supplied environment. A side agent of the parent's own kind stays strictly on the
/// parent's account (removing any caller-passed variable when the parent runs on Default).
fn side_question_env(params: &Value, parent_spec: &SessionSpec, kind: &str) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some(passed) = params.get("env").and_then(Value::as_object) {
        for key in crate::agent_limits::ACCOUNT_ENV_KEYS {
            if let Some(Value::String(value)) = passed.get(*key) {
                if !value.is_empty() {
                    env.insert((*key).to_string(), value.clone());
                }
            }
        }
    }
    if kind == parent_spec.kind {
        let own_keys: &[&str] = match kind {
            "claude" => &["CLAUDE_CONFIG_DIR", "KELPIE_ACCOUNT"],
            "codex" => &["CODEX_HOME", "KELPIE_ACCOUNT"],
            "omp" => &["OMP_PROFILE", "KELPIE_ACCOUNT"],
            "agy" | "devin" => &["KELPIE_ACCOUNT"],
            _ => &[],
        };
        for key in own_keys {
            match parent_spec.env.get(*key) {
                Some(value) => {
                    env.insert((*key).to_string(), value.clone());
                }
                None => {
                    env.remove(*key);
                }
            }
        }
    }
    env
}

fn default_kind() -> String {
    "shell".into()
}
fn default_cols() -> u16 {
    120
}
fn default_rows() -> u16 {
    32
}

/// `--model X`, `--model=X` or `-m X` in an agent's extra arguments.
fn model_from_args(args: &[String]) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--model" || a == "-m" {
            return it.next().cloned();
        }
        if let Some(m) = a.strip_prefix("--model=") {
            return Some(m.to_string());
        }
    }
    None
}

fn param<'a>(params: &'a Value, key: &str) -> Result<&'a Value> {
    params.get(key).ok_or_else(|| anyhow!("missing param `{key}`"))
}

fn handle_of(params: &Value) -> Result<u32> {
    param(params, "handle")?.as_u64().map(|h| h as u32).ok_or_else(|| anyhow!("bad handle"))
}

/// The reply to a request answered later.
fn rpc_answer(id: &Value, result: Result<Value>) -> Value {
    match result {
        Ok(v) => json!({"id": id, "result": v}),
        Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
    }
}

impl Daemon {
    /// This daemon, for work that outlives the call it starts from (a blocking request sent off the async threads).
    pub(crate) fn this(&self) -> Option<Arc<Daemon>> {
        self.me.upgrade()
    }

    pub fn new(data_dir: PathBuf, exe: PathBuf) -> Arc<Daemon> {
        Self::with_secrets(data_dir, exe, Arc::new(notify::Keyring))
    }

    /// `secrets` keeps the notification channels' secrets (tests use memory, never the user's).
    pub fn with_secrets(data_dir: PathBuf, exe: PathBuf, secrets: Arc<dyn notify::SecretStore>) -> Arc<Daemon> {
        // `prioritize` starts on (until the app says otherwise).
        crate::proc_tree::set_daemon_priority(true);
        Arc::new_cyclic(|me: &std::sync::Weak<Daemon>| {
            let weak = me.clone();
            let me = me.clone();
            let emit: checkpoints::Emit = Arc::new(move |event, params| {
                if let Some(d) = me.upgrade() {
                    d.broadcast(event, params);
                }
            });
            // Shared by the two that decide about alerts: phone access says who has them on, the notifier what is sent.
            let destinations = Destinations::new(&data_dir, secrets.clone(), Arc::new(NotifyHost(weak.clone())));
            let files_owner = weak.clone();
            let files_emit: crate::files::Emit =Arc::new(move |event: &str, params: Value| {
                if let Some(d) = files_owner.upgrade() {
                    d.broadcast(event, params);
                }
            });
            let files = crate::files::service::Files::new(exe.clone(), data_dir.clone(), files_emit);
            let policy = load_policy(&data_dir);
            Daemon {
                sessions: RwLock::new(BTreeMap::new()),
                next_handle: AtomicU32::new(1),
                clients: Mutex::new(HashMap::new()),
                client_roles: Mutex::new(HashMap::new()),
                page_opens: Mutex::new(HashMap::new()),
                store: Store::new(&data_dir),
                workspace_meta: Mutex::new(MetaStore::load(&data_dir)),
                notes: Mutex::new(NoteStore::load(&data_dir)),
                owed: Mutex::new(crate::owed::OwedStore::load(&data_dir)),
                automations: Mutex::new(Automations::load(&data_dir)),
                auto_rt: automation::Runtime::new(),
                runs: Mutex::new(Runs::load(&data_dir)),
                board: Mutex::new(crate::board::Board::load(&data_dir)),
                task_adds: Mutex::new(std::collections::HashMap::new()),
                mobile: crate::mobile::Mobile::load_with(&data_dir, secrets.clone(), destinations.clone()),
                presence: crate::user_presence::Presence::default(),
                awake: Awake::new(),
                awake_mode: Mutex::new(awake::Mode::Off),
                prioritize: AtomicBool::new(true),
                agents_control_others: AtomicBool::new(policy.agents_control_others),
                auto_continue: AtomicBool::new(policy.auto_continue),
                checkpoints: Arc::new(Checkpoints::new(&data_dir, emit)),
                deliver_review: Mutex::new(HashMap::new()),
                notifier: Notifier::with_destinations(&data_dir, secrets, destinations),
                scheduled: ScheduledInputs::open(&data_dir),
                subs: crate::subs::Subs::new(policy.sub).with_stats_file(data_dir.join("sub-stats.json")),
                procs: crate::procs::Procs::default(),
                resources: Arc::new(crate::resources::Resources::new(Some(data_dir.join("command-ledger.json")))),
                usage: Arc::new(crate::usage_ledger::UsageLedger::open(Some(data_dir.join("usage-ledger.json")))),
                transcripts: Mutex::new(HashMap::new()),
                priorities: Mutex::new(crate::resource_policy::Policy::open(Some(data_dir.join("resource-policy.json")))),
                agent_limits: Mutex::new(crate::agent_limits::AgentLimits::default()),
                gate: Mutex::new(HashMap::new()),
                files,
                providers: crate::provider::Providers::default(),
                browser: crate::browser_agent::State::new(policy.browser, &data_dir),
                window: Arc::new(crate::window_agent::State::new(policy.window, &data_dir)),
                takeover: crate::takeover::Broker::default(),
                screen: crate::screen::Broker::default(),
                speech: crate::speech::Speech::new(&data_dir),
                me: weak,
                data_dir,
                exe,
                meta_dirty: AtomicBool::new(false),
                persisting: Mutex::new(()),
                shutdown: tokio::sync::Notify::new(),
            }
        })
    }

    /// A new Claude Code conversation gets its id from Kelpie (`claude --session-id <id>`): known
    /// from the first moment, so a restart resumes exactly it even when no hook reported it
    /// (hooks off, Claude stopped before its first hook, a host over SSH where hooks never run).
    /// Hooks still follow it when it changes (`/clear`, `/resume` inside Claude). True when an
    /// id was given.
    fn preset_conversation(spec: &mut SessionSpec) -> bool {
        if spec.kind != "claude" || spec.agent_session_id.is_some() || agents::claude_args_pick_conversation(&spec.args) {
            return false;
        }
        spec.agent_session_id = Some(uuid::Uuid::new_v4().to_string());
        true
    }

    /// Checks that session `from_id`'s conversation can be forked into `spec` and arranges the
    /// fork: `spec.forked_from`, the copy's own conversation id for Claude, and the parent
    /// conversation id the fork flags are built from (returned).
    fn prepare_fork(&self, spec: &mut SessionSpec, chat: bool, from_id: &str) -> Result<String> {
        anyhow::ensure!(spec.agent_session_id.is_none(), "fork_from cannot be combined with agent_session_id");
        let parent = self.by_id(from_id).ok_or_else(|| anyhow!("session {from_id} not found"))?;
        let pspec = parent.spec();
        anyhow::ensure!(pspec.remote.is_none(), "Forking is not available for sessions on another machine");
        anyhow::ensure!(pspec.kind == spec.kind, "a fork starts the same agent as its original");
        let label = agents::preset_for(&spec.kind).map(|pr| pr.label).unwrap_or(spec.kind.as_str());
        anyhow::ensure!(agents::preset_for(&spec.kind).is_some_and(|pr| pr.fork), "{label} cannot fork a conversation");
        anyhow::ensure!(!chat || spec.kind == "claude", "Codex forks open in the terminal view");
        let conv = pspec
            .agent_session_id
            .as_deref()
            .filter(|id| !id.is_empty() && *id != "latest")
            .ok_or_else(|| anyhow!("{label} has not reported its conversation id yet: finish one turn first"))?;
        if spec.kind == "claude" {
            anyhow::ensure!(agents::claude_conversation_saved(conv, &pspec.env), "{label} has not reported its conversation id yet: finish one turn first");
            anyhow::ensure!(!agents::claude_args_pick_conversation(&spec.args), "this session's own arguments choose its conversation; Kelpie cannot fork it");
        }
        let name = pspec.name.clone().filter(|n| !n.is_empty()).or_else(|| Some(label.to_string()));
        spec.forked_from = Some(crate::session::ForkedFrom { session: pspec.id.clone(), conversation: conv.to_string(), name });
        if spec.kind == "claude" {
            // Claude forks continue under an id Kelpie chooses (`--session-id`), known from the start.
            spec.agent_session_id = Some(uuid::Uuid::new_v4().to_string());
        }
        Ok(conv.to_string())
    }

    /// What `restart` resumes: the known conversation, else (agents that report no id) the
    /// folder's most recent one.
    /// The command line of a session: local, or over SSH for a remote one.
    fn launch_for(spec: &SessionSpec, resume: Resume, prompt: Option<&str>, exe: &std::path::Path, data_dir: &std::path::Path, sub_tools: bool) -> Result<agents::Launch> {
        match &spec.remote {
            Some(r) => agents::build_remote_launch(&spec.kind, &spec.args, resume, prompt, r, &spec.cwd, &spec.id),
            None => {
                // The command gate's hooks for agents that read them only from their own files (Gemini, Devin).
                crate::gate_hooks::ensure(&spec.kind, exe, &|k| spec.env.get(k).cloned(), sub_tools);
                let mut args = spec.args.clone();
                // Another home has other rules of the person's; theirs are then left to Antigravity alone, and it asks.
                let own_home = spec.env.contains_key("GEMINI_CLI_HOME") || std::env::var_os("GEMINI_CLI_HOME").is_some();
                if spec.kind == "agy" && sub_tools && !own_home && !args.iter().any(|a| a == "--settings" || a.starts_with("--settings=")) {
                    let theirs = dirs::home_dir().map(|h| h.join(".gemini").join("antigravity-cli").join("settings.json"));
                    if let Some(file) = theirs.and_then(|t| agents::write_agy_settings(&t, data_dir)) {
                        args.extend(["--settings".to_string(), file.to_string_lossy().into_owned()]);
                    }
                }
                agents::build_launch(&spec.kind, &args, resume, prompt, exe, data_dir, sub_tools)
            }
        }
    }

    fn resume_for(spec: &SessionSpec) -> Resume<'_> {
        if spec.remote.is_some() {
            // No hooks reach us from another host: the conversation id is rarely known, and
            // the folder's latest conversation is the one this session had.
            return match spec.agent_session_id.as_deref() {
                Some(id) => Resume::Id(id),
                None if agents::preset_for(&spec.kind).is_some_and(|p| !p.resume_latest.is_empty()) => Resume::Latest,
                None => Resume::None,
            };
        }
        match spec.agent_session_id.as_deref() {
            // Claude saves a conversation only with its first turn: `--resume` of one never
            // saved fails, so that session starts it under the same id.
            Some(id) if spec.kind == "claude" && !agents::claude_conversation_saved(id, &spec.env) => {
                // A fork that never had a turn forks again from its original: there is no conversation of its own to resume.
                if let Some(ff) = &spec.forked_from {
                    Resume::Fork { from: &ff.conversation, new: Some(id) }
                } else if agents::claude_args_pick_conversation(&spec.args) {
                    Resume::None
                } else {
                    Resume::New(id)
                }
            }
            Some(id) => Resume::Id(id),
            // A Codex fork whose new thread id was never reported (no turn yet) forks again from its original.
            None if spec.kind == "codex" && spec.forked_from.is_some() => Resume::Fork { from: &spec.forked_from.as_ref().unwrap().conversation, new: None },
            None if !matches!(spec.kind.as_str(), "claude" | "codex")
                && agents::preset_for(&spec.kind).is_some_and(|p| !p.resume_latest.is_empty()) =>
            {
                Resume::Latest
            }
            None => Resume::None,
        }
    }

    /// Writes a folder's comment / status and tells the apps (`meta.set`).
    fn set_meta(&self, path: &str, comment: Option<&str>, status: Option<&str>) -> Result<Value> {
        let (key, m) = self.workspace_meta.lock().set(path, comment, status)?;
        let v = json!({"path": key, "comment": m.comment, "status": m.status, "updated_at": m.updated_at});
        self.broadcast("meta.updated", v.clone());
        Ok(v)
    }

    /// The automation's run finished (its turn ended or the session exited): its folder goes to review.
    fn deliver_to_review(&self, session: &str) {
        let Some(cwd) = self.deliver_review.lock().remove(session) else { return };
        // The folder's existing record (the worktree root above a subfolder), like `kelpied worktree set`.
        let path = self.workspace_meta.lock().find(&cwd).map(|(k, _)| k).unwrap_or(cwd);
        if let Err(e) = self.set_meta(&path, None, Some("review")) {
            tracing::warn!("deliver to review: {e:#}");
        }
    }

    // ---------- review notes (see notes.rs) ----------

    fn note_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        let text = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default();
        let path = text("path");
        if method == "note.list" && path.is_empty() {
            // Every worktree's notes are the user's: a session's request always names its own.
            anyhow::ensure!(params.get("by_session").is_none(), "note.list: only this session's own worktree");
            return Ok(json!(self.notes.lock().all()));
        }
        // The key each folder's notes are filed under (the app asks once per project).
        if method == "note.keys" {
            let paths = params.get("paths").and_then(Value::as_array).ok_or_else(|| anyhow!("missing param `paths`"))?;
            let keys: serde_json::Map<String, Value> = paths.iter().filter_map(Value::as_str).take(500).map(|p| (p.to_string(), json!(notes::worktree_key(p)))).collect();
            return Ok(Value::Object(keys));
        }
        anyhow::ensure!(!path.is_empty(), "missing param `path` (the worktree folder)");
        // `exact`: `path` already is a key (what `note.keys` said); it is not looked up again, so a folder
        // that is half deleted cannot stand for the repository around it.
        let key = if method == "note.clear" && params.get("exact").and_then(Value::as_bool) == Some(true) { crate::meta::key(path) } else { notes::worktree_key(path) };
        match method {
            "note.list" => Ok(json!(self.notes.lock().list(&key))),
            "note.add" => {
                let line = params.get("line").and_then(Value::as_u64).and_then(|l| u32::try_from(l).ok()).ok_or_else(|| anyhow!("missing param `line`"))?;
                // The app quotes the line it showed; an agent names a line and the diff says the rest.
                let (side, quoted) = match (text("side"), params.get("text").and_then(Value::as_str)) {
                    (side @ ("new" | "old"), Some(quoted)) => (side.to_string(), quoted.to_string()),
                    _ => {
                        let top = crate::checkpoints::find_top(std::path::Path::new(path)).ok_or_else(|| anyhow!("{path} is not inside a git worktree"))?;
                        let base = Some(text("base")).filter(|b| !b.is_empty());
                        notes::locate(&top, text("file"), line, params.get("old").and_then(Value::as_bool) == Some(true), base)?
                    }
                };
                // Named after the agent that wrote it; the user's own notes carry no name.
                let by = params.get("by_session").and_then(Value::as_str).map(|sid| {
                    self.by_id(sid).map(|e| e.spec()).map(|s| s.name.filter(|n| !n.is_empty()).unwrap_or(s.kind)).unwrap_or_else(|| "agent".to_string())
                });
                let note = Note {
                    id: Some(text("id")).filter(|i| !i.is_empty()).map(str::to_string).unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    path: text("file").to_string(),
                    line,
                    side,
                    text: quoted,
                    note: text("note").to_string(),
                    at: params.get("at").and_then(Value::as_u64).unwrap_or_else(now_millis),
                    by,
                };
                let added = self.notes.lock().add(&key, note)?;
                self.notes_changed(&key);
                Ok(json!({"path": key, "note": added, "notes": self.notes.lock().list(&key)}))
            }
            "note.clear" => {
                let ids: Option<Vec<String>> = params.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
                let left = self.notes.lock().clear(&key, ids.as_deref())?;
                self.notes_changed(&key);
                Ok(json!({"path": key, "notes": left}))
            }
            other => bail!("unknown method {other}"),
        }
    }

    /// Tells the user's connections (the app) of a worktree's notes, and a session's own connection
    /// when it is that session's worktree. Nobody else: not a session of another worktree, not a
    /// connection that has not authenticated.
    fn notes_changed(&self, key: &str) {
        let msg = json_out(&json!({"event": "notes.changed", "params": {"path": key, "notes": self.notes.lock().list(key)}}));
        // Who is told is worked out first (it looks at folders); the clients lock is held only to send.
        let told: Vec<u64> = self
            .client_roles
            .lock()
            .clone()
            .into_iter()
            .filter(|(_, role)| match role {
                crate::auth::Role::User | crate::auth::Role::App => true,
                crate::auth::Role::Session(sid) => self.session_policy(sid).is_some_and(|(_, cwd)| notes::worktree_key(&cwd) == key),
                _ => false,
            })
            .map(|(id, _)| id)
            .collect();
        let clients = self.clients.lock();
        for id in told {
            if let Some(tx) = clients.get(&id) {
                let _ = tx.send(crate::session::Outgoing { data: msg.data.clone(), credit: None });
            }
        }
    }

    /// What a connection proved itself to be (`auth`): decides which events it is sent.
    pub fn set_client_role(&self, id: u64, role: &crate::auth::Role) {
        self.client_roles.lock().insert(id, role.clone());
    }

    /// Answers on `tx` once the one-shot run finishes (see `oneshot.rs`).
    fn agent_run(&self, tx: &ClientTx, id: &Value, params: &Value) -> Result<()> {
        let kind = params.get("kind").and_then(Value::as_str).unwrap_or("claude").to_string();
        let prompt = param(params, "prompt")?.as_str().unwrap_or_default().to_string();
        let cwd = params.get("cwd").and_then(Value::as_str).unwrap_or(".").to_string();
        let timeout = Duration::from_secs(params.get("timeout_s").and_then(Value::as_u64).unwrap_or(180).clamp(5, 900));
        let env: BTreeMap<String, String> = params.get("env").cloned().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        let (tx, id) = (tx.clone(), id.clone());
        std::thread::Builder::new().name("kelpie-oneshot".into()).spawn(move || {
            let reply = match crate::oneshot::run(&kind, &prompt, &cwd, &env, timeout) {
                Ok(text) => json!({"id": id, "result": {"text": text}}),
                Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
            };
            let _ = tx.send(json_out(&reply));
        })?;
        Ok(())
    }

    /// Whether this connection proved it is the Kelpie app (`auth`).
    fn is_verified_app(&self, client: u64) -> bool {
        self.client_roles.lock().get(&client) == Some(&crate::auth::Role::App)
    }

    /// Runs `then` once the person passed the OS verification, and answers request `id` on `tx`. The prompt runs on its own thread,
    /// so the caller's other requests keep flowing meanwhile. Nothing is shown to a caller that is not the verified app, and
    /// `then` runs only after the OS said yes; what the prompt says is the daemon's, in the language `lang` names. A verification
    /// that fails leaves a line in the audit log; whatever happens, even a panic, the request is answered and the screen is free.
    fn after_verifying(self: &Arc<Self>, client: u64, tx: &ClientTx, id: &Value, params: &Value, prompt: crate::user_presence::Prompt, then: impl FnOnce(&Arc<Daemon>) -> Result<Value> + Send + 'static) -> Result<()> {
        if !self.is_verified_app(client) {
            bail!("this needs the Kelpie app: phone access is decided in Kelpie → Settings → Mobile");
        }
        let turn = self.presence.begin().map_err(|e| anyhow!(e))?;
        let window = params.get("window").and_then(Value::as_i64);
        let lang = crate::user_presence::Lang::from_code(params.get("lang").and_then(Value::as_str));
        let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
        std::thread::Builder::new().name("kelpie-verify".into()).spawn(move || {
            use crate::user_presence::Lang;
            let verified = me.presence.verify(window, &prompt.text(lang));
            // Noted before the turn is given up: nobody can ask in the gap after the refusal that stops the prompts.
            match &verified {
                Ok(()) => me.presence.passed(),
                Err(why) => {
                    me.mobile.audit("-", "verify_failed", &format!("{} {}", prompt.text(Lang::En), why.message));
                    if me.presence.refused(why) {
                        me.mobile.audit("-", "verify_paused", "too many refused or unanswered verifications: no new prompts for a while");
                    }
                }
            }
            drop(turn);
            let done = verified.map_err(|e| anyhow!(e.message)).and_then(|()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| then(&me))).unwrap_or_else(|_| Err(anyhow!("that could not be finished: an internal error"))));
            let reply = match done {
                Ok(v) => json!({"id": id, "result": v}),
                Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
            };
            let _ = tx.send(json_out(&reply));
        })?;
        Ok(())
    }

    /// Sets what a device may do and tells everyone: its waiting messages go when it may no longer write.
    fn apply_permission(&self, device: &str, permission: crate::mobile::Permission) -> Result<()> {
        let event = self.mobile.set_permission(device, permission)?;
        if permission < crate::mobile::Permission::Write {
            self.drop_device_queues(device, "revoked");
        }
        self.broadcast("mobile.device_changed", event.json());
        self.broadcast("mobile.updated", json!({}));
        Ok(())
    }

    /// Holds the wake request while the mode asks for it (called from the ticker).
    fn update_awake(&self) {
        let want = match *self.awake_mode.lock() {
            awake::Mode::Off => false,
            awake::Mode::Always => true,
            awake::Mode::Agents => self.sessions.read().values().any(|e| {
                let info = e.info();
                info.status == Status::Working && info.spec.kind != "shell"
            }),
        };
        self.awake.set(want);
    }

    pub fn register_client(&self, id: u64, tx: ClientTx) {
        self.clients.lock().insert(id, tx);
    }

    pub fn unregister_client(&self, id: u64) {
        // The app's requests in flight are answered now, and the phones that held its panes or its screen let go of them (the read loop did, unless this
        // connection never had one).
        self.provider_gone(id);
        self.clients.lock().remove(&id);
        self.client_roles.lock().remove(&id);
        self.auto_rt.drop_client(id);
        self.notifier.drop_client(id);
        for entry in self.sessions.read().values() {
            entry.detach(id);
            // A window that is gone cannot build what it queued.
            if let Entry::Chat(c) = entry {
                c.client_gone(id);
            }
        }
    }

    /// `provider.register` (the verified app only, `auth::APP_ONLY`; taken on the connection's read loop, which knows its peer's process): it provides
    /// browser panes to phones that take one over. The same app process on a new connection takes over from its old one, whose holds end. Anything else
    /// that asks while one provides is refused, the audit log has it and the desktop hears of it.
    pub fn provider_register(&self, client: u64, role: &crate::auth::Role, pid: Option<u32>, params: &Value, tx: &ClientTx) -> Result<Value> {
        let kind = param(params, "kind")?.as_str().unwrap_or_default();
        match self.providers.register(client, role, kind, pid, tx)? {
            crate::provider::Registration::Registered => Ok(json!({"registered": true})),
            crate::provider::Registration::Replaced(old) => {
                // The old connection is on its way out: what it served of this kind ends.
                if kind == "screen" {
                    self.screen.provider_gone(self, old);
                } else {
                    self.takeover.provider_gone(self, old);
                }
                Ok(json!({"registered": true}))
            }
            crate::provider::Registration::Taken => {
                self.mobile.audit("-", "provider_refused", kind);
                self.broadcast("provider.refused", json!({"kind": kind}));
                bail!("another connection already provides {kind}")
            }
        }
    }

    /// `client` stops being the app (its connection ended, or it said it is something else): what it provided is free, and the phones that held its
    /// panes let go of them.
    pub fn provider_gone(&self, client: u64) {
        if !self.providers.client_gone(client).is_empty() {
            self.takeover.provider_gone(self, client);
            self.screen.provider_gone(self, client);
        }
    }

    pub fn broadcast(&self, event: &str, params: Value) {
        self.broadcast_event(event, params, None);
    }

    fn broadcast_event(&self, event: &str, params: Value, closed_session: Option<(&str, bool)>) {
        use crate::auth::EventVisibility;
        // Resolve session policy before locking clients, just as notes_changed does.
        // Callers must release session-map guards before publishing an event.
        let told: Vec<_> = self
            .client_roles
            .lock()
            .clone()
            .into_iter()
            .filter_map(|(id, role)| {
                let visibility = crate::auth::event_visibility(self, &role, event, &params, closed_session);
                (!matches!(visibility, EventVisibility::Hidden)).then_some((id, visibility))
            })
            .collect();
        let mut full = None;
        let mut redacted = None;
        let clients = self.clients.lock();
        for (id, visibility) in told {
            let Some(tx) = clients.get(&id) else { continue };
            let msg = match visibility {
                EventVisibility::Full => full.get_or_insert_with(|| json_out(&json!({"event": event, "params": &params}))),
                EventVisibility::WithoutEnv => redacted.get_or_insert_with(|| {
                    let mut safe = params.clone();
                    if let Some(object) = safe.as_object_mut() {
                        object.remove("env");
                    }
                    json_out(&json!({"event": event, "params": safe}))
                }),
                EventVisibility::Hidden => unreachable!(),
            };
            let _ = tx.send(crate::session::Outgoing { data: msg.data.clone(), credit: None });
        }
    }

    /// Adds a session that has no process, for tests of what talks to sessions.
    #[cfg(test)]
    pub(crate) fn insert_for_test(&self, entry: Entry) {
        let handle = match &entry {
            Entry::Term(s) => s.handle,
            Entry::Chat(c) => c.handle,
        };
        self.sessions.write().insert(handle, entry);
    }

    /// Takes a session away, as closing it does.
    #[cfg(test)]
    pub(crate) fn remove_for_test(&self, handle: u32) {
        self.sessions.write().remove(&handle);
    }

    /// Drops the chat messages a phone has waiting (it was revoked, or may no longer write).
    pub fn drop_device_queues(&self, device: &str, reason: &'static str) {
        let chats: Vec<Arc<ChatSession>> = self.sessions.read().values().filter_map(|e| if let Entry::Chat(c) = e { Some(c.clone()) } else { None }).collect();
        for c in chats {
            c.drop_device(device, reason);
        }
    }

    pub fn entry(&self, handle: u32) -> Result<Entry> {
        self.sessions.read().get(&handle).cloned().ok_or_else(|| anyhow!("no session {handle}"))
    }

    /// Whether `id` is a live or remembered side-question session (for auth filtering).
    pub(crate) fn session_is_side(&self, id: &str) -> bool {
        self.by_id(id).is_some_and(|e| e.spec().side)
    }

    pub fn by_id(&self, id: &str) -> Option<Entry> {
        self.sessions.read().values().find(|e| e.spec().id == id).cloned()
    }

    /// For `auth`: whether session `id` is restricted and its folder; `None` if it is gone.
    pub fn session_policy(&self, id: &str) -> Option<(bool, String)> {
        self.by_id(id).map(|e| {
            let spec = e.spec();
            (spec.restricted, spec.cwd)
        })
    }

    pub fn session_id_of(&self, handle: u32) -> Option<String> {
        self.sessions.read().get(&handle).map(|e| e.spec().id)
    }

    pub fn agents_control_others(&self) -> bool {
        self.agents_control_others.load(Ordering::Relaxed)
    }

    /// Restores sessions recorded by a previous daemon run as exited-but-restartable entries
    /// whose screens show the last persisted snapshot. Sessions that were running are flagged
    /// `interrupted`: the app resumes them (agents into the same conversation) when shown, at
    /// once, or on request (`resumeSessions` setting). Chat sessions come back without a
    /// process; the app starts a chat front-end resuming the conversation in the same pane.
    pub fn restore(&self) {
        // Plugin agents first: restored sessions may be theirs.
        if let Ok(Some(defs)) = crate::persist::load_state::<Vec<agents::AgentDef>>(&self.data_dir.join("custom-agents.json")) {
            if let Err(e) = agents::set_custom(&defs) {
                tracing::warn!("plugin agents: {e:#}");
            }
        }
        for saved in self.store.load_sessions() {
            // Side questions are temporary: a daemon restart never brings one back.
            if saved.spec.side {
                continue;
            }
            let handle = self.next_handle.fetch_add(1, Ordering::Relaxed);
            if saved.chat {
                let chat = ChatSession::new(handle, SessionSpec { switching: false, ..saved.spec.clone() });
                if saved.alive {
                    chat.mark_interrupted(saved.last_activity);
                }
                self.notifier.seed(&chat.info());
                self.sessions.write().insert(handle, Entry::Chat(chat));
                continue;
            }
            let session = Session::new(handle, SessionSpec { switching: false, ..saved.spec.clone() }, saved.cols, saved.rows);
            if let Some(snapshot) = self.store.load_snapshot(&saved.spec.id) {
                session.ingest(&snapshot);
                if saved.alive {
                    session.ingest(b"\r\n\x1b[0;2m[stopped when Kelpie's session daemon stopped]\x1b[0m\r\n");
                }
            }
            session.set_last_activity(saved.last_activity);
            if saved.alive {
                session.mark_interrupted(saved.last_activity);
            }
            self.notifier.seed(&session.info());
            self.sessions.write().insert(handle, Entry::Term(session));
        }
        self.settle_host_tasks();
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        self.sessions.read().values().map(Entry::info).collect()
    }

    fn saved_sessions(&self) -> Vec<SavedSession> {
        self.sessions
            .read()
            .values()
            .map(|e| {
                let info = e.info();
                SavedSession {
                    spec: info.spec,
                    title: info.title,
                    cols: info.cols,
                    rows: info.rows,
                    chat: info.chat,
                    last_activity: info.last_activity,
                    alive: info.alive || info.interrupted,
                }
            })
            .collect()
    }

    /// Persists metadata (when dirty) and screen snapshots (when changed or `force`).
    pub fn persist(&self, force: bool) {
        // What the resource monitor learned is written on the way out as well (it saves on its own every 30 s).
        if force {
            self.resources.save();
            self.usage.save(now_millis());
        }
        let _one_at_a_time = self.persisting.lock();
        if force || self.meta_dirty.swap(false, Ordering::Relaxed) {
            if let Err(e) = self.store.save_sessions(&self.saved_sessions()) {
                tracing::warn!("save sessions: {e:#}");
            }
        }
        let terms: Vec<Arc<Session>> = self
            .sessions
            .read()
            .values()
            .filter_map(|e| if let Entry::Term(s) = e { Some(s.clone()) } else { None })
            .collect();
        for s in terms {
            if let Some(snapshot) = s.snapshot_if_changed(force) {
                let id = s.spec.lock().id.clone();
                if let Err(e) = self.store.save_snapshot(&id, &snapshot) {
                    tracing::warn!("save snapshot {id}: {e:#}");
                }
            }
        }
    }

    /// Status changes are coalesced here (250 ms) instead of being pushed per output chunk,
    /// so 20 busy agents cost the UI at most a few small events per second.
    pub async fn ticker(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        let mut last_persist = Instant::now();
        let mut last_schedule = Instant::now();
        let mut last_alive: HashMap<u32, bool> = HashMap::new();
        let mut last_status: HashMap<u32, Status> = HashMap::new();
        let mut last_boundary: HashMap<u32, Instant> = HashMap::new();
        let mut last_run_tick = Instant::now();
        let mut last_mail_tick = Instant::now();
        loop {
            interval.tick().await;
            let now = Instant::now();
            if now.duration_since(last_run_tick) >= Duration::from_secs(1) {
                last_run_tick = now;
                self.run_tick();
                self.board_tick();
                self.priority_sweep();
                // A phone's request for the computer's button that ended unanswered leaves the desktop's notice.
                if self.mobile.lock_sweep() {
                    self.broadcast("mobile.lock_ask", json!({"change": "expired"}));
                    self.broadcast("mobile.updated", json!({}));
                }
            }
            // Mail between sessions: one look a second, and nothing but a lock when nobody has any.
            if now.duration_since(last_mail_tick) >= Duration::from_secs(1) {
                last_mail_tick = now;
                self.deliver_mail();
                self.close_ended_sides();
                self.sub_quiet_check(now);
                self.flush_handovers();
            }
            for item in self.scheduled.take_due(now_millis()) {
                self.fire_scheduled(item);
            }
            if now.duration_since(last_schedule) >= Duration::from_secs(10) {
                last_schedule = now;
                self.update_awake();
                // A phone-access change that could not be saved is tried again, while the server may be off.
                if self.mobile.save_pending() && self.mobile.claim_retry() {
                    let me = self.clone();
                    tokio::task::spawn_blocking(move || {
                        let saved = me.mobile.retry_save();
                        me.mobile.retry_ended();
                        if saved {
                            me.broadcast("mobile.updated", json!({}));
                        }
                    });
                }
                if self.presence.newly_stuck() {
                    self.mobile.audit("-", "verify_stuck", "a verification prompt has been up for over 10 minutes; no new one can be asked until it ends");
                }
                // Each on its own thread: a run that takes a while never holds up the ticker.
                self.run_due_automations();
                self.poll_commits(false);
                self.announce_automation_problem();
            }
            let entries: Vec<Entry> = self.sessions.read().values().cloned().collect();
            let prioritize = self.prioritize.load(Ordering::Relaxed);
            let priorities: Vec<_> = entries
                .iter()
                .filter_map(|e| match e {
                    Entry::Term(s) => s.priority(prioritize),
                    Entry::Chat(c) => c.priority(prioritize),
                })
                .collect();
            // Process snapshots and per-process calls block: keep them off the async workers.
            if !priorities.is_empty() {
                tokio::task::spawn_blocking(move || {
                    for (tree, p) in priorities {
                        tree.set_priority(p);
                    }
                });
            }
            for entry in entries {
                let mut changed = match &entry {
                    Entry::Term(s) => s.tick(now),
                    Entry::Chat(c) => c.tick(now),
                };
                match &entry {
                    Entry::Term(s) => self.term_limit(s),
                    Entry::Chat(c) => self.chat_limit(c),
                }
                // Keep Devin's exact `<slug>.lock` session id synced while running and right on crash exit
                // so the very first exit `session.updated` event already carries `agent_session_id`.
                if let Entry::Term(s) = &entry {
                    let exited_now = changed.as_ref().is_some_and(|i| !i.alive && last_alive.get(&i.handle) == Some(&true));
                    let periodic_check = changed.is_none() && s.is_alive() && now.duration_since(last_schedule) < Duration::from_millis(260);
                    if (exited_now || periodic_check) && self.sync_devin_session_id(s, false) {
                        changed = Some(s.info());
                    }
                }
                if let Some(info) = changed {
                    // Started or stopped: `sessions.json` records which sessions were running,
                    // so a later restart resumes only those (see `restore`).
                    if last_alive.insert(info.handle, info.alive) != Some(info.alive) {
                        self.meta_dirty.store(true, Ordering::Relaxed);
                    }
                    if let Ok(v) = serde_json::to_value(&info) {
                        self.broadcast("session.updated", v);
                    }
                    self.observe(&info, now);
                    // A turn ended (also for agents without hooks): the app reads the usage.
                    let prev = if info.alive { last_status.insert(info.handle, info.status) } else { last_status.remove(&info.handle) };
                    if info.status == Status::Working && prev != Some(Status::Working) {
                        self.checkpoints.work_started(&info.spec.id, now_millis());
                        let (hooks, input) = match &entry {
                            Entry::Term(s) => (s.hooks_seen(), s.last_input()),
                            Entry::Chat(_) => (false, None),
                        };
                        let typed = input.is_some_and(|i| last_boundary.get(&info.handle).is_none_or(|b| i > *b));
                        let (me, info) = (self.clone(), info.clone());
                        tokio::task::spawn_blocking(move || me.checkpoint_turn_start(&info, hooks, typed));
                    }
                    if matches!(prev, Some(Status::Working | Status::Waiting)) && matches!(info.status, Status::Idle | Status::Exited) {
                        let (hooks, input) = match &entry {
                            Entry::Term(s) => (s.hooks_seen(), s.last_input()),
                            Entry::Chat(_) => (false, None),
                        };
                        let boundary = last_boundary.insert(info.handle, now);
                        let typed = input.is_some_and(|i| boundary.is_none_or(|b| i > b));
                        self.priority_turn_ended(&info.spec.id);
                        self.gate_release(&info.spec.id, None);
                        self.usage_turn_ended(&info);
                        // Taken here, not in the blocking task: the next turn may start before it runs.
                        let started = self.checkpoints.take_work_start(&info.spec.id, now_millis());
                        // Looking for the repository touches the disk: not on the ticker.
                        let (me, info) = (self.clone(), info.clone());
                        // Automations see the turn end first, in case it was their own session's.
                        {
                            let me = me.clone();
                            let info = info.clone();
                            tokio::task::spawn_blocking(move || me.automation_turn_ended(&info));
                        }
                        tokio::task::spawn_blocking(move || me.checkpoint_turn_end(&info, hooks, typed, started));
                    }
                    if (matches!(prev, Some(Status::Working | Status::Waiting)) && matches!(info.status, Status::Idle | Status::Exited)) || !info.alive {
                        self.deliver_to_review(&info.spec.id);
                    }
                    if prev == Some(Status::Working) && matches!(info.status, Status::Idle | Status::Waiting) && !info.chat {
                        self.broadcast("session.turn", turn_event(&info.spec.id, "turn_end", &Value::Null, info.spec.agent_session_id.as_deref()));
                    }
                    if info.spec.parent.is_some() && !info.spec.side {
                        self.sub_status_changed(&entry, &info, now);
                    }
                }
            }
            // Not awaited: every file is flushed to the disk, which a busy disk makes slow, and the ticker never waits on it.
            // A round that finds a save under way is left to the next tick.
            if (now.duration_since(last_persist) > Duration::from_secs(30) || self.meta_dirty.load(Ordering::Relaxed)) && !self.persisting.is_locked() {
                let me = self.clone();
                let full = now.duration_since(last_persist) > Duration::from_secs(30);
                if full {
                    last_persist = now;
                }
                tokio::task::spawn_blocking(move || {
                    if full {
                        me.persist(false)
                    } else if me.meta_dirty.load(Ordering::Relaxed) {
                        let _one_at_a_time = me.persisting.lock();
                        if me.meta_dirty.swap(false, Ordering::Relaxed) {
                            let _ = me.store.save_sessions(&me.saved_sessions());
                        }
                    }
                });
            }
        }
    }

    /// Handles one JSON-RPC style request. Returns `None` when the method already replied
    /// (attach replies inline to preserve ordering with the output stream).
    pub fn dispatch(self: &Arc<Self>, client: u64, tx: &ClientTx, id: &Value, method: &str, params: Value) -> Result<Option<Value>> {
        Ok(Some(match method {
            "daemon.info" => json!({
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": kelpie_proto::PROTOCOL_VERSION,
                "api": kelpie_proto::API_LEVEL,
                "security": kelpie_proto::DAEMON_SECURITY_LEVEL,
                "pid": std::process::id(),
                "test_user_presence": crate::user_presence::test_seam(),
                // Where it runs from: a copy outside the install folder survives updates.
                "exe": self.exe,
                "data_dir": self.data_dir,
                "endpoint": kelpie_proto::endpoint().display(),
                "sessions": self.sessions.read().len(),
                // Looks at running processes made so far: only the app's requests make one.
                "process_scans": self.procs.scans(),
                // Samples of the machine and the sessions' resources (always on, `resources.rs`).
                "resource_samples": self.resources.samples(),
                // File transfers running now: an update waits for them.
                "transfers": self.files.queue.active_count(),
            }),
            "daemon.policy" => self.policy_json(),
            "daemon.set_policy" => {
                // The sub-session and browser settings are checked before anything is applied: a bad value changes nothing.
                let sub = self.requested_sub_policy(&params)?;
                let browser = crate::browser_agent::Policy::requested(&params, &self.browser.policy.read())?;
                let window = crate::window_agent::Policy::requested(&params, &self.window.policy.read())?;
                if let Some(on) = params.get("agents_control_others").and_then(Value::as_bool) {
                    self.agents_control_others.store(on, Ordering::Relaxed);
                }
                if let Some(on) = params.get("auto_continue").and_then(Value::as_bool) {
                    // Turned off: what Kelpie set by itself goes too; a timer the person set stays.
                    if self.auto_continue.swap(on, Ordering::Relaxed) && !on {
                        for sid in self.scheduled.cancel_auto() {
                            self.broadcast("scheduled.updated", json!({"session": sid, "at": null, "result": "cancelled", "reason": "user"}));
                        }
                    }
                }
                if let Some(sub) = sub {
                    *self.subs.policy.write() = sub;
                }
                if let Some(browser) = browser {
                    *self.browser.policy.write() = browser;
                }
                if let Some(window) = window {
                    *self.window.policy.write() = window;
                }
                self.persist_policy();
                self.policy_json()
            }
            "sub.spawn" => return self.sub_spawn(tx, id, &params),
            "sub.mail_wait" => return self.sub_mail_wait(client, tx, id, &params),
            m if m.starts_with("sub.") => self.sub_rpc(m, &params)?,
            "page.open" => self.page_open(&params)?,
            "browser.call" => return self.browser_call(tx, id, &params),
            "browser.policy" => self.browser_policy(),
            "browser.audit" => {
                self.browser_audit(tx, id, &params);
                return Ok(None);
            }
            "window.call" => return self.window_call(tx, id, &params),
            "window.policy" => self.window_policy(),
            "window.audit" => {
                self.window_audit(tx, id, &params);
                return Ok(None);
            }
            "daemon.set_theme" => {
                let light = params.get("theme").and_then(Value::as_str) == Some("light");
                match params.get("palette").filter(|p| p.is_object()) {
                    Some(palette) => crate::vt::set_palette(light, palette),
                    None => crate::vt::set_light_theme(light),
                }
                json!({})
            }
            "daemon.set_priority" => {
                let enabled = params.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                self.prioritize.store(enabled, Ordering::Relaxed);
                crate::proc_tree::set_daemon_priority(enabled);
                json!({"enabled": enabled})
            }
            "daemon.set_awake" => {
                *self.awake_mode.lock() = awake::Mode::parse(params.get("mode").and_then(Value::as_str).unwrap_or("off"));
                self.update_awake();
                json!({"held": self.awake.held()})
            }
            // The window tells which sessions it shows (API 12): what a focused window shows is not
            // raised as an event, for the desktop and the phone alike.
            "ui.focus" => {
                let focused = params.get("focused").and_then(Value::as_bool).unwrap_or(false);
                let visible = params.get("visible").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
                self.notifier.set_ui(client, focused, visible, params.get("active_at").and_then(Value::as_u64));
                json!(true)
            }
            m if m.starts_with("notify.") => return self.notify_rpc(client, tx, id, m, params),
            "agent.presets" => {
                let installed = agents::installed_presets();
                let outcomes = self.subs.stats.by_agent();
                json!(agents::all_presets()
                    .into_iter()
                    .map(|p| json!({
                        "id": p.id,
                        "label": p.label,
                        "bin": p.bin,
                        "yolo": p.yolo,
                        "resume_latest": !p.resume_latest.is_empty(),
                        "acp": p.acp,
                        "fork": p.fork,
                        "read_only": p.read_only,
                        "installed": installed.contains(&p.id),
                        // How this agent fared as a sub-session (null before any finished): routing hints.
                        "outcomes": outcomes.iter().find(|s| s.agent == p.id),
                    }))
                    .collect::<Vec<_>>())
            }
            "agent.run" => {
                self.agent_run(tx, id, &params)?;
                return Ok(None);
            }
            "agent.set_custom" => {
                let defs: Vec<agents::AgentDef> = serde_json::from_value(params.get("agents").cloned().unwrap_or_else(|| json!([]))).context("agents")?;
                agents::set_custom(&defs)?;
                // Kept for the next start: restored sessions of plugin agents must still resume.
                crate::persist::save_state(&self.data_dir.join("custom-agents.json"), &serde_json::to_vec_pretty(&defs)?)?;
                json!(true)
            }

            m if m.starts_with("mobile.") => return self.mobile_rpc(client, tx, id, m, params),
            "meta.list" => serde_json::to_value(&self.workspace_meta.lock().map)?,
            "meta.get" => {
                let path = param(&params, "path")?.as_str().unwrap_or_default();
                match self.workspace_meta.lock().find(path) {
                    Some((key, m)) => json!({"path": key, "comment": m.comment, "status": m.status, "updated_at": m.updated_at}),
                    None => Value::Null,
                }
            }
            "meta.set" => {
                let path = param(&params, "path")?.as_str().unwrap_or_default();
                let opt = |k: &str| params.get(k).map(|v| v.as_str().unwrap_or(""));
                self.set_meta(path, opt("comment"), opt("status"))?
            }
            m if m.starts_with("automation.") => self.automation_rpc(client, m, params)?,
            m if m.starts_with("run.") => {
                // A run a program in a session creates is that session's, and its tasks are its sub-sessions.
                let session_caller = match self.client_roles.lock().get(&client) {
                    Some(crate::auth::Role::Session(caller)) if m == "run.create" => Some(caller.clone()),
                    _ => None,
                };
                // The user taking over a retry of a run whose session is gone: the run is theirs from then on.
                if m == "run.retry" && !matches!(self.client_roles.lock().get(&client), Some(crate::auth::Role::Session(_))) {
                    self.adopt_orphaned_run(&params);
                }
                let out = match session_caller {
                    Some(caller) => self.run_create_from_session(&caller, &params)?,
                    None => self.run_rpc(m, &params)?,
                };
                // What lets a task start (a new run, an approval, a retry, a task that ended) does not wait for the next tick.
                if matches!(m, "run.create" | "run.approve" | "run.retry" | "run.task_done" | "run.task_skip") && tokio::runtime::Handle::try_current().is_ok() {
                    self.run_tick();
                }
                out
            }
            m if m.starts_with("task.") => self.task_rpc(m, &params)?,
            m if m.starts_with("note.") => self.note_rpc(m, &params)?,
            m if m.starts_with("owed.") => self.owed_rpc(m, &params)?,
            m if m.starts_with("pr.") => return self.pr_rpc(tx, id, m, params),
            m if m.starts_with("process.") => return self.process_rpc(tx, id, m, params),
            m if m.starts_with("resources.") => self.resource_rpc(m, &params)?,
            m if m.starts_with("usage.") => self.usage_rpc(m, &params)?,
            "gate.holds" | "gate.run_now" => self.gate_user_rpc(method, &params)?,
            m if m.starts_with("policy.resources.") || m == "policy.roster" || m == "session.priority.set" => self.priority_rpc(m, &params)?,
            // Undo, its preview and drop wait for the repository's snapshots and run git: they
            // answer from their own thread so this client's other requests are not held up.
            m @ ("checkpoint.undo_plan" | "checkpoint.undo" | "checkpoint.drop") => {
                let (me, tx, id, method) = (self.clone(), tx.clone(), id.clone(), m.to_string());
                std::thread::Builder::new().name("kelpie-checkpoint-rpc".into()).spawn(move || {
                    let reply = match me.checkpoint_rpc(&method, &params) {
                        Ok(v) => json!({"id": id, "result": v}),
                        Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
                    };
                    let _ = tx.send(json_out(&reply));
                })?;
                return Ok(None);
            }
            m if m.starts_with("checkpoint.") => self.checkpoint_rpc(m, &params)?,
            // What a session's commands took is free again (an agent's after-tool hook, where no call id is given).
            "gate.release" => {
                let sid = params.get("session_id").and_then(Value::as_str).unwrap_or_default();
                self.gate_release(sid, params.get("call").and_then(Value::as_str));
                json!({})
            }
            // A held command waits here for room (up to 90 s): answered from a thread of its own.
            "gate.acquire" => {
                let (me, tx, id) = (self.clone(), tx.clone(), id.clone());
                std::thread::Builder::new().name("kelpie-gate".into()).spawn(move || {
                    // A hook that went (killed, timed out) is not waited for, and its command takes no share.
                    let gone = || tx.is_closed();
                    let reply = match me.gate_acquire(&params, &gone) {
                        Ok(v) => json!({"id": id, "result": v}),
                        Err(e) => json!({"id": id, "error": {"message": format!("{e:#}")}}),
                    };
                    let _ = tx.send(json_out(&reply));
                })?;
                return Ok(None);
            }
            // Files answer when ssh and the host do: from their own task, so this client's other requests go on.
            m if m.starts_with("sftp.") || m.starts_with("local.") || m.starts_with("xfer.") => {
                let (files, tx, id, method) = (self.files.clone(), tx.clone(), id.clone(), m.to_string());
                tokio::runtime::Handle::try_current()?.spawn(async move {
                    let reply = rpc_answer(&id, files.rpc(&method, params).await);
                    let _ = tx.send(json_out(&reply));
                });
                return Ok(None);
            }
            "daemon.shutdown" => {
                // A hand-over to a newer daemon: only when nothing runs any more (checked here,
                // not from a session list the app read a moment ago).
                let if_idle = params.get("if_idle").and_then(Value::as_bool) == Some(true);
                if if_idle && self.sessions.read().values().any(|e| e.info().alive) {
                    return Ok(Some(json!(false)));
                }
                // File transfers hold a hand-over until they finish; the person may still switch anyway (they then
                // load as interrupted, with Resume, on the next daemon).
                let transfers = self.files.queue.active_count();
                if transfers > 0 && (if_idle || params.get("if_no_transfers").and_then(Value::as_bool) == Some(true)) {
                    return Ok(Some(json!({ "waiting_for_transfers": transfers })));
                }
                if params.get("kill_sessions").and_then(Value::as_bool).unwrap_or(false) {
                    for e in self.sessions.read().values() {
                        e.kill();
                    }
                    // Unix kills escalate to SIGKILL after 1.5 s; stay alive until then.
                    std::thread::sleep(std::time::Duration::from_millis(1700));
                }
                self.shutdown.notify_one();
                json!(true)
            }
            m if m.starts_with("session.") => return self.session_rpc(client, tx, id, m, params),
            // The turn queue (`chat.rs`): the desktop's messages go through it with a phone's.
            m @ ("chat.send" | "chat.write_turn" | "chat.queue_op") => {
                let Entry::Chat(c) = self.entry(handle_of(&params)?)? else { bail!("{m} is for chat sessions") };
                c.queue_rpc(client, m, &params)?
            }
            "chat.close_stdin" => {
                if let Entry::Chat(c) = self.entry(handle_of(&params)?)? {
                    c.close_stdin();
                }
                json!(true)
            }
            "hook.report" => {
                self.hook(&params)?;
                json!(true)
            }
            other => bail!("unknown method {other}"),
        }))
    }
}

/// A session's name, or its kind and the start of its id.
fn label_of(spec: &SessionSpec) -> String {
    spec.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| format!("{} {}", spec.kind, spec.id.chars().take(6).collect::<String>()))
}

const POLICY_FILE: &str = "policy.json";

/// What `policy.json` holds. A file from before sub-sessions has only the first key.
struct Policy {
    /// Programs in a session may script other sessions (on unless the user turned it off).
    agents_control_others: bool,
    /// Continue a session the usage limit stopped once it lifts (on unless the user turned it off).
    auto_continue: bool,
    sub: crate::subs::SubPolicy,
    /// Agents using browser panes (off unless the user turned it on).
    browser: crate::browser_agent::Policy,
    /// Agents using the windows of programs they started (off unless the user turned it on).
    window: crate::window_agent::Policy,
}

/// `policy.json` as a JSON object; anything else is damaged (its previous version is used instead).
fn policy_object(bytes: &[u8]) -> Result<Value, String> {
    match serde_json::from_slice::<Value>(bytes) {
        Ok(v) if v.is_object() => Ok(v),
        Ok(_) => Err("not a JSON object".into()),
        Err(e) => Err(e.to_string()),
    }
}

fn load_policy(data_dir: &std::path::Path) -> Policy {
    let file = crate::persist::load_state_from(&data_dir.join(POLICY_FILE), policy_object, true).ok().flatten().map(|l| l.value);
    let get = |key: &str| file.as_ref().and_then(|v| v.get(key));
    Policy {
        agents_control_others: get("agents_control_others").and_then(Value::as_bool).unwrap_or(true),
        auto_continue: get("auto_continue").and_then(Value::as_bool).unwrap_or(true),
        sub: crate::subs::SubPolicy {
            heartbeat_minutes: get("sub_heartbeat").and_then(Value::as_u64).unwrap_or(10) as u32,
            mode: get("sub_sessions").and_then(Value::as_str).and_then(crate::subs::Mode::parse).unwrap_or_default(),
            max: get("sub_max").and_then(Value::as_u64).map_or(0, |n| n.min(u64::from(crate::subs::MAX_SUB_CAP)) as u32),
            board_parallel: get("board_parallel").and_then(Value::as_u64).map_or(3, |n| n.clamp(1, 10) as u32),
            hint_min_tasks: get("hint_min_tasks").and_then(Value::as_u64).map_or(10, |n| n.clamp(1, 100) as u32),
        },
        browser: crate::browser_agent::Policy::from_file(file.as_ref()),
        window: crate::window_agent::Policy::from_file(file.as_ref()),
    }
}

/// Writes our keys into the file and leaves any other it holds alone (a newer Kelpie's, for one).
fn save_policy(data_dir: &std::path::Path, policy: &Policy) {
    let path = data_dir.join(POLICY_FILE);
    // A damaged file comes back from its previous version. One that cannot be read as settings, with
    // no usable previous version, is kept beside the new one, not written over.
    let parsed = match crate::persist::load_state_from(&path, policy_object, true) {
        Ok(found) => found.map(|l| l.value),
        Err(LoadError::Damaged(_)) => {
            if let Err(e) = std::fs::read(&path).and_then(|bytes| kelpie_proto::durable::write(&data_dir.join(format!("{POLICY_FILE}.unreadable")), &bytes)) {
                tracing::warn!("keep the unreadable {POLICY_FILE}: {e}");
            }
            None
        }
        Err(LoadError::Io(_)) => None,
    };
    let mut file = parsed.unwrap_or_else(|| json!({}));
    file["agents_control_others"] = json!(policy.agents_control_others);
    file["auto_continue"] = json!(policy.auto_continue);
    file["sub_sessions"] = json!(policy.sub.mode.as_str());
    file["sub_max"] = json!(policy.sub.max);
    file["sub_heartbeat"] = json!(policy.sub.heartbeat_minutes);
    file["board_parallel"] = json!(policy.sub.board_parallel);
    file["hint_min_tasks"] = json!(policy.sub.hint_min_tasks);
    policy.browser.write_into(&mut file);
    policy.window.write_into(&mut file);
    if let Err(e) = crate::persist::save_state(&path, file.to_string().as_bytes()) {
        tracing::warn!("save {POLICY_FILE}: {e:#}");
    }
}

#[cfg(test)]
mod tests;
