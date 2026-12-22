//! What a session runs, and stopping it safely.
//!
//! A process is known by its identity: (pid, start time, executable path). A PID alone is not
//! one: the system hands a dead process's number to the next one it starts. Every stop re-reads the
//! identity of the process it is about to act on and refuses when it is not the one that was listed.
//!
//! The tree of a session is the descendants of the process the session started (walking parents, a parent that
//! started after its child being a reused PID) and, on Windows, whatever else is in its Job Object (asked
//! directly): a shell may start programs outside its job (a packaged PowerShell does). Every process seen in a tree
//! is remembered by identity. One that is still running but no longer in the tree — it broke away from the job, or
//! its parent died and it outlived the session's group — is an orphan and is listed as such; one
//! whose identity no longer matches (it ended and its PID was reused) is dropped and never touched.
//!
//! Nothing here runs by itself: the app asks (`process.*`), a scan answers. A scan reads the table of processes
//! once (on Windows one `NtQuerySystemInformation` call: parents, start times, memory and CPU time of all of them).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;

use crate::proc_tree::ProcTree;

/// How long a process is given to end on its own before it is forced.
pub const GRACE: Duration = Duration::from_secs(3);

/// Who a process is. Two readings are the same process only if all three agree.
#[derive(Clone, Debug, Serialize)]
pub struct Identity {
    pub pid: u32,
    /// Seconds since the epoch on Unix; milliseconds on Windows.
    pub start_time: u64,
    pub exe: Option<String>,
}

impl Identity {
    pub fn same(&self, other: &Identity) -> bool {
        self.pid == other.pid && self.start_time == other.start_time && same_exe(&self.exe, &other.exe)
    }
}

fn same_exe(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) if cfg!(windows) => a.eq_ignore_ascii_case(b),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Proc {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub name: String,
    pub start_time: u64,
    pub exe: Option<String>,
    /// Resident memory, bytes.
    pub mem: u64,
    /// Percent of one core since the previous scan of this process (0 on the first).
    pub cpu: f32,
    /// Memory only this process holds (its commit on Windows), bytes: what it costs the machine, shared pages left out.
    pub private: u64,
    /// Bytes it has read and written since it started (files, pipes and devices).
    pub io: u64,
}

impl Proc {
    pub fn identity(&self) -> Identity {
        Identity { pid: self.pid, start_time: self.start_time, exe: self.exe.clone() }
    }
}

/// The processes as one scan read them, by pid. On Windows without their executable paths: those are read from
/// the processes themselves, for the ones a scan looks at (see [`proc_of`]).
type Table = HashMap<u32, Proc>;

/// The process a session runs, as the session recorded it when it started it.
pub struct Root {
    pub pid: u32,
    pub start: Option<u64>,
    pub tree: Option<Arc<ProcTree>>,
}

/// A session's process, as the scanner needs to see it.
#[derive(Clone)]
pub struct Target {
    pub id: String,
    /// The process the session started, while it runs.
    pub root: Option<u32>,
    /// When that process started, as recorded when the session started it: a process found under that PID with
    /// another start is not the session's (the session's ended and the number was reused).
    pub root_start: Option<u64>,
    pub tree: Option<Arc<ProcTree>>,
    /// The agent's binary name, when the session runs one (its launcher may be the root).
    pub agent: Option<String>,
    /// The session runs a command of its own (not a shell, not an agent): its own process is often a server.
    pub custom: bool,
}

/// One session's processes at one moment.
pub struct TreeScan {
    pub id: String,
    pub root: Option<Proc>,
    /// Everything in the tree except the root, parents before their children.
    pub children: Vec<Proc>,
    pub orphans: Vec<Proc>,
    /// Remembered processes that ended or whose PID was reused, forgotten by this scan.
    pub dropped: usize,
    /// What "Kill children" leaves: the session's own process and, in an agent session, the agent and what it runs
    /// directly (see [`keep_set`]).
    pub keep: HashSet<u32>,
}

