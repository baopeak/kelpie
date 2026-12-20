//! The daemon's token ledger: what each agent session's conversation spent, read from the agent's own transcript (Claude's
//! `projects/<folder>/<conversation>.jsonl` and its sub-agents' files, Codex's `sessions/…/rollout-*-<thread>.jsonl`) with the
//! parsers the window uses (`kelpie_proto::usage`), so the two count the same.
//!
//! - **When:** a session's transcript is read from where the last read stopped when its turn ends. The window closed or open
//!   makes no difference.
//! - **What:** tokens in and out and the estimated cost at API prices, per hour and model. Only numbers are kept, never a line
//!   of the conversation (`usage-ledger.json`, the last 35 days).
//! - **Totals:** per session, per project and local day, and per project's 5-hour window. A window starts at the hour of the
//!   first use after a quiet one and lasts five hours, as the agents' own usage windows do (ccusage's blocks).
//! - **Budgets** (`resource_policy::Budget`): at 80 % a project is `warn`, at 100 % `over`. When the window's burn rate would
//!   spend its budget before the window ends, it is `pace`, with the time it would be spent. What waits or is refused for each
//!   is the daemon's (`Daemon::budget_hold`).
//!
//! An agent caches the conversation for a while (Claude's main conversations an hour, others five minutes): a session idle
//! longer reads it all again on its next turn, which [`cache_ttl_ms`] lets the mail hold avoid.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use kelpie_proto::usage::{FileUsage, Totals, UsageAgent};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::resource_policy::Budget;

const HOUR_MS: u64 = 3_600_000;
/// The length of an agent's usage window.
pub const WINDOW_MS: u64 = 5 * HOUR_MS;
/// Hours kept.
const KEEP_HOURS: u64 = 35 * 24;
/// At most this much of a transcript is read at once; the rest is read at the next turn.
const READ_AT_MOST: u64 = 64 << 20;
/// A burn rate is read over at least this long, so the first minutes of a window do not predict wildly.
const RATE_OVER_AT_LEAST_MS: u64 = 15 * 60_000;
/// Share of a budget that makes a project `warn`.
pub const WARN_AT: f64 = 0.8;

/// How long `agent` keeps a conversation cached between turns: Claude's main conversations an hour (measured), others five
/// minutes (Claude's sub-agents, and the default prompt cache of the other providers).
pub fn cache_ttl_ms(agent: &str) -> u64 {
    if agent == "claude" {
        HOUR_MS
    } else {
        5 * 60_000
    }
}

pub fn usage_agent(kind: &str) -> Option<UsageAgent> {
    match kind {
        "claude" => Some(UsageAgent::Claude),
        "codex" => Some(UsageAgent::Codex),
        "agy" => Some(UsageAgent::Agy),
        "omp" => Some(UsageAgent::Omp),
        _ => None,
    }
}

/// Logical identity of a transcript across account switches (`transcript_move` copies `<id>.jsonl`
/// from one account home to another while keeping the source backup). Keying by logical transcript
/// identity ensures byte offsets carry over seamlessly and switched conversations are never counted twice.
pub fn logical_file_key(agent: UsageAgent, file: &Path) -> String {
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    if !stem.is_empty() {
        match agent {
            UsageAgent::Claude => {
                if file.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("subagents") {
                    if let Some(conv) = file.parent().and_then(|p| p.parent()).and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                        return format!("claude:{conv}/subagents/{stem}");
                    }
                }
                return format!("claude:{stem}");
            }
            UsageAgent::Codex => {
                // Rollout filenames end with `-<36-char-uuid>`.
                let id = if stem.len() > 37 && stem.as_bytes()[stem.len() - 37] == b'-' {
                    let tail = &stem[stem.len() - 36..];
                    if tail.chars().all(|c| c.is_ascii_hexdigit() || c == '-') { tail } else { stem }
                } else {
                    stem
                };
                return format!("codex:{id}");
            }
            UsageAgent::Agy => {
                // `.../brain/<conv_id>/.system_generated/logs/transcript.jsonl`
                if let Some(conv) = file.parent().and_then(|p| p.parent()).and_then(|p| p.parent()).and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                    if !conv.is_empty() && conv != "brain" {
                        return format!("agy:{conv}");
                    }
                }
            }
            UsageAgent::Omp => return format!("omp:{stem}"),
        }
    }
    std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf()).to_string_lossy().into_owned()
}

