//! The files and the Git repository of a session's project, from a phone (`files {id, op, …}`, API 66), as Kelpie's window has them. It needs
//! `write`: a phone that types into a shell can do all of this anyway, one that only watches can do none of it.
//!
//! - `list {path}`: a folder's entries, and the folder above. `find {q}`: files by name or by any part of their path. `resolve {path}`: what a
//!   path an agent printed is: relative to the session's folder or the project's, absolute, or only the end of one (cut by the terminal).
//! - `read {path, at, mtime}`: at most `MAX_PIECE` bytes from `at`, in base64; refused as `changed` when the file is no longer the one begun.
//! - `write {path, data, mtime, force}`: a text file whole, refused as `changed` when it is no longer the one that was read. `create {path, dir}`,
//!   `rename {path, to}`, `delete {path}` (to the system's trash), `import {from, path, name}`: a file the phone sent (`photo.rs`) into a folder.
//! - `changes`, `diff {path, staged}`, `stage | unstage {paths}`, `discard {paths, untracked}`, `commit {message, amend}`,
//!   `remote {action: push | pull | sync | force_push | fetch}`, `branches`, `switch {branch, create}`.
//!
//! Paths are inside the project (the repository the session's folder is in, or that folder) or absolute anywhere on this computer. Network and
//! device paths are refused, as in the window: opening one signs in to whatever host it names. What writes is in the audit log. For a session on
//! another machine see `far_files.rs`.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use kelpie_proto::command::NoWindow as _;
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::far_files::Far;
use super::pr::refusal_reply;
use super::{refuse, take_device_token, Conn, Entry, Permission, Refusal, SendBucket, Verb, MAX_TYPED, SLOW_AFTER};
use crate::checkpoints;

/// One piece of a file: in base64 well under the link's largest message (`kelpie_link::MAX_APP_MESSAGE`).
pub(super) const MAX_PIECE: usize = 384 * 1024;
/// The largest file given to a phone, which holds it whole in its memory.
pub(super) const MAX_FILE: u64 = 200 * 1024 * 1024;
pub(super) const MAX_ENTRIES: usize = 2000;
const MAX_HITS: usize = 60;
/// The project's index: at most this many files, looked for this long, and kept this long.
pub(super) const MAX_INDEX: usize = 100_000;
const INDEX_FOR: Duration = Duration::from_secs(4);
pub(super) const INDEX_KEEP: Duration = Duration::from_secs(20);
const MAX_CHANGES: usize = 500;
const MAX_DIFF: usize = 512 * 1024;
pub(super) const MAX_PATH: usize = 1024;
/// What Git said, as much of its end as a phone is told.
const MAX_SAID: usize = 4000;
const GIT_FOR: Duration = Duration::from_secs(60);
/// A commit's hooks may run the project's checks.
const COMMIT_FOR: Duration = Duration::from_secs(600);
const NET_FOR: Duration = Duration::from_secs(180);
pub(super) const BURST: f64 = 120.0;
pub(super) const RATE: f64 = 60.0;

pub(super) type Index = Arc<Vec<String>>;

#[derive(Default)]
pub(super) struct FileMemory {
    pub(super) rate: Mutex<HashMap<String, SendBucket>>,
    /// The last project looked through.
    index: Mutex<Option<(PathBuf, Instant, Index)>>,
    /// Held while a file is written, made, moved or deleted.
    pub(super) writing: Mutex<()>,
}

pub(super) fn outside() -> Refusal {
    refuse("outside", "There is no such file, or it is not on this computer.")
}

/// Where a path of the phone is: the place itself, and how it is told to the phone (inside the project relative to it, else whole).
struct Spot {
    full: PathBuf,
    shown: String,
}

/// `path` as a place on this computer, `.` and `..` worked out by its text. No network or device path, no stream of a file (`a.txt::$DATA`).
fn locate(root: &Path, path: &str) -> Result<Spot, Refusal> {
    let path = path.trim().replace('\\', "/");
    let colon = path.find(':');
    let odd = path.len() > MAX_PATH || path.chars().any(|c| c.is_control() || (cfg!(windows) && "?*<>|\"".contains(c))) || path.starts_with("//") || (cfg!(windows) && colon.is_some_and(|at| at != 1 || path[2..].contains(':')));
    if odd {
        return Err(outside());
    }
    // Git Bash's way of writing `D:/x`, and the home folder.
    let path = match path.as_bytes() {
        [b'/', d, b'/', ..] if cfg!(windows) && d.is_ascii_alphabetic() => format!("{}:{}", (*d as char).to_ascii_uppercase(), &path[2..]),
        [b'~'] | [b'~', b'/', ..] => format!("{}{}", std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map_err(|_| outside())?, &path[1..]),
        // `D:` alone means the folder a program happens to be in there.
        [_, b':'] if cfg!(windows) => format!("{path}/"),
        [_, b':', c, ..] if cfg!(windows) && *c != b'/' => return Err(outside()),
        _ => path,
    };
    let mut full = PathBuf::new();
    for part in root.join(&path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                full.pop();
            }
            p => full.push(p),
        }
    }
    let shown = under(root, &full.to_string_lossy()).unwrap_or_else(|| full.to_string_lossy().replace('\\', "/"));
    Ok(Spot { full, shown })
}

fn mtime(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().map(kelpie_proto::time::epoch_ms).unwrap_or(0)
}