#[derive(Default)]
struct Tracked {
    seen: HashMap<u32, Identity>,
}

#[derive(Default)]
pub struct Procs {
    /// Reads the table of processes (and keeps what CPU use is measured against).
    reader: Mutex<os::Reader>,
    tracked: Mutex<HashMap<String, Tracked>>,
    /// Scans made since the daemon started: the app triggers them, so this stays put when nothing asks.
    scans: AtomicU64,
}

#[derive(Default, Debug, Serialize)]
pub struct KillReport {
    /// Ended on their own after being asked.
    pub closed: Vec<u32>,
    /// Still running after the grace period: forced.
    pub forced: Vec<u32>,
    /// Already gone when the stop came.
    pub gone: Vec<u32>,
    pub refused: Vec<Refused>,
}

#[derive(Debug, Serialize)]
pub struct Refused {
    pub pid: u32,
    pub reason: String,
}

pub struct KillRequest {
    pub pid: u32,
    pub start_time: u64,
    pub exe: Option<String>,
}

/// `pid` as the table has it, with its identity read now. A PID taken by another process since the table was
/// read is not this process.
fn proc_of(table: &Table, pid: u32) -> Option<Proc> {
    let p = table.get(&pid)?;
    let id = os::identity(table, pid)?;
    (id.start_time == p.start_time).then(|| Proc { exe: id.exe, ..p.clone() })
}

/// Remembered `seen` entries against what is running: those still running as the same process but outside the tree are orphans;
/// those that ended, or whose PID now belongs to another process, are removed. Returns (orphan pids, removed count).
fn reconcile(seen: &mut HashMap<u32, Identity>, running: &HashMap<u32, Proc>, members: &HashSet<u32>) -> (Vec<u32>, usize) {
    let stale: Vec<u32> = seen.iter().filter(|(pid, id)| !running.get(pid).is_some_and(|p| p.identity().same(id))).map(|(pid, _)| *pid).collect();
    for pid in &stale {
        seen.remove(pid);
    }
    (seen.keys().copied().filter(|pid| !members.contains(pid)).collect(), stale.len())
}

/// What "Kill children" leaves running: the root and, in an agent session, the agent's process and what the agent
/// runs directly (its MCP servers, language servers, tool shells), so the agent keeps its tools. What those start in
/// turn (a dev server a tool shell started) is stopped. The agent's process is the root when it is named like the
/// agent; under a launcher it is the child named like the agent (`node codex.js` runs `codex`), or whatever a batch
/// file (`claude.cmd`, run by `cmd`) starts directly; a launcher with nothing like that under it is the agent itself.
fn keep_set(root: Option<&Proc>, children: &[Proc], agent: Option<&str>) -> HashSet<u32> {
    let Some(root) = root else { return HashSet::new() };
    let mut keep = HashSet::from([root.pid]);
    let Some(agent) = agent else { return keep };
    let stem = |name: &str| {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
        name.strip_suffix(".exe").map(str::to_string).unwrap_or(name)
    };
    let agent = agent.to_ascii_lowercase();
    let direct = |of: u32| children.iter().filter(move |c| c.ppid == Some(of)).map(|c| c.pid);
    let root_stem = stem(&root.name);
    let mut agents: Vec<u32> = Vec::new();
    if root_stem != agent {
        let batch = root_stem == "cmd";
        agents.extend(children.iter().filter(|c| c.ppid == Some(root.pid) && (batch || stem(&c.name) == agent)).map(|c| c.pid));
    }
    if agents.is_empty() {
        agents.push(root.pid);
    }
    for a in agents {
        keep.insert(a);
        keep.extend(direct(a));
    }
    keep
}

impl Procs {
    pub fn scans(&self) -> u64 {
        self.scans.load(Ordering::Relaxed)
    }

