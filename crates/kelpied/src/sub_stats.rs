//! What became of the sub-sessions that finished: Kelpie's own record, shown as routing hints (`kelpie_agents`).
//! Local and verifiable only: how many each agent took, how many of those ended with a verdict and how many of
//! those were good, how long they took. `sub-stats.json`.
//!
//! A verdict is something the work itself said: an explicit report of done or failed, or the end of a run task.
//! A session that was only closed, or whose agent exited, has none: it counts as finished but not in the share,
//! so agents that never report (those without the MCP tools) are not scored as failures.

use std::path::PathBuf;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// The last this many finished sub-sessions are kept.
pub const KEEP: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    /// The session's id: one sub-session counts once.
    pub id: String,
    pub agent: String,
    /// done | failed | exited | closed
    pub status: String,
    /// The work gave a verdict (reported done/failed, or a run task ended).
    #[serde(default)]
    pub judged: bool,
    /// Time the daemon watched it work; unknown when it did not see the start (the downtime of a restart is never counted).
    #[serde(default)]
    pub minutes: Option<f64>,
    /// The model it was started with, and its role in a lead/sidekick pair (`plan`, `implement`, `review`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// What its conversation spent (the token ledger), when it was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
    /// The project it worked for (its id, or its folder when the project is not in the catalogue).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// An implement task's count of reviews that sent it back with findings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_rounds: Option<u32>,
}

/// What a sub-session was started as and spent, recorded with how it ended.
#[derive(Debug, Clone, Default)]
pub struct Spent {
    pub model: Option<String>,
    pub role: Option<String>,
    pub tokens: Option<u64>,
    pub usd: Option<f64>,
    pub project: Option<String>,
    pub review_rounds: Option<u32>,
}

/// One agent's record.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AgentStats {
    pub agent: String,
    pub count: usize,
    /// How many of them had a verdict.
    pub judged: usize,
    /// Share of the judged ones that ended `done`, 0 to 1; none before a verdict.
    pub done_share: Option<f64>,
    pub median_minutes: Option<f64>,
    /// What one that ended `done` cost on average (its conversation, at API prices); none before one did with a price.
    pub usd_per_done: Option<f64>,
}

/// One seat's record: sub-sessions of a role, agent and model (the model asked for, or none for the agent's default).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeatStats {
    pub role: Option<String>,
    pub agent: String,
    pub model: Option<String>,
    #[serde(flatten)]
    pub stats: AgentStats,
}

/// Per role, agent and model, in the order each first appears: what a pair's sidekick cost next to the lead.
pub fn by_seat(outcomes: &[Outcome]) -> Vec<SeatStats> {
    let mut seats: Vec<(Option<String>, String, Option<String>)> = Vec::new();
    for o in outcomes {
        let seat = (o.role.clone(), o.agent.clone(), o.model.clone());
        if !seats.contains(&seat) {
            seats.push(seat);
        }
    }
    seats
        .into_iter()
        .map(|(role, agent, model)| {
            let mine: Vec<Outcome> = outcomes.iter().filter(|o| o.role == role && o.agent == agent && o.model == model).cloned().collect();
            let stats = aggregate(&mine).pop().expect("a seat has outcomes");
            SeatStats { role, agent, model, stats }
        })
        .collect()
}

