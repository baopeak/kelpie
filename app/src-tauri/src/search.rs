//! Quick open (fuzzy file paths) and search-in-files.
//!
//! The index is built once per project with a parallel, `.gitignore`-aware walk and cached; the
//! watcher invalidates it. It holds files and folders (a folder ends in `/`); callers that only
//! want files leave `dirs` off. Fuzzy ranking uses nucleo (the matcher behind Helix), with a
//! filename bonus so `main` finds `src/main.rs` before `domain/x.rs`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use ignore::{WalkBuilder, WalkState};
use parking_lot::Mutex;
use serde::Serialize;

use crate::fs_ops::{blocking, err, guard, CmdResult};

mod rank;
#[cfg(test)]
mod tests;

use rank::{rank, QuickOpenHit};

const MAX_INDEX: usize = 300_000;

#[derive(Default)]
pub struct FileIndex {
    by_root: Mutex<HashMap<String, Arc<Vec<String>>>>,
    /// Full index including git-ignored artifacts (e.g. `output/*.mp4`, `dist/`) while still
    /// skipping heavy noise directories (`.git`, `node_modules`, `__pycache__`, `.venv`, `target`).
    by_root_all: Mutex<HashMap<String, Arc<Vec<String>>>>,
    /// When each remote project's list was fetched (no watcher there: it is refreshed after a
    /// minute instead).
    remote_at: Mutex<HashMap<String, std::time::Instant>>,
}

const REMOTE_INDEX_TTL: std::time::Duration = std::time::Duration::from_secs(60);

impl FileIndex {
    pub fn invalidate(&self, root: &str) {
        self.by_root.lock().remove(root);
        self.by_root_all.lock().remove(root);
    }

    fn get(&self, root: &str) -> Arc<Vec<String>> {
        if let Some(files) = self.by_root.lock().get(root) {
            return files.clone();
        }
        let files = Arc::new(walk_index(Path::new(root), true));
        self.by_root.lock().insert(root.to_string(), files.clone());
        files
    }

    fn get_all(&self, root: &str) -> Arc<Vec<String>> {
        if let Some(files) = self.by_root_all.lock().get(root) {
            return files.clone();
        }
        let files = Arc::new(walk_index(Path::new(root), false));
        self.by_root_all.lock().insert(root.to_string(), files.clone());
        files
    }
}

fn walker(root: &Path, respect_gitignore: bool) -> WalkBuilder {
    let mut b = WalkBuilder::new(root);
    b.hidden(false)
        .git_ignore(respect_gitignore)
        .git_global(respect_gitignore)
        .git_exclude(respect_gitignore)
        .ignore(respect_gitignore)
        .parents(respect_gitignore);
    b.filter_entry(move |e| {
        let name = e.file_name().to_string_lossy();
        // `node_modules` and the VCS folders are never interesting; a Python virtualenv (its
        // folder holds `pyvenv.cfg`) is generated noise, and a `__pycache__` doubly so. Exact
        // path lookup still reaches inside them: only the index skips them.
        if matches!(name.as_ref(), ".git" | "node_modules" | ".hg" | ".svn" | "__pycache__") {
            return false;
        }
        if !respect_gitignore && matches!(name.as_ref(), ".venv" | "venv" | ".next" | ".nuxt" | ".parcel-cache" | ".turbo" | ".gradle") {
            return false;
        }
        // Skip huge Rust build artifacts (`target/debug`, `target/release`) when scanning ignored trees.
        if !respect_gitignore && matches!(name.as_ref(), "debug" | "release" | "deps" | "incremental") {
            if e.path().parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("target") {
                return false;
            }
        }
        !(e.file_type().is_some_and(|t| t.is_dir()) && e.path().join("pyvenv.cfg").is_file())
    });
    b.threads(std::thread::available_parallelism().map(|n| n.get().min(8)).unwrap_or(4));
    b
}

