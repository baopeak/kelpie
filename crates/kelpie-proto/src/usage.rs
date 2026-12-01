//! Usage of one agent conversation, read from the agent's own transcript: the price table, the
//! three transcript formats (Claude Code, Codex rollouts, OMP sessions) and the per-file aggregate
//! that is fed one line at a time. All of it is pure (no file layout, no caching), so the desktop
//! bridge and the daemon count the same way. A line that does not look like a usage record is
//! skipped, one that looks like it but does not parse is counted (and logged) so format drift shows
//! up instead of silently hiding numbers.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The agents whose transcripts are understood.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UsageAgent {
    Claude,
    Codex,
    Omp,
    Agy,
}

/// RFC 3339 / ISO-8601 UTC timestamp → ms (enough of the format the transcripts use).
pub fn parse_iso_ms(s: &str) -> Option<u64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, mo, da) = (d.next()??, d.next()??, d.next()??);
    let time: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ':' || *c == '.').collect();
    let mut t = time.split(':');
    let (h, mi) = (t.next()?.parse::<i64>().ok()?, t.next()?.parse::<i64>().ok()?);
    let sec: f64 = t.next().unwrap_or("0").parse().ok()?;
    let offset = &rest[time.len()..];
    let off_min = match offset {
        "" | "Z" | "z" => 0,
        o => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let mut p = o.get(1..)?.split(':');
            sign * (p.next()?.parse::<i64>().ok()? * 60 + p.next().unwrap_or("0").parse::<i64>().ok()?)
        }
    };
    // Days from civil (Howard Hinnant's algorithm).
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + da - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let secs = days * 86400 + h * 3600 + mi * 60 - off_min * 60;
    u64::try_from(secs).ok().map(|s| s * 1000 + (sec * 1000.0) as u64)
}

/// Most a single update reads from the end of a transcript.
pub const TAIL_BYTES: u64 = 64 * 1024;

// ---------- prices ----------

#[derive(Deserialize)]
struct Rates {
    input: f64,
    output: f64,
    cache_read: f64,
}

#[derive(Deserialize)]
struct PriceRow {
    models: Vec<String>,
    #[serde(flatten)]
    rates: Rates,
    /// Context window in tokens.
    context: u64,
    /// Prompts longer than this are billed at `long` rates.
    #[serde(default)]
    long_prompt_over: Option<u64>,
    #[serde(default)]
    long: Option<Rates>,
}

#[derive(Deserialize)]
struct PriceFile {
    claude: Vec<PriceRow>,
}

static PRICES: LazyLock<(Vec<PriceRow>, HashMap<String, usize>)> = LazyLock::new(|| {
    let file: PriceFile = serde_json::from_str(include_str!("pricing.json")).expect("pricing.json is valid");
    let index = file.claude.iter().enumerate().flat_map(|(i, r)| r.models.iter().map(move |m| (m.clone(), i))).collect();
    (file.claude, index)
});

/// `claude-opus-4-8[1m]` / `claude-haiku-4-5-20251001` / `anthropic.claude-sonnet-4.6` → `opus-4-8`…
pub fn normalize_model(id: &str) -> String {
    let lower = id.to_ascii_lowercase();
    let base = lower.split('[').next().unwrap_or("");
    let base = base.find("claude-").map_or(base, |i| &base[i + 7..]);
    let base = base.strip_suffix("-latest").unwrap_or(base);
    let base = match base.rsplit_once('-') {
        Some((head, tail)) if tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => base,
    };
    base.replace('.', "-")
}

fn price_of(model: &str) -> Option<&'static PriceRow> {
    let (rows, index) = &*PRICES;
    index.get(&normalize_model(model)).map(|&i| &rows[i])
}

/// The rates that apply to a prompt of `prompt` tokens.
fn rates_for(row: &PriceRow, prompt: u64) -> &Rates {
    match (&row.long, row.long_prompt_over) {
        (Some(long), Some(over)) if prompt > over => long,
        _ => &row.rates,
    }
}

/// API-price estimate of one Claude message, in USD.
fn claude_cost(row: &PriceRow, input: u64, cache_read: u64, write_5m: u64, write_1h: u64, output: u64) -> f64 {
    let r = rates_for(row, input + cache_read + write_5m + write_1h);
    (input as f64 * r.input + cache_read as f64 * r.cache_read + write_5m as f64 * r.input * 1.25 + write_1h as f64 * r.input * 2.0 + output as f64 * r.output) / 1e6
}

// ---------- one usage record ----------

