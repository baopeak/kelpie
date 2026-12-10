use super::*;

/// A task's new worktree.
pub(super) struct TaskWorktree {
    pub(super) path: String,
    pub(super) branch: String,
    /// The branch the run folder was on: the worktree is forked from it.
    pub(super) base: Option<String>,
    /// What it was given from the repository's ignored files (none when the run asked for nothing).
    pub(super) brought: Option<kelpie_proto::materialize::Materialized>,
}

/// A new git worktree for a task: branch `kelpie/<run>-<id>-<task>` from the run folder's HEAD, in
/// `<repo>-worktrees/` next to the repository (where Kelpie's worktree dialog puts them), with the
/// ignored files the run was approved to bring (`copy:` / `link:` of `.kelpie.yaml`). Returns the
/// folder, the branch, the branch it was forked from and what was brought.
pub(super) fn create_task_worktree(run: &runs::Run, task: &runs::Task) -> Result<TaskWorktree> {
    let short: String = run.id.chars().take(6).collect();
    let leaf = format!("{}-{short}-{}", runs::slug(&run.name), task.id);
    create_worktree(&run.cwd, &leaf, run.materialize.as_ref(), "a task worktree needs the run folder")
}

/// Runs git with these arguments; its trimmed output, or git's own complaint.
pub(super) fn run_git(args: &[&str]) -> Result<String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).stdin(std::process::Stdio::null());
    cmd.no_window();
    let out = cmd.output().context("run git")?;
    if !out.status.success() {
        bail!("git {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Takes back a worktree that was made for a session that then failed to start: nothing was committed in it yet.
/// Returns what to tell the caller when it could not (the folder and branch are then still there).
pub(super) fn discard_worktree(cwd: &str, w: &TaskWorktree) -> Option<String> {
    // Git must not see another worktree add half done (see `create_worktree`).
    let _lock = run_git(&["-C", cwd, "rev-parse", "--show-toplevel"]).ok().and_then(|top| kelpie_proto::worktree_lock::acquire(std::path::Path::new(&top)).ok());
    let _ = run_git(&["-C", cwd, "worktree", "remove", "--force", &w.path]);
    let removed = run_git(&["-C", cwd, "branch", "-D", &w.branch]);
    (removed.is_err() || std::path::Path::new(&w.path).exists()).then(|| format!("the worktree {} (branch {}) was left behind", w.path, w.branch))
}

/// A new git worktree of the repository `cwd` is in: branch `kelpie/<leaf>` from its HEAD, in
/// `<repo>-worktrees/<leaf>`. `what` names the caller and the folder in the errors ("... needs the folder").
pub(super) fn create_worktree(cwd: &str, leaf: &str, materialize: Option<&runs::Materialize>, what: &str) -> Result<TaskWorktree> {
    let git = run_git;
    // The repository's top folder and the branch it is on, from one git run.
    let head = git(&["-C", cwd, "rev-parse", "--show-toplevel", "--abbrev-ref", "HEAD"]).map_err(|_| {
        // Which of the two it is: not a repository, or one without a commit to fork from.
        if git(&["-C", cwd, "rev-parse", "--show-toplevel"]).is_ok() {
            anyhow!("{what}'s repository to have a commit")
        } else {
            anyhow!("{what} to be a git repository")
        }
    })?;
    let mut head = head.lines();
    let top = PathBuf::from(head.next().unwrap_or_default());
    // `HEAD` itself: a detached head, no branch to merge back into.
    let base = head.next().map(str::trim).filter(|b| !b.is_empty() && *b != "HEAD").map(str::to_string);
    let name = top.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
    let branch = format!("kelpie/{leaf}");
    let path = top.parent().unwrap_or(&top).join(format!("{name}-worktrees")).join(leaf);
    let path_s = path.to_string_lossy().into_owned();
    // Git can observe another add's incomplete worktree metadata while checking branches.
    // Coordinate with other daemon runs and the desktop; copies and links stay parallel.
    let worktree_lock = kelpie_proto::worktree_lock::acquire(&top)?;
    git(&["-C", &top.to_string_lossy(), "worktree", "add", "-b", &branch, &path_s, "HEAD"])?;
    drop(worktree_lock);
    let brought = materialize.map(|m| kelpie_proto::materialize::materialize(top.clone(), path.clone(), m.copy.clone(), m.link.clone()));
    Ok(TaskWorktree { path: path_s, branch, base, brought })
}