/// Where the transcript of conversation `id` of `agent` is, under its config home `root` (`CLAUDE_CONFIG_DIR` /
/// `CODEX_HOME`, else the default): Claude's in the folder of `cwd` (a hook's `transcript_path` is taken first when it is
/// there), Codex's in its dated folders. `None` while there is none.
pub fn find_transcript(agent: UsageAgent, root: &Path, id: &str, cwd: &str, hook_path: Option<&str>) -> Option<PathBuf> {
    if (id.is_empty() && agent != UsageAgent::Omp)
        || id.len() > 200
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    match agent {
        UsageAgent::Claude => {
            let file = format!("{id}.jsonl");
            let hooked = hook_path
                .filter(|p| !p.split(['/', '\\']).any(|part| part == ".."))
                .map(PathBuf::from)
                .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some(file.as_str()) && p.starts_with(root.join("projects")) && p.is_file());
            hooked.or_else(|| Some(kelpie_proto::usage::claude_project_dir(root, cwd).join(&file)).filter(|p| p.is_file())).or_else(|| {
                std::fs::read_dir(root.join("projects")).ok()?.filter_map(|e| e.ok()).map(|e| e.path().join(&file)).find(|p| p.is_file())
            })
        }
        UsageAgent::Codex => {
            let suffix = format!("-{id}.jsonl");
            kelpie_proto::usage::find_rollout_by_date(root, id, &suffix).or_else(|| kelpie_proto::usage::find_rollout(&root.join("sessions"), &suffix, 0))
        }
        UsageAgent::Agy => {
            // `brain/<id>/.system_generated/logs/transcript.jsonl` under `~/.gemini/antigravity-cli` (the hook's own
            // `transcriptPath` names transcript_full.jsonl there and is taken first, as Claude's is).
            let hooked = hook_path
                .filter(|p| !p.split(['/', '\\']).any(|part| part == ".."))
                .map(PathBuf::from)
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n == "transcript.jsonl" || n == "transcript_full.jsonl") && p.starts_with(root.join("brain")) && p.is_file());
            hooked.or_else(|| Some(root.join("brain").join(id).join(".system_generated").join("logs").join("transcript.jsonl")).filter(|p| p.is_file()))
        }
        UsageAgent::Omp => {
            // OMP stores `<root>/<bucket>/<file>.jsonl` where line 1 is `{"type":"session","id":"<id>","cwd":"<cwd>",...}`
            // or filename carries `_{id}.jsonl`. Terminal OMP has no hook, so an empty `id` picks the newest transcript for `cwd`.
            let hooked = hook_path
                .filter(|p| !p.split(['/', '\\']).any(|part| part == ".."))
                .map(PathBuf::from)
                .filter(|p| p.starts_with(root) && p.is_file());
            let norm_cwd = |s: &str| {
                let flat = s.replace('\\', "/");
                let flat = flat.trim_end_matches('/');
                if cfg!(windows) { flat.to_lowercase() } else { flat.to_string() }
            };
            let want_cwd = norm_cwd(cwd);
            hooked.or_else(|| {
                let mut newest_for_cwd: Option<(std::time::SystemTime, PathBuf)> = None;
                for sub in std::fs::read_dir(root).ok()?.flatten() {
                    let dir = sub.path();
                    if !dir.is_dir() {
                        continue;
                    }
                    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                        let p = entry.path();
                        if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                            continue;
                        }
                        if !id.is_empty()
                            && p.file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s == id || s.ends_with(&format!("_{id}")))
                        {
                            return Some(p);
                        }
                        if let Ok(mut f) = std::fs::File::open(&p) {
                            let mut head = [0u8; 512];
                            let n = f.read(&mut head).unwrap_or(0);
                            if let Ok(s) = std::str::from_utf8(&head[..n]) {
                                if let Some(first) = s.lines().next() {
                                    if let Ok(v) = serde_json::from_str::<Value>(first) {
                                        if v["type"] == "session" {
                                            if !id.is_empty() && v["id"].as_str() == Some(id) {
                                                return Some(p);
                                            }
                                            if id.is_empty()
                                                && !want_cwd.is_empty()
                                                && v["cwd"].as_str().is_some_and(|c| norm_cwd(c) == want_cwd)
                                            {
                                                let mtime = entry
                                                    .metadata()
                                                    .and_then(|m| m.modified())
                                                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                                                if newest_for_cwd.as_ref().is_none_or(|(best, _)| mtime >= *best) {
                                                    newest_for_cwd = Some((mtime, p));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                newest_for_cwd.map(|(_, p)| p)
            })
        }
    }
}

/// The files of a Claude conversation's sub-agents, next to its transcript (`<id>/subagents/*.jsonl`): their cost is the
/// conversation's too.
fn subagent_files(main: &Path) -> Vec<PathBuf> {
    let dir = main.with_extension("").join("subagents");
    std::fs::read_dir(dir)
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).take(200).collect())
        .unwrap_or_default()
}

/// One transcript, read so far.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tracked {
    agent: String,
    session: String,
    project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    usage: FileUsage,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    files: BTreeMap<String, Tracked>,
    /// Something was counted since the last save.
    #[serde(skip)]
    dirty: bool,
}

/// A project's 5-hour window now.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Window {
    /// When it began and ends (ms); none when the project used nothing in the last five hours.
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub tokens: u64,
    pub usd: f64,
    /// What it spends an hour, over the window so far.
    pub tokens_per_hour: f64,
    pub usd_per_hour: f64,
}

