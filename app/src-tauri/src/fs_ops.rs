//! File system commands for the explorer and viewer. Every path is checked against the
//! project root the UI passes in, so a crafted path can never escape the workspace.

use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use serde::Serialize;

pub type CmdResult<T> = Result<T, String>;

pub fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub(crate) fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

/// True when `raw` begins with `~`, `$HOME`, `${HOME}`, `%USERPROFILE%` or `$env:USERPROFILE` as its root segment.
pub(crate) fn has_home_prefix(raw: &str) -> bool {
    let s = raw.trim();
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") || s == "$HOME" || s.starts_with("$HOME/") || s.starts_with("$HOME\\") || s == "${HOME}" || s.starts_with("${HOME}/") || s.starts_with("${HOME}\\") {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    lower == "%userprofile%"
        || lower.starts_with("%userprofile%/")
        || lower.starts_with("%userprofile%\\")
        || lower == "$env:userprofile"
        || lower.starts_with("$env:userprofile/")
        || lower.starts_with("$env:userprofile\\")
}

/// Expands leading `~`, `$HOME`, `${HOME}`, `%USERPROFILE%` and `$env:USERPROFILE` against `home`,
/// and on Windows turns Git Bash `/c/…` drive paths into `C:/…`.
pub(crate) fn expand_local_path_with_home(raw: &str, home: &Path, windows: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let home_str = home.to_string_lossy().replace('\\', "/");
    let home_clean = home_str.trim_end_matches('/');
    let join_home = |rest: &str| -> String {
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            if home_clean.len() == 2 && home_clean.as_bytes()[1] == b':' {
                format!("{home_clean}/")
            } else if home_clean.is_empty() {
                "/".into()
            } else {
                home_clean.to_string()
            }
        } else {
            format!("{home_clean}/{}", rest.replace('\\', "/"))
        }
    };
    if !home_clean.is_empty() && has_home_prefix(trimmed) {
        if trimmed == "~" || trimmed == "~/" || trimmed == "~\\" || trimmed == "$HOME" || trimmed == "${HOME}" {
            return join_home("");
        }
        if let Some(rest) = trimmed
            .strip_prefix("~/")
            .or_else(|| trimmed.strip_prefix("~\\"))
            .or_else(|| trimmed.strip_prefix("$HOME/"))
            .or_else(|| trimmed.strip_prefix("$HOME\\"))
            .or_else(|| trimmed.strip_prefix("${HOME}/"))
            .or_else(|| trimmed.strip_prefix("${HOME}\\"))
        {
            return join_home(rest);
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == "%userprofile%" || lower == "$env:userprofile" {
            return join_home("");
        }
        if lower.starts_with("%userprofile%/") || lower.starts_with("%userprofile%\\") {
            return join_home(&trimmed["%userprofile%/".len()..]);
        }
        if lower.starts_with("$env:userprofile/") || lower.starts_with("$env:userprofile\\") {
            return join_home(&trimmed["$env:userprofile/".len()..]);
        }
    }
    let slash = trimmed.replace('\\', "/");
    if windows {
        let bytes = slash.as_bytes();
        if bytes.len() >= 2 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && (bytes.len() == 2 || bytes[2] == b'/') {
            let drive = (bytes[1] as char).to_ascii_uppercase();
            let rest = if bytes.len() > 2 { &slash[2..] } else { "/" };
            return format!("{drive}:{rest}");
        }
    }
    trimmed.to_string()
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct LocalStat {
    pub abs: String,
    pub is_dir: bool,
}

fn is_safe_local_abs(path: &str, windows: bool) -> bool {
    if path.contains('?') || path.contains('*') {
        return false;
    }
    let forward = path.replace('\\', "/");
    if forward.starts_with("//") || forward.starts_with("/??/") {
        return false;
    }
    if windows {
        let b = forward.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
    } else {
        forward.starts_with('/')
    }
}

pub(crate) fn stat_local_with_home(raw: &str, home: &Path, windows: bool) -> CmdResult<Option<LocalStat>> {
    let expanded = expand_local_path_with_home(raw, home, windows);
    if !is_safe_local_abs(&expanded, windows) {
        return Err("not a local path".into());
    }
    let norm = normalize(Path::new(&expanded));
    let meta = match std::fs::metadata(&norm) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };
    if !meta.is_file() && !meta.is_dir() {
        return Ok(None);
    }
    let mut abs = norm.to_string_lossy().replace('\\', "/");
    if abs.len() > 1 && abs.ends_with('/') && !(abs.len() == 3 && abs.as_bytes()[1] == b':') {
        abs.truncate(abs.trim_end_matches('/').len());
    }
    Ok(Some(LocalStat { abs, is_dir: meta.is_dir() }))
}