/// Every file of the project, and every folder as `dir/`.
fn walk_index(root: &Path, respect_gitignore: bool) -> Vec<String> {
    let out = Mutex::new(Vec::with_capacity(4096));
    walker(root, respect_gitignore).build_parallel().run(|| {
        let out = &out;
        Box::new(move |entry| {
            let Ok(entry) = entry else { return WalkState::Continue };
            let Some(kind) = entry.file_type() else { return WalkState::Continue };
            if kind.is_file() || (kind.is_dir() && entry.depth() > 0) {
                if let Ok(rel) = entry.path().strip_prefix(root) {
                    let mut out = out.lock();
                    if out.len() >= MAX_INDEX {
                        return WalkState::Quit;
                    }
                    let mut path = rel.to_string_lossy().replace('\\', "/");
                    if kind.is_dir() {
                        path.push('/');
                    }
                    out.push(path);
                }
            }
            WalkState::Continue
        })
    });
    out.into_inner()
}

/// A remote project lists files only: its folders are the parents of those.
fn with_parent_dirs(mut files: Vec<String>) -> Vec<String> {
    let mut dirs = std::collections::BTreeSet::new();
    for f in &files {
        let mut end = f.len();
        while let Some(i) = f[..end].rfind('/') {
            if !dirs.insert(f[..=i].to_string()) {
                break;
            }
            end = i;
        }
    }
    files.extend(dirs);
    files
}

#[tauri::command]
pub async fn quick_open(
    index: tauri::State<'_, Arc<FileIndex>>,
    root: String,
    query: String,
    limit: Option<usize>,
    dirs: Option<bool>,
    include_ignored: Option<bool>,
    subpath: Option<String>,
    with_meta: Option<bool>,
) -> CmdResult<Vec<QuickOpenHit>> {
    let index = index.inner().clone();
    let remote = crate::remote::is_remote(&root);
    if remote && !index.remote_at.lock().get(&root).is_some_and(|t| t.elapsed() < REMOTE_INDEX_TTL) {
        let files = crate::remote::list_files(&root).await?;
        index.by_root.lock().insert(root.clone(), Arc::new(with_parent_dirs(files)));
        index.remote_at.lock().insert(root.clone(), std::time::Instant::now());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let want_ignored = include_ignored.unwrap_or(false) && !remote;
        let files = if want_ignored { index.get_all(&root) } else { index.get(&root) };
        let sub = subpath
            .as_deref()
            .map(|s| s.replace('\\', "/").trim_matches('/').to_string())
            .filter(|s| !s.is_empty());
        let scoped: Vec<String>;
        let slice: &[String] = if let Some(prefix) = &sub {
            let pfx = format!("{prefix}/");
            scoped = files.iter().filter(|p| p.starts_with(&pfx)).cloned().collect();
            &scoped
        } else {
            &files
        };
        let mut hits = rank(slice, &query, limit.unwrap_or(50), dirs.unwrap_or(false));
        if with_meta.unwrap_or(false) && !remote {
            let tracked_arc = if want_ignored { Some(index.get(&root)) } else { None };
            let tracked_set: Option<HashSet<&str>> = tracked_arc.as_ref().map(|v| v.iter().map(|s| s.as_str()).collect());
            let root_path = Path::new(&root);
            for h in &mut hits {
                let rel = h.path.trim_end_matches('/');
                if let Ok(md) = std::fs::metadata(root_path.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))) {
                    h.mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs());
                    if !h.is_dir {
                        h.size = Some(md.len());
                    }
                }
                if let Some(set) = &tracked_set {
                    if !set.contains(h.path.as_str()) {
                        h.ignored = Some(true);
                    }
                }
            }
        }
        hits
    })
    .await
    .map_err(err)
}

// ---------- path resolution ----------

/// What one candidate resolved to: the path relative to the project (`/`-separated, a folder
/// without trailing `/`) and whether it is a folder.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Resolved {
    pub rel: String,
    pub is_dir: bool,
}

/// `:12` or `:12:3` off the end of a path, never the colon of a drive (`D:/x`).
fn strip_line(mut c: &str) -> &str {
    for _ in 0..2 {
        let Some(i) = c.rfind(':') else { break };
        let digits = &c[i + 1..];
        if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
            break;
        }
        if i == 1 && c.as_bytes()[0].is_ascii_alphabetic() {
            break;
        }
        c = &c[..i];
    }
    c
}