/// How a project stands against its budget.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Standing {
    /// `ok`, `warn` (80 %), `pace` (the window's budget would be spent before it ends) or `over` (100 %).
    pub level: &'static str,
    /// The largest share of a limit used.
    pub share: f64,
    /// What reached it, in words: "today's $5.00", "this window's 2.0M tokens".
    pub what: Option<String>,
    /// When the window's budget would be spent at this rate (`pace`), and when the limit lifts (`over`: the window's end or
    /// the next local midnight).
    pub spent_at: Option<u64>,
    pub until: Option<u64>,
}

pub struct UsageLedger {
    path: Option<PathBuf>,
    state: Mutex<State>,
    /// Files being read now, and whether another turn ended meanwhile (the reader then reads once more).
    busy: Mutex<std::collections::HashMap<String, bool>>,
}

fn epoch_hour(key: &str) -> Option<u64> {
    key.split_once('|').and_then(|(h, _)| h.parse().ok())
}

fn tokens(t: &Totals) -> u64 {
    t.tokens_in + t.tokens_out
}

impl UsageLedger {
    pub fn open(path: Option<PathBuf>) -> UsageLedger {
        // The previous save when the file is damaged. When neither reads, a copy of the damaged file was kept aside, and the
        // ledger starts over.
        let state = match path.as_deref().map(crate::persist::load_state::<State>) {
            None => State::default(),
            Some(Ok(state)) => state.unwrap_or_default(),
            Some(Err(e)) => {
                tracing::warn!("usage ledger not read, starting over (the damaged file was kept aside): {e}");
                State::default()
            }
        };
        UsageLedger { path, state: Mutex::new(state), busy: Mutex::new(std::collections::HashMap::new()) }
    }

    /// Writes the ledger, without the hours older than what is kept.
    pub fn save(&self, now: u64) {
        let Some(path) = &self.path else { return };
        let bytes = {
            let mut s = self.state.lock();
            if !std::mem::take(&mut s.dirty) {
                return;
            }
            let oldest = now / HOUR_MS - KEEP_HOURS.min(now / HOUR_MS);
            for t in s.files.values_mut() {
                t.usage.buckets.retain(|k, _| epoch_hour(k).is_some_and(|h| h >= oldest));
            }
            // A file with nothing left in the kept hours, and not touched since, is forgotten.
            s.files.retain(|_, t| !t.usage.buckets.is_empty() || t.usage.mtime_ms / HOUR_MS >= oldest);
            serde_json::to_vec(&*s)
        };
        match bytes.map_err(anyhow::Error::from).and_then(|b| crate::persist::save_state(path, &b)) {
            Ok(()) => {}
            Err(e) => {
                // Tried again at the next save.
                self.state.lock().dirty = true;
                tracing::warn!("usage ledger not saved: {e:#}");
            }
        }
    }

    /// Reads what is new in the transcript `main` of session `session` (and its sub-agents' files), counted for `project`.
    /// Blocking: the caller is off the event loop. Returns whether anything was counted.
    #[cfg(test)]
    pub fn read(&self, agent: UsageAgent, main: &Path, session: &str, project: &str) -> bool {
        self.read_for_account(agent, main, session, project, None)
    }

    /// Reads new transcript bytes for `session` and tags the measured spend with `account` (when known).
    pub fn read_for_account(&self, agent: UsageAgent, main: &Path, session: &str, project: &str, account: Option<&str>) -> bool {
        let mut files = vec![main.to_path_buf()];
        if agent == UsageAgent::Claude {
            files.extend(subagent_files(main));
        }
        let mut changed = false;
        for file in files {
            changed |= self.read_file(agent, &file, session, project, account);
        }
        changed
    }