/// Stats an absolute or `~`-prefixed local path without opening a file handle (works for files,
/// locked media and directories, while refusing UNC/network and device paths).
#[tauri::command]
pub async fn fs_stat_local(path: String) -> CmdResult<Option<LocalStat>> {
    blocking(move || stat_local_with_home(&path, &home(), cfg!(windows))).await
}

/// Lexically normalises `path` and requires it to stay inside `root`.
pub fn guard(root: &str, path: &str) -> CmdResult<PathBuf> {
    if crate::remote::is_remote(root) {
        return crate::remote::guard(root, path);
    }
    let root = normalize(Path::new(root));
    let full = normalize(&root.join(path));
    if !full.starts_with(&root) {
        return Err(format!("path {path} is outside the project"));
    }
    Ok(full)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[derive(Serialize)]
pub struct DirEntry {
    name: String,
    path: String,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
    /// Matched by .gitignore / .ignore (shown dimmed, still listed).
    ignored: bool,
}

/// "file9" < "file10": digit runs compare numerically, the rest case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    bi.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

/// Runs file-system work on the blocking pool. Synchronous Tauri commands run on the main
/// thread, where a slow disk, a huge file or a network path would freeze the whole window.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?
}

/// Saves one of Kelpie's JSON state files, keeping its last good version as `<name>.prev` (see
/// [`kelpie_proto::durable`]): a power cut never leaves both damaged.
pub fn save_state(path: &Path, data: &[u8]) -> CmdResult<()> {
    kelpie_proto::durable::write_with_prev(path, data, kelpie_proto::durable::is_json).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads a state file written by [`save_state`], from its previous version when the file is missing
/// or damaged (logged). `Ok(None)`: no file yet. `Err`: a file is there and neither it nor its
/// previous version can be used, or it cannot be read at all: the caller must not write over it.
pub fn load_state<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, kelpie_proto::durable::LoadError> {
    load_state_from(path, |b| serde_json::from_slice::<T>(b)).map(|o| o.map(|l| l.value))
}

/// [`load_state`] with the parser given and the source reported.
pub fn load_state_from<T, E: std::fmt::Display>(path: &Path, parse: impl Fn(&[u8]) -> Result<T, E>) -> Result<Option<kelpie_proto::durable::Loaded<T>>, kelpie_proto::durable::LoadError> {
    let loaded = kelpie_proto::durable::load(path, parse);
    match &loaded {
        Ok(Some(l)) if l.source == kelpie_proto::durable::Source::Previous => match &l.damaged {
            Some(d) => tracing::warn!("{} is damaged ({}); restored its previous version{}", path.display(), d.reason, d.kept_at.as_ref().map(|k| format!(", a copy was kept at {}", k.display())).unwrap_or_default()),
            None => tracing::warn!("{} is missing; restored its previous version", path.display()),
        },
        Err(e) => tracing::warn!("{}: {e}", path.display()),
        _ => {}
    }
    loaded
}

/// Whether `path` is an existing folder (no listing, so a large folder costs nothing).
#[tauri::command]
pub async fn fs_is_dir(path: String) -> CmdResult<bool> {
    if crate::remote::is_remote(&path) {
        return Ok(crate::remote::parse_root(&path).is_some());
    }
    crate::fs_ops::blocking(move || Ok(fs_is_dir_blocking(path))).await
}

fn fs_is_dir_blocking(path: String) -> bool {
    std::path::Path::new(&path).is_dir()
}

/// Canonical form of a folder (long names instead of 8.3 short ones, no `\\?\` prefix), for
/// comparing paths that may be spelled differently; the input when it does not exist.
#[tauri::command]
pub async fn fs_canonical(path: String) -> CmdResult<String> {
    if crate::remote::is_remote(&path) {
        return Ok(path);
    }
    crate::fs_ops::blocking(move || Ok(fs_canonical_blocking(path))).await
}

fn fs_canonical_blocking(path: String) -> String {
    match std::fs::canonicalize(&path) {
        Ok(p) => {
            let s = p.to_string_lossy().into_owned();
            s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
        }
        Err(_) => path,
    }
}

/// Async + blocking pool: listing a huge folder must never stall the UI thread.
#[tauri::command]
pub async fn fs_list_dir(root: String, path: String) -> CmdResult<Vec<DirEntry>> {
    if crate::remote::is_remote(&root) {
        let base = path.trim_matches(['/', '\\']).to_string();
        return Ok(crate::remote::list_dir(&root, &path)
            .await?
            .into_iter()
            .map(|(name, is_dir, is_symlink, size)| DirEntry { path: if base.is_empty() { name.clone() } else { format!("{base}/{name}") }, name, is_dir, is_symlink, size, ignored: false })
            .collect());
    }
    blocking(move || list_dir(&root, &path)).await
}

fn list_dir(root: &str, path: &str) -> CmdResult<Vec<DirEntry>> {
    let (root, path) = (root.to_string(), path.to_string());
    let dir = guard(&root, &path)?;
    let mut entries: Vec<DirEntry> = std::fs::read_dir(&dir)
        .map_err(err)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let file_type = e.file_type().ok()?;
            let is_symlink = file_type.is_symlink();
            let meta = if is_symlink { std::fs::metadata(e.path()).ok() } else { e.metadata().ok() };
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
            let rel = Path::new(&path).join(&name).to_string_lossy().replace('\\', "/");
            Some(DirEntry { name, path: rel.trim_start_matches("./").to_string(), is_dir, is_symlink, size: meta.map(|m| m.len()).unwrap_or(0), ignored: false })
        })
        .collect();
    // One-level, ignore-aware walk: whatever it does not yield is ignored.
    let visible: std::collections::HashSet<std::ffi::OsString> = ignore::WalkBuilder::new(&dir)
        .max_depth(Some(1))
        .hidden(false)
        .parents(true)
        .build()
        .filter_map(|e| e.ok())
        .filter(|e| e.depth() == 1)
        .map(|e| e.file_name().to_os_string())
        .collect();
    for e in &mut entries {
        e.ignored = !visible.contains(std::ffi::OsStr::new(&e.name));
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| natural_cmp(&a.name, &b.name)));
    Ok(entries)
}

