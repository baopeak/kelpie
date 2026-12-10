use super::*;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::Instant;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

/// A program that sits there for a minute, as its own process (and group, so stopping it never touches the test run).
pub(crate) fn sleeper() -> Child {
    let mut cmd;
    #[cfg(windows)]
    {
        cmd = Command::new("ping");
        cmd.args(["-n", "60", "127.0.0.1"]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd = Command::new("sleep");
        cmd.arg("60").process_group(0);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start a sleeper")
}

/// A launcher that waits for a line on its input, then runs two long programs one after the other.
/// Told to go on only once it is in its job, so what it runs is in the job too.
pub(crate) fn launcher() -> Child {
    let mut cmd;
    #[cfg(windows)]
    {
        cmd = Command::new("cmd");
        cmd.args(["/c", "set /p x=& ping -n 60 127.0.0.1 >nul & ping -n 60 127.0.0.1 >nul"]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd = Command::new("sh");
        cmd.args(["-c", "read x; sleep 60; sleep 60"]).process_group(0);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start a launcher")
}

pub(crate) fn alive(pid: u32) -> bool {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true, ProcessRefreshKind::nothing());
    sys.process(Pid::from_u32(pid)).is_some_and(|p| !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead))
}

/// The launcher, in a job of its own (on Windows), told to go on.
pub(crate) fn session(id: &str) -> (Child, Target) {
    let mut root = launcher();
    let tree = ProcTree::adopt(root.id(), None, None).ok().map(Arc::new);
    let target = Target { id: id.into(), root: Some(root.id()), root_start: start_time_of(root.id()), tree, agent: None, custom: false };
    root.stdin.take().expect("piped").write_all(b"\n").expect("tell the launcher to go on");
    (root, target)
}

fn wait_for_children(procs: &Procs, t: &Target) -> TreeScan {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let scan = procs.scan(std::slice::from_ref(t)).pop().unwrap();
        if !scan.children.is_empty() || Instant::now() > end {
            return scan;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) fn reap(mut c: Child) {
    let _ = c.kill();
    let _ = c.wait();
}

fn id(pid: u32, start: u64, exe: &str) -> Identity {
    Identity { pid, start_time: start, exe: Some(exe.into()) }
}

fn running(pid: u32, start: u64, exe: &str) -> Proc {
    Proc { pid, ppid: None, name: "x".into(), start_time: start, exe: Some(exe.into()), mem: 0, cpu: 0.0, private: 0, io: 0 }
}

#[test]
fn identity_needs_all_three_to_agree() {
    let a = id(7, 100, "/bin/node");
    assert!(a.same(&id(7, 100, "/bin/node")));
    assert!(!a.same(&id(8, 100, "/bin/node")));
    assert!(!a.same(&id(7, 101, "/bin/node")));
    assert!(!a.same(&id(7, 100, "/bin/python")));
    assert!(!a.same(&Identity { exe: None, ..id(7, 100, "") }));
    assert!(Identity { exe: None, ..a.clone() }.same(&Identity { exe: None, ..a }));
}

#[test]
fn remembered_processes_are_orphans_only_while_they_are_the_same_process() {
    let mut seen = HashMap::from([(10, id(10, 1, "a")), (11, id(11, 1, "b")), (12, id(12, 1, "c")), (13, id(13, 1, "d")), (14, id(14, 1, "e"))]);
    let running_now: HashMap<u32, Proc> = HashMap::from([
        (10, running(10, 1, "a")), // still there, in the tree
        (11, running(11, 1, "b")), // still there, outside the tree: an orphan
        (12, running(12, 99, "c")), // the PID was reused: another start time
        (13, running(13, 1, "other")), // the PID was reused: another program
                                      // 14 ended
    ]);
    let (orphans, dropped) = reconcile(&mut seen, &running_now, &HashSet::from([10]));
    assert_eq!(orphans, vec![11]);
    assert_eq!(dropped, 3);
    assert_eq!(seen.keys().copied().collect::<HashSet<_>>(), HashSet::from([10, 11]));
}

#[test]
fn the_agent_and_what_it_runs_directly_are_kept() {
    let p = |pid, ppid, name: &str| Proc { pid, ppid: Some(ppid), name: name.into(), ..running(pid, 1, "x") };
    // Under a launcher: the agent, and its own helpers (rg), not the launcher's other children (git).
    let root = p(1, 0, "node.exe");
    let kids = [p(2, 1, "codex.exe"), p(3, 1, "git.exe"), p(4, 2, "rg.exe"), p(5, 4, "rg.exe")];
    assert_eq!(keep_set(Some(&root), &kids, Some("codex")), HashSet::from([1, 2, 4]));
    // Named in another case.
    let shouty = [p(2, 1, "Codex.Exe")];
    assert_eq!(keep_set(Some(&root), &shouty, Some("codex")), HashSet::from([1, 2]));
    // The agent is the root itself: it and what it runs directly (an MCP server, a tool shell), not what those start.
    let direct = p(1, 0, "/usr/bin/claude");
    let tools = [p(2, 1, "mcp-server"), p(3, 1, "bash"), p(4, 3, "node"), p(5, 4, "esbuild")];
    assert_eq!(keep_set(Some(&direct), &tools, Some("claude")), HashSet::from([1, 2, 3]));
    // A launcher with nothing named like the agent under it is the agent.
    assert_eq!(keep_set(Some(&p(1, 0, "node")), &tools, Some("claude")), HashSet::from([1, 2, 3]));
    assert_eq!(keep_set(Some(&root), &kids, None), HashSet::from([1]));
    // A batch file named like the agent: what it starts directly is the agent, whatever its name, with its helpers.
    let batch = p(1, 0, "cmd.exe");
    let wrapped = [p(2, 1, "python.exe"), p(3, 2, "cmd.exe"), p(4, 3, "python.exe")];
    assert_eq!(keep_set(Some(&batch), &wrapped, Some("claude")), HashSet::from([1, 2, 3]));
    // A shell session keeps only its shell.
    assert_eq!(keep_set(Some(&batch), &wrapped, None), HashSet::from([1]));
    assert!(keep_set(None, &kids, Some("codex")).is_empty());
}

#[test]
fn a_session_tree_lists_its_processes_by_identity() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let r = scan.root.as_ref().expect("the root runs");
    assert_eq!(r.pid, root.id());
    assert!(r.start_time > 0 && r.exe.is_some(), "{r:?}");
    let child = scan.children.first().expect("the launcher started a program");
    assert_ne!(child.pid, r.pid);
    assert!(child.start_time > 0 && child.exe.is_some(), "{child:?}");
    assert!(scan.children.iter().all(|c| !scan.keep.contains(&c.pid)));
    assert!(scan.orphans.is_empty());
    // A program the session did not start is not in its tree.
    let stranger = sleeper();
    let again = procs.scan(std::slice::from_ref(&t)).pop().unwrap();
    assert!(!again.children.iter().any(|c| c.pid == stranger.id()) && again.root.as_ref().is_some_and(|r| r.pid != stranger.id()));
    reap(stranger);
    reap(root);
}

#[test]
fn a_wrong_identity_never_stops_anything() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let child = scan.children.first().expect("a child").clone();
    let ask = |start_time, exe: Option<String>| procs.kill(&t, &KillRequest { pid: child.pid, start_time, exe }, Duration::from_millis(200));
    // Another start time: the PID was reused (or the app is looking at an old list).
    assert!(ask(child.start_time + 1, child.exe.clone()).is_err());
    assert!(ask(child.start_time.saturating_sub(1), None).is_err());
    // Another program with that id and start.
    assert!(ask(child.start_time, Some("C:/elsewhere/other.exe".into())).is_err());
    assert!(alive(child.pid), "nothing was stopped");
    // A process that is not in the session's tree, whatever identity is claimed for it.
    let stranger = sleeper();
    let sid = Procs::default().describe(stranger.id()).expect("the stranger runs").0.identity();
    let by_claim = procs.kill(&t, &KillRequest { pid: stranger.id(), start_time: sid.start_time, exe: sid.exe.clone() }, Duration::from_millis(200));
    assert!(by_claim.unwrap_err().contains("not a process of this session"));
    assert!(alive(stranger.id()), "an unrelated process is never stopped");
    // The session's own process and a PID that does not exist.
    assert!(procs.kill(&t, &KillRequest { pid: root.id(), start_time: scan.root.as_ref().unwrap().start_time, exe: None }, Duration::from_millis(200)).unwrap_err().contains("own process"));
    assert!(procs.kill(&t, &KillRequest { pid: std::process::id(), start_time: 1, exe: None }, Duration::from_millis(200)).is_err());
    assert!(alive(root.id()) && alive(child.pid));
    reap(stranger);
    reap(root);
}

#[test]
fn a_listed_process_is_stopped_with_what_it_started_and_the_session_stays() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let child = scan.children.first().expect("a child").clone();
    let report = procs.kill(&t, &KillRequest { pid: child.pid, start_time: child.start_time, exe: child.exe.clone() }, Duration::from_millis(300)).unwrap();
    assert!(report.refused.is_empty(), "{report:?}");
    assert!(report.closed.contains(&child.pid) || report.forced.contains(&child.pid) || report.gone.contains(&child.pid), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while alive(child.pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(child.pid));
    reap(root);
}

#[test]
fn killing_the_children_keeps_the_session_process() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let kids: Vec<u32> = scan.children.iter().map(|c| c.pid).collect();
    assert!(!kids.is_empty());
    let report = procs.kill_children(&t, Duration::from_millis(300));
    assert!(report.refused.is_empty(), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while kids.iter().any(|k| alive(*k)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(kids.iter().all(|k| !alive(*k)));
    // The launcher is the session's own process: it goes on and starts its next program.
    std::thread::sleep(Duration::from_millis(500));
    assert!(alive(root.id()));
    reap(root);
}

/// A restart runs a new process (in a new job on Windows) under the same session id: that process is the
/// session's own from then on, never one of its children, and neither stop touches it.
#[test]
fn a_restarted_session_s_new_process_is_its_own_and_is_never_stopped() {
    let procs = Procs::default();
    let (first, t) = session("s");
    let before = wait_for_children(&procs, &t);
    assert_eq!(before.root.as_ref().map(|r| r.pid), Some(first.id()));
    procs.kill_children(&t, Duration::from_millis(300));
    reap(first);
    drop(t);
    let (second, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let r = scan.root.as_ref().expect("the new process is the session's");
    assert_eq!(r.pid, second.id());
    assert!(!scan.children.is_empty(), "the new process's programs are listed");
    assert!(scan.children.iter().chain(&scan.orphans).all(|c| c.pid != second.id()), "the session's process is not one of its children");
    assert!(scan.keep.contains(&second.id()));
    let own = procs.kill(&t, &KillRequest { pid: second.id(), start_time: r.start_time, exe: r.exe.clone() }, Duration::from_millis(200));
    assert!(own.unwrap_err().contains("own process"));
    let kids: Vec<u32> = scan.children.iter().map(|c| c.pid).collect();
    let report = procs.kill_children(&t, Duration::from_millis(300));
    assert!(!report.closed.iter().chain(&report.forced).any(|p| *p == second.id()), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while kids.iter().any(|k| alive(*k)) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(kids.iter().all(|k| !alive(*k)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(second.id()), "Kill children kept the session's new process");
    reap(second);
}

/// A process under the session's PID that did not start when the session started its process (the session's
/// ended and the number was reused before the session knew) is not its root: nothing is walked from it, and
/// that PID is still never a child and always kept.
#[test]
fn a_process_under_the_session_s_pid_with_another_start_is_not_its_root() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let real = wait_for_children(&procs, &t);
    assert!(real.root.is_some());
    let reused = Target { id: "r".into(), root_start: t.root_start.map(|s| s + 1), tree: None, ..t.clone() };
    let scan = procs.scan(std::slice::from_ref(&reused)).pop().unwrap();
    assert!(scan.root.is_none(), "not the session's process");
    assert!(scan.children.is_empty(), "nothing is walked from a process that is not the session's");
    assert!(scan.keep.contains(&root.id()));
    let report = procs.kill_children(&reused, Duration::from_millis(200));
    assert!(report.closed.is_empty() && report.forced.is_empty(), "{report:?}");
    let start = real.root.as_ref().unwrap().start_time;
    assert!(procs.kill(&reused, &KillRequest { pid: root.id(), start_time: start, exe: None }, Duration::from_millis(200)).is_err());
    assert!(alive(root.id()) && real.children.iter().all(|c| alive(c.pid)));
    reap(root);
}

/// The last check before a stop, on its own: a live process whose start time or program is not the one
/// listed is refused and keeps running.
#[test]
fn the_final_check_refuses_a_live_process_with_another_identity() {
    let stranger = sleeper();
    let real = os::identity(&Table::new(), stranger.id()).expect("the stranger's identity");
    assert!(real.exe.is_some());
    let wrong = [
        Identity { start_time: real.start_time + 1, ..real.clone() },
        Identity { start_time: real.start_time.saturating_sub(1), ..real.clone() },
        Identity { exe: Some("C:/elsewhere/other.exe".into()), ..real.clone() },
        Identity { exe: None, ..real.clone() },
    ];
    let report = os::terminate(&wrong, Duration::from_millis(200));
    assert_eq!(report.refused.len(), wrong.len(), "{report:?}");
    assert!(report.closed.is_empty() && report.forced.is_empty() && report.gone.is_empty(), "{report:?}");
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(stranger.id()), "a process with another identity is never stopped");
    reap(stranger);
}

/// Linux lists threads under /proc as well: none of them is a process of the table.
#[cfg(target_os = "linux")]
#[test]
fn threads_are_not_listed_as_processes() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = rx.recv();
    });
    let me = std::process::id();
    let tids: Vec<u32> = std::fs::read_dir("/proc/self/task").unwrap().filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()).filter(|t| *t != me).collect();
    assert!(!tids.is_empty(), "the test runs more than one thread");
    let table = os::Reader::default().read(None);
    assert!(table.contains_key(&me));
    assert!(tids.iter().all(|t| !table.contains_key(t)), "threads listed: {:?}", tids.iter().filter(|t| table.contains_key(t)).collect::<Vec<_>>());
    assert!(os::identity(&table, tids[0]).is_none(), "a thread has no identity of a process");
    drop(tx);
    thread.join().unwrap();
}