    fn read_file(&self, agent: UsageAgent, file: &Path, session: &str, project: &str, account: Option<&str>) -> bool {
        let key = logical_file_key(agent, file);
        let legacy_key = file.to_string_lossy().into_owned();
        {
            let mut busy = self.busy.lock();
            if let Some(again) = busy.get_mut(&key) {
                // Being read: its reader reads once more when it is done, so this turn's lines are not lost.
                *again = true;
                return false;
            }
            busy.insert(key.clone(), false);
        }
        let name = match agent {
            UsageAgent::Claude => "claude",
            UsageAgent::Codex => "codex",
            UsageAgent::Omp => "omp",
            UsageAgent::Agy => "agy",
        };
        let mut changed = false;
        loop {
            let prev = {
                let mut s = self.state.lock();
                if let Some(existing) = s.files.get(&key).cloned() {
                    Some(existing)
                } else if key != legacy_key {
                    let migrated = s.files.remove(&legacy_key);
                    if let Some(ref m) = migrated {
                        s.files.insert(key.clone(), m.clone());
                        s.dirty = true;
                    }
                    migrated
                } else {
                    None
                }
            };
            if let Some(usage) = advance(agent, file, prev.as_ref().map(|t| &t.usage)) {
                let acct = account.map(str::to_string).or_else(|| prev.as_ref().and_then(|p| p.account.clone()));
                if prev.as_ref().is_none_or(|p| p.usage.offset != usage.offset || p.account != acct) {
                    changed = prev.as_ref().is_none_or(|p| p.usage.offset != usage.offset);
                    let mut s = self.state.lock();
                    s.files.insert(key.clone(), Tracked { agent: name.into(), session: session.into(), project: project.into(), account: acct, usage });
                    s.dirty = true;
                }
            }
            let mut busy = self.busy.lock();
            if busy.get(&key) == Some(&true) {
                busy.insert(key.clone(), false);
                continue;
            }
            busy.remove(&key);
            break;
        }
        changed
    }

    /// Hours → totals of what `keep` selects, summed over files and models.
    fn hours(&self, keep: impl Fn(&Tracked) -> bool) -> BTreeMap<u64, Totals> {
        let s = self.state.lock();
        let mut out: BTreeMap<u64, Totals> = BTreeMap::new();
        for t in s.files.values().filter(|t| keep(t)) {
            for (k, v) in &t.usage.buckets {
                if let Some(h) = epoch_hour(k) {
                    out.entry(h).or_default().add(v);
                }
            }
        }
        out
    }

    /// Everything session `id` spent.
    pub fn session_totals(&self, id: &str) -> Totals {
        let mut sum = Totals::default();
        for t in self.hours(|t| t.session == id).values() {
            sum.add(t);
        }
        sum
    }

    /// What `project` spent since `since` (ms).
    pub fn project_since(&self, project: &str, since: u64) -> Totals {
        let mut sum = Totals::default();
        for t in self.hours(|t| t.project == project).range(since / HOUR_MS..).map(|(_, t)| t) {
            sum.add(t);
        }
        sum
    }

    /// What every session of `agent` spent since `since` (ms), whichever project: the status bar's "measured by Kelpie" line
    /// for an agent whose provider says no limit.
    pub fn agent_since(&self, agent: &str, since: u64) -> Totals {
        let mut sum = Totals::default();
        for t in self.hours(|t| t.agent == agent).range(since / HOUR_MS..).map(|(_, t)| t) {
            sum.add(t);
        }
        sum
    }

    /// Every agent with something counted.
    pub fn agents(&self) -> Vec<String> {
        let s = self.state.lock();
        let mut out: Vec<String> = s.files.values().map(|t| t.agent.clone()).collect();
        out.sort();
        out.dedup();
        out
    }

    /// Per agent, what it spent today (from `day_start`) and over the last seven days, for `usage.get`.
    pub fn agents_json(&self, now: u64, day_start: u64) -> Value {
        let week_start = now.saturating_sub(7 * 24 * HOUR_MS);
        let one = |t: Totals| json!({"tokens": tokens(&t), "usd": t.cost, "unpriced": t.unpriced});
        let map: serde_json::Map<String, Value> = self
            .agents()
            .into_iter()
            .map(|a| {
                let v = json!({"today": one(self.agent_since(&a, day_start)), "week": one(self.agent_since(&a, week_start))});
                (a, v)
            })
            .collect();
        Value::Object(map)
    }