#[derive(Serialize)]
pub struct FileContent {
    /// UTF-8 text, or `None` for binary files.
    text: Option<String>,
    /// Base64 payload for images (when requested and small enough).
    base64: Option<String>,
    size: u64,
    mtime: u64,
    truncated: bool,
    binary: bool,
    /// A host's file read whole: the POSIX `cksum` of its bytes, which a save compares (the text may be decoded
    /// lossily, so the window cannot compute it from the text).
    #[serde(skip_serializing_if = "Option::is_none")]
    cksum: Option<String>,
}

fn mtime_of(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().map(kelpie_proto::time::epoch_ms).unwrap_or(0)
}

/// Reads up to `max_bytes`. `as_base64` is for image viewers.
#[tauri::command]
pub async fn fs_read_file(root: String, path: String, max_bytes: Option<u64>, as_base64: Option<bool>) -> CmdResult<FileContent> {
    if crate::remote::is_remote(&root) {
        let limit = max_bytes.unwrap_or(8 << 20);
        let (buf, size, mtime_s) = crate::remote::read_file(&root, &path, limit).await?;
        let sum = (size <= limit).then(|| crate::remote::cksum(&buf));
        let mut content = file_content(buf, size, mtime_s * 1000, size > limit, as_base64.unwrap_or(false));
        content.cksum = sum;
        return Ok(content);
    }
    crate::fs_ops::blocking(move || fs_read_file_blocking(root, path, max_bytes, as_base64)).await
}

