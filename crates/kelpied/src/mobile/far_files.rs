//! `files` for a session on another machine: its files over the daemon's own SFTP session with that host, and Git there over ssh. The ops, answers
//! and refusals are those of `files.rs`, with two differences. A host has no trash, so what deletes for good (`delete`, and `discard` of a file Git
//! does not know) has to say so (`forever`): a page that promised the trash is refused. And times are whole seconds, all that SFTP has.

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Handle;

use super::files::{failed, find, matches_end, outside, resolved, FileMemory, Index, Repo, INDEX_KEEP, MAX_ENTRIES, MAX_FILE, MAX_INDEX, MAX_PATH, MAX_PIECE};
use super::{refuse, Refusal};
use crate::daemon::Daemon;
use crate::files::{route, sftp_fs::SftpFs, ErrKind, FsError, FsResult, Kind, Meta, RemoteFs};

const LOOK_FOR: Duration = Duration::from_secs(60);

/// What a command on the host said: its exit code, its output and its errors.
pub(super) type Ran = (Option<i32>, Vec<u8>, String);
type Run = Box<dyn Fn(&str, Duration) -> FsResult<Ran> + Send + Sync>;

/// The session's folder on its host.
pub(super) struct Far {
    pub(super) dest: String,
    fs: Arc<dyn RemoteFs>,
    run: Run,
    cwd: String,
    /// The repository the folder is in, or the folder.
    pub(super) root: String,
    git: bool,
}

fn told(e: FsError) -> Refusal {
    match e.kind {
        ErrKind::NotFound => outside(),
        ErrKind::Exists => refuse("exists", "There is something by that name already."),
        ErrKind::Connection => refuse("host", e.message),
        _ => failed(e),
    }
}

/// A POSIX path worked out by its text, from `from`.
fn joined(from: &str, path: &str) -> String {
    let whole = if path.starts_with('/') { path.to_string() } else { format!("{from}/{path}") };
    let mut parts: Vec<&str> = Vec::new();
    for p in whole.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    format!("/{}", parts.join("/"))
}

