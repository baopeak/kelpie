//! Fuzzy ranking of the index's paths: nucleo (the matcher behind Helix), with a filename bonus so
//! `main` finds `src/main.rs` before `domain/x.rs`. No app or file system access, so it can be
//! benchmarked alone.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::Serialize;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Serialize, Debug)]
pub struct QuickOpenHit {
    pub path: String,
    pub score: u32,
    /// Matched character indices in `path` (for highlighting).
    pub indices: Vec<u32>,
    /// A folder (its `path` ends in `/`); only returned when the caller asked for folders.
    pub is_dir: bool,
    /// Last modification time (Unix seconds), populated when the caller asks for metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtime: Option<u64>,
    /// File size in bytes, populated when the caller asks for metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// True when the entry came from the git-ignored index rather than tracked files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignored: Option<bool>,
}

/// Indexes at least this big are scored by several workers.
const PARALLEL_FROM: usize = 8_000;
/// Half the cores, at most this many: a search must not take the machine from the programs it is
/// searching for (on a busy one, more workers only made the slowest of them later).
const MAX_THREADS: usize = 4;
/// How many of the best path matches get the filename bonus (the bonus is a second match per hit:
/// ranking every hit twice would double the time of a query that matches most of a big project).
const BONUS_CANDIDATES: usize = 400;

/// What a hit is ranked by: higher score, then a file before a folder (a folder is the less
/// specific answer to a name), then the shorter path (so `main.rs` comes before `domain/x/main.rs`),
/// then the earlier one, so the order does not depend on how the work was split.
fn rank_key(files: &[String], score: u32, i: usize) -> (std::cmp::Reverse<u32>, bool, usize, usize) {
    (std::cmp::Reverse(score.saturating_sub((files[i].len() / 16) as u32)), files[i].ends_with('/'), files[i].len(), i)
}

/// A query with separators (`items/261208/listen`) matches as a path when its segments appear in
/// the path's segments in order — each a prefix or substring of its segment, the last in the last
/// segment — and earns this bonus, scaled by how much of the path the query covers. Nucleo's
/// subsequence score alone spreads such a query across any deep path that merely has the letters.
fn segment_bonus(query: &str, path: &str) -> u32 {
    if !query.contains(['/', '\\']) {
        return 0;
    }
    let query = query.replace('\\', "/");
    let qsegs: Vec<&str> = query.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    if qsegs.len() < 2 {
        return 0;
    }
    let path = path.trim_end_matches('/');
    let psegs: Vec<&str> = path.split('/').collect();
    let (mut qi, mut pi) = (0, 0);
    let mut covered = 0usize;
    while qi < qsegs.len() && pi < psegs.len() {
        let (q, p) = (qsegs[qi].to_lowercase(), psegs[pi].to_lowercase());
        if p.contains(&q) {
            // The last query segment must land in the path's last segment (the zoxide rule):
            // `output/listen` means the folder named listen, not a deep file under one.
            if qi == qsegs.len() - 1 && pi != psegs.len() - 1 {
                pi += 1;
                continue;
            }
            covered += qsegs[qi].len();
            qi += 1;
        }
        pi += 1;
    }
    if qi < qsegs.len() {
        return 0;
    }
    // Up to the query's own length again: an exact sub-path earns twice its letters.
    let exact = path == query.trim_matches('/') || path.ends_with(&format!("/{}", query.trim_matches('/')));
    (covered as u32) * if exact { 4 } else { 2 }
}

/// Entries a worker claims at a time.
const CHUNK: usize = 2_048;

/// The best `keep` matches among the entries this worker claims from `next` (the others take the
/// rest), by how well the whole path matches, as (score, position). Workers claim chunks as they
/// finish, so one that is slow to get a core does not hold the others up.
fn best_paths(files: &[String], next: &AtomicUsize, pattern: &Pattern, dirs: bool, keep: usize, only_dirs: bool) -> Vec<(u32, usize)> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    let mut hits = Vec::new();
    loop {
        let start = next.fetch_add(CHUNK, Ordering::Relaxed);
        if start >= files.len() {
            break;
        }
        for (i, path) in files.iter().enumerate().take((start + CHUNK).min(files.len())).skip(start) {
            if (!dirs && path.ends_with('/')) || (only_dirs && !path.ends_with('/')) {
                continue;
            }
            if let Some(score) = pattern.score(Utf32Str::new(path, &mut buf), &mut matcher) {
                hits.push((score, i));
            }
        }
        if hits.len() > keep * 4 {
            hits.sort_unstable_by_key(|h| rank_key(files, h.0, h.1));
            hits.truncate(keep);
        }
    }
    hits.sort_unstable_by_key(|h| rank_key(files, h.0, h.1));
    hits.truncate(keep);
    hits
}