fn fs_read_file_blocking(root: String, path: String, max_bytes: Option<u64>, as_base64: Option<bool>) -> CmdResult<FileContent> {
    use std::io::Read;
    let full = guard(&root, &path)?;
    let meta = std::fs::metadata(&full).map_err(err)?;
    // Opening a FIFO waits for a writer, however few bytes are asked for.
    if !meta.is_file() {
        return Err(format!("{path}: not a file"));
    }
    let limit = max_bytes.unwrap_or(8 << 20);
    let mut buf = Vec::with_capacity(meta.len().min(limit) as usize);
    std::fs::File::open(&full).map_err(err)?.take(limit).read_to_end(&mut buf).map_err(err)?;
    Ok(file_content(buf, meta.len(), mtime_of(&meta), meta.len() > limit, as_base64.unwrap_or(false)))
}

/// A file's bytes as the viewers want them: base64 (images), or text unless binary.
fn file_content(buf: Vec<u8>, size: u64, mtime: u64, truncated: bool, as_base64: bool) -> FileContent {
    if as_base64 {
        return FileContent { text: None, base64: Some(base64::engine::general_purpose::STANDARD.encode(&buf)), size, mtime, truncated, binary: true, cksum: None };
    }
    let sniff = &buf[..buf.len().min(8192)];
    let binary = sniff.contains(&0);
    let text = if binary {
        None
    } else {
        Some(match String::from_utf8(buf) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    };
    FileContent { text, base64: None, size, mtime, truncated, binary, cksum: None }
}

#[derive(Serialize)]
pub struct WriteResult {
    ok: bool,
    /// Set when the file changed on disk since `expected_mtime` (nothing was written).
    conflict: bool,
    mtime: u64,
}

#[tauri::command]
pub async fn fs_write_file(root: String, path: String, content: String, expected_mtime: Option<u64>, force: Option<bool>, expected_cksum: Option<String>, confine: Option<bool>) -> CmdResult<WriteResult> {
    if crate::remote::is_remote(&root) {
        // Remote mtimes are whole seconds (the viewer keeps milliseconds).
        let expected = if force.unwrap_or(false) { None } else { expected_mtime.map(|m| m / 1000) };
        let cksum = if force.unwrap_or(false) { None } else { expected_cksum.as_deref() };
        let (ok, mtime_s) = crate::remote::write_file(&root, &path, content.into_bytes(), expected, cksum, confine.unwrap_or(false)).await?;
        return Ok(WriteResult { ok, conflict: !ok, mtime: mtime_s * 1000 });
    }
    crate::fs_ops::blocking(move || fs_write_file_blocking(root, path, content, expected_mtime, force)).await
}

fn fs_write_file_blocking(root: String, path: String, content: String, expected_mtime: Option<u64>, force: Option<bool>) -> CmdResult<WriteResult> {
    let full = guard(&root, &path)?;
    if let (Some(expected), false) = (expected_mtime, force.unwrap_or(false)) {
        if let Ok(meta) = std::fs::metadata(&full) {
            let current = mtime_of(&meta);
            if current != expected {
                return Ok(WriteResult { ok: false, conflict: true, mtime: current });
            }
        }
    }
    // Write through symlinks to their target, keep the file's permissions (exec bit…), and flush it to
    // the disk before it replaces the old one: a power cut never leaves the user's file zeroed.
    let full = std::fs::canonicalize(&full).unwrap_or(full);
    kelpie_proto::durable::write(&full, content.as_bytes()).map_err(err)?;
    let mtime = std::fs::metadata(&full).map(|m| mtime_of(&m)).unwrap_or(0);
    Ok(WriteResult { ok: true, conflict: false, mtime })
}

#[tauri::command]
pub async fn fs_create(root: String, path: String, dir: bool) -> CmdResult<()> {
    if crate::remote::is_remote(&root) {
        return crate::remote::create(&root, &path, dir).await;
    }
    crate::fs_ops::blocking(move || fs_create_blocking(root, path, dir)).await
}

fn fs_create_blocking(root: String, path: String, dir: bool) -> CmdResult<()> {
    let full = guard(&root, &path)?;
    // A link whose target is missing does not "exist", yet creating the file would create its target.
    if full.exists() || std::fs::symlink_metadata(&full).is_ok() {
        return Err(format!("{path} already exists"));
    }
    if dir {
        std::fs::create_dir_all(&full).map_err(err)
    } else {
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        std::fs::write(&full, b"").map_err(err)
    }
}

#[tauri::command]
pub async fn fs_rename(root: String, from: String, to: String) -> CmdResult<()> {
    if crate::remote::is_remote(&root) {
        return crate::remote::rename(&root, &from, &to).await;
    }
    crate::fs_ops::blocking(move || fs_rename_blocking(root, from, to)).await
}

fn fs_rename_blocking(root: String, from: String, to: String) -> CmdResult<()> {
    let (a, b) = (guard(&root, &from)?, guard(&root, &to)?);
    if b.exists() {
        return Err(format!("{to} already exists"));
    }
    std::fs::rename(a, b).map_err(err)
}

/// Moves to the OS trash (recoverable) rather than deleting.
#[tauri::command]
pub async fn fs_delete(root: String, path: String) -> CmdResult<()> {
    if crate::remote::is_remote(&root) {
        return crate::remote::delete(&root, &path).await;
    }
    crate::fs_ops::blocking(move || fs_delete_blocking(root, path)).await
}

fn fs_delete_blocking(root: String, path: String) -> CmdResult<()> {
    let full = guard(&root, &path)?;
    if full == normalize(Path::new(&root)) {
        return Err("refusing to delete the project root".into());
    }
    trash::delete(&full).map_err(err)
}

#[cfg(any(windows, test))]
fn explorer_clean_path(path: &Path) -> CmdResult<String> {
    let s = path.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
    if s.contains('"') {
        return Err("that path cannot be shown".into());
    }
    Ok(s)
}

#[cfg(any(windows, test))]
fn explorer_select_arg(shown: &Path) -> CmdResult<String> {
    Ok(format!("/select,\"{}\"", explorer_clean_path(shown)?))
}

/// Shows an existing item in Explorer / Finder / the desktop file manager.
pub(crate) fn reveal_existing(shown: &Path) -> CmdResult<()> {
    if reveal_in_e2e(shown) {
        return Ok(());
    }
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        // The path is quoted whole via raw_arg: spaces, commas or forward slashes must not break `/select,`.
        std::process::Command::new("explorer").raw_arg(explorer_select_arg(shown)?).spawn()
    };
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg("-R").arg(shown).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = crate::daemon_runtime::clean_env(&mut std::process::Command::new("xdg-open"))
        .arg(if shown.is_dir() { shown } else { shown.parent().unwrap_or(shown) })
        .spawn();
    result.map(|_| ()).map_err(err)
}