/// What one transcript line says about usage.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    /// Message id: Claude repeats the same message (and usage) on one line per content block.
    pub id: Option<String>,
    pub ts_ms: Option<u64>,
    pub model: Option<String>,
    /// All prompt tokens (cache reads and writes included) and generated tokens.
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Codex reports running totals; the aggregate takes differences.
    pub cumulative: bool,
    /// Price of this record: an estimate for Claude, the agent's own number for OMP.
    pub cost: Option<f64>,
    /// USD per generated token at this record's prompt tier (Claude): a message repeated with more
    /// output costs that much more.
    pub out_rate: Option<f64>,
    /// Context in use after this record, and its window when known.
    pub context: Option<(u64, Option<u64>)>,
}

#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "isSidechain")]
    sidechain: Option<bool>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    id: Option<String>,
    model: Option<String>,
    usage: Option<ClaudeUsage>,
}

#[derive(Deserialize)]
struct ClaudeUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    cache_creation: Option<ClaudeCacheCreation>,
}

#[derive(Deserialize)]
struct ClaudeCacheCreation {
    ephemeral_5m_input_tokens: Option<u64>,
    ephemeral_1h_input_tokens: Option<u64>,
}

fn parse_claude(line: &str) -> Result<Option<Sample>, serde_json::Error> {
    let l: ClaudeLine = serde_json::from_str(line)?;
    if l.kind.as_deref() != Some("assistant") {
        return Ok(None);
    }
    let Some(msg) = l.message else { return Ok(None) };
    let Some(u) = msg.usage else { return Ok(None) };
    // `<synthetic>`: Claude Code's own messages (errors, interruptions), not API calls.
    if msg.model.as_deref().is_some_and(|m| m.starts_with('<')) {
        return Ok(None);
    }
    let (input, output, read) = (u.input_tokens.unwrap_or(0), u.output_tokens.unwrap_or(0), u.cache_read_input_tokens.unwrap_or(0));
    let total_write = u.cache_creation_input_tokens.unwrap_or(0);
    let (w5, w1) = match u.cache_creation {
        Some(c) if c.ephemeral_5m_input_tokens.is_some() || c.ephemeral_1h_input_tokens.is_some() => {
            (c.ephemeral_5m_input_tokens.unwrap_or(0), c.ephemeral_1h_input_tokens.unwrap_or(0))
        }
        _ => (total_write, 0),
    };
    let (tokens_in, tokens_out) = (input + read + w5 + w1, output);
    let price = msg.model.as_deref().and_then(price_of);
    // A sidechain line (older layouts wrote sub-agents into the main file) is billed but is not the
    // main conversation's context.
    let context = (!l.sidechain.unwrap_or(false) && tokens_in + tokens_out > 0).then(|| (tokens_in + tokens_out, price.map(|r| r.context)));
    Ok(Some(Sample {
        id: msg.id.or(l.request_id),
        ts_ms: l.timestamp.as_deref().and_then(parse_iso_ms),
        model: msg.model,
        tokens_in,
        tokens_out,
        cumulative: false,
        cost: price.map(|r| claude_cost(r, input, read, w5, w1, output)),
        out_rate: price.map(|r| rates_for(r, input + read + w5 + w1).output / 1e6),
        context,
    }))
}

#[derive(Deserialize)]
struct OmpLine {
    id: Option<String>,
    timestamp: Option<String>,
    message: Option<OmpMessage>,
}

#[derive(Deserialize)]
struct OmpMessage {
    role: Option<String>,
    model: Option<String>,
    usage: Option<OmpUsage>,
    #[serde(rename = "contextSnapshot")]
    context_snapshot: Option<OmpSnapshot>,
}

#[derive(Deserialize)]
struct OmpUsage {
    input: Option<u64>,
    output: Option<u64>,
    #[serde(rename = "cacheRead")]
    cache_read: Option<u64>,
    #[serde(rename = "cacheWrite")]
    cache_write: Option<u64>,
    cost: Option<OmpCost>,
}

#[derive(Deserialize)]
struct OmpCost {
    total: Option<f64>,
}

#[derive(Deserialize)]
struct OmpSnapshot {
    #[serde(rename = "promptTokens")]
    prompt_tokens: Option<u64>,
}

fn parse_omp(line: &str) -> Result<Option<Sample>, serde_json::Error> {
    let l: OmpLine = serde_json::from_str(line)?;
    let Some(msg) = l.message else { return Ok(None) };
    let (true, Some(u)) = (msg.role.as_deref() == Some("assistant"), msg.usage) else { return Ok(None) };
    let tokens_in = u.input.unwrap_or(0) + u.cache_read.unwrap_or(0) + u.cache_write.unwrap_or(0);
    // OMP records no window: the ring stays hidden, the numbers are still shown.
    let context = msg.context_snapshot.and_then(|c| c.prompt_tokens).map(|p| (p, None));
    Ok(Some(Sample {
        id: l.id,
        ts_ms: l.timestamp.as_deref().and_then(parse_iso_ms),
        model: msg.model,
        tokens_in,
        tokens_out: u.output.unwrap_or(0),
        cumulative: false,
        cost: u.cost.and_then(|c| c.total),
        out_rate: None,
        context,
    }))
}