    /// Forgets the sessions that are gone.
    pub fn retain_sessions(&self, ids: &HashSet<String>) {
        self.tracked.lock().retain(|id, _| ids.contains(id));
    }

    /// Looks at `targets`: each session's processes (the descendants of its process, and its job), and what it
    /// ran that is still running outside them. The ports are for the caller to add.
    pub fn scan(&self, targets: &[Target]) -> Vec<TreeScan> {
        self.scans.fetch_add(1, Ordering::Relaxed);
        let mut reader = self.reader.lock();
        let mut tracked = self.tracked.lock();
        // Walking a tree needs the parent of every process. Without a session process to walk from, what the
        // jobs hold and what is remembered are all there is to read.
        let table = if targets.iter().any(|t| t.root.is_some()) {
            reader.read(None)
        } else {
            let mut wanted: Vec<u32> = Vec::new();
            for t in targets {
                wanted.extend(tracked.get(&t.id).into_iter().flat_map(|tr| tr.seen.keys().copied()));
                wanted.extend(t.tree.as_ref().and_then(|tree| tree.pids()).into_iter().flatten());
            }
            wanted.sort_unstable();
            wanted.dedup();
            reader.read(Some(&wanted))
        };
        drop(reader);
        let rows: Vec<(u32, Option<u32>, u64)> = table.values().map(|p| (p.pid, p.ppid, p.start_time)).collect();
        let children_of = kelpie_proto::procs::child_map(&rows);
        targets
            .iter()
            .map(|t| {
                let tr = tracked.entry(t.id.clone()).or_default();
                // The session's process is the one the session says it runs now: a restart (same session, a new
                // process in a new job) brings a new one, and what the previous run left behind stays remembered
                // (an orphan while it runs). It is that process only if it started when the session recorded it
                // starting: on Unix the process is reaped before the session learns it ended, and the session may
                // have been asked about before that, so its number can belong to another process by now.
                let root = t.root.and_then(|pid| proc_of(&table, pid)).filter(|r| t.root_start.is_none_or(|s| s == r.start_time));
                // Who is in the tree: the descendants of the session's process, and the members of its job. The
                // session's own process is never one of them, even when its identity could not be read.
                let mut member_pids = root.as_ref().map(|r| kelpie_proto::procs::descendants(&children_of, r.pid)).unwrap_or_default();
                for pid in t.tree.as_ref().and_then(|tree| tree.pids()).into_iter().flatten() {
                    if !member_pids.contains(&pid) {
                        member_pids.push(pid);
                    }
                }
                member_pids.retain(|pid| Some(*pid) != t.root);
                let in_tree: HashSet<u32> = member_pids.iter().copied().chain(t.root).collect();
                let mut running: HashMap<u32, Proc> = HashMap::new();
                for pid in member_pids.iter().chain(tr.seen.keys()) {
                    if let Some(p) = proc_of(&table, *pid) {
                        running.insert(*pid, p);
                    }
                }
                // What is remembered is judged before this scan adds to it.
                let (orphan_pids, dropped) = reconcile(&mut tr.seen, &running, &in_tree);
                let mut children: Vec<Proc> = member_pids.iter().filter_map(|pid| running.get(pid).cloned()).collect();
                for c in &children {
                    tr.seen.insert(c.pid, c.identity());
                }
                children.sort_by_key(|c| (c.start_time, c.pid));
                let mut orphans: Vec<Proc> = orphan_pids.iter().filter_map(|pid| running.get(pid).cloned()).collect();
                orphans.sort_by_key(|c| (c.start_time, c.pid));
                let mut keep = keep_set(root.as_ref(), &children, t.agent.as_deref());
                keep.extend(t.root);
                TreeScan { id: t.id.clone(), root, children, orphans, dropped, keep }
            })
            .collect()
    }