fn list(root: &Path, rel: &str) -> Result<Value, Refusal> {
    let Spot { full: dir, shown: rel } = locate(root, rel)?;
    if !dir.is_dir() {
        return Err(outside());
    }
    let read = std::fs::read_dir(&dir).map_err(|_| refuse("not_a_folder", "That folder cannot be opened."))?;
    let mut entries: Vec<(bool, String, u64)> = Vec::new();
    let mut more = false;
    for e in read.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if entries.len() == MAX_ENTRIES {
            more = true;
            break;
        }
        let Ok(meta) = std::fs::metadata(e.path()) else { continue };
        entries.push((meta.is_dir(), name, meta.len()));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let rows: Vec<Value> = entries.into_iter().map(|(dir, name, size)| json!({"name": name, "dir": dir, "size": if dir { 0 } else { size }})).collect();
    let up = dir.parent().map(|p| p.to_string_lossy().replace('\\', "/"));
    Ok(json!({"path": rel, "entries": rows, "more": more, "up": up}))
}

/// The project's files as git would list them (what `.gitignore` leaves out is left out), hidden ones too.
fn walk(root: &Path) -> Vec<String> {
    let until = Instant::now() + INDEX_FOR;
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .take_while(|_| Instant::now() < until)
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| e.path().strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/")))
        .take(MAX_INDEX)
        .collect()
}

/// How well `path` answers the words of `q` (both lowercase), higher is better: its name first, then any part of the path, then the letters
/// in their order.
fn score(path: &str, words: &[&str]) -> Option<i64> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut total = 0;
    for w in words {
        let in_order = |s: &str| {
            let mut chars = s.chars();
            w.chars().all(|c| chars.any(|x| x == c))
        };
        total += if name == *w {
            1000
        } else if name.starts_with(w) {
            800
        } else if name.contains(w) {
            600
        } else if path.contains(w) {
            400
        } else if in_order(name) {
            200
        } else if w.len() >= 3 && in_order(path) {
            50
        } else {
            return None;
        };
    }
    Some(total * 1000 - path.len() as i64)
}

pub(super) fn find(index: &[String], q: &str) -> Vec<String> {
    let q = q.trim().replace('\\', "/").to_lowercase();
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(i64, &String)> = index.iter().filter_map(|p| score(&p.to_lowercase(), &words).map(|s| (s, p))).collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    hits.into_iter().take(MAX_HITS).map(|(_, p)| p.clone()).collect()
}

/// What an absolute path is inside `root`, by its text alone: nothing outside the project is touched to find out.
fn under(root: &Path, path: &str) -> Option<String> {
    let clean = |s: &str| s.replace('\\', "/").trim_start_matches("//?/").trim_end_matches('/').to_string();
    let (root, path) = (clean(&root.to_string_lossy()), clean(path));
    let head = path.get(..root.len())?;
    let same = if cfg!(windows) { head.eq_ignore_ascii_case(&root) } else { head == root };
    let rest = &path[root.len()..];
    (same && (rest.is_empty() || rest.starts_with('/'))).then(|| rest.trim_start_matches('/').to_string())
}

/// What a printed `path` is: one place (`path`, `dir`), or the files it may be the end of (`hits`).
fn resolve(root: &Path, cwd: &Path, path: &str, index: impl FnOnce() -> Index) -> Result<Value, Refusal> {
    let printed = path.trim().replace('\\', "/");
    // From where the session is, then the project; then as a diff names them.
    let plain = printed.strip_prefix("a/").or_else(|| printed.strip_prefix("b/"));
    for (from, p) in [(cwd, Some(printed.as_str())), (root, Some(printed.as_str())), (root, plain)] {
        let Some(at) = p.and_then(|p| locate(from, p).ok()) else { continue };
        if let Ok(meta) = std::fs::metadata(&at.full) {
            let shown = under(root, &at.full.to_string_lossy()).unwrap_or(at.shown);
            return Ok(json!({"path": shown, "dir": meta.is_dir()}));
        }
    }
    // Below here it may be the end of a path: `…/src/a.ts` reads as absolute without its `…`. A drive cannot be that.
    if printed.as_bytes().get(1) == Some(&b':') {
        return Err(outside());
    }
    resolved(matches_end(&index(), &printed))
}

/// The files a printed path may be the end of.
pub(super) fn matches_end(index: &[String], printed: &str) -> Vec<String> {
    let end = printed.trim_start_matches("./").trim_start_matches("../").trim_start_matches('/').to_lowercase();
    let mut hits: Vec<String> = if end.len() < 3 { Vec::new() } else { index.iter().filter(|p| p.to_lowercase().ends_with(&end)).cloned().collect() };
    // Whole names before a name's end.
    hits.sort_by_key(|p| (!p.to_lowercase().ends_with(&format!("/{end}")), p.len()));
    hits.truncate(MAX_HITS);
    hits
}

pub(super) fn resolved(hits: Vec<String>) -> Result<Value, Refusal> {
    match hits.as_slice() {
        [] => Err(outside()),
        [one] => Ok(json!({"path": one, "dir": false})),
        _ => Ok(json!({"hits": hits})),
    }
}

fn read(root: &Path, rel: &str, at: u64, was: Option<u64>) -> Result<Value, Refusal> {
    let Spot { full: real, shown: rel } = locate(root, rel)?;
    if !real.exists() {
        return Err(outside());
    }
    let failed = |_| refuse("unreadable", "That file cannot be read.");
    // Looked at before it is opened: opening a pipe waits for whoever writes to it.
    if !std::fs::metadata(&real).map_err(failed)?.is_file() {
        return Err(refuse("not_a_file", "That is not a file."));
    }
    let mut file = std::fs::File::open(&real).map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    if meta.len() > MAX_FILE {
        return Err(refuse("too_long", "That file is too large to open on a phone (200 MB at most)."));
    }
    if was.is_some_and(|w| w != mtime(&meta)) {
        return Err(refuse("changed", "The file changed while it was being read."));
    }
    file.seek(SeekFrom::Start(at)).map_err(failed)?;
    let mut piece = Vec::with_capacity(MAX_PIECE.min(meta.len() as usize));
    file.take(MAX_PIECE as u64).read_to_end(&mut piece).map_err(failed)?;
    Ok(json!({"path": rel, "size": meta.len(), "mtime": mtime(&meta), "data": base64::engine::general_purpose::STANDARD.encode(&piece)}))
}