#[derive(Deserialize)]
struct CodexLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    model: Option<String>,
    info: Option<CodexInfo>,
}

#[derive(Deserialize)]
struct CodexInfo {
    total_token_usage: Option<CodexTokens>,
    last_token_usage: Option<CodexTokens>,
    model_context_window: Option<u64>,
}

#[derive(Deserialize)]
struct CodexTokens {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
}

fn parse_codex(line: &str) -> Result<Option<Sample>, serde_json::Error> {
    let l: CodexLine = serde_json::from_str(line)?;
    let Some(p) = l.payload else { return Ok(None) };
    if l.kind.as_deref() != Some("event_msg") || p.kind.as_deref() != Some("token_count") {
        return Ok(None);
    }
    // Rate-limit-only records carry `info: null`.
    let Some(info) = p.info else { return Ok(None) };
    let Some(total) = info.total_token_usage else { return Ok(None) };
    let context = info.last_token_usage.map(|t| (t.total_tokens.unwrap_or_else(|| t.input_tokens.unwrap_or(0) + t.output_tokens.unwrap_or(0)), info.model_context_window));
    Ok(Some(Sample {
        id: None,
        ts_ms: l.timestamp.as_deref().and_then(parse_iso_ms),
        model: None,
        tokens_in: total.input_tokens.unwrap_or(0),
        tokens_out: total.output_tokens.unwrap_or(0),
        cumulative: true,
        cost: None,
        out_rate: None,
        context,
    }))
}

/// Codex names the model on `turn_context` records, not on the token counts.
fn codex_turn_model(line: &str) -> Option<String> {
    if !line.contains("\"turn_context\"") {
        return None;
    }
    let l: CodexLine = serde_json::from_str(line).ok()?;
    (l.kind.as_deref() == Some("turn_context")).then_some(())?;
    l.payload?.model
}

// ---------- Antigravity ----------

#[derive(Deserialize)]
struct AgyLine {
    #[serde(rename = "type")]
    kind: Option<String>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

/// Antigravity's `brain/<id>/.system_generated/logs/transcript.jsonl`: every model invocation is a
/// `PLANNER_RESPONSE` with the tokens it used, not cumulative.
fn parse_agy(line: &str) -> Result<Option<Sample>, serde_json::Error> {
    let l: AgyLine = serde_json::from_str(line)?;
    if l.kind.as_deref() != Some("PLANNER_RESPONSE") {
        return Ok(None);
    }
    let (input, read, output) = (l.input_tokens.unwrap_or(0), l.cache_read_tokens.unwrap_or(0), l.output_tokens.unwrap_or(0));
    if input + read + output == 0 {
        return Ok(None);
    }
    let tokens_in = input + read;
    // No price is known for the subscription-only Hydrogen models: the tokens count, the cost does not.
    let context = Some((tokens_in + output, None));
    Ok(Some(Sample { id: None, ts_ms: l.created_at.as_deref().and_then(parse_iso_ms), model: l.model, tokens_in, tokens_out: output, cumulative: false, cost: None, out_rate: None, context }))
}

/// `Ok(None)`: not a usage record. `Err`: it looks like one but does not parse.
pub fn sample(agent: UsageAgent, line: &str) -> Result<Option<Sample>, serde_json::Error> {
    match agent {
        UsageAgent::Claude if line.contains("\"usage\"") && line.contains("\"assistant\"") => parse_claude(line),
        UsageAgent::Omp if line.contains("\"usage\"") && line.contains("\"assistant\"") => parse_omp(line),
        UsageAgent::Codex if line.contains("\"token_count\"") => parse_codex(line),
        UsageAgent::Agy if line.contains("\"PLANNER_RESPONSE\"") => parse_agy(line),
        _ => Ok(None),
    }
}

static PARSE_FAILURES: [AtomicU32; 4] = [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];

/// Counts a usage-looking line that did not parse; logs the first and every hundredth.
fn note_parse_failure(agent: UsageAgent) {
    let i = match agent {
        UsageAgent::Claude => 0,
        UsageAgent::Codex => 1,
        UsageAgent::Omp => 2,
        UsageAgent::Agy => 3,
    };
    let n = PARSE_FAILURES[i].fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_multiple_of(100) {
        tracing::warn!(?agent, count = n, "transcript usage lines that did not parse");
    }
}

// ---------- the end of a transcript ----------

/// Context fill after the last usage record.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Last {
    pub context_used: u64,
    pub context_window: Option<u64>,
    pub model: Option<String>,
}