/// Per agent, in the order each first appears.
pub fn aggregate(outcomes: &[Outcome]) -> Vec<AgentStats> {
    let mut agents: Vec<&str> = Vec::new();
    for o in outcomes {
        if !agents.contains(&o.agent.as_str()) {
            agents.push(&o.agent);
        }
    }
    agents
        .into_iter()
        .map(|agent| {
            let mine: Vec<&Outcome> = outcomes.iter().filter(|o| o.agent == agent).collect();
            let judged = mine.iter().filter(|o| o.judged).count();
            let done = mine.iter().filter(|o| o.judged && o.status == "done").count();
            let mut minutes: Vec<f64> = mine.iter().filter_map(|o| o.minutes).collect();
            minutes.sort_by(f64::total_cmp);
            let median = match minutes.len() {
                0 => None,
                n if n % 2 == 1 => Some(minutes[n / 2]),
                n => Some((minutes[n / 2 - 1] + minutes[n / 2]) / 2.0),
            };
            let paid: Vec<f64> = mine.iter().filter(|o| o.judged && o.status == "done").filter_map(|o| o.usd).filter(|u| *u > 0.0).collect();
            AgentStats {
                agent: agent.to_string(),
                count: mine.len(),
                judged,
                done_share: (judged > 0).then(|| round1(done as f64 / judged as f64)),
                median_minutes: median.map(round1),
                usd_per_done: (!paid.is_empty()).then(|| (paid.iter().sum::<f64>() / paid.len() as f64 * 100.0).round() / 100.0),
            }
        })
        .collect()
}

/// What one seat cost in a project (or on the whole computer): the per-done medians are over the outcomes that
/// ended `done` alone, so a seat that often fails is not made cheaper by its failures costing little.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SeatCost {
    pub role: Option<String>,
    pub agent: String,
    pub model: Option<String>,
    pub finished: usize,
    pub judged: usize,
    pub done_share: Option<f64>,
    pub median_tokens_per_done: Option<u64>,
    /// None when nothing it did was priced (a subscription agent: tokens are the measure then).
    pub median_usd_per_done: Option<f64>,
    pub median_minutes: Option<f64>,
    pub median_review_rounds: Option<f64>,
}

fn median<T: PartialOrd + Copy>(mut xs: Vec<T>, combine: impl Fn(T, T) -> T) -> Option<T> {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    match xs.len() {
        0 => None,
        n if n % 2 == 1 => Some(xs[n / 2]),
        n => Some(combine(xs[n / 2 - 1], xs[n / 2])),
    }
}

/// Per (role, agent, model) within `project` — or the whole computer when `project` is None — in the order each
/// seat first appears.
pub fn seat_costs(outcomes: &[Outcome], project: Option<&str>) -> Vec<SeatCost> {
    let mine: Vec<&Outcome> = outcomes.iter().filter(|o| project.is_none() || o.project.as_deref() == project).collect();
    let mut seats: Vec<(Option<String>, String, Option<String>)> = Vec::new();
    for o in &mine {
        let seat = (o.role.clone(), o.agent.clone(), o.model.clone());
        if !seats.contains(&seat) {
            seats.push(seat);
        }
    }
    seats
        .into_iter()
        .map(|(role, agent, model)| {
            let os: Vec<&&Outcome> = mine.iter().filter(|o| o.role == role && o.agent == agent && o.model == model).collect();
            let judged = os.iter().filter(|o| o.judged).count();
            let done: Vec<&&&Outcome> = os.iter().filter(|o| o.judged && o.status == "done").collect();
            let done_tokens = median(done.iter().filter_map(|o| o.tokens).collect(), |a, b| (a + b) / 2);
            let done_usd = median(done.iter().filter_map(|o| o.usd).filter(|u| *u > 0.0).collect(), |a, b| (a + b) / 2.0);
            let done_rounds = median(done.iter().filter_map(|o| o.review_rounds).collect(), |a, b| (a + b) / 2);
            SeatCost {
                role,
                agent,
                model,
                finished: os.len(),
                judged,
                done_share: (judged > 0).then(|| round1(done.len() as f64 / judged as f64)),
                median_tokens_per_done: done_tokens,
                median_usd_per_done: done_usd.map(|u| (u * 100.0).round() / 100.0),
                median_minutes: median(os.iter().filter_map(|o| o.minutes).collect(), |a, b| (a + b) / 2.0).map(round1),
                median_review_rounds: done_rounds.map(|r| r as f64),
            }
        })
        .collect()
}