pub(super) fn failed(e: impl std::fmt::Display) -> Refusal {
    refuse("failed", e.to_string())
}

/// A text file whole, unless it is no longer the one that was read (`was`; none for one that is to be new).
fn write(root: &Path, rel: &str, bytes: &[u8], was: Option<u64>, force: bool) -> Result<Value, Refusal> {
    let at = locate(root, rel)?;
    let now = std::fs::metadata(&at.full).ok().map(|m| mtime(&m));
    if !force && now != was {
        return Err(refuse("changed", "The file changed on the computer since it was opened."));
    }
    // Through a link to its target; the file keeps its permissions and is never left half written.
    let real = std::fs::canonicalize(&at.full).unwrap_or(at.full);
    kelpie_proto::durable::write(&real, bytes).map_err(failed)?;
    let meta = std::fs::metadata(&real).map_err(failed)?;
    Ok(json!({"path": at.shown, "mtime": mtime(&meta), "size": meta.len()}))
}

/// A place where nothing is yet. A link whose target is missing is something.
fn vacant(root: &Path, rel: &str) -> Result<Spot, Refusal> {
    let at = locate(root, rel)?;
    if std::fs::symlink_metadata(&at.full).is_ok() {
        return Err(refuse("exists", "There is something by that name already."));
    }
    Ok(at)
}

fn create(root: &Path, rel: &str, dir: bool) -> Result<Value, Refusal> {
    let at = vacant(root, rel)?;
    let folder = if dir { Some(at.full.as_path()) } else { at.full.parent() };
    if let Some(folder) = folder {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    if !dir {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&at.full).map_err(failed)?;
    }
    Ok(json!({"path": at.shown}))
}

fn rename(root: &Path, rel: &str, to: &str) -> Result<Value, Refusal> {
    let from = locate(root, rel)?;
    // `A.ts` to `a.ts` finds itself there on Windows and macOS.
    let same = from.shown.to_lowercase() == locate(root, to)?.shown.to_lowercase();
    let to = if same { locate(root, to)? } else { vacant(root, to)? };
    std::fs::rename(&from.full, &to.full).map_err(failed)?;
    Ok(json!({"path": to.shown}))
}

/// To the system's trash, from where the computer can take it back. Never the project itself or what it is in.
fn delete(root: &Path, rel: &str) -> Result<Value, Refusal> {
    let at = locate(root, rel)?;
    if under(&at.full, &root.to_string_lossy()).is_some() {
        return Err(refuse("project", "That is the project's own folder."));
    }
    trash::delete(&at.full).map_err(failed)?;
    Ok(json!({"path": at.shown}))
}

/// A file the phone sent (`photo.rs`) into a folder, under `name` or the next free one.
fn import(root: &Path, data_dir: &Path, from: &str, rel: &str, name: Option<&str>) -> Result<Value, Refusal> {
    let (source, kept) = super::photo::sent(data_dir, from).ok_or_else(outside)?;
    // Its own name, spaces and all; the one it was kept under where this computer cannot have it.
    let name = name.filter(|n| !n.contains(['/', '\\', ':']) && !matches!(n.trim(), "" | "." | "..") && locate(root, n).is_ok()).map_or(kept, str::to_string);
    let dir = locate(root, rel)?;
    if !dir.full.is_dir() {
        return Err(outside());
    }
    let (stem, ext) = name.rsplit_once('.').map_or((name.as_str(), String::new()), |(s, e)| (s, format!(".{e}")));
    let free = std::iter::once(name.clone()).chain((2..1000).map(|n| format!("{stem}-{n}{ext}"))).find(|n| std::fs::symlink_metadata(dir.full.join(n)).is_err()).ok_or_else(|| refuse("exists", "There is something by that name already."))?;
    std::fs::copy(&source, dir.full.join(&free)).map_err(failed)?;
    let _ = std::fs::remove_file(source);
    Ok(json!({"path": if dir.shown.is_empty() { free } else { format!("{}/{free}", dir.shown.trim_end_matches('/')) }}))
}

// ---- git ----

/// The repository Git is asked about: in a folder here, or on the session's own host.
#[derive(Clone, Copy)]
pub(super) enum Repo<'a> {
    Here(&'a Path),
    There(&'a super::far_files::Far),
}

impl Repo<'_> {
    /// What each command prints, `None` for one that failed. For commands that only look.
    fn all(&self, all: &[&[&str]]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
        match self {
            Repo::Here(top) => Ok(all.iter().map(|args| checkpoints::git_raw(top, None, args, None).ok()).collect()),
            Repo::There(far) => far.git_all(all),
        }
    }

    fn ask(&self, args: &[&str]) -> Result<Vec<u8>, Refusal> {
        self.all(&[args])?.pop().flatten().ok_or_else(no_git)
    }

    fn line(&self, args: &[&str]) -> Result<String, Refusal> {
        Ok(said(Some(self.ask(args)?)))
    }

    /// For commands that change something; what it said, or that as the refusal.
    fn run(&self, args: &[&str], limit: Duration) -> Result<String, Refusal> {
        match self {
            Repo::Here(top) => run_git(top, args, limit),
            Repo::There(far) => far.git_run(args, limit).and_then(|(ok, text)| git_said(ok, &text)),
        }
    }

    /// A path the phone named, as Git here has it.
    fn path(&self, rel: &str) -> Result<String, Refusal> {
        match self {
            Repo::Here(top) => Ok(locate(top, rel)?.shown),
            Repo::There(_) => Ok(rel.to_string()),
        }
    }
}

