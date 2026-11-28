//! The contention ladder: when the CPU or memory is saturated, the builds and tests that lower-ranked sessions run give way.
//!
//! While a resource is saturated, the child processes of background-tier sessions are demoted on it. After 30 s of saturation,
//! normal-tier sessions' children are demoted too. Critical, boosted, reserved and on-screen sessions are never touched, and
//! neither is any session's own program: the agent, its launcher and what the agent runs directly (its tool shells, MCP
//! servers), the processes `procs::keep_set` keeps. When the resource is no longer saturated, everything is given back.
//!
//! - **CPU:** Windows EcoQoS (the process runs on efficient cores and at a lower clock when it competes). Priority classes are
//!   never lowered: a below-normal shell was measured to stall for 30 s and more (`proc_tree.rs`).
//! - **Memory:** Windows memory priority low, so its pages are the first trimmed under pressure. On Linux, an `oom_score_adj` of
//!   500, so the kernel's OOM killer takes a build before an agent; the value it had is written back after (a process may set
//!   its own back down to where it started).
//! - Disks and GPUs are not demoted: the command gate holds new heavy disk and GPU work instead.
//!
//! Nothing is ever killed or suspended. Only agent sessions are acted on: in a shell, what runs is the person's. The app is told
//! (`resources.pressure`) and lists who uses the resource; it may put idle background agents to sleep when the person allows it
//! (the tier's `park` switch, off until turned on).

use std::collections::HashMap;

use crate::resource_policy::Tier;

/// Saturation this long also demotes normal-tier work.
pub const ESCALATE_AFTER_MS: u64 = 30_000;

/// A process, as the ladder knows it: its pid and when it started (a reused pid is another process).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Child {
    pub pid: u32,
    pub start: u64,
}

/// A session the ladder may act on.
#[derive(Debug, Clone)]
pub struct Target {
    pub tier: Tier,
    /// On screen, boosted, reserved or critical: never touched.
    pub protected: bool,
    /// Its processes other than its own program.
    pub children: Vec<Child>,
}

/// What a process should be: demoted on the CPU, on memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Demotion {
    pub cpu: bool,
    pub ram: bool,
}

#[derive(Debug, Default)]
pub struct Ladder {
    /// Since when (ms) the CPU and memory have been saturated.
    since: [Option<u64>; 2],
    demoted: HashMap<Child, Demotion>,
}

impl Ladder {
    /// The changes to make at `now` for the saturation of the CPU and memory: each process whose demotion changes, with what it
    /// should be now (both false: give it back). A demoted process no longer in any target is given back too (it left its
    /// session, or became the agent's own): one that ended is not there to be given anything ([`apply`] checks).
    pub fn step(&mut self, now: u64, cpu: bool, ram: bool, targets: &[Target]) -> Vec<(Child, Demotion)> {
        for (i, sat) in [cpu, ram].into_iter().enumerate() {
            self.since[i] = if sat { Some(self.since[i].unwrap_or(now)) } else { None };
        }
        // The lowest tier demoted on each resource now.
        let reach = |i: usize| self.since[i].map(|s| if now.saturating_sub(s) >= ESCALATE_AFTER_MS { Tier::Normal } else { Tier::Background });
        let (cpu_reach, ram_reach) = (reach(0), reach(1));
        let mut want: HashMap<Child, Demotion> = HashMap::new();
        for t in targets {
            for c in &t.children {
                if t.protected {
                    continue;
                }
                let d = Demotion { cpu: cpu_reach.is_some_and(|r| t.tier <= r), ram: ram_reach.is_some_and(|r| t.tier <= r) };
                if d != Demotion::default() {
                    want.insert(*c, d);
                }
            }
        }
        let mut changes = Vec::new();
        for (c, d) in &want {
            if self.demoted.get(c) != Some(d) {
                changes.push((*c, *d));
            }
        }
        for c in self.demoted.keys() {
            if !want.contains_key(c) {
                changes.push((*c, Demotion::default()));
            }
        }
        self.demoted = want;
        changes
    }

    pub fn demoted(&self) -> usize {
        self.demoted.len()
    }
}

/// Makes process `c` what `d` says; false when it is not that process any more, or the system refused.
pub fn apply(c: Child, d: Demotion) -> bool {
    if crate::procs::start_time_of(c.pid) != Some(c.start) {
        return false;
    }
    os::apply(c.pid, d)
}