/// Shows the item in Explorer / Finder.
#[tauri::command]
pub async fn fs_reveal(root: String, path: String) -> CmdResult<()> {
    if crate::remote::is_remote(&root) {
        return Err("files of a remote project are on the remote host".into());
    }
    crate::fs_ops::blocking(move || fs_reveal_blocking(root, path)).await
}

fn fs_reveal_blocking(root: String, path: String) -> CmdResult<()> {
    let full = guard(&root, &path)?;
    if !full.exists() && std::fs::symlink_metadata(&full).is_err() {
        return Err(format!("File not found: {}", full.display()));
    }
    reveal_existing(&full)
}

/// Opens the item itself in the file manager (a folder opens; a file is revealed like
/// `fs_reveal`). `fs_reveal` selects inside the parent; this goes inside the folder.
#[tauri::command]
pub async fn fs_open(root: String, path: String) -> CmdResult<()> {
    if crate::remote::is_remote(&root) {
        return Err("files of a remote project are on the remote host".into());
    }
    crate::fs_ops::blocking(move || fs_open_blocking(root, path)).await
}

fn fs_open_blocking(root: String, path: String) -> CmdResult<()> {
    let full = guard(&root, &path)?;
    if !full.exists() && std::fs::symlink_metadata(&full).is_err() {
        return Err(format!("File not found: {}", full.display()));
    }
    if reveal_in_e2e(&full) {
        return Ok(());
    }
    #[cfg(windows)]
    let result = {
        use std::os::windows::process::CommandExt;
        let clean = explorer_clean_path(&full)?;
        std::process::Command::new("explorer").raw_arg(format!("\"{clean}\"")).spawn()
    };
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(&full).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = crate::daemon_runtime::clean_env(&mut std::process::Command::new("xdg-open")).arg(&full).spawn();
    result.map(|_| ()).map_err(err)
}