/// The last `max` bytes of `path`, starting on a line boundary (the cut line is dropped).
fn read_tail(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(max).read_to_end(&mut buf)?;
    if start > 0 {
        match buf.iter().position(|&b| b == b'\n') {
            Some(i) => {
                buf.drain(..=i);
            }
            None => buf.clear(),
        }
    }
    Ok(buf)
}

/// The newest usage record in `bytes` (reverse scan). A last line cut by a writer still at work
/// does not parse and is skipped.
pub fn last_in(agent: UsageAgent, bytes: &[u8]) -> Option<Last> {
    /// Claude writes this line when `/compact` has run: the fill before it is gone.
    const COMPACTED: &str = "\"subtype\":\"compact_boundary\"";
    let mut found: Option<(u64, Option<u64>, Option<String>)> = None;
    let mut model = None;
    for raw in bytes.split(|&b| b == b'\n').rev() {
        if raw.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        if found.is_none() {
            if agent == UsageAgent::Claude && line.contains(COMPACTED) {
                return None;
            }
            if let Ok(Some(s)) = sample(agent, &line) {
                if let Some((used, window)) = s.context {
                    found = Some((used, window, s.model));
                    if agent != UsageAgent::Codex || model.is_some() {
                        break;
                    }
                    continue;
                }
            }
        }
        // Codex: the model of the turn comes from the `turn_context` before its token counts.
        if agent == UsageAgent::Codex && model.is_none() {
            model = codex_turn_model(&line);
            if found.is_some() && model.is_some() {
                break;
            }
        }
    }
    found.map(|(context_used, context_window, m)| Last { context_used, context_window, model: m.or(model) })
}

/// Context fill from the end of the transcript, reading at most [`TAIL_BYTES`].
pub fn tail_last(agent: UsageAgent, path: &Path) -> Option<Last> {
    last_in(agent, &read_tail(path, TAIL_BYTES).ok()?)
}

// ---------- per-file aggregate ----------

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Totals {
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Sum of the records that have a price.
    pub cost: f64,
    /// Tokens of records without one (unknown model, Codex): their cost is not guessed.
    pub unpriced: u64,
}

impl Totals {
    pub fn add(&mut self, o: &Totals) {
        self.tokens_in += o.tokens_in;
        self.tokens_out += o.tokens_out;
        self.cost += o.cost;
        self.unpriced += o.unpriced;
    }
}

/// Everything counted so far in one transcript, resumable from `offset`.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct FileUsage {
    pub mtime_ms: u64,
    pub len: u64,
    /// End of the last complete line counted.
    pub offset: u64,
    /// Message id hash → output tokens counted so far (a message appears on several lines, far
    /// apart; sub-agent files repeat it with a growing output count, so the highest wins).
    seen: HashMap<u64, u64>,
    prev_total: Option<(u64, u64)>,
    /// Codex: the model of the latest `turn_context`.
    model: Option<String>,
    last_ts: Option<u64>,
    pub cwd: Option<String>,
    /// `"<epoch hour>|<model>"` → totals.
    pub buckets: HashMap<String, Totals>,
    /// Model of the newest record.
    pub last_model: Option<String>,
    /// Context after the newest record of this file (none after a compaction).
    pub last: Option<Last>,
}