    /// The process a port belongs to, with the session that has it in its tree when one does.
    pub fn describe(&self, pid: u32) -> Option<(Proc, Option<String>)> {
        let table = self.reader.lock().read(Some(&[pid]));
        let proc = proc_of(&table, pid)?;
        let session = self.tracked.lock().iter().find(|(_, tr)| tr.seen.get(&pid).is_some_and(|id| id.same(&proc.identity()))).map(|(id, _)| id.clone());
        Some((proc, session))
    }

    /// Stops `req.pid` and what runs under it, but only when it is a process of this session (in its tree,
    /// or remembered as having left it) and is still the process that was listed.
    pub fn kill(&self, t: &Target, req: &KillRequest, grace: Duration) -> Result<KillReport, String> {
        if req.pid == std::process::id() {
            return Err("that is the Kelpie daemon".into());
        }
        let scan = self.scan(std::slice::from_ref(t)).pop().expect("one target, one scan");
        if t.root == Some(req.pid) || scan.root.as_ref().is_some_and(|r| r.pid == req.pid) {
            return Err("that is the session's own process: stop the session instead".into());
        }
        let orphan = scan.orphans.iter().find(|p| p.pid == req.pid);
        let proc = scan.children.iter().find(|p| p.pid == req.pid).or(orphan).ok_or("not a process of this session (it may have ended)")?;
        if proc.start_time != req.start_time {
            return Err("the process with that id started at another time: it is not the one that was listed".into());
        }
        if req.exe.is_some() && !same_exe(&req.exe, &proc.exe) {
            return Err("the process with that id runs another program: it is not the one that was listed".into());
        }
        // The process and what it started, deepest first. An orphan stands alone (its children are listed on their own).
        let mut victims = vec![proc.clone()];
        if orphan.is_none() {
            let rows: Vec<(u32, Option<u32>, u64)> = scan.children.iter().map(|c| (c.pid, c.ppid, c.start_time)).collect();
            let below = kelpie_proto::procs::descendants(&kelpie_proto::procs::child_map(&rows), proc.pid);
            victims.extend(below.iter().filter_map(|pid| scan.children.iter().find(|c| c.pid == *pid).cloned()));
            victims.reverse();
        }
        Ok(terminate(&victims, grace))
    }

    /// Stops everything the session started except the session's own process (and its agent).
    pub fn kill_children(&self, t: &Target, grace: Duration) -> KillReport {
        let scan = self.scan(std::slice::from_ref(t)).pop().expect("one target, one scan");
        let mut victims: Vec<Proc> = scan.children.iter().filter(|c| !scan.keep.contains(&c.pid)).cloned().collect();
        victims.reverse();
        terminate(&victims, grace)
    }
}

/// One session's processes as the resource sampler sums them (`resources`).
pub struct TreeUsage {
    pub id: String,
    /// The session's own process first when it runs, then everything in its tree and its job.
    pub procs: Vec<Proc>,
    /// Its own program among them: the root, the agent and what the agent runs directly (see [`keep_set`]). Empty when the
    /// session runs no agent (a shell, a command: what runs in it is the person's) or its root is not running: then nothing of
    /// it is the contention ladder's to act on.
    pub keep: HashSet<u32>,
}

/// Reads the table of processes for the resource sampler. It has a reader of its own (its CPU use is measured since its own
/// previous look), remembers nothing about orphans and counts no scan: the app's `process.*` calls stay what they were.
#[derive(Default)]
pub struct Sampler {
    reader: os::Reader,
}