fn said(out: Option<Vec<u8>>) -> String {
    String::from_utf8_lossy(&out.unwrap_or_default()).trim().to_string()
}

fn no_git() -> Refusal {
    refuse("no_git", "Git could not say what changed here.")
}

/// Lines added and removed by path, as `git diff --numstat -z` counts them.
fn counts(out: Option<Vec<u8>>) -> HashMap<String, (Option<u64>, Option<u64>)> {
    String::from_utf8_lossy(&out.unwrap_or_default())
        .split('\0')
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let (add, del, path) = (f.next()?, f.next()?, f.next()?);
            Some((path.to_string(), (add.parse().ok(), del.parse().ok())))
        })
        .collect()
}

/// What is staged and what is not, a row for each: its path, what happened to it (`M`, `A`, `D`, `?`, `U` in conflict), lines added and removed.
fn changes(repo: Repo) -> Result<Value, Refusal> {
    let mut out = repo
        .all(&[
            &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"],
            &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z", "--cached"],
            &["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--numstat", "-z"],
            &["rev-list", "--left-right", "--count", "@{u}...HEAD"],
            &["branch", "--show-current"],
            &["log", "-1", "--format=%s"],
            &["remote"],
        ])?
        .into_iter();
    let mut next = || out.next().flatten();
    let status = next().ok_or_else(no_git)?;
    let (cached, tree) = (counts(next()), counts(next()));
    let (apart, branch, last, remotes) = (said(next()), said(next()), next().map(|l| said(Some(l))), said(next()));
    let mut rows: Vec<Value> = Vec::new();
    let mut total = 0;
    let mut row = |path: &str, state: char, staged: bool| {
        total += 1;
        if rows.len() < MAX_CHANGES {
            let (add, del) = if staged { &cached } else { &tree }.get(path).copied().unwrap_or_default();
            rows.push(json!({"path": path, "state": state.to_string(), "staged": staged, "add": add, "del": del}));
        }
    };
    let status = String::from_utf8_lossy(&status).into_owned();
    for line in status.split('\0').filter(|l| l.len() > 3 && l.is_char_boundary(3)) {
        let (xy, path) = (&line[..2], &line[3..]);
        let (x, y) = (xy.chars().next().unwrap_or(' '), xy.chars().nth(1).unwrap_or(' '));
        if x == 'U' || y == 'U' || xy == "AA" || xy == "DD" {
            row(path, 'U', false);
            continue;
        }
        if x != ' ' && x != '?' {
            row(path, x, true);
        }
        if y != ' ' {
            row(path, y, false);
        }
    }
    let mut apart = apart.split_whitespace().map(|n| n.parse::<u64>().ok());
    Ok(json!({"changes": rows, "total": total, "branch": branch, "behind": apart.next().flatten(), "ahead": apart.next().flatten(),
        "last": last, "remote": !remotes.is_empty()}))
}

/// One file's difference: `staged` from the last commit to the index, else from there to the file.
fn diff(repo: Repo, rel: &str, staged: bool) -> Result<Value, Refusal> {
    let rel = repo.path(rel)?;
    let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames"];
    args.extend(staged.then_some("--cached"));
    args.extend(["--", &rel]);
    let out = repo.ask(&args)?;
    let cut = out.len() > MAX_DIFF;
    let text = String::from_utf8_lossy(&out[..out.len().min(MAX_DIFF)]).into_owned();
    Ok(json!({"path": rel, "diff": text, "cut": cut}))
}

/// Git as the person would run it: with the repository's hooks and their own settings, unlike `checkpoints::git`. It never asks on a terminal
/// (there is none), and is given up on after `limit`. What it said, or that as the refusal.
fn run_git(top: &Path, args: &[&str], limit: Duration) -> Result<String, Refusal> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["-c", "core.quotepath=off", "-c", "color.ui=false", "-C"]).arg(top).args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GIT_EDITOR", "true");
    // Only for a command that is given paths: a hook would inherit it, and its own patterns would stop matching.
    if args.contains(&"--") {
        cmd.env("GIT_LITERAL_PATHSPECS", "1");
    }
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        cmd.env_remove(var);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).no_window();
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    let out = tokio::runtime::Handle::current().block_on(async { tokio::time::timeout(limit, cmd.output()).await });
    let out = out.map_err(|_| refuse("git", "Git did not finish in time."))?.map_err(|e| refuse("git", format!("git: {e}")))?;
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout).trim(), String::from_utf8_lossy(&out.stderr).trim());
    git_said(out.status.success(), &text)
}

fn git_said(ok: bool, text: &str) -> Result<String, Refusal> {
    // Its end says what came of it.
    let text: String = text.trim().chars().rev().take(MAX_SAID).collect::<Vec<_>>().into_iter().rev().collect();
    if ok { Ok(text) } else { Err(refuse("git", if text.is_empty() { "Git refused.".into() } else { text })) }
}

fn remote(repo: Repo, action: &str) -> Result<String, Refusal> {
    let net = |args: &[&str]| repo.run(args, NET_FOR);
    let tracked = repo.ask(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]).is_ok();
    let push = || {
        if tracked {
            return net(&["push"]);
        }
        // Published with an upstream the first time.
        let remotes = repo.line(&["remote"]).unwrap_or_default();
        let to = remotes.lines().find(|r| *r == "origin").or(remotes.lines().next()).ok_or_else(|| refuse("git", "This repository has no remote."))?;
        net(&["push", "-u", to, "HEAD"])
    };
    match action {
        "push" => push(),
        "fetch" => net(&["fetch", "--all", "--prune"]),
        "pull" | "force_push" if !tracked => Err(refuse("git", "This branch has no upstream yet: push it first.")),
        "pull" => net(&["pull", "--ff-only"]),
        "sync" => {
            let pulled = if tracked { net(&["pull", "--ff-only"])? } else { String::new() };
            Ok(format!("{pulled}\n{}", push()?).trim().to_string())
        }
        "force_push" => net(&["push", "--force-with-lease"]),
        _ => Err(refuse("bad_request", "unknown action")),
    }
}