/// A descendant that is not in the job (it started before the job held its parent, as a program the system's
/// shell starts through another process does) is still in the tree by its parent, and can be stopped as a member.
#[cfg(windows)]
#[test]
fn a_descendant_outside_the_job_is_in_the_tree_by_its_parent() {
    let mut launcher = Command::new("cmd");
    launcher.args(["/c", "ping -n 60 127.0.0.1 >nul"]).stdout(Stdio::null()).stderr(Stdio::null());
    let root = launcher.spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(15);
    let mut kids = Vec::new();
    while kids.is_empty() && Instant::now() < end {
        kids = crate::proc_tree::children_for_test(root.id(), "ping.exe");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!kids.is_empty(), "ping runs under cmd");
    let tree = ProcTree::adopt(root.id(), None, None).ok().map(Arc::new);
    assert!(!tree.as_ref().unwrap().pids().unwrap().contains(&kids[0]), "the job holds only cmd");
    let t = Target { id: "s".into(), root: Some(root.id()), root_start: start_time_of(root.id()), tree, agent: None, custom: false };
    let procs = Procs::default();
    let scan = procs.scan(std::slice::from_ref(&t)).pop().unwrap();
    let member = scan.children.iter().find(|c| c.pid == kids[0]).expect("ping is in the tree by its parent").clone();
    assert!(scan.orphans.is_empty());
    let report = procs.kill(&t, &KillRequest { pid: member.pid, start_time: member.start_time, exe: member.exe.clone() }, Duration::from_millis(200)).unwrap();
    assert!(report.refused.is_empty(), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while alive(member.pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(member.pid));
    reap(root);
}

#[test]
fn a_remembered_process_whose_pid_was_reused_is_dropped_and_survives() {
    let procs = Procs::default();
    let (root, t) = session("s");
    wait_for_children(&procs, &t);
    // The tree remembers a process under the number a stranger now holds (what a PID reuse looks like).
    let stranger = sleeper();
    {
        let mut tracked = procs.tracked.lock();
        tracked.get_mut("s").unwrap().seen.insert(stranger.id(), id(stranger.id(), 1, "C:/old/server.exe"));
    }
    let scan = procs.scan(std::slice::from_ref(&t)).pop().unwrap();
    assert!(scan.dropped >= 1);
    assert!(scan.orphans.is_empty(), "a stale entry is no orphan");
    let err = procs.kill(&t, &KillRequest { pid: stranger.id(), start_time: 1, exe: Some("C:/old/server.exe".into()) }, Duration::from_millis(200));
    assert!(err.is_err());
    assert!(alive(stranger.id()), "the stranger was not touched");
    reap(stranger);
    reap(root);
}

#[test]
fn a_process_that_left_the_session_is_an_orphan_until_it_ends() {
    let procs = Procs::default();
    let (root, t) = session("s");
    let scan = wait_for_children(&procs, &t);
    let child = scan.children.first().expect("a child").clone();
    // Remembered as part of the tree, then the tree is asked about without it (as when it broke away):
    // here the session is told it has no process, which puts everything remembered outside it.
    let gone = Target { root: None, tree: None, ..t.clone() };
    let after = procs.scan(std::slice::from_ref(&gone)).pop().unwrap();
    assert!(after.children.is_empty());
    assert!(after.orphans.iter().any(|o| o.pid == child.pid), "still running, remembered, outside the tree: {:?}", after.orphans.iter().map(|o| o.pid).collect::<Vec<_>>());
    // It can be stopped as an orphan, with its full identity.
    let report = procs.kill(&gone, &KillRequest { pid: child.pid, start_time: child.start_time, exe: child.exe.clone() }, Duration::from_millis(300)).unwrap();
    assert!(report.refused.is_empty(), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while alive(child.pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(child.pid));
    // Once it has ended it is dropped, not listed, not stopped.
    let later = procs.scan(std::slice::from_ref(&gone)).pop().unwrap();
    assert!(later.orphans.is_empty());
    reap(root);
}

#[test]
fn the_table_has_each_process_with_its_parent_and_the_start_it_is_known_by() {
    let child = sleeper();
    let mut reader = os::Reader::default();
    let table = reader.read(None);
    let row = table.get(&child.id()).expect("the sleeper is in the table");
    assert_eq!(row.ppid, Some(std::process::id()));
    assert!(row.name.to_ascii_lowercase().starts_with(if cfg!(windows) { "ping" } else { "sleep" }), "{row:?}");
    let listed = proc_of(&table, child.id()).expect("its identity can be read");
    assert!(listed.exe.is_some() && listed.start_time == row.start_time, "{listed:?}");
    assert!(table.get(&std::process::id()).is_some_and(|me| me.mem > 0));
    // Asked for one process, the table has it (on Windows it has them all: there is no cheaper way to ask).
    assert!(reader.read(Some(&[child.id()])).contains_key(&child.id()));
    reap(child);
}

/// A process whose parent has gone is reparented to init and stays running: the shape of a leftover dev server.
#[cfg(target_os = "macos")]
#[test]
fn a_process_that_outlives_its_parent_is_listed_as_an_orphan() {
    let procs = Procs::default();
    let mut root = Command::new("sh").args(["-c", "sleep 60 & echo $!; wait"]).stdout(Stdio::piped()).spawn().unwrap();
    let t = Target { id: "s".into(), root: Some(root.id()), root_start: start_time_of(root.id()), tree: None, agent: None, custom: false };
    // The first child seen can still be the forked `sh` that has not yet become `sleep`: wait for `sleep` itself.
    // Its name can keep the one read before the exec (`bash`) while its program is already /bin/sleep.
    let end = Instant::now() + Duration::from_secs(15);
    let child = loop {
        let scan = wait_for_children(&procs, &t);
        if let Some(c) = scan.children.iter().find(|c| c.name.contains("sleep") || c.exe.as_deref().is_some_and(|e| e.ends_with("/sleep"))) {
            break c.clone();
        }
        assert!(Instant::now() < end, "the background program: {:?}", scan.children);
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = root.kill();
    let _ = root.wait();
    let after = procs.scan(std::slice::from_ref(&t)).pop().unwrap();
    assert!(after.orphans.iter().any(|o| o.pid == child.pid), "{:?}", after.orphans);
    assert!(after.orphans.iter().all(|o| o.start_time == child.start_time));
    let report = procs.kill(&t, &KillRequest { pid: child.pid, start_time: child.start_time, exe: child.exe.clone() }, Duration::from_millis(500)).unwrap();
    assert!(report.refused.is_empty(), "{report:?}");
    let end = Instant::now() + Duration::from_secs(5);
    while alive(child.pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(child.pid), "the orphan was stopped");
}