impl Sampler {
    /// Every process running now, and each target's tree among them (found as [`Procs::scan`] finds it).
    pub fn read(&mut self, targets: &[Target]) -> (Vec<Proc>, Vec<TreeUsage>) {
        let table = self.reader.read(None);
        let rows: Vec<(u32, Option<u32>, u64)> = table.values().map(|p| (p.pid, p.ppid, p.start_time)).collect();
        let children_of = kelpie_proto::procs::child_map(&rows);
        let trees = targets
            .iter()
            .map(|t| {
                let root = t.root.filter(|pid| table.get(pid).is_some_and(|p| t.root_start.is_none_or(|s| s == p.start_time)));
                let mut pids: Vec<u32> = root.into_iter().collect();
                let below = root.map(|r| kelpie_proto::procs::descendants(&children_of, r)).unwrap_or_default();
                for pid in below.into_iter().chain(t.tree.as_ref().and_then(|tree| tree.pids()).into_iter().flatten()) {
                    if !pids.contains(&pid) {
                        pids.push(pid);
                    }
                }
                let procs: Vec<Proc> = pids.iter().filter_map(|pid| table.get(pid).cloned()).collect();
                let keep = match (root.and_then(|r| procs.iter().find(|p| p.pid == r)), t.agent.as_deref()) {
                    (Some(r), Some(agent)) if !t.custom => keep_set(Some(r), &procs, Some(agent)),
                    _ => HashSet::new(),
                };
                TreeUsage { id: t.id.clone(), procs, keep }
            })
            .collect();
        (table.into_values().collect(), trees)
    }
}

/// When `pid` started, as the scans read it (to record a session's process when the session starts it).
pub fn start_time_of(pid: u32) -> Option<u64> {
    os::start_time_of(pid)
}

/// True when `pid` is currently alive and its executable stem matches `expected_stem` (or its executable path cannot
/// be queried by the OS). Returns `false` when `pid` has exited or was reused by an unrelated program.
pub fn is_live_exe_stem(pid: u32, expected_stem: &str) -> bool {
    let Some(id) = os::identity(&Table::new(), pid) else { return false };
    let Some(exe) = id.exe.as_deref() else { return true };
    let name = exe.rsplit(['/', '\\']).next().unwrap_or(exe);
    let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
    stem.eq_ignore_ascii_case(expected_stem)
}

/// Stops `victims` (each re-checked against the identity it was listed with, right before it is acted on):
/// asks them to end, forces the ones still running after `grace`.
fn terminate(victims: &[Proc], grace: Duration) -> KillReport {
    let victims: Vec<Identity> = victims.iter().map(Proc::identity).collect();
    os::terminate(&victims, grace)
}