/// FNV-1a: stable across builds, unlike `DefaultHasher` (the hashes are persisted).
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// Folder a transcript was started in, from the first line that names one.
fn find_cwd(line: &str) -> Option<String> {
    static CWD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""cwd":"((?:[^"\\]|\\.)*)""#).unwrap());
    let raw = CWD.captures(line)?.get(1)?.as_str();
    serde_json::from_str::<String>(&format!("\"{raw}\"")).ok().filter(|c| !c.is_empty())
}

impl FileUsage {
    /// An aggregate that has counted nothing of a file seen with this mtime and length.
    pub fn empty(mtime_ms: u64, len: u64) -> Self {
        FileUsage { mtime_ms, len, ..Default::default() }
    }

    /// Counts one transcript line.
    pub fn feed_line(&mut self, agent: UsageAgent, line: &str) {
        if self.cwd.is_none() && line.contains("\"cwd\":\"") {
            self.cwd = find_cwd(line);
        }
        if agent == UsageAgent::Codex {
            if let Some(m) = codex_turn_model(line) {
                self.model = Some(m);
            }
        }
        if agent == UsageAgent::Claude && line.contains("\"subtype\":\"compact_boundary\"") {
            self.last = None;
            return;
        }
        let mut s = match sample(agent, line) {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(_) => return note_parse_failure(agent),
        };
        if let Some((used, window)) = s.context {
            self.last = Some(Last { context_used: used, context_window: window, model: s.model.clone() });
        }
        if let Some(id) = s.id.as_deref() {
            match self.seen.insert(fnv(id), s.tokens_out) {
                None => {}
                // The same message again: only output beyond what was counted is new, at this
                // message's own output rate (what a record without one cannot say stays as counted).
                Some(counted) => match s.out_rate {
                    Some(rate) if s.tokens_out > counted => {
                        let extra = s.tokens_out - counted;
                        (s.tokens_in, s.tokens_out, s.cost) = (0, extra, Some(extra as f64 * rate));
                    }
                    _ => {
                        self.seen.insert(fnv(id), counted.max(s.tokens_out));
                        return;
                    }
                },
            }
        }
        let (mut tin, mut tout) = (s.tokens_in, s.tokens_out);
        if s.cumulative {
            // Running totals: only the growth since the previous record is new (a drop means the
            // counter restarted, and everything is new).
            if let Some((pi, po)) = self.prev_total.replace((tin, tout)) {
                if tin >= pi && tout >= po {
                    (tin, tout) = (tin - pi, tout - po);
                }
            }
        }
        let model = s.model.or_else(|| self.model.clone());
        if let Some(ts) = s.ts_ms {
            self.last_ts = Some(ts);
        }
        // Undated records join the last dated one's hour (bucket 0 = no date at all).
        let hour = s.ts_ms.or(self.last_ts).map_or(0, |t| t / 3_600_000);
        let t = self.buckets.entry(format!("{hour}|{}", model.as_deref().unwrap_or(""))).or_default();
        t.tokens_in += tin;
        t.tokens_out += tout;
        match s.cost {
            Some(c) => t.cost += c,
            None => t.unpriced += tin + tout,
        }
        if model.is_some() {
            self.last_model = model;
        }
    }

    pub fn totals(&self) -> Totals {
        let mut sum = Totals::default();
        for t in self.buckets.values() {
            sum.add(t);
        }
        sum
    }
}

// ---------- where the transcripts are ----------

/// Days since 1970-01-01 → (year, month, day) (Howard Hinnant's civil-from-days).
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Codex thread ids are UUIDv7: the first 48 bits are the creation time. The rollout sits in the
/// day folder of that time (the folder uses local time: a day either side is looked at too), so
/// a few stats find it without walking the whole tree.
pub fn find_rollout_by_date(root: &Path, id: &str, suffix: &str) -> Option<PathBuf> {
    let ms = u64::from_str_radix(id.replace('-', "").get(..12)?, 16).ok()?;
    let day = (ms / 86_400_000) as i64;
    [day, day - 1, day + 1].into_iter().find_map(|d| {
        let (y, m, dd) = civil_from_days(d);
        let folder = root.join("sessions").join(format!("{y:04}")).join(format!("{m:02}")).join(format!("{dd:02}"));
        std::fs::read_dir(folder).ok()?.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-") && n.ends_with(suffix)))
    })
}

/// The newest file under `dir` (date folders descending) named `rollout-*<suffix>`.
pub fn find_rollout(dir: &Path, suffix: &str, depth: u8) -> Option<PathBuf> {
    if depth > 5 {
        return None;
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
    for e in entries {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if let Some(found) = find_rollout(&path, suffix, depth + 1) {
                return Some(found);
            }
        } else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-") && n.ends_with(suffix)) {
            return Some(path);
        }
    }
    None
}


/// Claude's folder for the conversations started in `cwd`, under its config home `root`: every character but a letter or a
/// digit becomes `-`.
pub fn claude_project_dir(root: &Path, cwd: &str) -> PathBuf {
    let escaped: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    root.join("projects").join(escaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(items: &[&str]) -> String {
        items.iter().map(|l| format!("{l}\n")).collect()
    }

    const CLAUDE_A1: &str = r#"{"type":"assistant","timestamp":"2026-10-24T01:00:00.000Z","cwd":"D:\\p","message":{"id":"msg_A","model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":1000,"cache_read_input_tokens":2000,"output_tokens":50,"cache_creation":{"ephemeral_5m_input_tokens":600,"ephemeral_1h_input_tokens":400}},"content":[{"type":"text","text":"hi"}]}}"#;
    // The same API message on its next content block: identical usage, same id.
    const CLAUDE_A2: &str = r#"{"type":"assistant","timestamp":"2026-10-24T01:00:01.000Z","message":{"id":"msg_A","model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":1000,"cache_read_input_tokens":2000,"output_tokens":50,"cache_creation":{"ephemeral_5m_input_tokens":600,"ephemeral_1h_input_tokens":400}},"content":[{"type":"tool_use","name":"x"}]}}"#;
    const CLAUDE_B: &str = r#"{"type":"assistant","timestamp":"2026-10-24T01:05:00.000Z","message":{"id":"msg_B","model":"claude-opus-5-5","usage":{"input_tokens":20,"cache_creation_input_tokens":0,"cache_read_input_tokens":3000,"output_tokens":100},"content":[]}}"#;
    const CLAUDE_SIDE: &str = r#"{"type":"assistant","isSidechain":true,"timestamp":"2026-10-24T01:06:00.000Z","message":{"id":"msg_S","model":"claude-opus-5-5","usage":{"input_tokens":1,"output_tokens":1},"content":[]}}"#;
    const CLAUDE_SYNTH: &str = r#"{"type":"assistant","message":{"id":"msg_X","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0},"content":[]}}"#;

    fn feed_all(agent: UsageAgent, items: &[&str]) -> FileUsage {
        let mut u = FileUsage::default();
        for l in items {
            u.feed_line(agent, l);
        }
        u
    }

    #[test]
    fn claude_counts_cache_tokens_once_per_message() {
        let u = feed_all(UsageAgent::Claude, &[CLAUDE_A1, CLAUDE_A2, CLAUDE_B, CLAUDE_SYNTH]);
        let t = u.totals();
        // A: 10 + 2000 + 600 + 400 in, 50 out. B: 20 + 3000 in, 100 out.
        assert_eq!((t.tokens_in, t.tokens_out), (3010 + 3020, 150));
        // Opus 5.5: 4 / 20, cache read 0.20, 5 m write 5.00, 1 h write 8.00 (USD / MTok).
        let a = (10.0 * 4.0 + 2000.0 * 0.2 + 600.0 * 5.0 + 400.0 * 8.0 + 50.0 * 20.0) / 1e6;
        let b = (20.0 * 4.0 + 3000.0 * 0.2 + 100.0 * 20.0) / 1e6;
        assert!((t.cost - (a + b)).abs() < 1e-12, "{} vs {}", t.cost, a + b);
        assert_eq!(t.unpriced, 0);
        assert_eq!(u.cwd.as_deref(), Some("D:\\p"));
        assert_eq!(u.last_model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn claude_context_is_the_last_main_chain_message() {
        let bytes = lines(&[CLAUDE_A1, CLAUDE_B, CLAUDE_SIDE]);
        let last = last_in(UsageAgent::Claude, bytes.as_bytes()).unwrap();
        // B: input + cache read + output; the sidechain line after it is not the conversation's context.
        assert_eq!(last.context_used, 20 + 3000 + 100);
        assert_eq!(last.context_window, Some(1_000_000));
        assert_eq!(last.model.as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn unknown_claude_model_has_tokens_but_no_cost_or_window() {
        let line = CLAUDE_B.replace("claude-opus-5-5", "claude-mystery-9");
        let u = feed_all(UsageAgent::Claude, &[&line]);
        assert_eq!(u.totals().cost, 0.0);
        assert_eq!(u.totals().unpriced, 3020 + 100);
        let last = last_in(UsageAgent::Claude, line.as_bytes()).unwrap();
        assert_eq!((last.context_used, last.context_window), (3120, None));
    }

    #[test]
    fn iso_timestamps_parse_to_milliseconds() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(parse_iso_ms("2026-10-20T06:00:00.500+00:00"), Some(1792476000500));
        assert_eq!(parse_iso_ms("2026-10-20T13:00:00+07:00"), Some(1792476000000));
        assert_eq!(parse_iso_ms("not a date"), None);
    }

    #[test]
    fn model_ids_normalise() {
        assert_eq!(normalize_model("claude-opus-4-8[1m]"), "opus-4-8");
        assert_eq!(normalize_model("claude-haiku-4-5-20251001"), "haiku-4-5");
        assert_eq!(normalize_model("anthropic.claude-sonnet-4.6"), "sonnet-4-6");
        assert!(price_of("claude-opus-5").is_some());
        assert!(price_of("claude-opus-5-1").is_none(), "no price is guessed for a version that is not listed");
        assert_eq!(price_of("claude-haiku-4-5-20251001").unwrap().context, 200_000);
    }

    #[test]
    fn haiku_55_long_prompts_cost_more() {
        let row = price_of("claude-haiku-5-5").unwrap();
        let short = claude_cost(row, 100_000, 0, 0, 0, 1_000_000);
        assert!((short - (100_000.0 * 0.1 + 1_000_000.0 * 0.5) / 1e6).abs() < 1e-12);
        let long = claude_cost(row, 100_001, 0, 0, 0, 1_000_000);
        assert!((long - (100_001.0 * 0.5 + 1_000_000.0 * 2.5) / 1e6).abs() < 1e-12);
    }

    const CODEX_META: &str = r#"{"type":"session_meta","payload":{"id":"t1","cwd":"/w"}}"#;
    const CODEX_CTX: &str = r#"{"timestamp":"2026-10-24T02:00:00Z","type":"turn_context","payload":{"model":"gpt-6.1-sol","cwd":"/w"}}"#;
    const CODEX_T1: &str = r#"{"timestamp":"2026-10-24T02:00:05Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":500,"output_tokens":20,"total_tokens":1020},"last_token_usage":{"input_tokens":1000,"cached_input_tokens":500,"output_tokens":20,"total_tokens":1020},"model_context_window":258400}}}"#;
    const CODEX_NULL: &str = r#"{"timestamp":"2026-10-24T02:00:06Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":{"used_percent":5.0}}}}"#;
    const CODEX_T2: &str = r#"{"timestamp":"2026-10-24T02:10:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":3000,"cached_input_tokens":500,"output_tokens":120,"total_tokens":3120},"last_token_usage":{"input_tokens":2000,"cached_input_tokens":0,"output_tokens":100,"total_tokens":2100},"model_context_window":258400}}}"#;

    #[test]
    fn codex_token_counts_skip_null_info_and_take_differences() {
        let u = feed_all(UsageAgent::Codex, &[CODEX_META, CODEX_CTX, CODEX_T1, CODEX_NULL, CODEX_T1, CODEX_T2]);
        let t = u.totals();
        // Running totals 3000 / 120 at the end; a repeated record adds nothing.
        assert_eq!((t.tokens_in, t.tokens_out), (3000, 120));
        assert_eq!(t.cost, 0.0, "no price source for OpenAI models");
        assert_eq!(u.last_model.as_deref(), Some("gpt-6.1-sol"));
        assert_eq!(u.cwd.as_deref(), Some("/w"));
        let bytes = lines(&[CODEX_META, CODEX_CTX, CODEX_T1, CODEX_T2, CODEX_NULL]);
        let last = last_in(UsageAgent::Codex, bytes.as_bytes()).unwrap();
        assert_eq!((last.context_used, last.context_window), (2100, Some(258_400)));
        assert_eq!(last.model.as_deref(), Some("gpt-6.1-sol"));
        // Only rate-limit records: nothing to show.
        assert_eq!(last_in(UsageAgent::Codex, lines(&[CODEX_NULL]).as_bytes()), None);
    }

    const OMP_HEADER: &str = r#"{"type":"session","version":3,"id":"o1","cwd":"C:\\w"}"#;
    const OMP_A: &str = r#"{"type":"message","id":"m1","timestamp":"2026-10-24T03:00:00.000Z","message":{"role":"assistant","model":"gpt-x","usage":{"input":15780,"output":30,"cacheRead":12224,"cacheWrite":0,"totalTokens":28034,"cost":{"input":0.02,"output":0.0001,"total":0.02540224}},"contextSnapshot":{"promptTokens":28004}}}"#;
    const OMP_USER: &str = r#"{"type":"message","id":"m0","message":{"role":"user","content":[{"type":"text","text":"hello"}]}}"#;

    #[test]
    fn omp_cost_is_the_agents_own() {
        let u = feed_all(UsageAgent::Omp, &[OMP_HEADER, OMP_USER, OMP_A, OMP_A]);
        let t = u.totals();
        assert_eq!((t.tokens_in, t.tokens_out), (15780 + 12224, 30));
        assert!((t.cost - 0.02540224).abs() < 1e-12);
        assert_eq!(u.cwd.as_deref(), Some("C:\\w"));
        let last = last_in(UsageAgent::Omp, lines(&[OMP_HEADER, OMP_A]).as_bytes()).unwrap();
        assert_eq!((last.context_used, last.context_window), (28004, None));
    }

    // Redacted from a real Antigravity CLI transcript: no prompt text, no paths.
    const AGY_USER: &str = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-01T12:25:31Z","content":"<USER_REQUEST>
redacted
</USER_REQUEST>"}"#;
    const AGY_PLAN_1: &str = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-01T12:25:31Z","model":"gemini-4-hydrogen-low","input_tokens":15487,"cache_read_tokens":0,"output_tokens":67,"tool_calls":[{"name":"run_command","args":{"CommandLine":"echo hi"}}]}"#;
    const AGY_TOOL: &str = r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-01T12:25:34Z","content":"Command exited with code 0."}"#;
    const AGY_PLAN_2: &str = r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-01T12:25:41Z","model":"gemini-4-hydrogen-low","input_tokens":2243,"cache_read_tokens":13438,"output_tokens":103,"content":"done"}"#;

    #[test]
    fn agy_planner_responses_count_tokens_without_a_price() {
        let u = feed_all(UsageAgent::Agy, &[AGY_USER, AGY_PLAN_1, AGY_TOOL, AGY_PLAN_2]);
        let t = u.totals();
        assert_eq!((t.tokens_in, t.tokens_out), (15487 + 2243 + 13438, 67 + 103));
        assert_eq!(t.cost, 0.0, "no price is guessed for the subscription-only models");
        assert_eq!(t.unpriced, 15487 + 2243 + 13438 + 170);
        assert_eq!(u.last_model.as_deref(), Some("gemini-4-hydrogen-low"));
        let last = last_in(UsageAgent::Agy, lines(&[AGY_USER, AGY_PLAN_1, AGY_TOOL, AGY_PLAN_2]).as_bytes()).unwrap();
        assert_eq!((last.context_used, last.context_window), (2243 + 13438 + 103, None));
        assert_eq!(last.model.as_deref(), Some("gemini-4-hydrogen-low"));
    }

    #[test]
    fn a_truncated_last_line_is_skipped() {
        let mut bytes = lines(&[CLAUDE_A1, CLAUDE_B]).into_bytes();
        bytes.extend_from_slice(&CLAUDE_A2.as_bytes()[..60]); // a writer in the middle of a line
        assert_eq!(last_in(UsageAgent::Claude, &bytes).unwrap().context_used, 20 + 3000 + 100);
        // Malformed JSON that looks like a usage line is counted as a parse failure, not a record.
        let bad = r#"{"type":"assistant","usage": nope "assistant"}"#;
        assert!(sample(UsageAgent::Claude, bad).is_err());
        assert_eq!(last_in(UsageAgent::Claude, bad.as_bytes()), None);
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("kelpie-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reverse_tail_reads_at_most_64_kb() {
        let dir = temp_dir("tail");
        let path = dir.join("big.jsonl");
        // A usage record early on, then ~400 KB of lines with none: the tail must not reach it.
        let filler = format!(r#"{{"type":"user","message":{{"content":"{}"}}}}"#, "x".repeat(900));
        let mut text = lines(&[CLAUDE_A1]);
        for _ in 0..450 {
            text.push_str(&filler);
            text.push('\n');
        }
        std::fs::write(&path, &text).unwrap();
        assert!(read_tail(&path, TAIL_BYTES).unwrap().len() as u64 <= TAIL_BYTES);
        assert_eq!(tail_last(UsageAgent::Claude, &path), None);
        // A record inside the last 64 KB is found, and a line cut by the window start is dropped.
        text.push_str(&lines(&[CLAUDE_B]));
        std::fs::write(&path, &text).unwrap();
        assert_eq!(tail_last(UsageAgent::Claude, &path).unwrap().context_used, 3120);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Real layout: a sub-agent repeats one message on several lines while its output grows.
    fn sub_line(id: &str, out: u64) -> String {
        format!(
            r#"{{"type":"assistant","isSidechain":true,"timestamp":"2026-10-24T01:10:00.000Z","cwd":"D:\\p","message":{{"id":"{id}","model":"claude-opus-5-5","usage":{{"input_tokens":100,"cache_read_input_tokens":1000,"cache_creation_input_tokens":0,"output_tokens":{out}}},"content":[]}}}}"#
        )
    }

    #[test]
    fn a_repeated_message_counts_its_highest_output_once() {
        // Output 1 -> 40 -> 300, then an older (lower) line again: 300 tokens in all, at the output rate.
        let (l1, l2, l3, l4) = (sub_line("msg_S", 1), sub_line("msg_S", 40), sub_line("msg_S", 300), sub_line("msg_S", 40));
        let u = feed_all(UsageAgent::Claude, &[&l1, &l2, &l3, &l4]);
        let t = u.totals();
        assert_eq!((t.tokens_in, t.tokens_out), (1100, 300));
        assert!((t.cost - price(100, 1000, 0, 0, 300)).abs() < 1e-12, "{}", t.cost);
        // The same lines in the order a main file writes them (identical usage) change nothing.
        assert_eq!(feed_all(UsageAgent::Claude, &[&l3, &l3, &l3]).totals(), feed_all(UsageAgent::Claude, &[&l3]).totals());
    }

    fn price(inp: u64, read: u64, w5: u64, w1: u64, out: u64) -> f64 {
        (inp as f64 * 4.0 + read as f64 * 0.2 + w5 as f64 * 5.0 + w1 as f64 * 8.0 + out as f64 * 20.0) / 1e6
    }


    #[test]
    fn a_compaction_hides_the_old_fill() {
        let boundary = r#"{"type":"system","subtype":"compact_boundary","content":"Conversation compacted"}"#;
        let bytes = lines(&[CLAUDE_B, boundary]);
        assert_eq!(last_in(UsageAgent::Claude, bytes.as_bytes()), None);
        assert_eq!(feed_all(UsageAgent::Claude, &[CLAUDE_B, boundary]).last, None);
        let after = lines(&[CLAUDE_B, boundary, CLAUDE_A1]);
        assert_eq!(last_in(UsageAgent::Claude, after.as_bytes()).unwrap().context_used, 3060);
    }
}