#[cfg(windows)]
mod os {
    use super::Demotion;
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, ProcessMemoryPriority, ProcessPowerThrottling, SetProcessInformation, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_LOW, MEMORY_PRIORITY_NORMAL,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION,
    };

    pub fn apply(pid: u32, d: Demotion) -> bool {
        // SAFETY: opening a process by id; the handle is closed below.
        let h = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
        if h.is_null() {
            return false;
        }
        // Given back, the process is the system's to schedule again (no mask), not kept out of EcoQoS.
        let mask = if d.cpu { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 };
        let eco = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: mask, StateMask: mask };
        let mem = MEMORY_PRIORITY_INFORMATION { MemoryPriority: if d.ram { MEMORY_PRIORITY_LOW } else { MEMORY_PRIORITY_NORMAL } };
        // SAFETY: an open handle and structures of the sizes the calls are told.
        let ok = unsafe {
            let a = SetProcessInformation(h, ProcessPowerThrottling, &eco as *const _ as *const _, size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32);
            let b = SetProcessInformation(h, ProcessMemoryPriority, &mem as *const _ as *const _, size_of::<MEMORY_PRIORITY_INFORMATION>() as u32);
            CloseHandle(h);
            a != 0 && b != 0
        };
        ok
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::Demotion;
    use parking_lot::Mutex;
    use std::collections::HashMap;

    /// The `oom_score_adj` each demoted process had, written back when it is given back.
    static BEFORE: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
    const DEMOTED: i32 = 500;

    /// Memory only: the OOM killer takes it before an agent. A process that already rates higher is left as it is.
    pub fn apply(pid: u32, d: Demotion) -> bool {
        let file = format!("/proc/{pid}/oom_score_adj");
        let mut before = BEFORE.lock();
        let before = before.get_or_insert_with(HashMap::new);
        if d.ram {
            let Ok(now) = std::fs::read_to_string(&file) else { return false };
            if now.trim().parse::<i32>().is_ok_and(|v| v >= DEMOTED) {
                return true;
            }
            before.entry(pid).or_insert_with(|| now.trim().to_string());
            std::fs::write(&file, DEMOTED.to_string()).is_ok()
        } else {
            before.remove(&pid).is_none_or(|was| std::fs::write(&file, was).is_ok())
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod os {
    use super::Demotion;

    /// macOS: nothing it does can be undone by an unprivileged process, so nothing is done.
    pub fn apply(_pid: u32, _d: Demotion) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(pid: u32) -> Child {
        Child { pid, start: 1 }
    }

    fn targets() -> Vec<Target> {
        vec![
            Target { tier: Tier::Background, protected: false, children: vec![c(1)] },
            Target { tier: Tier::Normal, protected: false, children: vec![c(2)] },
            Target { tier: Tier::Critical, protected: false, children: vec![c(3)] },
            Target { tier: Tier::Background, protected: true, children: vec![c(4)] },
        ]
    }

    #[test]
    fn background_gives_way_first_then_normal_and_critical_or_protected_never() {
        let mut l = Ladder::default();
        assert!(l.step(0, false, false, &targets()).is_empty(), "calm: nothing");
        let first = l.step(1_000, false, true, &targets());
        assert_eq!(first, vec![(c(1), Demotion { cpu: false, ram: true })], "memory saturated: the background build");
        assert!(l.step(20_000, false, true, &targets()).is_empty(), "no change while it lasts");
        let later = l.step(31_000, false, true, &targets());
        assert_eq!(later, vec![(c(2), Demotion { cpu: false, ram: true })], "after 30 s, normal work too");
        let both = l.step(32_000, true, true, &targets());
        assert_eq!(both.len(), 1, "the CPU just saturated: background only, on the CPU as well");
        assert_eq!(both[0], (c(1), Demotion { cpu: true, ram: true }));
        assert_eq!(l.demoted(), 2);
        // Relief: everything given back.
        let mut back = l.step(40_000, false, false, &targets());
        back.sort_by_key(|(c, _)| c.pid);
        assert_eq!(back, vec![(c(1), Demotion::default()), (c(2), Demotion::default())]);
        assert_eq!(l.demoted(), 0);
    }

    #[test]
    fn a_process_that_left_its_session_is_given_back() {
        let mut l = Ladder::default();
        l.step(0, true, false, &targets());
        let gone = vec![Target { tier: Tier::Background, protected: false, children: vec![] }];
        assert_eq!(l.step(1_000, true, false, &gone), vec![(c(1), Demotion::default())]);
        assert_eq!(l.demoted(), 0);
        assert!(l.step(2_000, true, false, &gone).is_empty(), "once");
    }

    #[test]
    fn a_session_brought_on_screen_gets_its_processes_back() {
        let mut l = Ladder::default();
        l.step(0, false, true, &targets());
        let mut shown = targets();
        shown[0].protected = true;
        assert_eq!(l.step(1_000, false, true, &shown), vec![(c(1), Demotion::default())]);
    }
}