/// `path` inside `root`, or `None`.
fn inside(root: &str, path: &str) -> Option<String> {
    let rest = path.strip_prefix(root.trim_end_matches('/'))?;
    (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/').to_string())
}

fn parent(path: &str) -> Option<&str> {
    let at = path.rfind('/')?;
    (path != "/").then(|| if at == 0 { "/" } else { &path[..at] })
}

struct Spot {
    full: String,
    shown: String,
}

fn wait<T>(f: impl std::future::Future<Output = FsResult<T>>) -> Result<T, Refusal> {
    Handle::current().block_on(f).map_err(told)
}

impl Far {
    /// Opens the host for the session's folder. Blocks: on a blocking thread only.
    pub(super) fn open(daemon: &Daemon, dest: &str, cwd: &str) -> Result<Far, Refusal> {
        let pool = daemon.files.pool.clone();
        let fs: Arc<dyn RemoteFs> = Arc::new(SftpFs(wait(pool.browse(dest))?));
        let to = dest.to_string();
        let run: Run = Box::new(move |script, limit| Handle::current().block_on(route::script_on(pool.exe(), &to, script, limit)));
        Far::over(dest, fs, run, cwd)
    }

    pub(super) fn over(dest: &str, fs: Arc<dyn RemoteFs>, run: Run, cwd: &str) -> Result<Far, Refusal> {
        // `~` and a link on the way are worked out once, so that every path below is a plain one.
        let home = |rest: &str| -> Result<String, Refusal> { Ok(joined(&wait(fs.realpath("~"))?, rest.trim_start_matches('/'))) };
        let cwd = match cwd.strip_prefix('~') {
            Some(rest) => home(rest)?,
            None => joined("/", cwd),
        };
        // The shell says where the repository starts, not Git, which on Windows prints `C:/…`, a path its SFTP does not know. A folder that is
        // the start itself keeps the name the session knows it by.
        let (code, out, _) = run(&format!("cd {} && [ \"$(git rev-parse --is-inside-work-tree)\" = true ] && up=$(git rev-parse --show-cdup) && if [ -n \"$up\" ]; then cd -P \"$up\"; fi && pwd", route::q(&cwd)), LOOK_FOR).map_err(told)?;
        let top = String::from_utf8_lossy(&out).trim_end_matches(['\r', '\n']).to_string();
        let git = code == Some(0) && top.starts_with('/');
        let root = if git { top } else { cwd.clone() };
        Ok(Far { dest: dest.into(), fs, run, cwd, root, git })
    }

    fn locate(&self, path: &str) -> Result<Spot, Refusal> {
        let path = path.trim();
        if path.len() > MAX_PATH || path.chars().any(char::is_control) {
            return Err(outside());
        }
        let full = match path.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => joined(&wait(self.fs.realpath("~"))?, rest.trim_start_matches('/')),
            _ => joined(&self.root, path),
        };
        let shown = inside(&self.root, &full).unwrap_or_else(|| full.clone());
        Ok(Spot { full, shown })
    }

    fn meta(&self, full: &str) -> Result<Option<Meta>, Refusal> {
        match Handle::current().block_on(self.fs.stat(full)) {
            Ok(m) => Ok(Some(m)),
            Err(e) if e.kind == ErrKind::NotFound => Ok(None),
            Err(e) => Err(told(e)),
        }
    }

    fn list(&self, rel: &str) -> Result<Value, Refusal> {
        let Spot { full, shown } = self.locate(rel)?;
        let mut found = wait(self.fs.list(&full))?;
        found.retain(|e| e.name != ".git");
        let more = found.len() > MAX_ENTRIES;
        found.truncate(MAX_ENTRIES);
        let mut rows: Vec<(bool, String, u64)> = Vec::new();
        for e in found {
            // A link is what it points at; a broken one is left out, as here.
            let meta = if e.meta.kind == Kind::Link {
                match self.meta(&self.fs.join(&full, &e.name)) {
                    Ok(Some(m)) => m,
                    _ => continue,
                }
            } else {
                e.meta
            };
            rows.push((meta.kind == Kind::Dir, e.name, meta.size));
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
        let rows: Vec<Value> = rows.into_iter().map(|(dir, name, size)| json!({"name": name, "dir": dir, "size": if dir { 0 } else { size }})).collect();
        Ok(json!({"path": shown, "entries": rows, "more": more, "up": parent(&full), "host": self.dest}))
    }

    fn read(&self, rel: &str, at: u64, was: Option<u64>) -> Result<Value, Refusal> {
        let Spot { full, shown } = self.locate(rel)?;
        let meta = self.meta(&full)?.ok_or_else(outside)?;
        if meta.kind != Kind::File {
            return Err(refuse("not_a_file", "That is not a file."));
        }
        if meta.size > MAX_FILE {
            return Err(refuse("too_long", "That file is too large to open on a phone (200 MB at most)."));
        }
        if was.is_some_and(|w| w != meta.mtime * 1000) {
            return Err(refuse("changed", "The file changed while it was being read."));
        }
        let mut piece = Vec::new();
        wait(async {
            self.fs.open_read(&full, at).await?.take(MAX_PIECE as u64).read_to_end(&mut piece).await.map_err(FsError::from)
        })?;
        Ok(json!({"path": shown, "size": meta.size, "mtime": meta.mtime * 1000, "data": base64::engine::general_purpose::STANDARD.encode(&piece)}))
    }

    /// `bytes` at `full` in one step: written beside it, then put in its place, with the mode of the file that was there.
    fn put(&self, full: &str, bytes: &[u8], old: Option<&Meta>) -> Result<Meta, Refusal> {
        let (dir, name) = (parent(full).unwrap_or("/"), full.rsplit('/').next().unwrap_or_default());
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let part = self.fs.join(dir, &crate::files::names::partial_name(name, &tag[..8]));
        let aside = self.fs.join(dir, &crate::files::names::aside_name(name, &tag[..8]));
        let done = wait(async {
            let mut f = self.fs.open_write(&part, 0, true).await?;
            f.write_all(bytes).await.map_err(FsError::from)?;
            f.finish(true).await?;
            let mode = old.and_then(|m| m.mode).map_or_else(|| self.fs.new_file_mode(), |m| m & 0o777);
            match self.fs.chmod(&part, mode).await {
                Err(e) if e.kind != ErrKind::Unsupported => return Err(e),
                _ => {}
            }
            if old.is_none() {
                return self.fs.rename(&part, full, false).await;
            }
            match self.fs.rename(&part, full, true).await {
                Err(e) if e.kind == ErrKind::Unsupported => {}
                other => return other,
            }
            // A host that cannot replace in one step: the old file steps aside, and comes back when the new one cannot take its place.
            self.fs.rename(full, &aside, false).await?;
            if let Err(e) = self.fs.rename(&part, full, false).await {
                let _ = self.fs.rename(&aside, full, false).await;
                return Err(e);
            }
            self.fs.remove_file(&aside).await
        });
        if done.is_err() {
            let _ = wait(self.fs.remove_file(&part));
        }
        done?;
        self.meta(full)?.ok_or_else(outside)
    }

    fn write(&self, rel: &str, bytes: &[u8], was: Option<u64>, force: bool) -> Result<Value, Refusal> {
        let at = self.locate(rel)?;
        let now = self.meta(&at.full)?;
        if !force && now.as_ref().map(|m| m.mtime * 1000) != was {
            return Err(refuse("changed", "The file changed on the computer since it was opened."));
        }
        // Through a link to its target.
        let real = if now.is_some() { wait(self.fs.realpath(&at.full))? } else { at.full };
        let meta = self.put(&real, bytes, now.as_ref())?;
        Ok(json!({"path": at.shown, "mtime": meta.mtime * 1000, "size": meta.size}))
    }

    fn vacant(&self, rel: &str) -> Result<Spot, Refusal> {
        let at = self.locate(rel)?;
        match Handle::current().block_on(self.fs.lstat(&at.full)) {
            Ok(_) => Err(refuse("exists", "There is something by that name already.")),
            Err(e) if e.kind == ErrKind::NotFound => Ok(at),
            Err(e) => Err(told(e)),
        }
    }

    fn folders(&self, full: &str) -> Result<(), Refusal> {
        if self.meta(full)?.is_some() {
            return Ok(());
        }
        if let Some(up) = parent(full) {
            self.folders(up)?;
        }
        wait(self.fs.mkdir(full))
    }

    fn create(&self, rel: &str, dir: bool) -> Result<Value, Refusal> {
        let at = self.vacant(rel)?;
        if dir {
            self.folders(&at.full)?;
        } else {
            self.folders(parent(&at.full).unwrap_or("/"))?;
            self.put(&at.full, b"", None)?;
        }
        Ok(json!({"path": at.shown}))
    }

    fn rename(&self, rel: &str, to: &str) -> Result<Value, Refusal> {
        let (from, to) = (self.locate(rel)?, self.vacant(to)?);
        wait(self.fs.rename(&from.full, &to.full, false))?;
        Ok(json!({"path": to.shown}))
    }

    fn delete(&self, rel: &str) -> Result<Value, Refusal> {
        let at = self.locate(rel)?;
        if inside(&at.full, &self.root).is_some() || inside(&at.full, &self.cwd).is_some() {
            return Err(refuse("project", "That is the project's own folder."));
        }
        let meta = wait(self.fs.lstat(&at.full))?;
        if meta.kind == Kind::Dir {
            let (code, _, said) = (self.run)(&format!("rm -rf -- {}", route::q(&at.full)), LOOK_FOR).map_err(told)?;
            if code != Some(0) {
                return Err(failed(said.trim()));
            }
        } else {
            wait(self.fs.remove_file(&at.full))?;
        }
        Ok(json!({"path": at.shown}))
    }

    fn import(&self, data_dir: &std::path::Path, from: &str, rel: &str, name: Option<&str>) -> Result<Value, Refusal> {
        let (source, kept) = super::photo::sent(data_dir, from).ok_or_else(outside)?;
        let name = name.filter(|n| !n.contains('/') && !n.chars().any(char::is_control) && !matches!(n.trim(), "" | "." | "..")).map_or(kept, str::to_string);
        let dir = self.locate(rel)?;
        if self.meta(&dir.full)?.is_none_or(|m| m.kind != Kind::Dir) {
            return Err(outside());
        }
        let bytes = std::fs::read(&source).map_err(failed)?;
        let (stem, ext) = name.rsplit_once('.').map_or((name.as_str(), String::new()), |(s, e)| (s, format!(".{e}")));
        for n in 1..1000 {
            let free = if n == 1 { name.clone() } else { format!("{stem}-{n}{ext}") };
            let at = match self.vacant(&self.fs.join(&dir.full, &free)) {
                Err(r) if r.code == "exists" => continue,
                other => other?,
            };
            self.put(&at.full, &bytes, None)?;
            let _ = std::fs::remove_file(source);
            return Ok(json!({"path": at.shown}));
        }
        Err(refuse("exists", "There is something by that name already."))
    }

    /// The project's files as Git lists them there; without Git every file below the folder.
    fn index(&self, memory: &FileMemory) -> Index {
        let key = std::path::PathBuf::from(format!("ssh://{}{}", self.dest, self.root));
        if let Some(kept) = memory.indexed(&key, INDEX_KEEP * 3) {
            return kept;
        }
        let list = if self.git { "git ls-files -z -co --exclude-standard" } else { "find . -name .git -prune -o -type f -print0" };
        let out = (self.run)(&format!("cd {} && {list}", route::q(&self.root)), LOOK_FOR).map(|(_, out, _)| out).unwrap_or_default();
        let index: Index = Arc::new(String::from_utf8_lossy(&out).split('\0').map(|p| p.trim_start_matches("./")).filter(|p| !p.is_empty()).take(MAX_INDEX).map(String::from).collect());
        memory.keep_index(key, Instant::now(), index.clone());
        index
    }

    fn resolve(&self, path: &str, memory: &FileMemory) -> Result<Value, Refusal> {
        let printed = path.trim();
        let plain = printed.strip_prefix("a/").or_else(|| printed.strip_prefix("b/"));
        for (from, p) in [(&self.cwd, Some(printed)), (&self.root, Some(printed)), (&self.root, plain)] {
            let Some(p) = p else { continue };
            let Ok(at) = self.locate(&if p.starts_with(['/', '~']) { p.to_string() } else { format!("{from}/{p}") }) else { continue };
            if let Some(meta) = self.meta(&at.full)? {
                return Ok(json!({"path": at.shown, "dir": meta.kind == Kind::Dir}));
            }
        }
        resolved(matches_end(&self.index(memory), printed))
    }

    /// `git` in the repository there, as one line of shell. No terminal to ask on, and no lock taken by one that only looks.
    fn git_line(&self, args: &[&str]) -> String {
        let env = if args.contains(&"--") { " GIT_LITERAL_PATHSPECS=1" } else { "" };
        let args: Vec<String> = args.iter().map(|a| route::q(a)).collect();
        format!("GIT_TERMINAL_PROMPT=0 GIT_EDITOR=true GIT_OPTIONAL_LOCKS=0{env} git -c core.quotepath=off -c color.ui=false -C {} {}", route::q(&self.root), args.join(" "))
    }

    /// What several commands print, over one connection: each a new sign-in to the host would take seconds.
    pub(super) fn git_all(&self, all: &[&[&str]]) -> Result<Vec<Option<Vec<u8>>>, Refusal> {
        let mark = format!("kelpie-{}", uuid::Uuid::new_v4().simple());
        let script: Vec<String> = all.iter().map(|args| format!("{} 2>/dev/null; printf '\\000{mark} %s\\000' $?", self.git_line(args))).collect();
        let (_, out, said) = (self.run)(&script.join("; "), LOOK_FOR).map_err(told)?;
        let got = split_marked(&out, &mark);
        if got.len() != all.len() {
            return Err(refuse("host", if said.trim().is_empty() { "The host did not answer.".into() } else { said.trim().to_string() }));
        }
        Ok(got)
    }

    pub(super) fn git_run(&self, args: &[&str], limit: Duration) -> Result<(bool, String), Refusal> {
        let (code, out, err) = (self.run)(&self.git_line(args), limit).map_err(told)?;
        Ok((code == Some(0), format!("{}\n{}", String::from_utf8_lossy(&out).trim(), err.trim())))
    }

    pub(super) fn answer(&self, memory: &FileMemory, data_dir: &std::path::Path, req: &Value) -> Result<Value, Refusal> {
        let text = |k: &str| req[k].as_str().filter(|v| v.len() <= MAX_PATH).ok_or_else(|| refuse("bad_request", format!("missing {k}")));
        let yes = |k: &str| req[k].as_bool() == Some(true);
        let op = req["op"].as_str().unwrap_or_default();
        let _held = matches!(op, "write" | "create" | "rename" | "delete" | "import").then(|| memory.writing.lock());
        if matches!(op, "create" | "rename" | "delete" | "import" | "discard" | "switch" | "remote") {
            memory.forget_index();
        }
        let for_good = op == "delete" || (op == "discard" && req["untracked"].as_array().is_some_and(|u| !u.is_empty()));
        if for_good && !yes("forever") {
            return Err(refuse("forever", "There is no trash on the other machine: this would delete it for good."));
        }
        match op {
            "list" => self.list(text("path")?),
            "find" => Ok(json!({"hits": find(&self.index(memory), text("q")?)})),
            "resolve" => self.resolve(text("path")?, memory),
            "read" => self.read(text("path")?, req["at"].as_u64().unwrap_or(0), req["mtime"].as_u64()),
            "write" => {
                let data = req["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()).ok_or_else(|| refuse("bad_request", "missing data"))?;
                self.write(text("path")?, &data, req["mtime"].as_u64(), yes("force"))
            }
            "create" => self.create(text("path")?, yes("dir")),
            "rename" => self.rename(text("path")?, text("to")?),
            "delete" => self.delete(text("path")?),
            "import" => self.import(data_dir, text("from")?, text("path")?, req["name"].as_str()),
            _ => super::files::git_answer(self.git.then_some(Repo::There(self)), req),
        }
    }
}

/// The output of each command: what is before its mark, when it went well.
fn split_marked(out: &[u8], mark: &str) -> Vec<Option<Vec<u8>>> {
    let sign = format!("\0{mark} ").into_bytes();
    let mut got = Vec::new();
    let mut rest = out;
    while let Some(at) = rest.windows(sign.len()).position(|w| w == sign) {
        let after = &rest[at + sign.len()..];
        let Some(end) = after.iter().position(|b| *b == 0) else { break };
        got.push((&after[..end] == b"0").then(|| rest[..at].to_vec()));
        rest = &after[end + 1..];
    }
    got
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::mem_fs::MemFs;

    fn far(fs: &MemFs) -> Far {
        Far::over("box", Arc::new(fs.clone()), Box::new(|_, _| Ok((Some(128), Vec::new(), "no git".into()))), "/srv/app").unwrap()
    }

    fn code(r: Result<Value, Refusal>) -> String {
        r.err().map(|r| r.code.to_string()).unwrap_or_default()
    }

    #[test]
    fn paths_are_worked_out_by_their_text() {
        assert_eq!(joined("/srv/app", "../x/./y"), "/srv/x/y");
        assert_eq!(joined("/srv", "/../../etc"), "/etc");
        assert_eq!((inside("/srv/app", "/srv/app/a"), inside("/srv/app", "/srv/apple"), inside("/", "/a")), (Some("a".into()), None, Some("a".into())));
        assert_eq!((parent("/a/b"), parent("/a"), parent("/")), (Some("/a"), Some("/"), None));
    }

    #[test]
    fn each_command_s_output_is_told_apart() {
        let out = b"a\0b\0\0kelpie-1 0\0\0kelpie-1 128\0main\n\0kelpie-1 0\0";
        assert_eq!(split_marked(out, "kelpie-1"), [Some(b"a\0b\0".to_vec()), None, Some(b"main\n".to_vec())]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_files_of_another_machine_are_listed_read_saved_and_deleted_only_for_good() {
        tokio::task::spawn_blocking(|| {
            let fs = MemFs::new();
            fs.mkdir_all("/srv/app/src");
            fs.put("/srv/app/src/a.ts", b"hello", 5);
            fs.put("/srv/app/readme.md", b"x", 5);
            let (f, memory, dir) = (far(&fs), FileMemory::default(), std::env::temp_dir());
            let ask = |req: Value| f.answer(&memory, &dir, &req);
            let list = ask(json!({"op": "list", "path": ""})).unwrap();
            assert_eq!(list["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect::<Vec<_>>(), ["src", "readme.md"]);
            assert_eq!((list["host"].as_str(), list["up"].as_str()), (Some("box"), Some("/srv")));
            let read = ask(json!({"op": "read", "path": "src/a.ts"})).unwrap();
            assert_eq!((read["data"].as_str(), read["mtime"].as_u64()), (Some("aGVsbG8="), Some(5000)));
            assert_eq!(ask(json!({"op": "resolve", "path": "/srv/app/src"})).unwrap(), json!({"path": "src", "dir": true}));
            assert_eq!(code(ask(json!({"op": "read", "path": "nowhere"}))), "outside");

            assert_eq!(code(ask(json!({"op": "write", "path": "src/a.ts", "data": "aGk=", "mtime": 1}))), "changed");
            ask(json!({"op": "write", "path": "src/a.ts", "data": "aGk=", "mtime": 5000})).unwrap();
            assert_eq!(fs.read("/srv/app/src/a.ts").unwrap(), b"hi");
            ask(json!({"op": "create", "path": "docs/new.md"})).unwrap();
            assert_eq!(code(ask(json!({"op": "create", "path": "docs/new.md"}))), "exists");
            assert_eq!(code(ask(json!({"op": "rename", "path": "readme.md", "to": "src/a.ts"}))), "exists");
            ask(json!({"op": "rename", "path": "readme.md", "to": "docs/r.md"})).unwrap();

            assert_eq!(code(ask(json!({"op": "delete", "path": "docs/r.md"}))), "forever");
            assert!(fs.exists("/srv/app/docs/r.md"));
            ask(json!({"op": "delete", "path": "docs/r.md", "forever": true})).unwrap();
            assert!(!fs.exists("/srv/app/docs/r.md") && fs.paths().iter().all(|p| !p.contains("kelpie-")), "{:?}", fs.paths());
            assert_eq!(code(ask(json!({"op": "delete", "path": "..", "forever": true}))), "project");
            assert_eq!(code(ask(json!({"op": "commit", "message": "x"}))), "no_git");
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_that_cannot_replace_in_one_step_still_ends_with_the_new_file_alone() {
        tokio::task::spawn_blocking(|| {
            let fs = MemFs::new().without_posix_rename();
            fs.mkdir_all("/srv/app");
            fs.put("/srv/app/a", b"old", 5);
            far(&fs).write("a", b"new", Some(5000), false).unwrap();
            assert_eq!(fs.read("/srv/app/a").unwrap(), b"new");
            assert!(fs.paths().iter().all(|p| !p.contains("kelpie-")), "{:?}", fs.paths());
        })
        .await
        .unwrap();
    }
}