/// `text` cleaned into the path an agent meant: quotes and backticks around it off, `\` as `/`,
/// a trailing `:line[:col]` off, a leading `./` off, and no trailing separator.
pub fn clean_candidate(text: &str) -> Option<String> {
    let c = text.trim().trim_matches(|ch| ch == '"' || ch == '\'' || ch == '`');
    if c.is_empty() || c.len() > 260 {
        return None;
    }
    let c = strip_line(c).replace('\\', "/");
    let mut c = c.as_str();
    while let Some(rest) = c.strip_prefix("./") {
        c = rest;
    }
    let c = c.trim_end_matches('/');
    (!c.is_empty()).then(|| c.to_string())
}

/// A drive prefix or a root: absolute on this computer.
fn is_absolute(c: &str) -> bool {
    c.starts_with('/') || c.chars().nth(1) == Some(':')
}

/// A Git Bash `/d/x` path as the drive path `d:/x` (Windows only; elsewhere `/d/x` is a plain path).
fn git_bash_drive(c: &str) -> String {
    if cfg!(windows) && c.len() > 3 && c.starts_with('/') && c.as_bytes()[2] == b'/' && c.as_bytes()[1].is_ascii_alphabetic() {
        format!("{}:/{}", c.as_bytes()[1] as char, &c[3..])
    } else {
        c.to_string()
    }
}

/// `abs` (absolute, `\` or `/`) as a path relative to `root` (`\` or `/`), when inside it. Windows
/// drives and names compare case-insensitively. Never outside.
fn abs_as_rel(root: &str, abs: &str) -> Option<String> {
    let norm = |p: &str| git_bash_drive(&p.replace('\\', "/")).trim_end_matches("/").to_string();
    let (root, abs) = (norm(root), norm(abs));
    let win = root.len() > 1 && root.as_bytes()[1] == b':';
    let (a, b) = if win { (root.to_lowercase(), abs.to_lowercase()) } else { (root.clone(), abs.clone()) };
    if b == a {
        return Some(String::new());
    }
    if !b.starts_with(&format!("{a}/")) {
        return None;
    }
    // Lowercasing can change a non-ASCII name's length: cut by the original root, and give up when that is not a boundary.
    let rel = abs.get(root.len() + 1..)?.to_string();
    if rel.split('/').any(|part| part == "..") {
        return None;
    }
    Some(rel)
}

/// `rel` (project-relative, `/`-separated) on disk: its kind when it exists and stays inside the
/// project (a symlink out resolves to nothing).
fn stat_rel(root: &std::path::Path, canon_root: &std::path::Path, rel: &str) -> Option<Resolved> {
    if rel.is_empty() || rel.split('/').any(|p| p == "..") {
        return None;
    }
    let full = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let md = std::fs::metadata(&full).ok()?;
    let canon = full.canonicalize().ok()?;
    if !canon.starts_with(canon_root) {
        return None;
    }
    Some(Resolved { rel: rel.to_string(), is_dir: md.is_dir() })
}

/// The one index entry (file or folder) that ends with `candidate` on a segment boundary. Several
/// are ambiguous and resolve to nothing: a guess (the shortest, say) opens another folder's file
/// of the same name, while the caller can list them for the person to pick.
fn suffix_match(index: &[String], candidate: &str) -> Option<Resolved> {
    let named = candidate.trim_end_matches('/');
    let mut hits = index.iter().filter(|p| {
        let p = p.trim_end_matches('/');
        p == named || (p.len() > named.len() && p.ends_with(named) && p.as_bytes()[p.len() - named.len() - 1] == b'/')
    });
    let p = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(Resolved { rel: p.trim_end_matches('/').to_string(), is_dir: p.ends_with('/') })
}