/// A hint that another seat does this role cheaper without doing it worse: its cost per done task is lower by a
/// fifth or more, and its done share is not more than 0.1 below the pick's. Cost is the median dollars per done
/// when both seats are priced, the median tokens otherwise. Only seats with at least `min_tasks` finished outcomes
/// count as evidence; when the pick itself has fewer than that in the project, the machine-wide figures speak
/// instead, and the hint says so. `label` names an agent for the person.
pub fn cost_hint(
    role: &str,
    pick: &(String, Option<String>),
    project_costs: &[SeatCost],
    machine_costs: &[SeatCost],
    min_tasks: usize,
    label: &dyn Fn(&str) -> String,
) -> Option<String> {
    let is_pick = |c: &SeatCost| c.agent == pick.0 && c.model == pick.1;
    let in_role = |costs: &[SeatCost]| -> Vec<SeatCost> { costs.iter().filter(|c| c.role.as_deref() == Some(role)).cloned().collect() };
    let project_costs = in_role(project_costs);
    let machine_costs = in_role(machine_costs);
    let project_pick = project_costs.iter().find(|c| is_pick(c));
    // The project's own figures first; a pick without enough of them is measured on the whole computer.
    let (costs, wide) = match project_pick {
        Some(c) if c.finished >= min_tasks => (project_costs, false),
        _ => (machine_costs, true),
    };
    let pick_cost = costs.iter().find(|c| is_pick(c))?.clone();
    let share_of = |c: &SeatCost| c.done_share.unwrap_or(0.0);
    let seat_name = |c: &SeatCost| match &c.model {
        Some(m) => format!("{}/{}", label(&c.agent), m),
        None => label(&c.agent),
    };
    let mut best: Option<(SeatCost, f64, bool)> = None;
    for other in costs.iter().filter(|c| !is_pick(c) && c.finished >= min_tasks) {
        // Dollars when both are priced, tokens otherwise; a seat with neither says nothing.
        let (ocost, pcost, usd) = match (pick_cost.median_usd_per_done, other.median_usd_per_done) {
            (Some(p), Some(o)) => (o, p, true),
            _ => match (pick_cost.median_tokens_per_done, other.median_tokens_per_done) {
                (Some(p), Some(o)) => (o as f64, p as f64, false),
                _ => continue,
            },
        };
        if ocost > 0.8 * pcost {
            continue; // not cheaper by a fifth
        }
        if share_of(other) < share_of(&pick_cost) - 0.1 {
            continue; // cheaper but worse
        }
        if best.as_ref().is_none_or(|(_, bcost, _)| ocost < *bcost) {
            best = Some((other.clone(), ocost, usd));
        }
    }
    let (other, _, usd) = best?;
    let money = |c: &SeatCost| {
        if usd {
            format!("${:.2}", c.median_usd_per_done.unwrap_or(0.0))
        } else {
            format!("{}k tokens", c.median_tokens_per_done.unwrap_or(0) / 1000)
        }
    };
    let mut text = format!(
        "{} costs {} per done {} task over {} (done {:.0}%), {} {} over {} (done {:.0}%)",
        seat_name(&other),
        money(&other),
        role,
        other.finished,
        share_of(&other) * 100.0,
        seat_name(&pick_cost),
        money(&pick_cost),
        pick_cost.finished,
        share_of(&pick_cost) * 100.0,
    );
    if wide {
        text.push_str(" on this computer");
    }
    Some(text)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

#[derive(Default)]
pub struct SubStats {
    path: Option<PathBuf>,
    outcomes: Mutex<Vec<Outcome>>,
}

impl SubStats {
    /// Reads `path`; a missing or unreadable file is an empty record (it is only a hint).
    pub fn load(path: PathBuf) -> SubStats {
        let outcomes: Vec<Outcome> = crate::persist::load_state_or_default(&path);
        SubStats { path: Some(path), outcomes: Mutex::new(outcomes) }
    }

    /// Notes how a sub-session ended, once per session.
    pub fn record(&self, id: &str, agent: &str, status: &str, judged: bool, minutes: Option<f64>, spent: Spent) {
        let snapshot = {
            let mut all = self.outcomes.lock();
            if all.iter().any(|o| o.id == id) {
                return;
            }
            all.push(Outcome { id: id.into(), agent: agent.into(), status: status.into(), judged, minutes: minutes.map(round1), model: spent.model, role: spent.role, tokens: spent.tokens, usd: spent.usd, project: spent.project, review_rounds: spent.review_rounds });
            if all.len() > KEEP {
                let extra = all.len() - KEEP;
                all.drain(..extra);
            }
            serde_json::to_vec(&*all)
        };
        // Written outside the lock.
        if let Some(path) = &self.path {
            if let Err(e) = snapshot.map_err(anyhow::Error::from).and_then(|b| crate::persist::save_state(path, &b)) {
                tracing::warn!("sub-stats: {e:#}");
            }
        }
    }

    pub fn by_agent(&self) -> Vec<AgentStats> {
        aggregate(&self.outcomes.lock())
    }

    /// What each seat cost in `project` (the whole computer for None), for the roster's hints.
    pub fn costs(&self, project: Option<&str>) -> Vec<SeatCost> {
        seat_costs(&self.outcomes.lock(), project)
    }

    /// Whether the last 3 judged outcomes of `(role, agent)` — newest first — are all `failed` (the roster's health skip).
    pub fn failed3(&self, role: &str, agent: &str) -> bool {
        let all = self.outcomes.lock();
        let judged: Vec<&Outcome> = all.iter().rev().filter(|o| o.judged && o.agent == agent && o.role.as_deref() == Some(role)).take(3).collect();
        judged.len() == 3 && judged.iter().all(|o| o.status == "failed")
    }

    pub fn by_seat(&self) -> Vec<SeatStats> {
        by_seat(&self.outcomes.lock())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(id: &str, agent: &str, status: &str, judged: bool, minutes: Option<f64>) -> Outcome {
        Outcome { id: id.into(), agent: agent.into(), status: status.into(), judged, minutes, model: None, role: None, tokens: None, usd: None, project: None, review_rounds: None }
    }

    #[test]
    fn the_share_counts_only_sessions_with_a_verdict_and_the_median_only_known_times() {
        let all = [
            o("1", "claude", "done", true, Some(10.0)),
            o("2", "codex", "failed", true, Some(3.0)),
            o("3", "claude", "closed", false, Some(20.0)),
            o("4", "claude", "done", true, None),
            o("5", "codex", "done", true, Some(5.0)),
            o("6", "gemini", "closed", false, None),
            o("7", "gemini", "exited", false, None),
        ];
        let stats = aggregate(&all);
        assert_eq!(stats[0], AgentStats { agent: "claude".into(), count: 3, judged: 2, done_share: Some(1.0), median_minutes: Some(15.0), usd_per_done: None });
        assert_eq!(stats[1], AgentStats { agent: "codex".into(), count: 2, judged: 2, done_share: Some(0.5), median_minutes: Some(4.0), usd_per_done: None });
        // Never judged: no share, so it is not scored as a failure; no time known: no median.
        assert_eq!(stats[2], AgentStats { agent: "gemini".into(), count: 2, judged: 0, done_share: None, median_minutes: None, usd_per_done: None });
        assert!(aggregate(&[]).is_empty());
    }

    #[test]
    fn each_seat_of_a_pair_has_its_record_and_its_cost_per_task_done() {
        let stats = SubStats::default();
        let spent = |role: &str, model: &str, usd: f64| Spent { role: Some(role.into()), model: Some(model.into()), tokens: Some(1000), usd: Some(usd), project: None, review_rounds: None };
        stats.record("l1", "claude", "done", true, Some(5.0), spent("plan", "opus", 2.0));
        stats.record("s1", "claude", "done", true, Some(9.0), spent("implement", "haiku", 0.4));
        stats.record("s2", "claude", "done", true, Some(7.0), spent("implement", "haiku", 0.6));
        stats.record("s3", "claude", "failed", true, None, spent("implement", "haiku", 9.0));
        let seats = stats.by_seat();
        assert_eq!(seats.len(), 2);
        let sidekick = seats.iter().find(|s| s.role.as_deref() == Some("implement")).unwrap();
        assert_eq!((sidekick.model.as_deref(), sidekick.stats.count, sidekick.stats.usd_per_done), (Some("haiku"), 3, Some(0.5)), "a failed one is not a task done");
        assert_eq!(stats.by_agent()[0].usd_per_done, Some(1.0), "per agent, the seats together");
    }

    #[test]
    fn a_session_counts_once_and_the_record_is_capped() {
        let stats = SubStats::default();
        stats.record("a", "claude", "done", true, Some(2.0), Default::default());
        stats.record("a", "claude", "closed", false, Some(99.0), Default::default());
        assert_eq!(stats.by_agent(), vec![AgentStats { agent: "claude".into(), count: 1, judged: 1, done_share: Some(1.0), median_minutes: Some(2.0), usd_per_done: None }]);
        for i in 0..KEEP + 20 {
            stats.record(&format!("s{i}"), "codex", "done", true, Some(1.0), Default::default());
        }
        assert_eq!(stats.outcomes.lock().len(), KEEP);
        // The oldest went.
        assert!(stats.by_agent().iter().all(|a| a.agent == "codex"));
    }

    #[test]
    fn the_record_survives_a_restart_and_reads_the_older_shape() {
        let dir = std::env::temp_dir().join(format!("kelpie-sub-stats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sub-stats.json");
        SubStats::load(path.clone()).record("a", "gemini", "failed", true, None, Default::default());
        assert_eq!(SubStats::load(path.clone()).by_agent()[0].agent, "gemini");
        std::fs::write(&path, br#"[{"id":"x","agent":"codex","status":"done","minutes":4.0}]"#).unwrap();
        let old = SubStats::load(path.clone()).by_agent();
        assert_eq!((old[0].count, old[0].judged, old[0].median_minutes), (1, 0, Some(4.0)));
        std::fs::write(&path, b"not json").unwrap();
        assert!(SubStats::load(path).by_agent().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cost(role: &str, agent: &str, model: Option<&str>, finished: usize, done_share: Option<f64>, tokens: Option<u64>, usd: Option<f64>) -> SeatCost {
        SeatCost {
            role: Some(role.into()),
            agent: agent.into(),
            model: model.map(str::to_string),
            finished,
            judged: finished,
            done_share,
            median_tokens_per_done: tokens,
            median_usd_per_done: usd,
            median_minutes: Some(5.0),
            median_review_rounds: None,
        }
    }

    #[test]
    fn seat_costs_group_within_a_project_and_an_unpriced_seat_has_no_dollar_median() {
        let mut priced = o("1", "claude", "done", true, Some(10.0));
        priced.role = Some("implement".into());
        priced.project = Some("web".into());
        priced.usd = Some(2.0);
        priced.tokens = Some(50_000);
        let mut unpriced = o("2", "codex", "done", true, Some(4.0));
        unpriced.role = Some("implement".into());
        unpriced.project = Some("web".into());
        unpriced.tokens = Some(20_000);
        let mut elsewhere = o("3", "claude", "done", true, Some(6.0));
        elsewhere.role = Some("implement".into());
        elsewhere.project = Some("api".into());
        elsewhere.usd = Some(9.0);
        let web = seat_costs(&[priced.clone(), unpriced.clone(), elsewhere.clone()], Some("web"));
        assert_eq!(web.len(), 2, "the api outcome is not the web project's");
        let codex = web.iter().find(|c| c.agent == "codex").unwrap();
        assert_eq!(codex.median_usd_per_done, None, "an unpriced seat has no dollar figure");
        assert_eq!(codex.median_tokens_per_done, Some(20_000));
        let machine = seat_costs(&[priced, unpriced, elsewhere], None);
        let claude = machine.iter().find(|c| c.agent == "claude").unwrap();
        assert_eq!(claude.finished, 2, "the machine-wide figure spans projects");
        assert_eq!(claude.median_usd_per_done, Some((2.0 + 9.0) / 2.0));
    }

    #[test]
    fn a_done_seats_medians_skip_the_failures() {
        let mut done = o("1", "claude", "done", true, Some(10.0));
        done.role = Some("implement".into());
        done.usd = Some(2.0);
        let mut failed = o("2", "claude", "failed", true, Some(1.0));
        failed.role = Some("implement".into());
        failed.usd = Some(100.0);
        let costs = seat_costs(&[done, failed], None);
        assert_eq!(costs[0].median_usd_per_done, Some(2.0), "the failed task's cost is not a cost per done");
        assert_eq!(costs[0].done_share, Some(0.5));
    }

    fn label(agent: &str) -> String {
        agent.to_string()
    }

    #[test]
    fn a_hint_names_the_cheaper_seat_in_dollars_when_both_are_priced() {
        let pick_cost = cost("implement", "claude", Some("opus"), 15, Some(0.95), None, Some(1.10));
        let cheap = cost("implement", "codex", None, 12, Some(0.92), None, Some(0.40));
        let hint = cost_hint("implement", &("claude".into(), Some("opus".into())), &[pick_cost, cheap], &[], 10, &label).unwrap();
        assert!(hint.contains("codex costs $0.40 per done implement task over 12 (done 92%)"), "{hint}");
        assert!(hint.contains("claude/opus $1.10 over 15 (done 95%)"), "{hint}");
        assert!(!hint.contains("on this computer"), "the pick has enough project figures: {hint}");
    }

    #[test]
    fn a_hint_falls_back_to_tokens_when_a_seat_is_unpriced() {
        let pick_cost = cost("implement", "claude", None, 15, Some(0.9), Some(96_000), Some(1.0));
        let cheap = cost("implement", "codex", None, 12, Some(0.9), Some(48_000), None);
        let hint = cost_hint("implement", &("claude".into(), None), &[pick_cost, cheap], &[], 10, &label).unwrap();
        assert!(hint.contains("48k tokens"), "{hint}");
    }

    #[test]
    fn no_hint_when_the_cheaper_seat_fails_much_more_or_saves_too_little_or_lacks_evidence() {
        let pick_cost = cost("implement", "claude", None, 15, Some(0.95), None, Some(1.10));
        // Cheaper but the done share is more than 0.1 lower.
        let worse = cost("implement", "codex", None, 12, Some(0.80), None, Some(0.40));
        assert!(cost_hint("implement", &("claude".into(), None), &[pick_cost.clone(), worse], &[], 10, &label).is_none());
        // Not cheaper by a fifth.
        let close = cost("implement", "codex", None, 12, Some(0.95), None, Some(0.95));
        assert!(cost_hint("implement", &("claude".into(), None), &[pick_cost.clone(), close], &[], 10, &label).is_none());
        // Not enough finished outcomes to count as evidence.
        let thin = cost("implement", "codex", None, 5, Some(0.95), None, Some(0.40));
        assert!(cost_hint("implement", &("claude".into(), None), &[pick_cost, thin], &[], 10, &label).is_none());
    }

    #[test]
    fn a_pick_without_enough_project_figures_is_measured_on_the_computer_and_says_so() {
        let project_pick = cost("implement", "claude", None, 2, Some(0.9), None, Some(1.10));
        let machine_pick = cost("implement", "claude", None, 20, Some(0.9), None, Some(1.10));
        let machine_cheap = cost("implement", "codex", None, 12, Some(0.9), None, Some(0.40));
        let hint = cost_hint("implement", &("claude".into(), None), &[project_pick], &[machine_pick, machine_cheap], 10, &label).unwrap();
        assert!(hint.ends_with("on this computer"), "{hint}");
    }
}