/// Paths an end-to-end run asked to show in the file manager, oldest first (see `reveal_in_e2e`).
static E2E_REVEALED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// In an end-to-end run (`KELPIE_E2E`) no file manager opens: the path is kept for the test to read
/// through `e2e_revealed` instead, so a scenario's temporary folders leave no Explorer window on the
/// desktop once the run deletes them. True when the path was kept and nothing must be opened.
pub(crate) fn reveal_in_e2e(path: &Path) -> bool {
    if std::env::var_os("KELPIE_E2E").is_none() {
        return false;
    }
    E2E_REVEALED.lock().unwrap().push(path.to_string_lossy().into_owned());
    true
}

/// End-to-end runs only: the paths asked to be shown in the file manager since the last call.
#[tauri::command]
pub fn e2e_revealed() -> CmdResult<Vec<String>> {
    if std::env::var_os("KELPIE_E2E").is_none() {
        return Err("end-to-end runs only".into());
    }
    Ok(std::mem::take(&mut *E2E_REVEALED.lock().unwrap()))
}

const TEMP_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "txt", "md", "diff", "log"];
const TEMP_MAX_BYTES: usize = 25 << 20;
const TEMP_KEEP: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 3600);

/// Writes pasted bytes (an image from the clipboard) or a snippet too long to type into a file
/// in the system temp folder and returns its path, for an agent to read by path. Only known
/// extensions are written, and files older than a few days are removed on the way.
fn write_temp(dir: &Path, label: &str, ext: &str, data: &[u8]) -> CmdResult<PathBuf> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    if !TEMP_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!("unsupported extension {ext}"));
    }
    if data.len() > TEMP_MAX_BYTES {
        return Err(format!("{} MiB is too large to attach (limit {} MiB)", data.len() >> 20, TEMP_MAX_BYTES >> 20));
    }
    std::fs::create_dir_all(dir).map_err(err)?;
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let label: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(24).collect();
    let stamp = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let name = format!("{}-{stamp}-{}.{ext}", if label.is_empty() { "paste" } else { &label }, COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let path = dir.join(name);
    std::fs::write(&path, data).map_err(err)?;
    Ok(path)
}

#[derive(Serialize)]
pub struct ImageData {
    mime: &'static str,
    base64: String,
}

fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// A picture the user dropped on the composer (it can live anywhere), for a chat to attach.
/// Only picture types, and not past the temp-file limit.
#[tauri::command]
pub async fn fs_read_image(path: String) -> CmdResult<ImageData> {
    blocking(move || read_image(path)).await
}

fn read_image(path: String) -> CmdResult<ImageData> {
    use std::io::Read;
    // A network path would make Windows sign in to whatever host it names. Windows takes either
    // slash in either place, and `\??\` reaches the same redirector (`\??\UNC\host\…`,
    // `\??\GLOBALROOT\Device\Mup\host\…`).
    let forward = path.replace('\\', "/");
    if forward.starts_with("//") || forward.starts_with("/??/") {
        return Err("pictures on a network path are not read".into());
    }
    let path = Path::new(&path);
    let mime = path.extension().and_then(|e| e.to_str()).and_then(image_mime).ok_or("not a picture file")?;
    if std::fs::symlink_metadata(path).map_err(err)?.file_type().is_symlink() {
        return Err("a link to a picture is not followed".into());
    }
    let mut data = Vec::new();
    std::fs::File::open(path).map_err(err)?.take(TEMP_MAX_BYTES as u64 + 1).read_to_end(&mut data).map_err(err)?;
    if data.len() > TEMP_MAX_BYTES {
        return Err(format!("larger than {} MiB: too large to attach", TEMP_MAX_BYTES >> 20));
    }
    Ok(ImageData { mime, base64: base64::engine::general_purpose::STANDARD.encode(data) })
}