/// Best matches of `query` among `files` (folders only when `dirs`), best first.
pub fn rank(files: &[String], query: &str, limit: usize, dirs: bool) -> Vec<QuickOpenHit> {
    let threads = if files.len() >= PARALLEL_FROM { (std::thread::available_parallelism().map_or(1, |n| n.get()) / 2).clamp(1, MAX_THREADS) } else { 1 };
    rank_on(files, query, limit, dirs, threads)
}

/// Normalizes a pasted query before fuzzy matching: strips quotes/backticks and `:line[:col]`,
/// and turns Windows `\` into `/` so paths match the `/`-separated index.
fn normalize_query(raw: &str) -> String {
    let mut s = raw.trim().trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`').replace('\\', "/");
    for _ in 0..2 {
        let Some(i) = s.rfind(':') else { break };
        let digits = &s[i + 1..];
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            break;
        }
        if i == 1 && s.as_bytes()[0].is_ascii_alphabetic() {
            break;
        }
        s.truncate(i);
    }
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s
}

/// `rank` scored by `threads` workers (the same result whatever their number).
pub fn rank_on(files: &[String], query: &str, limit: usize, dirs: bool, threads: usize) -> Vec<QuickOpenHit> {
    let hit = |score: u32, path: &String, indices: Vec<u32>| QuickOpenHit {
        path: path.clone(),
        score,
        indices,
        is_dir: path.ends_with('/'),
        mtime: None,
        size: None,
        ignored: None,
    };
    let normalized = normalize_query(query);
    let query = normalized.as_str();
    if query.is_empty() {
        return files.iter().filter(|p| dirs || !p.ends_with('/')).take(limit).map(|p| hit(0, p, vec![])).collect();
    }
    // A query written as a path (`a/b/c`, `a/b/`): the trailing separator asks for folders only,
    // and the segments get a bonus when they match successive path segments in order.
    let as_path = query.ends_with('/');
    let query = query.trim_end_matches('/');
    if query.is_empty() {
        return files.iter().filter(|p| dirs || !p.ends_with('/')).filter(|p| !as_path || p.ends_with('/')).take(limit).map(|p| hit(0, p, vec![])).collect();
    }
    let only_dirs = as_path;
    let pattern = Pattern::new(query, CaseMatching::Smart, Normalization::Smart, AtomKind::Fuzzy);
    let keep = BONUS_CANDIDATES.max(limit * 4);
    let threads = threads.max(1);
    let next = AtomicUsize::new(0);
    let mut candidates: Vec<(u32, usize)> = std::thread::scope(|scope| {
        // The caller works too: the helpers only add to it.
        let helpers: Vec<_> = (1..threads).map(|_| scope.spawn(|| best_paths(files, &next, &pattern, dirs, keep, only_dirs))).collect();
        let mut all = best_paths(files, &next, &pattern, dirs, keep, only_dirs);
        for h in helpers {
            all.extend(h.join().unwrap_or_default());
        }
        all
    });
    candidates.sort_unstable_by_key(|h| rank_key(files, h.0, h.1));
    candidates.truncate(keep);

    // The bonus: a match of the file name alone, so `main` finds `src/main.rs` before `domain/x.rs`.
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let (mut buf, mut name_buf) = (Vec::new(), Vec::new());
    for (score, i) in candidates.iter_mut() {
        let path = &files[*i];
        let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or(path);
        *score += pattern.score(Utf32Str::new(name, &mut name_buf), &mut matcher).map_or(0, |s| s / 2);
        *score += segment_bonus(query, path);
    }
    candidates.sort_unstable_by_key(|h| rank_key(files, h.0, h.1));
    candidates.truncate(limit);
    candidates
        .into_iter()
        .map(|(score, i)| {
            let mut indices = Vec::new();
            pattern.indices(Utf32Str::new(&files[i], &mut buf), &mut matcher, &mut indices);
            indices.sort_unstable();
            indices.dedup();
            hit(score.saturating_sub((files[i].len() / 16) as u32), &files[i], indices)
        })
        .collect()
}