    /// Per `(agent, account)`, what it spent today and over the last seven days, for `usage.get`.
    pub fn accounts_json(&self, now: u64, day_start: u64) -> Value {
        let week_start = now.saturating_sub(7 * 24 * HOUR_MS);
        let one = |t: Totals| json!({"tokens": tokens(&t), "usd": t.cost, "unpriced": t.unpriced});
        let pairs: Vec<(String, String)> = {
            let s = self.state.lock();
            let mut list: Vec<(String, String)> = s
                .files
                .values()
                .map(|t| (t.agent.clone(), t.account.clone().unwrap_or_else(|| "default".into())))
                .collect();
            list.sort();
            list.dedup();
            list
        };
        let mut map = serde_json::Map::new();
        for (agent, acct) in pairs {
            let sum_since = |since: u64| {
                let mut sum = Totals::default();
                for t in self.hours(|t| t.agent == agent && t.account.as_deref().unwrap_or("default") == acct).range(since / HOUR_MS..).map(|(_, t)| t) {
                    sum.add(t);
                }
                sum
            };
            map.insert(format!("{agent}:{acct}"), json!({"today": one(sum_since(day_start)), "week": one(sum_since(week_start))}));
        }
        Value::Object(map)
    }

    /// `project`'s 5-hour window at `now`.
    pub fn window(&self, project: &str, now: u64) -> Window {
        window_of(&self.hours(|t| t.project == project), now)
    }

    /// Every project with something counted.
    pub fn projects(&self) -> Vec<String> {
        let s = self.state.lock();
        let mut out: Vec<String> = s.files.values().map(|t| t.project.clone()).collect();
        out.sort();
        out.dedup();
        out
    }

    /// The project's numbers and standing for `usage.get`.
    pub fn project_json(&self, project: &str, budget: Option<&Budget>, now: u64, day_start: u64, next_day: u64) -> Value {
        let today = self.project_since(project, day_start);
        let window = self.window(project, now);
        let standing = budget.map(|b| standing(b, &today, &window, now, next_day));
        json!({"today": {"tokens": tokens(&today), "usd": today.cost, "unpriced": today.unpriced}, "window": window, "budget": budget, "standing": standing})
    }
}

/// The window that holds `now` among `hours` (epoch hour → totals): windows start at the hour of the first use after the
/// last window ended, and last [`WINDOW_MS`].
pub fn window_of(hours: &BTreeMap<u64, Totals>, now: u64) -> Window {
    // From the first hour kept: in continuous use every window follows the last, so where this one starts depends on the
    // first (at most 35 days of hours).
    let mut start: Option<u64> = None;
    for (&h, t) in hours.range(..=now / HOUR_MS) {
        if tokens(t) == 0 && t.cost == 0.0 {
            continue;
        }
        let at = h * HOUR_MS;
        if start.is_none_or(|s| at >= s + WINDOW_MS) {
            start = Some(at);
        }
    }
    let Some(start) = start.filter(|s| now < s + WINDOW_MS) else { return Window::default() };
    let mut sum = Totals::default();
    for t in hours.range(start / HOUR_MS..=now / HOUR_MS).map(|(_, t)| t) {
        sum.add(t);
    }
    let hours_in = (now.saturating_sub(start)).max(RATE_OVER_AT_LEAST_MS) as f64 / HOUR_MS as f64;
    Window {
        start: Some(start),
        end: Some(start + WINDOW_MS),
        tokens: tokens(&sum),
        usd: sum.cost,
        tokens_per_hour: tokens(&sum) as f64 / hours_in,
        usd_per_hour: sum.cost / hours_in,
    }
}

fn money(usd: f64) -> String {
    format!("${usd:.2}")
}

fn count(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M tokens", n as f64 / 1e6),
        n if n >= 1_000 => format!("{}k tokens", n / 1000),
        n => format!("{n} tokens"),
    }
}