#[cfg(windows)]
mod os {
    use super::{Identity, KillReport, Proc, Refused, Table};
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, FILETIME, HANDLE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_TERMINATE, PROCESS_SYNCHRONIZE,
    };
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};

    /// An open process. While it is held its PID cannot be given to another process, so what was
    /// checked through it is still what is stopped through it.
    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    enum Opened {
        Gone,
        Denied(String),
    }

    const ERROR_INVALID_PARAMETER: u32 = 87;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

    fn open(pid: u32, access: u32) -> Result<Handle, Opened> {
        let h = unsafe { OpenProcess(access, 0, pid) };
        if !h.is_null() {
            return Ok(Handle(h));
        }
        match unsafe { GetLastError() } {
            // No process has that id.
            ERROR_INVALID_PARAMETER => Err(Opened::Gone),
            code => Err(Opened::Denied(format!("cannot open the process (error {code})"))),
        }
    }

    /// 100 ns ticks since 1601 -> ms since 1970.
    fn epoch_ms(ticks: u64) -> u64 {
        (ticks / 10_000).saturating_sub(11_644_473_600_000)
    }

    /// Start and image path, read from the handle.
    fn identity_of(h: &Handle, pid: u32) -> Option<Identity> {
        unsafe {
            let (mut created, mut exited, mut kernel, mut user): (FILETIME, FILETIME, FILETIME, FILETIME) =
                (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed());
            if GetProcessTimes(h.0, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
                return None;
            }
            let start_time = epoch_ms((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime));
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let exe = (QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut len) != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]));
            Some(Identity { pid, start_time, exe })
        }
    }

    pub fn identity_of_pid(pid: u32) -> Option<Identity> {
        identity_of(&open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()?, pid)
    }

    pub fn start_time_of(pid: u32) -> Option<u64> {
        identity_of_pid(pid).map(|id| id.start_time)
    }

    /// The identity of `pid` now, from the process itself (the table has no executable paths).
    pub fn identity(_table: &Table, pid: u32) -> Option<Identity> {
        identity_of_pid(pid)
    }

    /// A process younger than this has no CPU use to report yet.
    const MIN_LIFE_MS: u64 = 500;

    /// Reads the table of processes. Every call reads all of them (there is no cheaper way to ask for a few).
    #[derive(Default)]
    pub struct Reader {
        /// Whole words, so every entry the system writes in it is aligned.
        buf: Vec<u64>,
        /// pid -> (start, CPU time in 100 ns, when): the previous reading, for CPU use.
        cpu: HashMap<u32, (u64, u64, Instant)>,
    }

    impl Reader {
        pub fn read(&mut self, _wanted: Option<&[u32]>) -> Table {
            if self.buf.is_empty() {
                self.buf = vec![0; 64 * 1024];
            }
            let mut filled = 0u32;
            let mut ok = false;
            for _ in 0..4 {
                let bytes = (self.buf.len() * 8) as u32;
                let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, self.buf.as_mut_ptr().cast(), bytes, &mut filled) };
                if status == STATUS_INFO_LENGTH_MISMATCH {
                    // Processes start between the calls: ask again with room to spare.
                    self.buf = vec![0; (filled as usize + 64 * 1024) / 8];
                    continue;
                }
                ok = status >= 0;
                break;
            }
            if !ok {
                return Table::new();
            }
            let now = Instant::now();
            let wall_ms = kelpie_proto::time::now_ms();
            // No process uses more than every core.
            let most = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32 * 100.0;
            let base = self.buf.as_ptr().cast::<u8>();
            let end = (filled as usize).min(self.buf.len() * 8);
            let mut table = Table::new();
            let mut cpu = HashMap::new();
            let mut at = 0usize;
            while at + std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>() <= end {
                // SAFETY: the system lays the entries out one after another in the buffer it filled, each aligned,
                // `NextEntryOffset` bytes apart; the image name points into that same buffer.
                let e = unsafe { &*base.add(at).cast::<SYSTEM_PROCESS_INFORMATION>() };
                // Not in the documented part of the layout: create, user and kernel time are its 4th, 5th and 6th 64-bit values.
                let time = |i: usize| u64::from_le_bytes(e.Reserved1[i * 8..i * 8 + 8].try_into().unwrap());
                let (pid, ppid) = (e.UniqueProcessId as usize as u32, e.Reserved2 as usize as u32);
                // The name is read only when it lies, whole and aligned, inside what the system filled.
                let (name_at, name_len) = ((e.ImageName.Buffer as usize).wrapping_sub(base as usize), usize::from(e.ImageName.Length));
                let name = if e.ImageName.Buffer.is_null() || (name_at | name_len) & 1 != 0 || name_at > end || name_len > end - name_at {
                    String::new()
                } else {
                    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(e.ImageName.Buffer, name_len / 2) })
                };
                let (start_time, cpu_time) = (epoch_ms(time(3)), time(4) + time(5));
                let used = match self.cpu.get(&pid) {
                    Some(&(start, before, then)) if start == start_time && cpu_time >= before => {
                        let wall = now.duration_since(then).as_secs_f64();
                        if wall > 0.0 { ((cpu_time - before) as f64 / 1e7 / wall * 100.0) as f32 } else { 0.0 }
                    }
                    // Started since the previous reading: its use since it started, once it has lived long enough for
                    // the system's CPU clock (it ticks every ~16 ms) to say something. On the first reading every
                    // process is old, and its lifetime's average would say little about now.
                    _ if !self.cpu.is_empty() => {
                        let alive_ms = wall_ms.saturating_sub(start_time);
                        if alive_ms >= MIN_LIFE_MS { (cpu_time as f64 / 1e4 / alive_ms as f64 * 100.0) as f32 } else { 0.0 }
                    }
                    _ => 0.0,
                }
                .min(most);
                cpu.insert(pid, (start_time, cpu_time, now));
                // Its I/O counters follow the documented fields: reads, writes and other operations, then the bytes of each.
                let io = (e.Reserved7[3].max(0) + e.Reserved7[4].max(0)) as u64;
                table.insert(pid, Proc { pid, ppid: (pid != 0).then_some(ppid), name, start_time, exe: None, mem: e.WorkingSetSize as u64, cpu: used, private: e.PrivatePageCount as u64, io });
                if e.NextEntryOffset == 0 {
                    break;
                }
                at += e.NextEntryOffset as usize;
            }
            self.cpu = cpu;
            table
        }
    }

    fn running(h: &Handle) -> bool {
        unsafe { WaitForSingleObject(h.0, 0) == WAIT_TIMEOUT }
    }

    struct Windows {
        pid: u32,
        asked: bool,
    }

    unsafe extern "system" fn close_window(hwnd: HANDLE, param: isize) -> i32 {
        let w = &mut *(param as *mut Windows);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner == w.pid {
            w.asked |= PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0;
        }
        1
    }

    /// Asks the process to close its windows (a console program has none and is not asked anything).
    fn ask_to_close(pid: u32) -> bool {
        let mut w = Windows { pid, asked: false };
        unsafe {
            EnumWindows(Some(close_window), &mut w as *mut Windows as isize);
        }
        w.asked
    }

    pub fn terminate(victims: &[Identity], grace: Duration) -> KillReport {
        let mut report = KillReport::default();
        let mut held: Vec<(&Identity, Handle)> = Vec::new();
        for v in victims {
            let refuse = |report: &mut KillReport, reason: &str| report.refused.push(Refused { pid: v.pid, reason: reason.into() });
            let h = match open(v.pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE) {
                Ok(h) => h,
                Err(Opened::Gone) => {
                    report.gone.push(v.pid);
                    continue;
                }
                Err(Opened::Denied(why)) => {
                    refuse(&mut report, &why);
                    continue;
                }
            };
            // Judged through the open handle: this is the process that will be stopped.
            if !identity_of(&h, v.pid).is_some_and(|now| now.same(v)) {
                refuse(&mut report, "the process changed: it is not the one that was listed");
            } else if !running(&h) {
                report.gone.push(v.pid);
            } else {
                held.push((v, h));
            }
        }
        // Only a program with windows can be asked; the rest has no gentler way to end than being terminated.
        let asked = held.iter().fold(false, |any, (v, _)| ask_to_close(v.pid) | any);
        if asked {
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline && held.iter().any(|(_, h)| running(h)) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for (v, h) in &held {
            if !running(h) {
                report.closed.push(v.pid);
                continue;
            }
            unsafe {
                TerminateProcess(h.0, 1);
                WaitForSingleObject(h.0, 2000);
            }
            report.forced.push(v.pid);
        }
        report
    }
}

