//! `gate.acquire`: a session's agent asks, from its own pre-tool hook, before a shell command runs (rules in `gate.rs`).
//!
//! The answer is `{decision: run}`, `{decision: rewrite, command, note}` or `{decision: run, note}` after a wait. A heavy
//! command that may not run yet is held here, looked at again every two seconds, for 90 s at most and never more than half
//! the tool's own timeout; then it runs, with the least parallelism the gate may give it, and the note says so. A hold
//! ends at once when the hook that asked has gone. The commands let through are kept as running until the agent reports
//! their end (`PostToolUse`), its turn ends, the session goes, or the tool's own timeout has passed, so the next ask shares
//! the machine with them.
//!
//! Only a program in the session itself may ask, and only for itself (`auth` puts the caller's own id in `session_id`).
//! A session holds at most a few grants and a few holds at once. Turned off with `KELPIE_COMMAND_GATE=0`.

use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::time::Duration;

use super::*;
use crate::gate::{self, Ask, Machine, Running, Verdict};
use crate::resources::ledger::fingerprint;

/// The longest a command is held.
const HOLD_AT_MOST: Duration = Duration::from_secs(90);
/// How often a held command is looked at again.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// A started command's estimate counts as not yet in the memory reading for this long.
const PENDING_FOR: Duration = Duration::from_secs(30);
/// A grant whose end was never reported is dropped after the tool's own timeout and this much more (or, without a known
/// timeout, after ten minutes): a command stuck at a permission prompt, or denied, holds no share for ever.
const GRANT_MARGIN: Duration = Duration::from_secs(60);
const GRANT_DEFAULT: Duration = Duration::from_secs(600);
/// Grants and holds one session may have at once; past them a command runs as written.
const MAX_GRANTS_PER_SESSION: usize = 8;
const MAX_HOLDS: usize = 16;

/// Claude's permission modes in which a changed command is applied as the person's own rules allow it. Auto mode refuses a
/// call changed after its review, and dontAsk denies whatever an allow rule does not cover: no rewrite there.
const REWRITE_MODES: [&str; 3] = ["default", "acceptEdits", "bypassPermissions"];

pub(super) fn gate_enabled() -> bool {
    gate::enabled()
}

/// A command the gate holds now, as the person sees it (`gate.holds`), and whether they said to run it now (`gate.run_now`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Held {
    /// This acquire's own number, unique in the process.
    pub id: u64,
    pub session: String,
    pub call: String,
    /// What it is (`cargo build`), never the whole command line.
    pub command: String,
    pub why: String,
    /// When it began to wait (ms).
    pub since: u64,
    #[serde(skip)]
    pub run_now: bool,
}

/// The commands held now, by `session/call#id`: two hook calls of one tool call never overwrite each other.
pub(crate) static HELD: std::sync::LazyLock<parking_lot::Mutex<std::collections::BTreeMap<String, Held>>> = std::sync::LazyLock::new(Default::default);

/// A command the gate let through.
pub(super) struct Granted {
    pub running: Running,
    pub at: Instant,
    /// When it is dropped if its end is never reported.
    pub until: Instant,
}

/// Holds waiting now (each on a thread of its own).
static HOLDS: AtomicUsize = AtomicUsize::new(0);
/// The next acquire's number, unique in the process.
static NEXT_HOLD: AtomicU64 = AtomicU64::new(1);