/// How `today` and `window` stand against budget `b` at `now` (`next_day`: the next local midnight).
pub fn standing(b: &Budget, today: &Totals, window: &Window, now: u64, next_day: u64) -> Standing {
    // (share used, words, when it lifts)
    let mut uses: Vec<(f64, String, Option<u64>)> = Vec::new();
    if let Some(l) = b.day_usd {
        uses.push((today.cost / l, format!("today's {}", money(l)), Some(next_day)));
    }
    if let Some(l) = b.day_tokens {
        uses.push((tokens(today) as f64 / l as f64, format!("today's {}", count(l)), Some(next_day)));
    }
    if let Some(l) = b.window_usd {
        uses.push((window.usd / l, format!("this window's {}", money(l)), window.end));
    }
    if let Some(l) = b.window_tokens {
        uses.push((window.tokens as f64 / l as f64, format!("this window's {}", count(l)), window.end));
    }
    let Some((share, what, until)) = uses.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)) else {
        return Standing { level: "ok", share: 0.0, what: None, spent_at: None, until: None };
    };
    if share >= 1.0 {
        return Standing { level: "over", share, what: Some(what), spent_at: None, until };
    }
    // At this window's rate, when its budget is spent: before the window ends is `pace`.
    let spent_at = window.end.and_then(|end| {
        let left_usd = b.window_usd.map(|l| (l - window.usd) / window.usd_per_hour);
        let left_tokens = b.window_tokens.map(|l| (l as f64 - window.tokens as f64) / window.tokens_per_hour);
        let hours = [left_usd, left_tokens].into_iter().flatten().filter(|h| h.is_finite() && *h >= 0.0).min_by(f64::total_cmp)?;
        let at = now + (hours * HOUR_MS as f64) as u64;
        (at < end).then_some(at)
    });
    let level = if spent_at.is_some() {
        "pace"
    } else if share >= WARN_AT {
        "warn"
    } else {
        "ok"
    };
    Standing { level, share, what: Some(what), spent_at, until: None }
}

/// Reads complete lines of `file` from where `prev` stopped (from the start when the file is new, shorter, or another one).
fn advance(agent: UsageAgent, file: &Path, prev: Option<&FileUsage>) -> Option<FileUsage> {
    let meta = std::fs::metadata(file).ok()?;
    let len = meta.len();
    let mtime = meta.modified().ok().map_or(0, kelpie_proto::time::epoch_ms);
    // Where it stopped must still be the end of a line: a file written anew (shorter, or other lines) is counted afresh.
    // The old buckets are dropped on purpose: keeping them would count a file rewritten with its earlier lines twice,
    // which is worse than under-counting a rare in-place rewrite.
    let at_line_end = |offset: u64| {
        offset == 0
            || std::fs::File::open(file).ok().and_then(|mut f| {
                f.seek(SeekFrom::Start(offset - 1)).ok()?;
                let mut b = [0u8; 1];
                f.read_exact(&mut b).ok()?;
                Some(b[0] == b'\n')
            }) == Some(true)
    };
    let mut usage = match prev {
        Some(p) if p.offset <= len && at_line_end(p.offset) => p.clone(),
        _ => FileUsage::empty(mtime, len),
    };
    if usage.offset == len {
        return Some(usage);
    }
    let mut f = std::fs::File::open(file).ok()?;
    f.seek(SeekFrom::Start(usage.offset)).ok()?;
    let mut buf = Vec::new();
    f.take((len - usage.offset).min(READ_AT_MOST)).read_to_end(&mut buf).ok()?;
    // Only up to the last complete line: the agent may be writing the next one.
    let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { return Some(usage) };
    for line in buf[..end].split(|b| *b == b'\n') {
        if let Ok(line) = std::str::from_utf8(line) {
            let line = line.trim_end_matches('\r');
            if !line.is_empty() {
                usage.feed_line(agent, line);
            }
        }
    }
    usage.offset += end as u64 + 1;
    usage.len = len;
    usage.mtime_ms = mtime;
    Some(usage)
}