/// Resolves each candidate against the project's disk and index, first hit wins: an absolute path
/// inside the project, then under `cwd` (the session's folder, itself inside the project), then
/// under the project root — all stats on disk, which reach git-ignored and not-yet-indexed paths —
/// and last by suffix in the index. Never outside the project.
fn resolve_local(index: &FileIndex, root: &str, cwd: Option<&str>, candidates: &[String]) -> Vec<Option<Resolved>> {
    let root_path = std::path::Path::new(root);
    let canon_root = root_path.canonicalize().unwrap_or_else(|_| root_path.to_path_buf());
    let cwd_rel = cwd.and_then(|c| abs_as_rel(root, c));
    let home = crate::fs_ops::home();
    let mut idx: Option<Arc<Vec<String>>> = None;
    candidates
        .iter()
        .map(|raw| {
            let c = clean_candidate(raw)?;
            let home_prefixed = crate::fs_ops::has_home_prefix(&c);
            let cleaned = crate::fs_ops::expand_local_path_with_home(&c, &home, cfg!(windows));
            if is_absolute(&cleaned) || home_prefixed {
                let rel = abs_as_rel(root, &cleaned)?;
                return stat_rel(root_path, &canon_root, &rel);
            }
            if let Some(cwd) = cwd_rel.as_deref().filter(|d| !d.is_empty()) {
                if let Some(hit) = stat_rel(root_path, &canon_root, &format!("{cwd}/{cleaned}")) {
                    return Some(hit);
                }
            }
            if let Some(hit) = stat_rel(root_path, &canon_root, &cleaned) {
                return Some(hit);
            }
            let files = idx.get_or_insert_with(|| index.get(root));
            if let Some(hit) = suffix_match(files, cleaned.trim_end_matches('/')) {
                return Some(hit);
            }
            // Ambiguous above stays ambiguous here: this index holds those entries too.
            let all = index.get_all(root);
            suffix_match(&all, cleaned.trim_end_matches('/'))
        })
        .collect()
}

const MAX_RESOLVE_CANDIDATES: usize = 16;

#[tauri::command]
pub async fn path_resolve(index: tauri::State<'_, Arc<FileIndex>>, root: String, cwd: Option<String>, candidates: Vec<String>) -> CmdResult<Vec<Option<Resolved>>> {
    let index = index.inner().clone();
    let candidates: Vec<String> = candidates.into_iter().take(MAX_RESOLVE_CANDIDATES).collect();
    if crate::remote::is_remote(&root) {
        return resolve_remote(index, &root, cwd, &candidates).await;
    }
    tauri::async_runtime::spawn_blocking(move || resolve_local(&index, &root, cwd.as_deref(), &candidates)).await.map_err(err)
}

/// Remote: the same order. The stats of steps 1-3 are one ssh call for the whole batch; the suffix
/// step uses the remote index exactly like `quick_open`.
async fn resolve_remote(index: Arc<FileIndex>, root: &str, cwd: Option<String>, candidates: &[String]) -> CmdResult<Vec<Option<Resolved>>> {
    let Some(remote) = crate::remote::parse_root(root) else { return Err("invalid remote root".into()) };
    let cleaned: Vec<Option<String>> = candidates.iter().map(|raw| clean_candidate(raw)).collect();
    let cwd_rel = cwd.and_then(|c| abs_as_rel(&remote.path, &c));
    // Each candidate's tries in order (steps 1-3); one batch stat for all of them.
    let mut tries: Vec<Vec<String>> = Vec::new();
    let mut unique: Vec<String> = Vec::new();
    for c in &cleaned {
        let mut list: Vec<String> = Vec::new();
        if let Some(c) = c {
            let c = git_bash_drive(c);
            if is_absolute(&c) {
                if let Some(rel) = abs_as_rel(&remote.path, &c) {
                    list.push(rel);
                }
            } else {
                if let Some(cwd) = cwd_rel.as_deref().filter(|d| !d.is_empty()) {
                    list.push(format!("{cwd}/{c}"));
                }
                list.push(c.clone());
            }
        }
        for rel in &list {
            if !unique.contains(rel) {
                unique.push(rel.clone());
            }
        }
        tries.push(list);
    }
    let mut stats: std::collections::HashMap<String, Option<bool>> = std::collections::HashMap::new();
    if !unique.is_empty() {
        if let Ok(found) = crate::remote::stat_many(root, &unique).await {
            for (rel, stat) in unique.iter().zip(found) {
                stats.insert(rel.clone(), stat);
            }
        }
    }
    let mut out: Vec<Option<Resolved>> = tries
        .iter()
        .map(|list| list.iter().find_map(|rel| stats.get(rel).copied().flatten().map(|is_dir| Resolved { rel: rel.clone(), is_dir })))
        .collect();
    // Step 4: suffix against the remote index (refreshed like quick_open's).
    if out.iter().zip(&cleaned).any(|(o, c)| o.is_none() && c.is_some()) {
        if !index.remote_at.lock().get(root).is_some_and(|t| t.elapsed() < REMOTE_INDEX_TTL) {
            if let Ok(files) = crate::remote::list_files(root).await {
                index.by_root.lock().insert(root.to_string(), Arc::new(with_parent_dirs(files)));
                index.remote_at.lock().insert(root.to_string(), std::time::Instant::now());
            }
        }
        if let Some(files) = index.by_root.lock().get(root).cloned() {
            for (i, c) in cleaned.iter().enumerate() {
                if out[i].is_none() {
                    if let Some(c) = c {
                        out[i] = suffix_match(&files, c.trim_end_matches('/'));
                    }
                }
            }
        }
    }
    Ok(out)
}