fn discard(repo: Repo, paths: &[&str], untracked: &[&str]) -> Result<Value, Refusal> {
    match repo {
        Repo::Here(top) => trash_new(top, untracked)?,
        // For good: `far_files.rs` made sure that this was said. Git takes only files it does not know.
        Repo::There(_) if !untracked.is_empty() => {
            repo.run(&[&["clean", "-f", "--"], untracked].concat(), GIT_FOR)?;
        }
        Repo::There(_) => {}
    }
    if !paths.is_empty() {
        repo.run(&[&["restore", "--worktree", "--"], paths].concat(), GIT_FOR)?;
    }
    Ok(json!({}))
}

fn trash_new(top: &Path, untracked: &[&str]) -> Result<(), Refusal> {
    // Looked at whole before anything goes.
    let gone: Vec<PathBuf> = untracked.iter().map(|p| locate(top, p).map(|s| s.full)).collect::<Result<_, _>>()?;
    if gone.iter().any(|g| under(g, &top.to_string_lossy()).is_some()) {
        return Err(refuse("project", "That is the project's own folder."));
    }
    if !gone.is_empty() {
        trash::delete_all(&gone).map_err(failed)?;
    }
    Ok(())
}

fn branches(repo: Repo) -> Result<Value, Refusal> {
    let mut both = repo.all(&[&["for-each-ref", "--sort=-committerdate", "--count=300", "--format=%(HEAD)%(refname:short)", "refs/heads"], &["branch", "--show-current"]])?.into_iter();
    let out = said(Some(both.next().flatten().ok_or_else(no_git)?));
    // `git` trims what it returns, so the mark of the current one may be all that is before the first name.
    let names: Vec<&str> = out.lines().map(|l| l.trim_start_matches(['*', ' '])).collect();
    Ok(json!({"branches": names, "branch": said(both.next().flatten())}))
}

fn switch(repo: Repo, branch: &str, new: bool) -> Result<Value, Refusal> {
    // Git itself refuses names it cannot take; a `-` first would be an option.
    if branch.is_empty() || branch.starts_with('-') {
        return Err(refuse("bad_request", "That is no name for a branch."));
    }
    let args: &[&str] = if new { &["switch", "-c", branch] } else { &["switch", "--no-guess", branch] };
    Ok(json!({"said": repo.run(args, GIT_FOR)?}))
}

/// What `req` does to the computer, for the audit log; none when it only looks.
fn deed(req: &Value) -> Option<String> {
    let text = |k: &str| req[k].as_str().unwrap_or_default();
    let op = req["op"].as_str()?;
    Some(match op {
        "write" | "create" | "delete" => format!("{op} {}", text("path")),
        "rename" => format!("rename {} to {}", text("path"), text("to")),
        "import" => format!("import into {}", text("path")),
        "stage" | "unstage" | "discard" => {
            let named = |k: &str| req[k].as_array().map_or(0, Vec::len);
            format!("{op} {} files", named("paths") + named("untracked"))
        }
        "commit" => "commit".into(),
        "remote" => format!("git {}", text("action")),
        "switch" => format!("switch to {}", text("branch")),
        _ => return None,
    })
}