/// Hour totals for tests and the window: `(epoch hour, tokens, usd)`.
#[cfg(test)]
fn hours_from(rows: &[(u64, u64, f64)]) -> BTreeMap<u64, Totals> {
    rows.iter().map(|&(h, t, c)| (h, Totals { tokens_in: t, tokens_out: 0, cost: c, unpriced: 0 })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = HOUR_MS;

    #[test]
    fn a_window_starts_at_the_first_use_after_a_quiet_one_and_lasts_five_hours() {
        let base = 500_000; // an epoch hour
        let hours = hours_from(&[(base, 100, 1.0), (base + 2, 300, 3.0), (base + 6, 50, 0.5)]);
        // Inside the first window: its first two hours count.
        let w = window_of(&hours, (base + 3) * H);
        assert_eq!((w.start, w.end, w.tokens), (Some(base * H), Some((base + 5) * H), 400));
        assert!((w.usd_per_hour - 4.0 / 3.0).abs() < 1e-9);
        // The use at hour 6 began a new one.
        let w = window_of(&hours, (base + 6) * H + 30 * 60_000);
        assert_eq!((w.start, w.tokens), (Some((base + 6) * H), 50));
        // Five quiet hours later: none.
        assert_eq!(window_of(&hours, (base + 12) * H), Window::default());
        // In continuous use each window follows the last: hours 0..14 used make windows at 0, 5 and 10.
        let busy = hours_from(&(0..14).map(|i| (base + i, 10, 0.1)).collect::<Vec<_>>());
        assert_eq!(window_of(&busy, (base + 13) * H).start, Some((base + 10) * H));
    }

    #[test]
    fn a_budget_warns_at_80_percent_is_over_at_100_and_says_when_the_pace_would_spend_it() {
        let now = 1_000 * H;
        let next_day = now + 10 * H;
        let day = Budget { day_usd: Some(10.0), ..Default::default() };
        let spent = |usd: f64| Totals { cost: usd, ..Default::default() };
        assert_eq!(standing(&day, &spent(5.0), &Window::default(), now, next_day).level, "ok");
        assert_eq!(standing(&day, &spent(8.5), &Window::default(), now, next_day).level, "warn");
        let over = standing(&day, &spent(10.0), &Window::default(), now, next_day);
        assert_eq!((over.level, over.until, over.what.as_deref()), ("over", Some(next_day), Some("today's $10.00")));
        // A window an hour in with $3 spent, budget $6: spent in another hour, before the window ends in four.
        let window = Window { start: Some(now - H), end: Some(now + 4 * H), tokens: 0, usd: 3.0, tokens_per_hour: 0.0, usd_per_hour: 3.0 };
        let pace = standing(&Budget { window_usd: Some(6.0), ..Default::default() }, &Totals::default(), &window, now, next_day);
        assert_eq!((pace.level, pace.spent_at), ("pace", Some(now + H)));
        // A slow window keeps its budget to the end.
        let slow = Window { usd_per_hour: 0.5, ..window.clone() };
        assert_eq!(standing(&Budget { window_usd: Some(6.0), ..Default::default() }, &Totals::default(), &slow, now, next_day).level, "ok");
        assert_eq!(standing(&Budget::default(), &spent(100.0), &window, now, next_day).level, "ok", "no budget, no limit");
    }

    #[test]
    fn a_transcript_is_read_from_where_it_stopped_and_counted_once() {
        let dir = std::env::temp_dir().join(format!("kelpie-usage-ledger-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("c.jsonl");
        let line = |id: &str, out: u64| {
            format!(
                r#"{{"type":"assistant","timestamp":"2026-11-28T10:00:00Z","requestId":"r-{id}","message":{{"id":"{id}","model":"claude-sonnet-4-6","usage":{{"input_tokens":100,"output_tokens":{out},"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}}}}"#
            )
        };
        std::fs::write(&file, format!("{}\n{}\n", line("m1", 10), line("m1", 10))).unwrap();
        let ledger = UsageLedger::open(Some(dir.join("ledger.json")));
        assert!(ledger.read(UsageAgent::Claude, &file, "s", "p"));
        let first = ledger.session_totals("s");
        assert_eq!((first.tokens_in, first.tokens_out), (100, 10), "the same message twice is counted once");
        assert!(!ledger.read(UsageAgent::Claude, &file, "s", "p"), "nothing new");
        // A line being written is left for the next read.
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        write!(f, "{}\n{}", line("m2", 5), &line("m3", 7)[..20]).unwrap();
        drop(f);
        assert!(ledger.read(UsageAgent::Claude, &file, "s", "p"));
        assert_eq!(ledger.session_totals("s").tokens_out, 15);
        assert!(ledger.session_totals("s").cost > 0.0, "priced");
        // Saved and read back: it goes on from where it was.
        ledger.save(kelpie_proto::usage::parse_iso_ms("2026-11-28T12:00:00Z").unwrap());
        let again = UsageLedger::open(Some(dir.join("ledger.json")));
        assert_eq!(again.session_totals("s").tokens_out, 15);
        assert!(!again.read(UsageAgent::Claude, &file, "s", "p"));
        assert_eq!(again.projects(), vec!["p".to_string()]);
        // Per agent, whichever project: the whole conversation, and nothing for an agent that spent nothing.
        assert_eq!((again.agents(), again.agent_since("claude", 0).tokens_out, again.agent_since("codex", 0).tokens_out), (vec!["claude".to_string()], 15, 0));
        let at = kelpie_proto::usage::parse_iso_ms("2026-11-28T12:00:00Z").unwrap();
        let agents = again.agents_json(at, at - 3 * H);
        assert_eq!((agents["claude"]["today"]["tokens"].as_u64(), agents["claude"]["week"]["tokens"].as_u64()), (Some(215), Some(215)));
        assert_eq!(again.agents_json(at + 8 * 24 * H, at)["claude"]["week"]["tokens"].as_u64(), Some(0), "older than a week");
        // Written anew (another conversation in the same file): counted afresh, not from the old offset.
        std::fs::write(&file, format!("{}\n", line("n1", 3))).unwrap();
        assert!(again.read(UsageAgent::Claude, &file, "s", "p"));
        assert_eq!(again.session_totals("s").tokens_out, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcripts_are_found_where_each_agent_keeps_them() {
        let dir = std::env::temp_dir().join(format!("kelpie-usage-find-{}", uuid::Uuid::new_v4()));
        let claude = kelpie_proto::usage::claude_project_dir(&dir, "D:\\Work\\app").join("abc-1.jsonl");
        std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
        std::fs::write(&claude, "").unwrap();
        assert_eq!(find_transcript(UsageAgent::Claude, &dir, "abc-1", "D:\\Work\\app", None).as_deref(), Some(claude.as_path()));
        assert_eq!(find_transcript(UsageAgent::Claude, &dir, "abc-1", "elsewhere", None).as_deref(), Some(claude.as_path()), "by id in any folder");
        assert!(find_transcript(UsageAgent::Claude, &dir, "../x", "D:\\Work\\app", None).is_none());
        let sneaky = format!("{}/projects/../abc-1.jsonl", dir.display());
        assert_eq!(find_transcript(UsageAgent::Claude, &dir, "abc-1", "D:\\Work\\app", Some(&sneaky)).as_deref(), Some(claude.as_path()), "a path with .. is not taken");
        // A hook's path outside the config home is not taken.
        assert_eq!(find_transcript(UsageAgent::Claude, &dir, "abc-1", "D:\\Work\\app", Some("C:/elsewhere/abc-1.jsonl")).as_deref(), Some(claude.as_path()));
        let codex = dir.join("sessions").join("2026").join("11").join("28").join("rollout-2026-11-28T10-00-00-0193f1c2-aaaa-7bbb-8ccc-000000000001.jsonl");
        std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
        std::fs::write(&codex, "").unwrap();
        assert_eq!(find_transcript(UsageAgent::Codex, &dir, "0193f1c2-aaaa-7bbb-8ccc-000000000001", "", None).as_deref(), Some(codex.as_path()));
        let omp_dir = dir.join("omp-sessions").join("bucket1");
        std::fs::create_dir_all(&omp_dir).unwrap();
        let omp_file = omp_dir.join("sess-1.jsonl");
        std::fs::write(&omp_file, "{\"type\":\"session\",\"id\":\"omp-conv-1\"}\n").unwrap();
        assert_eq!(find_transcript(UsageAgent::Omp, &dir.join("omp-sessions"), "omp-conv-1", "", None).as_deref(), Some(omp_file.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_a_conversation_between_account_homes_never_double_counts_tokens() {
        let dir = std::env::temp_dir().join(format!("kelpie-usage-switch-{}", uuid::Uuid::new_v4()));
        let acc_a = kelpie_proto::usage::claude_project_dir(&dir.join("acc-a"), "D:\\Work\\app").join("conv-123.jsonl");
        let acc_b = kelpie_proto::usage::claude_project_dir(&dir.join("acc-b"), "D:\\Work\\app").join("conv-123.jsonl");
        std::fs::create_dir_all(acc_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(acc_b.parent().unwrap()).unwrap();
        let line = |id: &str, out: u64| {
            format!(
                r#"{{"type":"assistant","timestamp":"2026-11-28T10:00:00Z","message":{{"id":"{id}","model":"claude-opus-4-6","usage":{{"input_tokens":100,"output_tokens":{out}}}}}}}"#
            )
        };
        let turn1 = format!("{}\n", line("m1", 20));
        std::fs::write(&acc_a, &turn1).unwrap();
        let ledger = UsageLedger::open(None);
        assert!(ledger.read_for_account(UsageAgent::Claude, &acc_a, "s1", "proj", Some("acc-a")));
        assert_eq!(ledger.session_totals("s1").tokens_out, 20);

        // `transcript_move` copies `acc_a` to `acc_b`, then turn 2 appends to `acc_b`.
        let turn1_and_2 = format!("{}{}\n", turn1, line("m2", 30));
        std::fs::write(&acc_b, &turn1_and_2).unwrap();
        assert!(ledger.read_for_account(UsageAgent::Claude, &acc_b, "s1", "proj", Some("acc-b")));
        // Must equal 20 + 30 = 50 (NOT 20 + 20 + 30 = 70!).
        assert_eq!(ledger.session_totals("s1").tokens_out, 50);
        assert_eq!(ledger.project_since("proj", 0).tokens_out, 50);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