/// Removes what the composer left in the temp folder more than a few days ago (also at start-up:
/// it holds unmasked selections and diffs).
pub fn sweep_temp() {
    let dir = std::env::temp_dir().join("kelpie-composer");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > TEMP_KEEP) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

#[tauri::command]
pub async fn fs_write_temp(label: String, ext: String, base64: String) -> CmdResult<String> {
    blocking(move || {
        let data = base64::engine::general_purpose::STANDARD.decode(base64.as_bytes()).map_err(err)?;
        sweep_temp();
        let path = write_temp(&std::env::temp_dir().join("kelpie-composer"), &label, &ext, &data)?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
}

/// Runs `f` on its own thread: a read that blocks fails its test instead of hanging the suite.
#[cfg(test)]
pub(crate) fn unblocked<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read blocked")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_files_keep_their_bytes_and_extension() {
        let dir = std::env::temp_dir().join(format!("kelpie-temp-test-{}", std::process::id()));
        let a = write_temp(&dir, "image", ".PNG", &[1, 2, 3]).unwrap();
        let b = write_temp(&dir, "image", "png", &[4]).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&a).unwrap(), [1, 2, 3]);
        // A label cannot walk out of the folder or smuggle in an extension.
        let c = write_temp(&dir, "../../evil.exe", "txt", b"x").unwrap();
        assert_eq!(c.parent().unwrap(), dir);
        assert!(c.file_name().unwrap().to_string_lossy().starts_with("evilexe-"));
        assert!(write_temp(&dir, "x", "exe", b"x").is_err());
        assert!(write_temp(&dir, "x", "", b"x").is_err());
        assert!(write_temp(&dir, "x", "png", &vec![0; TEMP_MAX_BYTES + 1]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn folder_with_file(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kelpie-{label}-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"abc").unwrap();
        dir
    }

    fn read(dir: &Path, path: &str) -> CmdResult<FileContent> {
        let (root, path) = (dir.to_string_lossy().into_owned(), path.to_string());
        unblocked(move || fs_read_file_blocking(root, path, Some(1), None))
    }

    #[test]
    fn reads_only_regular_files() {
        let dir = folder_with_file("read");
        assert_eq!(read(&dir, "a.txt").unwrap().size, 3);
        assert_eq!(read(&dir, "sub").err().unwrap(), "sub: not a file");
        // Missing stays what it was: the system's own error, not a claim about the path's kind.
        assert!(!read(&dir, "gone.txt").err().unwrap().contains("not a file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_does_not_block_a_read() {
        let dir = folder_with_file("read-fifo");
        assert!(std::process::Command::new("mkfifo").arg(dir.join("pipe")).status().unwrap().success());
        assert_eq!(read(&dir, "pipe").err().unwrap(), "pipe: not a file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_device_name_does_not_block_a_read() {
        let dir = folder_with_file("read-device");
        for path in ["CON", "sub/CON", "sub\\con", "NUL", "sub/NUL", "sub/COM1", "sub/CONIN$", "sub/AUX", "sub/PRN", "sub/CON.txt", "sub/con .txt"] {
            assert!(read(&dir, path).is_err(), "{path} was read");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Refused before the system is asked: Windows would sign in to whatever host the path names.
    #[test]
    fn a_network_path_is_not_read_as_a_picture() {
        for path in [r"/\host\x.png", r"\/host\x.png", r"\\host\x.png", "//host/x.png", r"\??\UNC\host\x.png", r"\??\GLOBALROOT\Device\Mup\host\x.png", "/??/UNC/host/x.png"] {
            let given = path.to_string();
            assert_eq!(unblocked(move || read_image(given)).err().unwrap(), "pictures on a network path are not read", "{path}");
        }
    }

    #[test]
    fn a_picture_in_a_folder_is_read_and_anything_else_is_not() {
        let dir = folder_with_file("read-image");
        std::fs::write(dir.join("x.PNG"), [1, 2, 3]).unwrap();
        let read = |name: &str| {
            let path = dir.join(name).to_string_lossy().into_owned();
            unblocked(move || read_image(path))
        };
        let image = read("x.PNG").ok().unwrap();
        assert_eq!((image.mime, image.base64.as_str()), ("image/png", "AQID"));
        assert_eq!(read("a.txt").err().unwrap(), "not a picture file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "file9", "File2", "a", "file09b"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["a", "File2", "file9", "file09b", "file10"]);
    }

    #[test]
    fn guard_blocks_escape() {
        let root = if cfg!(windows) { "C:\\proj" } else { "/proj" };
        assert!(guard(root, "src/main.rs").is_ok());
        assert!(guard(root, "../etc/passwd").is_err());
        assert!(guard(root, "src/../../x").is_err());
        assert!(guard(root, "").is_ok());
    }

    #[test]
    fn expands_tilde_env_and_git_bash_drive_paths() {
        let home = Path::new("C:\\Users\\u");
        assert_eq!(expand_local_path_with_home("~/Downloads/merged.mp4", home, true), "C:/Users/u/Downloads/merged.mp4");
        assert_eq!(expand_local_path_with_home("~\\Downloads\\merged.mp4", home, true), "C:/Users/u/Downloads/merged.mp4");
        assert_eq!(expand_local_path_with_home("~", home, true), "C:/Users/u");
        assert_eq!(expand_local_path_with_home("$HOME/Downloads/a.mp4", home, true), "C:/Users/u/Downloads/a.mp4");
        assert_eq!(expand_local_path_with_home("${HOME}/Downloads/a.mp4", home, true), "C:/Users/u/Downloads/a.mp4");
        assert_eq!(expand_local_path_with_home("%USERPROFILE%\\Downloads\\a.mp4", home, true), "C:/Users/u/Downloads/a.mp4");
        assert_eq!(expand_local_path_with_home("$env:USERPROFILE\\Downloads\\a.mp4", home, true), "C:/Users/u/Downloads/a.mp4");
        assert_eq!(expand_local_path_with_home("/d/Works/a.ts", home, true), "D:/Works/a.ts");
        assert_eq!(expand_local_path_with_home("~otheruser/Downloads/a.mp4", home, true), "~otheruser/Downloads/a.mp4");
    }

    #[test]
    fn stat_local_handles_files_and_folders_and_refuses_network_paths() {
        let dir = folder_with_file("stat-local");
        let windows = cfg!(windows);
        let file = stat_local_with_home("~/a.txt", &dir, windows).unwrap().unwrap();
        assert!(!file.is_dir);
        assert!(file.abs.ends_with("/a.txt"), "{}", file.abs);
        let folder = stat_local_with_home("~/sub", &dir, windows).unwrap().unwrap();
        assert!(folder.is_dir);
        assert!(folder.abs.ends_with("/sub"), "{}", folder.abs);
        assert_eq!(stat_local_with_home("~/missing.mp4", &dir, windows).unwrap(), None);
        for bad in [r"\\host\share\a.mp4", "//host/share/a.mp4", r"\??\UNC\host\share\a.mp4", "/??/UNC/host/share/a.mp4", "relative/a.mp4"] {
            assert!(stat_local_with_home(bad, &dir, true).is_err(), "{bad}");
            assert!(stat_local_with_home(bad, &dir, false).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_select_quotes_whole_path_with_backslashes() {
        assert_eq!(
            explorer_select_arg(Path::new("C:/Users/u/Downloads/merged, final (1).mp4")).unwrap(),
            r#"/select,"C:\Users\u\Downloads\merged, final (1).mp4""#
        );
        assert_eq!(
            explorer_select_arg(Path::new(r"\\?\C:\Users\u\Downloads\a.mp4")).unwrap(),
            r#"/select,"C:\Users\u\Downloads\a.mp4""#
        );
        assert!(explorer_select_arg(Path::new("C:/bad\"quote.mp4")).is_err());
    }

    #[test]
    fn reveal_reports_missing_files_instead_of_spawning_file_manager() {
        let dir = folder_with_file("reveal-missing");
        let err = fs_reveal_blocking(dir.to_string_lossy().into_owned(), "gone.mp4".into()).unwrap_err();
        assert!(err.starts_with("File not found:"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
