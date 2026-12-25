//! `usage.get` and what the token ledger (`usage_ledger.rs`) is told and asked: a session's transcript is read when its turn
//! ends, and a project's standing against its budget holds back its background work and its sub-sessions.
//!
//! Only the user's own connections may call `usage.get` (a program in a session is not given it, see `auth`).

use super::*;
use crate::usage_ledger::{cache_ttl_ms, find_transcript, usage_agent, Standing};

fn effective_user_home() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
}

/// The config home of `agent` for a session with `env`: its own `CLAUDE_CONFIG_DIR` / `CODEX_HOME` /
/// `OMP_PROFILE`, else the daemon's, else the default under the home folder.
fn agent_home(agent: &str, env: &std::collections::BTreeMap<String, String>) -> Option<PathBuf> {
    if agent == "agy" {
        return effective_user_home().map(|h| h.join(".gemini").join("antigravity-cli"));
    }
    if agent == "omp" {
        let base = effective_user_home()?;
        if let Some(profile) = env.get("OMP_PROFILE").cloned().or_else(|| std::env::var("OMP_PROFILE").ok()).filter(|v| !v.is_empty()) {
            return Some(base.join(".omp").join("profiles").join(profile).join("agent").join("sessions"));
        }
        return Some(base.join(".omp").join("agent").join("sessions"));
    }
    let (var, folder) = match agent {
        "claude" => ("CLAUDE_CONFIG_DIR", ".claude"),
        "codex" => ("CODEX_HOME", ".codex"),
        _ => return None,
    };
    env.get(var)
        .cloned()
        .or_else(|| std::env::var(var).ok())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| effective_user_home().map(|h| h.join(folder)))
}