/// The ops that are Git's, wherever the repository is.
pub(super) fn git_answer(git: Option<Repo>, req: &Value) -> Result<Value, Refusal> {
    let text = |k: &str| req[k].as_str().filter(|v| v.len() <= MAX_PATH).ok_or_else(|| refuse("bad_request", format!("missing {k}")));
    let yes = |k: &str| req[k].as_bool() == Some(true);
    let names = |k: &str| -> Vec<&str> { req[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect() };
    let repo = || git.ok_or_else(|| refuse("no_git", "This folder is not in a Git repository."));
    let op = req["op"].as_str().unwrap_or_default();
    match op {
        "changes" => git.map_or_else(|| Ok(json!({"changes": [], "total": 0, "git": false})), changes),
        "diff" => diff(repo()?, text("path")?, yes("staged")),
        "stage" | "unstage" => {
            let paths = names("paths");
            if paths.is_empty() {
                return Err(refuse("bad_request", "missing paths"));
            }
            // Before the first commit there is nothing to restore from.
            let born = repo()?.ask(&["rev-parse", "--verify", "-q", "HEAD"]).is_ok();
            let how: &[&str] = if op == "stage" { &["add", "-A", "--"] } else if born { &["restore", "--staged", "--"] } else { &["rm", "--cached", "-q", "--"] };
            repo()?.run(&[how, &paths].concat(), GIT_FOR).map(|_| json!({}))
        }
        "discard" => discard(repo()?, &names("paths"), &names("untracked")),
        "commit" => {
            let message = req["message"].as_str().map(str::trim).filter(|m| m.len() <= MAX_TYPED).unwrap_or_default();
            if message.is_empty() && !yes("amend") {
                return Err(refuse("bad_request", "A commit needs a message."));
            }
            let mut args = if message.is_empty() { vec!["commit", "--no-edit"] } else { vec!["commit", "-m", message] };
            args.extend(yes("amend").then_some("--amend"));
            Ok(json!({"said": repo()?.run(&args, COMMIT_FOR)?}))
        }
        "remote" => Ok(json!({"said": remote(repo()?, text("action")?)?})),
        "branches" => branches(repo()?),
        "switch" => switch(repo()?, text("branch")?, yes("create")),
        _ => Err(refuse("bad_request", "unknown op")),
    }
}

impl FileMemory {
    /// The list kept for `root`, unless it is older than `keep`.
    pub(super) fn indexed(&self, root: &Path, keep: Duration) -> Option<Index> {
        self.index.lock().as_ref().filter(|(at, when, _)| at == root && when.elapsed() < keep).map(|(_, _, index)| index.clone())
    }

    pub(super) fn keep_index(&self, root: PathBuf, at: Instant, index: Index) {
        *self.index.lock() = Some((root, at, index));
    }

    pub(super) fn forget_index(&self) {
        *self.index.lock() = None;
    }

    fn index(&self, root: &Path) -> Index {
        self.indexed(root, INDEX_KEEP).unwrap_or_else(|| {
            let index = Arc::new(walk(root));
            self.keep_index(root.to_path_buf(), Instant::now(), index.clone());
            index
        })
    }

    fn answer(&self, data_dir: &Path, cwd: &Path, req: &Value) -> Result<Value, Refusal> {
        let git = checkpoints::find_top(cwd);
        let root = git.clone().unwrap_or_else(|| cwd.to_path_buf());
        let text = |k: &str| req[k].as_str().filter(|v| v.len() <= MAX_PATH).ok_or_else(|| refuse("bad_request", format!("missing {k}")));
        let yes = |k: &str| req[k].as_bool() == Some(true);
        let op = req["op"].as_str().unwrap_or_default();
        // One file at a time, so that of two saves the later sees the earlier. Git has a lock of its own, and may take minutes.
        let _held = matches!(op, "write" | "create" | "rename" | "delete" | "import").then(|| self.writing.lock());
        if matches!(op, "create" | "rename" | "delete" | "import" | "discard" | "switch" | "remote") {
            self.forget_index();
        }
        match op {
            "list" => list(&root, text("path")?),
            "find" => Ok(json!({"hits": find(&self.index(&root), text("q")?)})),
            "resolve" => resolve(&root, cwd, text("path")?, || self.index(&root)),
            "read" => read(&root, text("path")?, req["at"].as_u64().unwrap_or(0), req["mtime"].as_u64()),
            "write" => {
                let data = req["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()).ok_or_else(|| refuse("bad_request", "missing data"))?;
                write(&root, text("path")?, &data, req["mtime"].as_u64(), yes("force"))
            }
            "create" => create(&root, text("path")?, yes("dir")),
            "rename" => rename(&root, text("path")?, text("to")?),
            "delete" => delete(&root, text("path")?),
            "import" => import(&root, data_dir, text("from")?, text("path")?, req["name"].as_str()),
            _ => git_answer(git.as_deref().map(Repo::Here), req),
        }
    }
}

/// Where a session's folder is.
enum Place {
    Here(PathBuf),
    There { dest: String, cwd: String },
}

impl Conn {
    /// Answered later, on the bulk lane: a large project takes seconds to look through, and heartbeats go on meanwhile.
    pub(super) fn files(&self, granted: Permission, req: &Value, tag: Option<Value>) -> Option<Value> {
        let place = match self.files_folder(granted, req) {
            Ok(place) => place,
            Err(r) => return Some(refusal_reply(&tag, r)),
        };
        let (daemon, device, out, req) = (self.daemon.clone(), self.device.clone(), self.out.clone(), req.clone());
        tokio::spawn(async move {
            let done = tokio::task::spawn_blocking(move || {
                let memory = &daemon.mobile.files;
                let r = match &place {
                    Place::Here(cwd) => memory.answer(&daemon.data_dir, cwd, &req),
                    Place::There { dest, cwd } => Far::open(&daemon, dest, cwd).and_then(|far| far.answer(memory, &daemon.data_dir, &req)),
                };
                if let Some(deed) = deed(&req) {
                    daemon.mobile.audit(&device, "file", &format!("{}: {deed}{}", req["id"].as_str().unwrap_or_default(), if r.is_ok() { "" } else { " (refused)" }));
                }
                if let (Ok(v), Some("read"), 0) = (&r, req["op"].as_str(), req["at"].as_u64().unwrap_or(0)) {
                    daemon.mobile.audit(&device, "file", &format!("{}: read {}", req["id"].as_str().unwrap_or_default(), v["path"].as_str().unwrap_or_default()));
                }
                r
            });
            let reply = match done.await.unwrap_or_else(|_| Err(refuse("failed", "That did not finish."))) {
                Ok(v) => json!({"type": "ack", "req": tag, "files": v}),
                Err(r) => refusal_reply(&tag, r),
            };
            let _ = tokio::time::timeout(SLOW_AFTER, out.send(reply.to_string())).await;
        });
        None
    }

    fn files_folder(&self, granted: Permission, req: &Value) -> Result<Place, Refusal> {
        self.verb_allowed(Verb::Files, granted, req)?;
        if !take_device_token(&self.daemon.mobile.files.rate, &self.device, RATE, BURST) {
            return Err(refuse("rate_limited", "Asking too often: wait a moment."));
        }
        let spec = match self.entry(req)?.1 {
            Entry::Term(s) => s.spec.lock().clone(),
            Entry::Chat(c) => c.spec.lock().clone(),
        };
        if let Some(remote) = spec.remote {
            return Ok(Place::There { dest: remote.dest, cwd: spec.cwd });
        }
        std::path::absolute(&spec.cwd).map(Place::Here).map_err(|_| outside())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> PathBuf {
        let d = std::env::temp_dir().join(format!("kelpie-files-{}", uuid::Uuid::new_v4()));
        for (p, text) in [("proj/src/app/main.ts", "one\ntwo\n"), ("proj/src/other/main.ts", "x"), ("proj/docs/guide.md", "# G"), ("proj/.env", "TOKEN=1"), ("proj/.env.example", "TOKEN="), ("outside.txt", "no")] {
            let p = d.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        d
    }

    fn code<T: std::fmt::Debug>(r: Result<T, Refusal>) -> String {
        r.err().map(|r| r.code.to_string()).unwrap_or_default()
    }

    #[test]
    fn a_path_is_inside_the_project_or_whole_and_never_on_the_network() {
        let d = folder();
        let root = d.join("proj");
        assert_eq!(locate(&root, "src/./app/../a.ts").unwrap().shown, "src/a.ts");
        assert_eq!(locate(&root, &root.join("src").to_string_lossy()).unwrap().shown, "src");
        let out = locate(&root, "../outside.txt").unwrap();
        assert_eq!((out.shown, out.full), (d.join("outside.txt").to_string_lossy().replace('\\', "/"), d.join("outside.txt")));
        assert_eq!(read(&root, &d.join("outside.txt").to_string_lossy(), 0, None).unwrap()["size"], 2);
        assert_eq!(read(&root, ".env", 0, None).unwrap()["size"], 7);
        for bad in ["//host/share/x", "\\\\host\\share", "//?/C:/x", "src/\0x"] {
            assert_eq!(code(locate(&root, bad).map(|s| s.shown)), "outside", "{bad:?}");
        }
        if cfg!(windows) {
            for bad in ["a.txt::$DATA", "C:x", "C:/a:b"] {
                assert_eq!(code(locate(&root, bad).map(|s| s.shown)), "outside", "{bad:?}");
            }
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_is_saved_only_over_the_one_that_was_read() {
        let d = folder();
        let root = d.join("proj");
        let was = read(&root, "src/app/main.ts", 0, None).unwrap()["mtime"].as_u64();
        assert_eq!(code(write(&root, "src/app/main.ts", b"new", Some(1), false)), "changed");
        assert_eq!(code(write(&root, "src/app/main.ts", b"new", None, false)), "changed", "one that should not be there");
        assert_eq!(std::fs::read(root.join("src/app/main.ts")).unwrap(), b"one\ntwo\n");
        write(&root, "src/app/main.ts", b"new", was, false).unwrap();
        write(&root, "src/app/main.ts", b"newer", Some(1), true).unwrap();
        assert_eq!(std::fs::read(root.join("src/app/main.ts")).unwrap(), b"newer");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn files_are_made_and_renamed_over_nothing_and_the_project_is_never_deleted() {
        let d = folder();
        let root = d.join("proj");
        create(&root, "a/b/new.txt", false).unwrap();
        create(&root, "a/dir", true).unwrap();
        assert!(root.join("a/b/new.txt").is_file() && root.join("a/dir").is_dir());
        assert_eq!(code(create(&root, "docs/guide.md", false)), "exists");
        assert_eq!(code(rename(&root, "a/b/new.txt", "docs/guide.md")), "exists");
        rename(&root, "a/b/new.txt", "a/b/New.txt").unwrap();
        assert_eq!(rename(&root, "a/b/New.txt", "docs/c.txt").unwrap()["path"], "docs/c.txt");
        for own in ["", ".", "..", "src/.."] {
            assert_eq!(code(delete(&root, own)), "project", "{own:?}");
        }
        assert_eq!(code(import(&root, &d, &d.join("outside.txt").to_string_lossy(), "docs", None)), "outside", "only what a phone sent");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_printed_path_is_found_from_the_session_s_folder_the_project_or_by_its_end() {
        let d = folder();
        let root = d.join("proj");
        let index = || Arc::new(walk(&root));
        let at = |cwd: &Path, p: &str| resolve(&root, cwd, p, index).unwrap();
        assert_eq!(at(&root, "src/app/main.ts"), json!({"path": "src/app/main.ts", "dir": false}));
        assert_eq!(at(&root.join("src/app"), "main.ts")["path"], "src/app/main.ts", "from where the session is");
        assert_eq!(at(&root.join("src/app"), "../../docs")["dir"], true);
        assert_eq!(at(&root, &root.join("docs").join("guide.md").to_string_lossy())["path"], "docs/guide.md");
        assert_eq!(at(&root, "ocs/guide.md")["path"], "docs/guide.md", "the terminal cut its start off");
        assert_eq!(at(&root, "/app/main.ts")["path"], "src/app/main.ts", "its start was shortened to `…`");
        if cfg!(windows) {
            let bash = root.join("docs/guide.md").to_string_lossy().replace('\\', "/");
            assert_eq!(at(&root, &format!("/{}{}", &bash[..1].to_lowercase(), &bash[2..]))["path"], "docs/guide.md", "as Git Bash writes it");
        }
        assert_eq!(at(&root, "main.ts")["hits"].as_array().unwrap().len(), 2, "the person chooses");
        assert_eq!(code(resolve(&root, &root, "nowhere.ts", index)), "outside");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_is_found_by_its_name_a_part_of_its_path_or_its_letters() {
        let index: Vec<String> = ["src/components/file-tree.tsx", "src/lib/tree.ts", "docs/tree/readme.md", "src/main.rs"].map(String::from).to_vec();
        assert_eq!(find(&index, "tree")[0], "src/lib/tree.ts");
        assert_eq!(find(&index, "docs\\tree"), ["docs/tree/readme.md"]);
        assert_eq!(find(&index, "comp tree")[0], "src/components/file-tree.tsx");
        assert_eq!(find(&index, "ftx")[0], "src/components/file-tree.tsx");
        assert!(find(&index, " ").is_empty() && find(&index, "zzz").is_empty());
    }

    #[test]
    fn a_long_file_comes_in_pieces_and_one_that_changed_is_begun_again() {
        let d = folder();
        let root = d.join("proj");
        let bytes: Vec<u8> = (0..MAX_PIECE + 10).map(|i| i as u8).collect();
        std::fs::write(root.join("big.bin"), &bytes).unwrap();
        let first = read(&root, "big.bin", 0, None).unwrap();
        let get = |v: &Value| base64::engine::general_purpose::STANDARD.decode(v["data"].as_str().unwrap()).unwrap();
        let rest = read(&root, "big.bin", MAX_PIECE as u64, first["mtime"].as_u64()).unwrap();
        assert_eq!([get(&first), get(&rest)].concat(), bytes);
        assert!(first["data"].as_str().unwrap().len() < kelpie_link::MAX_APP_MESSAGE);
        assert_eq!(code(read(&root, "big.bin", 5, Some(1))), "changed");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Puts one small file in the real trash and takes that one out again: `cargo test -p kelpied the_trash -- --ignored`.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    #[ignore = "uses this computer's own trash"]
    fn a_deleted_file_is_in_the_trash() {
        let d = folder();
        let root = d.join("proj");
        let name = d.file_name().unwrap().to_string_lossy().into_owned();
        std::fs::write(root.join(&name), "x").unwrap();
        delete(&root, &name).unwrap();
        assert!(!root.join(&name).exists());
        let ours: Vec<_> = trash::os_limited::list().unwrap().into_iter().filter(|i| i.name.to_string_lossy() == name).collect();
        assert_eq!(ours.len(), 1);
        trash::os_limited::purge_all(ours).unwrap();
        let _ = std::fs::remove_dir_all(d);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn changes_are_staged_committed_pushed_and_put_back() {
        tokio::task::spawn_blocking(|| {
            let d = folder();
            let root = d.join("proj");
            let git = |a: &[&str]| run_git(&root, a, GIT_FOR).unwrap_or_else(|e| panic!("{a:?}: {}", e.message));
            git(&["init", "-q", "-b", "main"]);
            for (k, v) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
                git(&["config", k, v]);
            }
            let memory = FileMemory::default();
            let ask = |req: Value| memory.answer(&d, &root, &req);
            ask(json!({"op": "stage", "paths": ["src", "docs"]})).unwrap();
            ask(json!({"op": "unstage", "paths": ["docs/guide.md"]})).unwrap();
            let rows = |v: &Value| v["changes"].as_array().unwrap().iter().map(|r| format!("{}{} {}", if r["staged"] == true { "+" } else { "" }, r["state"].as_str().unwrap(), r["path"].as_str().unwrap())).collect::<Vec<_>>();
            assert!(rows(&changes(Repo::Here(&root)).unwrap()).contains(&"? docs/guide.md".into()), "taken back before the first commit");
            ask(json!({"op": "stage", "paths": ["docs"]})).unwrap();
            assert_eq!(code(ask(json!({"op": "commit", "message": " "}))), "bad_request");
            ask(json!({"op": "commit", "message": "first"})).unwrap();

            std::fs::write(root.join("src/app/main.ts"), "one\n2\nthree\n").unwrap();
            ask(json!({"op": "stage", "paths": ["src/app/main.ts"]})).unwrap();
            std::fs::write(root.join("src/app/main.ts"), "one\n2\nthree\nfour\n").unwrap();
            std::fs::remove_file(root.join("docs/guide.md")).unwrap();
            let v = changes(Repo::Here(&root)).unwrap();
            assert_eq!(rows(&v), ["D docs/guide.md", "+M src/app/main.ts", "M src/app/main.ts", "? .env", "? .env.example"]);
            assert_eq!((v["changes"][1]["add"].as_u64(), v["changes"][1]["del"].as_u64(), v["changes"][2]["add"].as_u64()), (Some(2), Some(1), Some(1)));
            let text = |staged: bool| diff(Repo::Here(&root), "src/app/main.ts", staged).unwrap()["diff"].as_str().unwrap().to_string();
            assert!(text(true).contains("-two") && !text(true).contains("+four") && text(false).contains("+four"));

            // What is staged stays when the rest is put back.
            ask(json!({"op": "discard", "paths": ["src/app/main.ts", "docs/guide.md"]})).unwrap();
            assert_eq!(std::fs::read_to_string(root.join("src/app/main.ts")).unwrap(), "one\n2\nthree\n");
            assert!(root.join("docs/guide.md").exists());

            // The person's own hooks run, and what one says comes back.
            let hook = root.join(".git/hooks/pre-commit");
            std::fs::write(&hook, "#!/bin/sh\necho not today >&2\nexit 1\n").unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            assert!(ask(json!({"op": "commit", "message": "second"})).err().unwrap().message.contains("not today"));
            std::fs::remove_file(&hook).unwrap();
            ask(json!({"op": "commit", "message": "second"})).unwrap();

            assert_eq!(code(ask(json!({"op": "remote", "action": "push"}))), "git", "no remote");
            let far = d.join("far.git");
            git(&["init", "-q", "--bare", &far.to_string_lossy()]);
            git(&["remote", "add", "origin", &far.to_string_lossy()]);
            ask(json!({"op": "remote", "action": "push"})).unwrap();
            ask(json!({"op": "commit", "amend": true, "message": "again"})).unwrap();
            let v = changes(Repo::Here(&root)).unwrap();
            assert_eq!((v["ahead"].as_u64(), v["behind"].as_u64(), v["last"].as_str()), (Some(1), Some(1), Some("again")));
            assert_eq!(code(ask(json!({"op": "remote", "action": "push"}))), "git", "never forced by itself");
            ask(json!({"op": "remote", "action": "force_push"})).unwrap();

            ask(json!({"op": "switch", "branch": "topic", "create": true})).unwrap();
            assert_eq!(code(ask(json!({"op": "switch", "branch": "--detach"}))), "bad_request");
            let v = ask(json!({"op": "branches"})).unwrap();
            assert_eq!((v["branch"].as_str(), v["branches"].as_array().unwrap().len()), (Some("topic"), 2));
            let _ = std::fs::remove_dir_all(d);
        })
        .await
        .unwrap();
    }
}