#[derive(Serialize)]
pub struct TextHit {
    path: String,
    line: u32,
    column: u32,
    text: String,
}

#[derive(Serialize)]
pub struct SearchResult {
    hits: Vec<TextHit>,
    truncated: bool,
    files_searched: usize,
}

#[tauri::command]
pub async fn search_text(root: String, query: String, regex: bool, case_sensitive: bool, max_hits: Option<usize>, folder: Option<String>) -> CmdResult<SearchResult> {
    if crate::remote::is_remote(&root) {
        let (hits, truncated) = crate::remote::search_text(&root, &query, regex, case_sensitive, folder.as_deref(), max_hits.unwrap_or(2000)).await?;
        let files = hits.iter().map(|h| h.path.as_str()).collect::<std::collections::HashSet<_>>().len();
        return Ok(SearchResult {
            hits: hits.into_iter().map(|h| TextHit { path: h.path, line: h.line as u32, column: h.column as u32, text: h.text }).collect(),
            truncated,
            files_searched: files,
        });
    }
    let base = guard(&root, "")?;
    // Find in folder: walk only that folder; hit paths stay relative to the project.
    let start = match folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        Some(f) => guard(&root, f)?,
        None => base.clone(),
    };
    blocking(move || {
        let pattern = if regex { query.clone() } else { regex::escape(&query) };
        let re = regex::RegexBuilder::new(&pattern).case_insensitive(!case_sensitive).build().map_err(err)?;
        let max_hits = max_hits.unwrap_or(2000);
        let hits = Mutex::new(Vec::new());
        let files = std::sync::atomic::AtomicUsize::new(0);
        let done = std::sync::atomic::AtomicBool::new(false);
        walker(&start, true).build_parallel().run(|| {
            let (hits, files, done, re, base) = (&hits, &files, &done, &re, &base);
            Box::new(move |entry| {
                if done.load(std::sync::atomic::Ordering::Relaxed) {
                    return WalkState::Quit;
                }
                let Ok(entry) = entry else { return WalkState::Continue };
                if !entry.file_type().is_some_and(|t| t.is_file()) || entry.metadata().map(|m| m.len() > 4 << 20).unwrap_or(true) {
                    return WalkState::Continue;
                }
                let Ok(bytes) = std::fs::read(entry.path()) else { return WalkState::Continue };
                if bytes[..bytes.len().min(4096)].contains(&0) {
                    return WalkState::Continue;
                }
                files.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let text = String::from_utf8_lossy(&bytes);
                let rel = entry.path().strip_prefix(base).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
                for (i, line) in text.lines().enumerate() {
                    if let Some(m) = re.find(line) {
                        let mut hits = hits.lock();
                        if hits.len() >= max_hits {
                            done.store(true, std::sync::atomic::Ordering::Relaxed);
                            return WalkState::Quit;
                        }
                        let snippet: String = line.chars().take(300).collect();
                        hits.push(TextHit { path: rel.clone(), line: i as u32 + 1, column: line[..m.start()].chars().count() as u32 + 1, text: snippet });
                    }
                }
                WalkState::Continue
            })
        });
        let mut hits = hits.into_inner();
        hits.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
        Ok(SearchResult { truncated: done.into_inner(), files_searched: files.into_inner(), hits })
    })
    .await
}