impl Daemon {
    /// The machine as the gate sees it: cores, available memory, what is kept free, the disk. `pending_mb` is filled in
    /// under the gate's lock.
    fn gate_machine(&self, owners: &[String]) -> Machine {
        let snap = self.resources.snapshot(false, Some(""));
        let total = self.machine_total_mb(&snap);
        // The sessions are read before the policy is locked: the two locks are never held together.
        let alive: HashSet<String> = self.sessions.read().values().map(|e| e.spec().id).collect();
        let policy = self.priorities.lock();
        let mut reserved = 0.0;
        for (id, s) in &policy.file.sessions {
            if let Some(r) = s.reserve.filter(|_| alive.contains(id) && !owners.contains(id)) {
                reserved += r.ram_mb as f64;
            }
        }
        for (id, p) in &policy.file.projects {
            if let Some(r) = p.reserve.filter(|_| !owners.contains(id)) {
                reserved += r.ram_mb as f64;
            }
        }
        drop(policy);
        Machine {
            cores: snap["machine"]["cores"].as_u64().filter(|c| *c > 0).unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get() as u64)) as u32,
            avail_mb: snap["machine"]["mem_avail_mb"].as_f64(),
            floor_mb: crate::admission::floor_mb(total),
            reserved_others_mb: reserved,
            pending_mb: 0.0,
            disk_busy: matches!(snap["gauges"]["disk"].as_str(), Some("busy" | "saturated")),
        }
    }

    /// The answer for `gate.acquire {session_id, call, command, permission_mode?, timeout_ms?, rewrite?}`. Blocks while the
    /// command is held (called on a thread of its own); `gone` says the hook that asked is no longer waiting. `rewrite: false`
    /// (an agent whose hook can change a command only by approving it: Codex, Gemini, Devin, a chat's answer) only holds.
    pub(crate) fn gate_acquire(&self, params: &Value, gone: &dyn Fn() -> bool) -> Result<Value> {
        let session = params.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("gate.acquire is for a program in a session"))?.to_string();
        let call = params.get("call").and_then(Value::as_str).filter(|c| !c.is_empty() && c.len() <= 128).unwrap_or_default().to_string();
        let command = params.get("command").and_then(Value::as_str).unwrap_or_default().to_string();
        // Antigravity's hook is the one regular report its sessions make: the conversation id, the transcript and the
        // model come with the question, whatever the command and whether the gate is on or off. The first report wins:
        // a subagent's (invoke_subagent, /swarm) hooks fire inside the parent's session with the subagent's own
        // conversation id, and it must not take the session's resume target or ledger over (measured 1.5.x: the hook's
        // `conversationId` is the subagent's own, a brain folder of its own).
        if let Some(entry) = self.by_id(&session) {
            let spec_lock = match &entry {
                Entry::Term(s) => &s.spec,
                Entry::Chat(c) => &c.spec,
            };
            let mut dirty = false;
            if let Some(conv) = params.get("conversation_id").and_then(Value::as_str).filter(|c| !c.is_empty() && c.len() <= 200 && c.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) {
                let mut spec = spec_lock.lock();
                // Antigravity's own start and end of a turn (`root`) name the conversation on screen, also after `/clear`.
                let root = params.get("root").and_then(Value::as_bool) == Some(true) && spec.kind == "agy";
                if spec.agent_session_id.is_none() || (root && spec.agent_session_id.as_deref() != Some(conv)) {
                    spec.agent_session_id = Some(conv.to_string());
                    dirty = true;
                }
            }
            if let Some(model) = params.get("model").and_then(Value::as_str).filter(|m| !m.is_empty() && m.len() <= 100) {
                let mut spec = spec_lock.lock();
                if spec.model.is_none() {
                    spec.model = Some(model.to_string());
                    dirty = true;
                }
            }
            if dirty {
                self.meta_dirty.store(true, Ordering::Relaxed);
            }
            self.usage_hook(&session, params);
        }
        let run = || Ok(json!({"decision": "run"}));
        if !gate_enabled() || command.is_empty() || call.is_empty() {
            return run();
        }
        let Some(f) = fingerprint(&command) else { return run() };
        let profile = gate::profile(&f);
        if !profile.heavy {
            return run();
        }
        let Some(entry) = self.by_id(&session) else { return run() };
        let spec = entry.spec();
        let project = spec.project_id.clone().unwrap_or_else(|| spec.cwd.clone());
        let owners = vec![project.clone(), session.clone()];
        let learned = self.resources.learned(&project, &f);
        let mode_rewrites = params.get("permission_mode").and_then(Value::as_str).is_none_or(|m| REWRITE_MODES.contains(&m))
            && params.get("rewrite").and_then(Value::as_bool) != Some(false);
        // Whether this command can be given another parallelism at all, in its own words (see `gate::rewrite`).
        let rewritable = profile.knob.is_some_and(|k| gate::rewrite(&command, &f, k, 1).is_some());
        let tool_timeout = params.get("timeout_ms").and_then(Value::as_u64).map(Duration::from_millis);
        let limit = tool_timeout.map_or(HOLD_AT_MOST, |t| (t / 2).min(HOLD_AT_MOST));
        let lifetime = tool_timeout.unwrap_or(GRANT_DEFAULT) + GRANT_MARGIN;
        let id = NEXT_HOLD.fetch_add(1, Ordering::SeqCst);
        let own_key = format!("{session}/{call}#{id}");
        let began = Instant::now();
        let mut held_for: Option<String> = None;
        let mut holding = false;
        let result = loop {
            if gone() {
                break run();
            }
            let effective = self.effective_priority(&session);
            let (weight, critical, tier) = effective.as_ref().map_or((2.0, false, crate::resource_policy::Tier::Normal), |e| (e.weight, e.boosted || e.tier == crate::resource_policy::Tier::Critical, e.tier));
            let tier_rewrites = self.priorities.lock().file.switches.of(tier).rewrite;
            let ask = Ask { fingerprint: &f, profile, learned: learned.as_ref(), weight, critical, may_rewrite: mode_rewrites && tier_rewrites && rewritable };
            let mut machine = self.gate_machine(&owners);
            // Decided and granted under one lock, so two asks in the same moment cannot both take the same room.
            let mut grants = self.gate.lock();
            grants.retain(|_, g| g.until > Instant::now());
            if grants.keys().filter(|k| k.starts_with(&format!("{session}/"))).count() >= MAX_GRANTS_PER_SESSION {
                break run();
            }
            machine.pending_mb = grants.values().filter(|g| g.at.elapsed() < PENDING_FOR).map(|g| g.running.ram_mb).sum();
            let running: Vec<Running> = grants.values().map(|g| g.running.clone()).collect();
            // The person said to run it now: it runs as if its wait were over.
            let run_now = HELD.lock().get(&own_key).is_some_and(|h| h.run_now);
            let verdict = match decide_or_give_up(&ask, &running, &machine, run_now || began.elapsed() >= limit) {
                Verdict::Hold(why) => {
                    drop(grants);
                    if !holding {
                        // Past the number of holds the computer keeps waiting, a command runs as written.
                        if HOLDS.fetch_add(1, Ordering::SeqCst) >= MAX_HOLDS {
                            HOLDS.fetch_sub(1, Ordering::SeqCst);
                            break run();
                        }
                        holding = true;
                        tracing::info!(session = %session, command = %f.key, why = %why, "command held");
                        HELD.lock().insert(own_key.clone(), Held { id, session: session.clone(), call: call.clone(), command: f.key.clone(), why: why.clone(), since: now_millis(), run_now: false });
                        self.broadcast_holds();
                    } else {
                        let changed = HELD.lock().get_mut(&own_key).is_some_and(|h| h.why != why && {
                            h.why = why.clone();
                            true
                        });
                        if changed {
                            self.broadcast_holds();
                        }
                    }
                    held_for = Some(why);
                    std::thread::sleep(LOOK_EVERY);
                    continue;
                }
                v => v,
            };
            let (estimate, rewritten) = match &verdict {
                Verdict::Rewrite(e) => (*e, profile.knob.and_then(|k| gate::rewrite(&command, &f, k, e.jobs)).filter(|new| *new != command)),
                Verdict::Run(e) => (*e, None),
                Verdict::Hold(_) => unreachable!(),
            };
            // A rewrite that did not happen runs as written, and is charged as written.
            let estimate = if matches!(verdict, Verdict::Rewrite(_)) && rewritten.is_none() {
                gate::estimate(&profile, gate::jobs_as_written(&f, &profile, machine.cores), learned.as_ref())
            } else {
                estimate
            };
            let now = Instant::now();
            grants.insert(
                own_key.clone(),
                Granted { running: Running { session: session.clone(), fingerprint: f.key.clone(), ram_mb: estimate.ram_mb, cores: estimate.cores, io: profile.io, gpu: profile.gpu, weight }, at: now, until: now + lifetime },
            );
            drop(grants);
            if rewritten.is_some() {
                // The ledger learns this run at the parallelism it really had.
                self.resources.command_jobs(&session, &call, estimate.jobs);
            }
            let waited = held_for.as_ref().map(|why| format!("Kelpie held this command for {} s: {why}.", began.elapsed().as_secs()));
            break Ok(match rewritten {
                Some(new) => {
                    let jobs = if estimate.jobs == 1 { "one job fits".to_string() } else { format!("{} jobs fit", estimate.jobs) };
                    let note = format!("Kelpie ran `{new}` instead of `{command}`: {jobs} this session's share of the computer now.{}", waited.map(|w| format!(" {w}")).unwrap_or_default());
                    json!({"decision": "rewrite", "command": new, "note": note})
                }
                None => match waited {
                    Some(w) => json!({"decision": "run", "note": w}),
                    None => json!({"decision": "run"}),
                },
            });
        };
        if holding {
            HOLDS.fetch_sub(1, Ordering::SeqCst);
            HELD.lock().remove(&own_key);
            self.broadcast_holds();
        }
        result
    }

    /// The windows learn the commands held now (`gate.holds`, also the answer to that method).
    pub(crate) fn holds_json() -> Value {
        json!({"holds": HELD.lock().values().cloned().collect::<Vec<_>>()})
    }

    fn broadcast_holds(&self) {
        self.broadcast("gate.holds", Self::holds_json());
    }

    /// `gate.holds` and `gate.run_now {session, call}` (the user's): what waits, and running one now.
    pub(super) fn gate_user_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "gate.holds" => Ok(Self::holds_json()),
            "gate.run_now" => {
                let session = param(params, "session")?.as_str().unwrap_or_default();
                let call = param(params, "call")?.as_str().unwrap_or_default();
                let mut found = false;
                for h in HELD.lock().values_mut().filter(|h| h.session == session && h.call == call) {
                    h.run_now = true;
                    found = true;
                }
                anyhow::ensure!(found, "that command is no longer held");
                Ok(json!(true))
            }
            other => bail!("unknown method {other}"),
        }
    }

    /// Whether `command` is one the gate looks at (a heavy one, with the gate on).
    pub(crate) fn gate_wants(command: &str) -> bool {
        gate_enabled() && fingerprint(command).is_some_and(|f| gate::profile(&f).heavy)
    }

    /// Whether a chat's approval of `command` waits for the gate: a heavy command, in a chat on this computer (a remote one runs
    /// it on the other host), of an agent whose own hooks do not gate it already (Gemini's and Devin's do, from their files).
    pub(crate) fn chat_hold_wanted(spec: &SessionSpec, command: &str) -> bool {
        spec.remote.is_none() && !crate::gate_hooks::FILE_AGENTS.contains(&spec.kind.as_str()) && Self::gate_wants(command)
    }

    /// Holds a chat's approval of `command` in session `id` on a thread of its own until the gate lets it through (only held,
    /// never changed; given up when the session goes), then runs `give`, which says whether the answer was given. The grant
    /// is freed once the command's memory is in the readings (`PENDING_FOR`), or at once when nothing was given: a chat
    /// reports no end of the command, and a grant left until the turn ends would hold up the turn's next approval.
    pub(crate) fn hold_chat_approval(self: &Arc<Self>, id: String, command: String, give: impl FnOnce() -> bool + Send + 'static) {
        let give = Arc::new(Mutex::new(Some(give)));
        let (me, held) = (self.clone(), give.clone());
        let spawned = std::thread::Builder::new().name("kelpie-gate-chat".into()).spawn(move || {
            let call = format!("chat-{}", uuid::Uuid::new_v4());
            let params = json!({"session_id": id, "call": call, "command": command, "rewrite": false});
            let _ = me.gate_acquire(&params, &|| me.by_id(&id).is_none());
            let given = held.lock().take().is_some_and(|give| give());
            if given {
                std::thread::sleep(PENDING_FOR);
            }
            me.gate_release(&id, Some(&call));
        });
        if let Err(e) = spawned {
            tracing::warn!("gate: {e}");
            if let Some(give) = give.lock().take() {
                give();
            }
        }
    }

    /// Input for session `entry`: written at once, except an answer in a chat that approves a heavy shell command, which waits
    /// for the command gate ([`Self::hold_chat_approval`]) and is written then. A second click meanwhile is dropped by the chat
    /// as an answer given twice.
    pub(crate) fn input_gated(self: &Arc<Self>, entry: Entry, bytes: Vec<u8>) {
        let spec = entry.spec();
        let held = match &entry {
            Entry::Chat(c) => c.approved_command(&bytes).filter(|cmd| Self::chat_hold_wanted(&spec, cmd)),
            Entry::Term(_) => None,
        };
        let Some(command) = held else { return entry.input(bytes) };
        self.hold_chat_approval(spec.id, command, move || {
            entry.input(bytes);
            true
        });
    }

    /// The command `call` of `session` ended, or everything of `session` (its turn ended, it went): its share is free.
    pub(super) fn gate_release(&self, session: &str, call: Option<&str>) {
        let mut g = self.gate.lock();
        match call {
            Some(call) => {
                let exact = format!("{session}/{call}");
                let unique = format!("{exact}#");
                g.retain(|k, _| k != &exact && !k.starts_with(&unique));
            }
            None => g.retain(|k, _| !k.starts_with(&format!("{session}/"))),
        }
    }
}