/// Local midnight at or before `now`, and the next one (ms).
fn local_day(now: u64) -> (u64, u64) {
    use chrono::{Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(now as i64).single() else { return (now - now % 86_400_000, now - now % 86_400_000 + 86_400_000) };
    let start = at.date_naive().and_hms_opt(0, 0, 0).and_then(|m| Local.from_local_datetime(&m).earliest()).map_or(now, |d| d.timestamp_millis() as u64);
    let next = at.date_naive().succ_opt().and_then(|d| d.and_hms_opt(0, 0, 0)).and_then(|m| Local.from_local_datetime(&m).earliest()).map_or(start + 86_400_000, |d| d.timestamp_millis() as u64);
    (start, next)
}

fn clock(ms: u64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ms as i64).single().map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

impl Daemon {
    /// The project a session's spending counts for.
    fn usage_project(spec: &SessionSpec) -> String {
        spec.project_id.clone().unwrap_or_else(|| spec.cwd.clone())
    }

    /// What `usage_turn_ended` does, synchronously and without the broadcast: a run task's outcome is recorded the
    /// moment its agent reports, before the turn's end would be seen, and its cost line would otherwise miss the
    /// last — usually the whole — turn. The read is incremental (it starts where the last one stopped), so this is
    /// cheap for everything but the first read of a long transcript.
    pub(super) fn usage_read_now(&self, spec: &SessionSpec) {
        let Some(agent) = usage_agent(&spec.kind) else { return };
        let conv = match spec.agent_session_id.clone() {
            Some(c) => c,
            None if agent == kelpie_proto::usage::UsageAgent::Omp => String::new(),
            None => return,
        };
        if spec.remote.is_some() {
            return;
        }
        let Some(home) = agent_home(&spec.kind, &spec.env) else { return };
        let hook_path = self.transcripts.lock().get(&spec.id).cloned();
        let project = Self::usage_project(spec);
        let account = crate::agent_limits::account_key(&spec.kind, &spec.env);
        if let Some(file) = find_transcript(agent, &home, &conv, &spec.cwd, hook_path.as_deref()) {
            let _ = self.usage.read_for_account(agent, &file, &spec.id, &project, Some(&account));
        }
    }

    /// The file of the conversation session `spec` is in, for a phone reading back in it (`mobile::history`). Only one known by its id: a guess by
    /// folder could be another session's. Looks on the disk.
    pub(crate) fn conversation_file(&self, spec: &SessionSpec) -> Option<(kelpie_proto::usage::UsageAgent, PathBuf)> {
        let agent = usage_agent(&spec.kind).filter(|_| spec.remote.is_none())?;
        let conv = spec.agent_session_id.as_deref().filter(|c| !c.is_empty())?;
        let hook_path = self.transcripts.lock().get(&spec.id).cloned();
        find_transcript(agent, &agent_home(&spec.kind, &spec.env)?, conv, &spec.cwd, hook_path.as_deref()).map(|file| (agent, file))
    }

    /// A turn of `info`'s session ended: what its transcript added is counted, off the event loop, and the windows told.
    pub(super) fn usage_turn_ended(self: &Arc<Self>, info: &SessionInfo) {
        let spec = &info.spec;
        let Some(agent) = usage_agent(&spec.kind) else { return };
        let conv = match spec.agent_session_id.clone() {
            Some(c) => c,
            None if agent == kelpie_proto::usage::UsageAgent::Omp => String::new(),
            None => return,
        };
        if spec.remote.is_some() {
            return;
        }
        let Some(home) = agent_home(&spec.kind, &spec.env) else { return };
        let hook_path = self.transcripts.lock().get(&spec.id).cloned();
        let account = crate::agent_limits::account_key(&spec.kind, &spec.env);
        let (me, id, cwd, project) = (self.clone(), spec.id.clone(), spec.cwd.clone(), Self::usage_project(spec));
        tokio::task::spawn_blocking(move || {
            let Some(file) = find_transcript(agent, &home, &conv, &cwd, hook_path.as_deref()) else { return };
            if me.usage.read_for_account(agent, &file, &id, &project, Some(&account)) {
                me.broadcast("usage.changed", json!({"session": id, "project": project}));
            }
        });
    }

    /// Where a hook said session `id`'s transcript is (Claude's `transcript_path`), for the ledger.
    pub(super) fn usage_hook(&self, id: &str, payload: &Value) {
        if let Some(path) = payload.get("transcript_path").and_then(Value::as_str).filter(|p| p.len() < 1024) {
            let mut t = self.transcripts.lock();
            if t.get(id).map(String::as_str) != Some(path) && (t.len() < 4096 || t.contains_key(id)) {
                t.insert(id.to_string(), path.to_string());
            }
        }
    }

    /// How `project` stands against its budget now (`None`: it has none).
    pub(crate) fn budget_standing(&self, project: &str) -> Option<Standing> {
        let budget = self.priorities.lock().file.projects.get(project).and_then(|p| p.budget)?;
        let now = now_millis();
        let (day_start, next_day) = local_day(now);
        let today = self.usage.project_since(project, day_start);
        let window = self.usage.window(project, now);
        Some(crate::usage_ledger::standing(&budget, &today, &window, now, next_day))
    }

    /// Why `project`'s background work waits for its budget: spent, or spent before the window ends at this pace (`None`:
    /// it goes ahead). Fixed words around the figures, as the queue's notes are.
    pub(crate) fn budget_hold(&self, project: &str) -> Option<String> {
        let s = self.budget_standing(project)?;
        match s.level {
            "over" => Some(format!("{} is spent until {}", s.what.unwrap_or_default(), s.until.map(clock).unwrap_or_default())),
            "pace" => Some(format!("{} would be spent at {} at this rate", s.what.unwrap_or_default(), s.spent_at.map(clock).unwrap_or_default())),
            _ => None,
        }
    }

    /// A sub-session of `spec`'s project is refused while its budget is spent, whatever its tier.
    pub(super) fn budget_refusal(&self, spec: &SessionSpec) -> Result<()> {
        let project = Self::usage_project(spec);
        match self.budget_standing(&project) {
            Some(s) if s.level == "over" => bail!(
                "this project's usage budget ({}) is spent until {}; finish with the sessions you have, or ask the user to raise it on the Priorities page",
                s.what.unwrap_or_default(),
                s.until.map(clock).unwrap_or_default()
            ),
            _ => Ok(()),
        }
    }

    /// Whether session `info` has been idle past its agent's cache: its next turn reads the conversation again in full.
    pub(crate) fn cache_cold(info: &SessionInfo, now: u64) -> bool {
        info.status == Status::Idle && info.last_activity > 0 && now.saturating_sub(info.last_activity) > cache_ttl_ms(&info.spec.kind)
    }

    /// `usage.get {project?}`: per project, today's spending, its 5-hour window and its standing against its budget; per
    /// session, what it spent and whether its cache has gone cold; per agent, what it spent today and in the last seven days.
    pub(super) fn usage_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        if method == "usage.seat_costs" {
            // What each seat cost per finished task, machine-wide — or one project's when given.
            let project = params.get("project").and_then(Value::as_str);
            return Ok(json!({"costs": self.subs.stats.costs(project)}));
        }
        anyhow::ensure!(method == "usage.get", "unknown method {method}");
        let now = now_millis();
        let (day_start, next_day) = local_day(now);
        let only = params.get("project").and_then(Value::as_str);
        let budgets: HashMap<String, crate::resource_policy::Budget> = self.priorities.lock().file.projects.iter().filter_map(|(id, p)| p.budget.map(|b| (id.clone(), b))).collect();
        let mut ids: Vec<String> = self.usage.projects();
        ids.extend(budgets.keys().cloned());
        ids.sort();
        ids.dedup();
        let projects: serde_json::Map<String, Value> = ids
            .into_iter()
            .filter(|p| only.is_none_or(|o| o == p))
            .map(|p| {
                let v = self.usage.project_json(&p, budgets.get(&p), now, day_start, next_day);
                (p, v)
            })
            .collect();
        let entries: Vec<Entry> = self.sessions.read().values().cloned().collect();
        let sessions: serde_json::Map<String, Value> = entries
            .iter()
            .map(|e| e.info())
            .filter(|i| usage_agent(&i.spec.kind).is_some() && only.is_none_or(|o| o == Self::usage_project(&i.spec)))
            .map(|i| {
                let t = self.usage.session_totals(&i.spec.id);
                let held_mail = if Self::cache_cold(&i, now) && self.subs.mail.lock().all_may_wait(&i.spec.id) { self.subs.mail.lock().waiting(&i.spec.id) } else { 0 };
                let v = json!({"tokens": t.tokens_in + t.tokens_out, "usd": t.cost, "cache_ttl_ms": cache_ttl_ms(&i.spec.kind), "cold": Self::cache_cold(&i, now), "held_mail": held_mail});
                (i.spec.id.clone(), v)
            })
            .collect();
        // Per agent (and per agent:account), whichever project: what Kelpie measured today and this week.
        let agents = self.usage.agents_json(now, day_start);
        let accounts = self.usage.accounts_json(now, day_start);
        Ok(json!({"projects": projects, "sessions": sessions, "agents": agents, "accounts": accounts, "day_start": day_start}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_day_holds_now() {
        let now = 1_795_000_000_000;
        let (start, next) = local_day(now);
        assert!(start <= now && now < next);
        assert!((82_800_000..=90_000_000).contains(&(next - start)), "about a day, a clock change or not");
    }

    #[test]
    fn usage_seat_costs_answers_the_machine_wide_costs_and_one_projects_when_asked() {
        let dir = std::env::temp_dir().join(format!("kelpie-usage-seats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Daemon::with_secrets(dir.clone(), std::path::PathBuf::from("kelpied"), crate::notify::Memory::new());
        d.subs.stats.record(
            "s1", "claude", "done", true, Some(5.0),
            crate::sub_stats::Spent { role: Some("implement".into()), model: None, tokens: Some(1000), usd: Some(0.5), project: Some("web".into()), review_rounds: None },
        );
        let all = d.usage_rpc("usage.seat_costs", &json!({})).unwrap();
        let costs = all["costs"].as_array().unwrap();
        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0]["agent"], "claude");
        assert_eq!(costs[0]["median_usd_per_done"], 0.5);
        let web = d.usage_rpc("usage.seat_costs", &json!({"project": "web"})).unwrap();
        assert_eq!(web["costs"].as_array().unwrap().len(), 1);
        let other = d.usage_rpc("usage.seat_costs", &json!({"project": "other"})).unwrap();
        assert!(other["costs"].as_array().unwrap().is_empty());
        assert!(d.usage_rpc("usage.nope", &json!({})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