#[cfg(unix)]
mod os {
    use super::{Identity, KillReport, Proc, Refused, Table};
    use std::time::{Duration, Instant};
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    /// The table: processes only (on Linux sysinfo lists each thread as a process of its own unless told not to),
    /// without their executable paths, which are read fresh for the processes a scan looks at.
    fn refresh_kind() -> ProcessRefreshKind {
        ProcessRefreshKind::nothing().with_memory().with_cpu().with_disk_usage().without_tasks()
    }

    fn live(p: &sysinfo::Process) -> bool {
        !matches!(p.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
    }

    /// Every reading of the processes goes through this one `System`: the table, the identity of a listed
    /// process, the check before each signal and the start of a session's process recorded at spawn. One reader
    /// means one clock: on Linux a start time is the boot time (read once per `System`) plus ticks, so two
    /// readers would disagree for good after the wall clock is stepped.
    static SYS: std::sync::LazyLock<parking_lot::Mutex<System>> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(System::new()));

    /// `pid` as it is now. Listing and stopping both read it this way, so a process that changed its program
    /// since it was first seen (a launcher that `exec`s) is listed as what it runs now and can be stopped.
    fn now(pid: u32) -> Option<Identity> {
        let kind = ProcessRefreshKind::nothing().without_tasks().with_exe(UpdateKind::Always);
        let mut sys = SYS.lock();
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]), true, kind);
        let p = sys.process(Pid::from_u32(pid)).filter(|p| live(p) && p.thread_kind().is_none())?;
        Some(Identity { pid, start_time: p.start_time(), exe: p.exe().map(|e| e.to_string_lossy().into_owned()) })
    }

    pub fn identity(_table: &Table, pid: u32) -> Option<Identity> {
        now(pid)
    }

    pub fn start_time_of(pid: u32) -> Option<u64> {
        now(pid).map(|id| id.start_time)
    }

    /// Reads the table of processes: all of them, or the ones asked for.
    #[derive(Default)]
    pub struct Reader;

    impl Reader {
        pub fn read(&mut self, wanted: Option<&[u32]>) -> Table {
            let mut sys = SYS.lock();
            match wanted {
                None => sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind()),
                Some(w) => {
                    let pids: Vec<Pid> = w.iter().copied().map(Pid::from_u32).collect();
                    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, refresh_kind())
                }
            };
            sys.processes()
                .iter()
                .filter(|(pid, p)| live(p) && p.thread_kind().is_none() && wanted.is_none_or(|w| w.contains(&pid.as_u32())))
                .map(|(pid, p)| {
                    let pid = pid.as_u32();
                    {
                    let disk = p.disk_usage();
                    let io = disk.total_read_bytes + disk.total_written_bytes;
                    // Unix has no cheap private figure for another process: resident memory stands in for it.
                    (pid, Proc { pid, ppid: p.parent().map(|p| p.as_u32()), name: p.name().to_string_lossy().into_owned(), start_time: p.start_time(), exe: None, mem: p.memory(), cpu: p.cpu_usage(), private: p.memory(), io })
                }
                })
                .collect()
        }
    }

    /// Whether `v` is still running as the same process: `Some(true)`, `Some(false)` when its PID
    /// is another process's now, `None` when it has ended.
    fn check(v: &Identity) -> Option<bool> {
        Some(now(v.pid)?.same(v))
    }

    pub fn terminate(victims: &[Identity], grace: Duration) -> KillReport {
        let mut report = KillReport::default();
        let mut asked: Vec<&Identity> = Vec::new();
        for v in victims {
            match check(v) {
                None => report.gone.push(v.pid),
                Some(false) => report.refused.push(Refused { pid: v.pid, reason: "the process changed: it is not the one that was listed".into() }),
                Some(true) => {
                    unsafe {
                        libc::kill(v.pid as i32, libc::SIGTERM);
                    }
                    asked.push(v);
                }
            }
        }
        let deadline = Instant::now() + grace;
        let mut waiting: Vec<&Identity> = asked.clone();
        while !waiting.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            waiting.retain(|v| check(v) == Some(true));
        }
        for v in asked {
            // Judged again: the grace period is long enough for the number to have been reused.
            match check(v) {
                Some(true) => {
                    unsafe {
                        libc::kill(v.pid as i32, libc::SIGKILL);
                    }
                    report.forced.push(v.pid);
                    let end = Instant::now() + Duration::from_secs(2);
                    while Instant::now() < end && check(v) == Some(true) {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                _ => report.closed.push(v.pid),
            }
        }
        report
    }
}

/// Real processes the tests here and the daemon's start (nothing is mocked); each test ends what it started.
#[cfg(test)]
pub(crate) mod tests;