/// [`gate::decide`], except that a hold past its time runs: with one job when it may be lowered, else as written.
fn decide_or_give_up(ask: &Ask, running: &[Running], m: &Machine, out_of_time: bool) -> Verdict {
    match gate::decide(ask, running, m) {
        Verdict::Hold(_) if out_of_time => {
            if ask.may_rewrite && ask.profile.knob.is_some() {
                Verdict::Rewrite(gate::estimate(&ask.profile, 1, None))
            } else {
                Verdict::Run(gate::estimate(&ask.profile, gate::jobs_as_written(ask.fingerprint, &ask.profile, m.cores), ask.learned))
            }
        }
        v => v,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon() -> (Arc<Daemon>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("kelpie-gate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::with_secrets(dir.clone(), PathBuf::from("kelpied"), notify::Memory::new());
        let spec = SessionSpec { id: "s".into(), kind: "claude".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() };
        d.insert_for_test(Entry::Term(Session::new(1, spec, 80, 24)));
        (d, dir)
    }

    #[test]
    fn a_heavy_command_alone_runs_and_is_kept_until_its_end() {
        let (d, dir) = daemon();
        let here = || false;
        let light = d.gate_acquire(&json!({"session_id": "s", "call": "c0", "command": "git status"}), &here).unwrap();
        assert_eq!(light, json!({"decision": "run"}));
        assert!(d.gate.lock().is_empty(), "a light command is not kept");
        let heavy = d.gate_acquire(&json!({"session_id": "s", "call": "c1", "command": "cargo build"}), &here).unwrap();
        assert!(matches!(heavy["decision"].as_str(), Some("run" | "rewrite")), "{heavy}");
        assert!(d.gate.lock().keys().any(|k| k.starts_with("s/c1#")), "the unique grant key");
        d.gate_release("s", Some("c1"));
        assert!(d.gate.lock().is_empty());
        let auto = d.gate_acquire(&json!({"session_id": "s", "call": "c2", "command": "cargo build", "permission_mode": "auto"}), &here).unwrap();
        assert_eq!(auto["decision"], "run", "auto mode: never a changed command");
        d.gate_release("s", None);
        assert!(d.gate.lock().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_conversation_id_and_model_win_against_a_subagents() {
        let (d, dir) = daemon();
        let here = || false;
        let ids = || {
            let entry = d.by_id("s").unwrap();
            let spec = match &entry {
                Entry::Term(s) => s.spec.lock(),
                Entry::Chat(c) => c.spec.lock(),
            };
            (spec.agent_session_id.clone(), spec.model.clone())
        };
        d.gate_acquire(&json!({"session_id": "s", "call": "c1", "command": "git status", "conversation_id": "parent-conv", "model": "gemini-4-hydrogen-low"}), &here).unwrap();
        assert_eq!(ids(), (Some("parent-conv".to_string()), Some("gemini-4-hydrogen-low".to_string())));
        // A subagent's hooks report its own conversation id and model: neither takes the session's over.
        d.gate_acquire(&json!({"session_id": "s", "call": "c2", "command": "git status", "conversation_id": "subagent-conv", "model": "a-subagents-model"}), &here).unwrap();
        assert_eq!(ids(), (Some("parent-conv".to_string()), Some("gemini-4-hydrogen-low".to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grants_run_out_and_a_session_holds_only_a_few() {
        let (d, dir) = daemon();
        let here = || false;
        // A grant whose end is never reported goes after the tool's timeout and a minute.
        d.gate_acquire(&json!({"session_id": "s", "call": "old", "command": "cargo build", "timeout_ms": 1}), &here).unwrap();
        let old = d.gate.lock().keys().find(|k| k.starts_with("s/old#")).cloned().unwrap();
        d.gate.lock().get_mut(&old).unwrap().until = Instant::now();
        for i in 0..MAX_GRANTS_PER_SESSION + 3 {
            d.gate_acquire(&json!({"session_id": "s", "call": format!("c{i}"), "command": "cargo build"}), &here).unwrap();
        }
        let g = d.gate.lock();
        assert!(!g.keys().any(|k| k.starts_with("s/old")), "expired");
        assert_eq!(g.len(), MAX_GRANTS_PER_SESSION, "past the cap a command runs as written and holds nothing");
        drop(g);
        let _ = std::fs::remove_dir_all(&dir);
    }


    fn daemon_with_session(session: &str) -> (Arc<Daemon>, PathBuf) {
        let (d, dir) = daemon();
        let spec = SessionSpec { id: session.into(), kind: "claude".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() };
        d.insert_for_test(Entry::Term(Session::new(2, spec, 80, 24)));
        (d, dir)
    }

    /// Puts another session's impossible command in the grants, so a heavy ask is held no matter the test machine.
    fn impossible_grant(d: &Daemon) {
        d.resources.record(now_millis(), crate::resources::MachineReading { cores: 4, mem_total_mb: Some(8192), mem_avail_mb: Some(4096), ..Default::default() }, &[], Vec::new(), 1.0);
        d.gate.lock().insert("other/block".into(), Granted {
            running: Running { session: "other".into(), fingerprint: "cargo build".into(), ram_mb: 1e9, cores: 1e4, io: true, gpu: true, weight: 1.0 },
            at: Instant::now(),
            until: Instant::now() + GRANT_DEFAULT,
        });
    }

    fn held_of(session: &str) -> Vec<Held> {
        Daemon::holds_json()["holds"].as_array().unwrap().iter().filter(|h| h["session"] == session).map(|h| serde_json::from_value(h.clone()).unwrap()).collect()
    }

    #[test]
    fn run_now_lets_a_real_hold_go_and_cleans_up_its_own_entry() {
        let session = format!("gate-one-{}", uuid::Uuid::new_v4());
        let (d, dir) = daemon_with_session(&session);
        impossible_grant(&d);
        let me = d.clone();
        let ask = session.clone();
        let worker = std::thread::spawn(move || me.gate_acquire(&json!({"session_id": ask, "call": "c", "command": "cargo build", "timeout_ms": 60_000}), &|| false));
        for _ in 0..100 {
            if !held_of(&session).is_empty() { break }
            std::thread::sleep(Duration::from_millis(100));
        }
        let held = held_of(&session);
        if held.is_empty() {
            panic!("never held: {:?}", worker.join().unwrap());
        }
        assert_eq!(held.len(), 1, "the hold is listed");
        assert!(held[0].id > 0);
        d.gate_user_rpc("gate.run_now", &json!({"session": session, "call": "c"})).unwrap();
        let answer = worker.join().unwrap().unwrap();
        assert!(matches!(answer["decision"].as_str(), Some("run" | "rewrite")), "{answer}");
        assert!(answer["note"].as_str().unwrap_or_default().contains("held this command"), "{answer}");
        assert!(held_of(&session).is_empty(), "its own entry is cleaned up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_acquires_of_one_call_have_two_holds_and_run_now_releases_both() {
        let session = format!("gate-two-{}", uuid::Uuid::new_v4());
        let (d, dir) = daemon_with_session(&session);
        impossible_grant(&d);
        let spawn = || {
            let me = d.clone();
            let ask = session.clone();
            std::thread::spawn(move || me.gate_acquire(&json!({"session_id": ask, "call": "same", "command": "cargo build", "timeout_ms": 60_000}), &|| false))
        };
        let one = spawn();
        let two = spawn();
        for _ in 0..100 {
            if held_of(&session).len() == 2 { break }
            std::thread::sleep(Duration::from_millis(100));
        }
        let held = held_of(&session);
        assert_eq!(held.len(), 2, "neither acquire overwrites the other");
        assert_ne!(held[0].id, held[1].id);
        d.gate_user_rpc("gate.run_now", &json!({"session": session, "call": "same"})).unwrap();
        for answer in [one.join().unwrap().unwrap(), two.join().unwrap().unwrap()] {
            assert!(matches!(answer["decision"].as_str(), Some("run" | "rewrite")), "{answer}");
        }
        assert!(held_of(&session).is_empty(), "both entries are cleaned up");
        let keys: Vec<String> = d.gate.lock().keys().filter(|k| k.starts_with(&format!("{session}/same#"))).cloned().collect();
        assert_eq!(keys.len(), 2, "both grants are kept: {keys:?}");
        d.gate_release(&session, Some("same"));
        assert!(d.gate.lock().keys().all(|k| !k.starts_with(&format!("{session}/"))), "one release ends both calls of the tool call");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_now_of_a_command_not_held_is_refused() {
        let (d, dir) = daemon();
        let err = d.gate_user_rpc("gate.run_now", &json!({"session": "none", "call": "x"})).unwrap_err();
        assert!(err.to_string().contains("no longer held"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hold_past_its_time_runs_with_the_least_parallelism() {
        let f = fingerprint("cargo build").unwrap();
        let ask = Ask { fingerprint: &f, profile: gate::profile(&f), learned: None, weight: 1.0, critical: false, may_rewrite: true };
        let running = [Running { session: "o".into(), fingerprint: "cargo build".into(), ram_mb: 3000.0, cores: 3.0, io: false, gpu: false, weight: 4.0 }];
        let full = Machine { cores: 4, avail_mb: Some(1200.0), floor_mb: 1000.0, ..Machine::default() };
        assert!(matches!(decide_or_give_up(&ask, &running, &full, false), Verdict::Hold(_)));
        assert!(matches!(decide_or_give_up(&ask, &running, &full, true), Verdict::Rewrite(e) if e.jobs == 1));
    }
}
