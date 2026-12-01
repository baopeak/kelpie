//! The cross-project task board (`tasks.json`): work the person, a phone, the CLI or an agent files for any project,
//! dispatched as a run when its turn comes. One task is one row; a dispatch is one run of it. The store rules are the
//! daemon's own: atomic writes, and a file that cannot be read is never overwritten with an empty one — the board is
//! then disabled and every call says why.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_TASKS: usize = 500;
pub const KEEP_FINISHED: usize = 200;
pub const MAX_DISPATCHES: usize = 20;
pub const MAX_TITLE: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardStatus {
    Inbox,
    Ready,
    Dispatched,
    NeedsYou,
    Done,
    Failed,
    Cancelled,
}

impl BoardStatus {
    pub fn finished(self) -> bool {
        matches!(self, BoardStatus::Done | BoardStatus::Failed | BoardStatus::Cancelled)
    }
    pub fn name(self) -> &'static str {
        match self {
            BoardStatus::Inbox => "inbox",
            BoardStatus::Ready => "ready",
            BoardStatus::Dispatched => "dispatched",
            BoardStatus::NeedsYou => "needs_you",
            BoardStatus::Done => "done",
            BoardStatus::Failed => "failed",
            BoardStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Dispatch {
    pub run_id: String,
    pub at: u64,
    /// running | done | failed | needs_you, as the run last mapped to the board.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardResult {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardTask {
    /// `k-<n>`, n monotonic in the file (never reused).
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    /// The absolute folder the run is created in, captured at filing time.
    pub cwd: String,
    pub title: String,
    pub spec: String,
    #[serde(default = "default_template")]
    pub template: String,
    #[serde(default = "default_priority")]
    pub priority: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<String>,
    #[serde(default)]
    pub approve: bool,
    #[serde(default)]
    pub approved: bool,
    pub created_by: String,
    pub status: BoardStatus,
    /// Two implement picks race the same spec, each in its own run and worktree (only with the `single` template);
    /// the person picks the result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub race: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// The second run of a race (the first is `run_id`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub race_runs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dispatches: Vec<Dispatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<BoardResult>,
    pub created_at: u64,
    pub updated_at: u64,
    /// Why it waits (a dependency failed, the budget is spent, no roster seat): shown on the row, gone when it moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn default_template() -> String {
    "plan_implement_review".into()
}
fn default_priority() -> String {
    "normal".into()
}

#[derive(Default, Serialize, Deserialize)]
struct BoardFile {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    tasks: Vec<BoardTask>,
}

pub struct Board {
    path: PathBuf,
    next: u64,
    pub tasks: Vec<BoardTask>,
    /// Some(reason) when the file could not be read: the board answers everything with it and writes nothing.
    disabled: Option<String>,
}

impl Board {
    pub fn load(dir: &Path) -> Board {
        let path = dir.join("tasks.json");
        match crate::persist::load_state_from(&path, |b| serde_json::from_slice::<BoardFile>(b), true) {
            Ok(Some(l)) => {
                let maxn = l.value.tasks.iter().filter_map(|t| t.id.strip_prefix("k-").and_then(|n| n.parse::<u64>().ok())).max().unwrap_or(0);
                Board { path, next: l.value.next.max(maxn + 1), tasks: l.value.tasks, disabled: None }
            }
            Ok(None) => Board { path, next: 1, tasks: Vec::new(), disabled: None },
            Err(e) => {
                tracing::warn!("task board disabled: tasks.json cannot be read: {e:#}");
                Board { path, next: 1, tasks: Vec::new(), disabled: Some(format!("the task board's file cannot be read ({e:#}); it is left as it is and nothing is written over it")) }
            }
        }
    }

    fn check(&self) -> Result<(), String> {
        match &self.disabled {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    pub fn disabled_reason(&self) -> Option<&str> {
        self.disabled.as_deref()
    }

    pub fn save(&self) -> Result<(), String> {
        self.check()?;
        let file = BoardFile { next: self.next, tasks: self.tasks.clone() };
        serde_json::to_vec_pretty(&file)
            .map_err(anyhow::Error::from)
            .and_then(|b| crate::persist::save_state(&self.path, &b))
            .map_err(|e| format!("{e:#}"))
    }

    /// The caps: at most MAX_TASKS rows, finished ones beyond the newest KEEP_FINISHED dropped oldest first.
    fn prune(&mut self) {
        let finished: Vec<usize> = self.tasks.iter().enumerate().filter(|(_, t)| t.status.finished()).map(|(i, _)| i).collect();
        // The list is in creation order, so the oldest finished sit at the front of it.
        let over_finished = finished.len().saturating_sub(KEEP_FINISHED);
        let mut drop_idx: Vec<usize> = finished.into_iter().take(over_finished).collect();
        while self.tasks.len() - drop_idx.len() > MAX_TASKS {
            if let Some(i) = (0..self.tasks.len()).find(|i| !drop_idx.contains(i) && self.tasks[*i].status.finished()) {
                drop_idx.push(i);
            } else {
                break;
            }
        }
        drop_idx.sort_unstable_by(|a, b| b.cmp(a));
        drop_idx.dedup();
        for i in drop_idx {
            self.tasks.remove(i);
        }
    }

    /// Files a task; the id it got. `owner` decides the approval rule: the person's tasks are ready at once
    /// (unless they ask to hold), an agent's wait in the inbox for a click.
    pub fn add(&mut self, mut task: BoardTask, owner: bool, now: u64) -> Result<String, String> {
        self.check()?;
        task.title = task.title.chars().take(MAX_TITLE).collect();
        task.spec = task.spec.chars().take(crate::subs::MAX_TASK).collect();
        if !matches!(task.template.as_str(), "single" | "plan_implement_review") {
            return Err("template is single or plan_implement_review".into());
        }
        if !matches!(task.priority.as_str(), "low" | "normal" | "high") {
            return Err("priority is low, normal or high".into());
        }
        if task.race && task.template != "single" {
            return Err("a race is run with the single template only".into());
        }
        for dep in &task.deps {
            if !self.tasks.iter().any(|t| &t.id == dep) {
                return Err(format!("no task {dep} on the board"));
            }
        }
        // No cycles: the new task is nobody's dependency yet (deps must exist already), so it can only loop through
        // itself in the future via update, which is rejected there.
        if task.deps.iter().any(|d| *d == task.id) {
            return Err("a task cannot depend on itself".into());
        }
        task.id = format!("k-{}", self.next);
        task.status = if owner && !task.approve { BoardStatus::Ready } else { BoardStatus::Inbox };
        task.approved = owner && !task.approve;
        task.created_at = now;
        task.updated_at = now;
        self.next += 1;
        let id = task.id.clone();
        self.tasks.push(task);
        self.prune();
        self.save()?;
        Ok(id)
    }

    pub fn get(&self, id: &str) -> Option<&BoardTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut BoardTask> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// inbox → ready (the person's click); anything else is an error.
    pub fn approve(&mut self, id: &str, now: u64) -> Result<(), String> {
        self.check()?;
        {
            let t = self.get_mut(id).ok_or_else(|| format!("no task {id}"))?;
            if t.status != BoardStatus::Inbox {
                return Err(format!("task {id} is {}, not waiting for approval", t.status.name()));
            }
            t.status = BoardStatus::Ready;
            t.approved = true;
            t.updated_at = now;
        }
        self.save()
    }

    /// failed/needs_you → ready for another dispatch; cancelled/done/inbox cannot.
    pub fn retry(&mut self, id: &str, now: u64) -> Result<(), String> {
        self.check()?;
        {
            let t = self.get_mut(id).ok_or_else(|| format!("no task {id}"))?;
            if !matches!(t.status, BoardStatus::Failed | BoardStatus::NeedsYou) {
                return Err(format!("only a failed task or one waiting for you can be retried ({id} is {})", t.status.name()));
            }
            t.status = BoardStatus::Ready;
            t.note = None;
            t.run_id = None;
            t.updated_at = now;
        }
        self.save()
    }

    /// Cancels any unfinished task; the run id it had (the caller cancels that run too).
    pub fn cancel(&mut self, id: &str, now: u64) -> Result<Option<String>, String> {
        self.check()?;
        let run = {
            let t = self.get_mut(id).ok_or_else(|| format!("no task {id}"))?;
            if t.status.finished() {
                return Err(format!("task {id} has already finished"));
            }
            t.status = BoardStatus::Cancelled;
            t.updated_at = now;
            t.run_id.clone()
        };
        self.save()?;
        Ok(run)
    }

    /// title/spec/priority/deps while the task is still the person's to shape (inbox or ready).
    pub fn update(&mut self, id: &str, title: Option<String>, spec: Option<String>, priority: Option<String>, deps: Option<Vec<String>>, now: u64) -> Result<(), String> {
        self.check()?;
        if let Some(p) = &priority {
            if !matches!(p.as_str(), "low" | "normal" | "high") {
                return Err("priority is low, normal or high".into());
            }
        }
        if let Some(deps) = &deps {
            for dep in deps {
                if dep == id {
                    return Err("a task cannot depend on itself".into());
                }
                if !self.tasks.iter().any(|t| &t.id == dep) {
                    return Err(format!("no task {dep} on the board"));
                }
                // A dep chain that leads back to `id` makes a loop.
                let mut look = vec![dep.clone()];
                let mut seen = vec![dep.clone()];
                while let Some(d) = look.pop() {
                    if d == id {
                        return Err("the dependencies would loop back on this task".into());
                    }
                    for up in self.tasks.iter().find(|t| t.id == d).map(|t| t.deps.clone()).unwrap_or_default() {
                        if !seen.contains(&up) {
                            seen.push(up.clone());
                            look.push(up);
                        }
                    }
                }
            }
        }
        {
            let t = self.get_mut(id).ok_or_else(|| format!("no task {id}"))?;
            if !matches!(t.status, BoardStatus::Inbox | BoardStatus::Ready) {
                return Err(format!("task {id} is {}: only an inbox or ready task can be edited", t.status.name()));
            }
            if let Some(title) = title {
                t.title = title.chars().take(MAX_TITLE).collect();
            }
            if let Some(spec) = spec {
                t.spec = spec.chars().take(crate::subs::MAX_TASK).collect();
            }
            if let Some(p) = priority {
                t.priority = p;
            }
            if let Some(deps) = deps {
                t.deps = deps;
            }
            t.updated_at = now;
        }
        self.save()
    }

    /// The ready tasks in dispatch order: the project's place in the person's ranking first (`project_order` gives
    /// each project's sort key), then priority (high first), then age.
    pub fn dispatch_order(&self, project_order: &dyn Fn(&str) -> (u8, u32)) -> Vec<String> {
        let mut ready: Vec<&BoardTask> = self.tasks.iter().filter(|t| t.status == BoardStatus::Ready).collect();
        let prio = |p: &str| match p {
            "high" => 0,
            "normal" => 1,
            _ => 2,
        };
        ready.sort_by(|a, b| {
            let pa = project_order(&a.project_id);
            let pb = project_order(&b.project_id);
            pa.cmp(&pb).then(prio(&a.priority).cmp(&prio(&b.priority))).then(a.created_at.cmp(&b.created_at))
        });
        ready.into_iter().map(|t| t.id.clone()).collect()
    }

    /// A finished dep that is not `done` strands its dependents: they need the person. The ids it moved.
    pub fn fail_stranded(&mut self, now: u64) -> Vec<String> {
        let mut moved = Vec::new();
        for i in 0..self.tasks.len() {
            if self.tasks[i].status != BoardStatus::Ready {
                continue;
            }
            let dep_note = self.tasks[i]
                .deps
                .iter()
                .find_map(|d| {
                    let dep = self.tasks.iter().find(|t| &t.id == d)?;
                    match dep.status {
                        BoardStatus::Failed => Some(format!("{} (\"{}\") failed; decide whether to retry it or cancel this one", dep.id, dep.title)),
                        BoardStatus::Cancelled => Some(format!("{} (\"{}\") was cancelled", dep.id, dep.title)),
                        _ => None,
                    }
                });
            if let Some(note) = dep_note {
                let t = &mut self.tasks[i];
                t.status = BoardStatus::NeedsYou;
                t.note = Some(note);
                t.updated_at = now;
                moved.push(t.id.clone());
            }
        }
        moved
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_of(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kelpie-board-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn task(title: &str) -> BoardTask {
        BoardTask {
            id: String::new(),
            project_id: "p1".into(),
            project_name: "P1".into(),
            cwd: "/x".into(),
            title: title.into(),
            spec: "do it".into(),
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

    #[test]
    fn filing_defaults_owner_ready_agent_inbox_and_ids_are_monotonic() {
        let dir = dir_of("filing");
        let mut b = Board::load(&dir);
        let id1 = b.add(task("mine"), true, 1).unwrap();
        assert_eq!(id1, "k-1");
        let t = b.get("k-1").unwrap();
        assert_eq!((t.status, t.approved), (BoardStatus::Ready, true), "the owner's tasks start without approval");
        let mut agent_task = task("theirs");
        agent_task.created_by = "session:s1".into();
        let id2 = b.add(agent_task, false, 2).unwrap();
        let t = b.get(&id2).unwrap();
        assert_eq!((t.status, t.approved), (BoardStatus::Inbox, false), "an agent's task waits for a click");
        let mut held = task("held");
        held.approve = true;
        b.add(held, true, 3).unwrap();
        assert_eq!(b.get("k-3").unwrap().status, BoardStatus::Inbox);
        // Reloaded: the ids never repeat.
        let mut b = Board::load(&dir);
        assert_eq!(b.add(task("next"), true, 4).unwrap(), "k-4");
        b.approve("k-2", 5).unwrap();
        assert_eq!(b.get("k-2").unwrap().status, BoardStatus::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deps_are_checked_and_cannot_loop() {
        let dir = dir_of("deps");
        let mut b = Board::load(&dir);
        b.add(task("a"), true, 1).unwrap();
        let mut with_dep = task("b");
        with_dep.deps = vec!["k-99".into()];
        assert!(b.add(with_dep, true, 2).unwrap_err().contains("no task k-99"));
        let mut with_dep = task("b");
        with_dep.deps = vec!["k-1".into()];
        b.add(with_dep, true, 2).unwrap();
        assert!(b.update("k-1", None, None, None, Some(vec!["k-1".into()]), 3).is_err(), "never on itself");
        assert!(b.update("k-1", None, None, None, Some(vec!["k-2".into()]), 3).unwrap_err().contains("loop"), "k-2 already depends on k-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_disables_the_board_and_is_never_written_over() {
        let dir = dir_of("broken");
        std::fs::write(dir.join("tasks.json"), b"not json").unwrap();
        let mut b = Board::load(&dir);
        assert!(b.disabled_reason().is_some());
        assert!(b.add(task("x"), true, 1).is_err());
        assert!(b.save().is_err());
        assert_eq!(std::fs::read(dir.join("tasks.json")).unwrap(), b"not json", "never overwritten");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_caps_drop_the_oldest_finished() {
        let dir = dir_of("caps");
        let mut b = Board::load(&dir);
        for i in 0..210 {
            let id = b.add(task("x"), true, i).unwrap();
            let t = b.get_mut(&id).unwrap();
            t.status = BoardStatus::Done;
        }
        b.save().unwrap();
        let b = Board::load(&dir);
        assert!(b.tasks.len() <= KEEP_FINISHED + 1, "{} rows", b.tasks.len());
        assert!(b.get("k-1").is_none(), "the oldest finished went");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_and_cancel_follow_the_statuses() {
        let dir = dir_of("retry");
        let mut b = Board::load(&dir);
        b.add(task("x"), true, 1).unwrap();
        assert!(b.retry("k-1", 2).is_err(), "a ready task is not retried");
        b.get_mut("k-1").unwrap().status = BoardStatus::Failed;
        b.retry("k-1", 2).unwrap();
        assert_eq!(b.get("k-1").unwrap().status, BoardStatus::Ready);
        let run = b.cancel("k-1", 3).unwrap();
        assert!(run.is_none());
        assert_eq!(b.get("k-1").unwrap().status, BoardStatus::Cancelled);
        assert!(b.cancel("k-1", 4).is_err(), "cancelled is finished");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_dependency_strands_its_dependents() {
        let dir = dir_of("stranded");
        let mut b = Board::load(&dir);
        b.add(task("base"), true, 1).unwrap();
        let mut t2 = task("dependent");
        t2.deps = vec!["k-1".into()];
        b.add(t2, true, 2).unwrap();
        b.get_mut("k-1").unwrap().status = BoardStatus::Failed;
        let moved = b.fail_stranded(3);
        assert_eq!(moved, vec!["k-2".to_string()]);
        let t = b.get("k-2").unwrap();
        assert_eq!(t.status, BoardStatus::NeedsYou);
        assert!(t.note.as_deref().unwrap().contains("failed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_order_is_project_then_priority_then_age() {
        let dir = dir_of("order");
        let mut b = Board::load(&dir);
        let mk = |b: &mut Board, project: &str, priority: &str, title: &str, at: u64| {
            let mut t = task(title);
            t.project_id = project.into();
            t.priority = priority.into();
            b.add(t, true, at).unwrap()
        };
        let low_first_project = mk(&mut b, "a", "low", "a-low", 1);
        let high_second_project = mk(&mut b, "b", "high", "b-high", 2);
        let normal_first_project = mk(&mut b, "a", "normal", "a-normal", 3);
        let order = |p: &str| if p == "a" { (0u8, 0u32) } else { (1, 0) };
        assert_eq!(b.dispatch_order(&order), vec![normal_first_project, low_first_project, high_second_project], "project rank first, then priority, then age");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
