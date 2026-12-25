//! What a program costs: memory, processor time, and that of the processes that
//! belong to it. It is looked at from outside, so it costs the program nothing.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// The program itself.
pub const PROGRAM: &str = "program";
/// Processes of it that belong to no group.
pub const OTHERS: &str = "others";
/// The guard, which is there for the program but not a part of its work.
pub const GUARD: &str = "blackbox";

/// Processes that are counted together, by a part of their path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub path: String,
}

impl Group {
    pub fn new(name: &str, path: &str) -> Self {
        Self { name: name.into(), path: path.into() }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    /// What would be free without it, as macOS counts it (`footprint`);
    /// elsewhere what is its own and in memory.
    pub memory_mb: f32,
    /// Percent of one processor since the last sample.
    pub cpu: f32,
    pub processes: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sample {
    pub at: jiff::Timestamp,
    pub usage: BTreeMap<String, Usage>,
    /// Of the program, for each second. Few of them mean a long battery life.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wakeups: Option<f32>,
    /// The load of the computer for each processor: above 1 programs wait.
    pub load: f32,
    /// Memory of the computer that is on its disk.
    pub swap_mb: u64,
    /// What the program measures itself.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub gauges: BTreeMap<String, f64>,
}

impl Sample {
    pub fn of(&self, group: &str) -> Usage {
        self.usage.get(group).copied().unwrap_or_default()
    }

    /// Everything but the guard and the group "others": those are programs that
    /// somebody runs with this one, such as those in a terminal.
    pub fn total(&self) -> Usage {
        self.usage.iter().filter(|(name, _)| *name != OTHERS && *name != GUARD).fold(
            Usage::default(),
            |sum, (_, usage)| Usage {
                memory_mb: sum.memory_mb + usage.memory_mb,
                cpu: sum.cpu + usage.cpu,
                processes: sum.processes + usage.processes,
            },
        )
    }
}

/// What the system says about one process.
#[derive(Debug, Clone, Default)]
struct Process {
    pid: u32,
    path: String,
    memory: u64,
    /// Seconds of processor time since its start.
    seconds: f64,
    wakeups: Option<u64>,
}

struct Seen {
    at: Instant,
    seconds: f64,
    wakeups: Option<u64>,
}

pub struct Sampler {
    root: u32,
    groups: Vec<Group>,
    guard: Option<u32>,
    seen: HashMap<u32, Seen>,
    system: system::System,
}

impl Sampler {
    pub fn new(root: u32, groups: Vec<Group>, guard: Option<u32>) -> Self {
        Self { root, groups, guard, seen: HashMap::new(), system: system::System::new() }
    }

    /// Nothing when the program has ended.
    pub fn sample(&mut self) -> Option<Sample> {
        let processes = self.system.family(self.root);
        let now = Instant::now();
        let (load, swap_mb) = crate::system::strain();
        let mut sample = Sample { at: jiff::Timestamp::now(), load, swap_mb, ..Default::default() };
        let mut is_there = false;
        let mut seen = HashMap::new();
        for process in processes {
            let group = if process.pid == self.root {
                is_there = true;
                PROGRAM
            } else if self.guard == Some(process.pid) {
                GUARD
            } else {
                let group = self.groups.iter().find(|group| process.path.contains(&group.path));
                group.map_or(OTHERS, |group| &group.name)
            };
            let usage = sample.usage.entry(group.to_owned()).or_default();
            usage.processes += 1;
            usage.memory_mb += (process.memory as f64 / f64::from(1 << 20)) as f32;
            if let Some(before) = self.seen.get(&process.pid) {
                let passed = now.duration_since(before.at).as_secs_f64().max(0.001);
                usage.cpu += ((process.seconds - before.seconds).max(0.0) / passed * 100.0) as f32;
                if process.pid == self.root {
                    let woken = process.wakeups.zip(before.wakeups).map(|(now, then)| now.saturating_sub(then));
                    sample.wakeups = woken.map(|woken| (woken as f64 / passed) as f32);
                }
            }
            seen.insert(process.pid, Seen { at: now, seconds: process.seconds, wakeups: process.wakeups });
        }
        self.seen = seen;
        is_there.then_some(sample)
    }
}

/// Stopped by a debugger or a signal: it cannot answer, and that is no fault.
pub fn is_stopped(pid: u32) -> bool {
    system::is_stopped(pid)
}

/// Every process of the family of `root`, given each one's parent.
#[cfg(not(target_os = "macos"))]
fn descendants(root: u32, parents: &HashMap<u32, u32>) -> Vec<u32> {
    parents.keys().copied().filter(|&pid| is_descendant(root, pid, parents)).collect()
}

fn is_descendant(root: u32, pid: u32, parents: &HashMap<u32, u32>) -> bool {
    let mut at = pid;
    // A process number that was given again can make a circle.
    for _ in 0..64 {
        if at == root {
            return true;
        }
        match parents.get(&at) {
            Some(&parent) if parent != at && parent > 1 => at = parent,
            _ => return false,
        }
    }
    false
}

#[cfg(target_os = "macos")]
mod system {
    use std::collections::HashMap;
    use std::ffi::{c_int, c_void};
    use std::mem::{MaybeUninit, size_of};
    use std::sync::LazyLock;

    use super::{Process, is_descendant};

    type Responsible = unsafe extern "C" fn(c_int) -> c_int;

    /// Whom macOS holds responsible for a process: the web views of an app are
    /// started by the system, but for the app. Activity Monitor asks this too.
    static RESPONSIBLE: LazyLock<Option<Responsible>> = LazyLock::new(|| {
        // SAFETY: the name ends with a zero byte.
        let found =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr().cast()) };
        // SAFETY: the function takes and returns a pid.
        (!found.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, Responsible>(found) })
    });

    static TICK: LazyLock<f64> = LazyLock::new(|| {
        let mut base = mach2::mach_time::mach_timebase_info { numer: 1, denom: 1 };
        // SAFETY: it fills the structure it is given.
        unsafe { mach2::mach_time::mach_timebase_info(&mut base) };
        f64::from(base.numer) / f64::from(base.denom) / 1e9
    });

    pub struct System;

    impl System {
        pub fn new() -> Self {
            Self
        }

        pub fn family(&mut self, root: u32) -> Vec<Process> {
            let parents: HashMap<u32, u32> = all().into_iter().filter_map(|pid| Some((pid, parent(pid)?))).collect();
            let is_ours = |pid: u32| {
                // SAFETY: it only takes a number.
                let responsible = RESPONSIBLE.map(|ask| unsafe { ask(pid as c_int) });
                responsible == Some(root as c_int) || is_descendant(root, pid, &parents)
            };
            parents.keys().copied().filter(|&pid| is_ours(pid)).filter_map(process).collect()
        }
    }

    fn all() -> Vec<u32> {
        let mut pids = vec![0 as c_int; 8192];
        // SAFETY: the buffer has the size it is told.
        let count =
            unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * size_of::<c_int>()) as c_int) };
        pids.truncate(count.max(0) as usize);
        pids.into_iter().filter(|&pid| pid > 0).map(|pid| pid as u32).collect()
    }

    fn parent(pid: u32) -> Option<u32> {
        info(pid).map(|info| info.pbi_ppid)
    }

    pub fn is_stopped(pid: u32) -> bool {
        /// Traced and stopped both count: a debugger holds it.
        const STOPPED: u32 = 4;
        info(pid).is_some_and(|info| info.pbi_status == STOPPED)
    }

    fn info(pid: u32) -> Option<libc::proc_bsdinfo> {
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as c_int;
        // SAFETY: the buffer has the size it is told, and is read only when
        // all of it was filled.
        unsafe {
            let filled = libc::proc_pidinfo(pid as c_int, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size);
            (filled == size).then(|| info.assume_init())
        }
    }

    fn process(pid: u32) -> Option<Process> {
        let mut usage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: the structure is the one that the version names.
        let usage = unsafe {
            let result = libc::proc_pid_rusage(pid as c_int, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast());
            (result == 0).then(|| usage.assume_init())?
        };
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer has the size it is told.
        let length = unsafe { libc::proc_pidpath(pid as c_int, path.as_mut_ptr().cast(), path.len() as u32) };
        path.truncate(length.max(0) as usize);
        Some(Process {
            pid,
            path: String::from_utf8_lossy(&path).into_owned(),
            memory: usage.ri_phys_footprint,
            seconds: (usage.ri_user_time + usage.ri_system_time) as f64 * *TICK,
            wakeups: Some(usage.ri_pkg_idle_wkups + usage.ri_interrupt_wkups),
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use std::collections::HashMap;

    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

    use super::{Process, descendants};

    pub struct System(sysinfo::System);

    impl System {
        pub fn new() -> Self {
            Self(sysinfo::System::new())
        }

        pub fn family(&mut self, root: u32) -> Vec<Process> {
            // The names and parents of all, the numbers only of the family.
            let names = ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet).without_tasks();
            self.0.refresh_processes_specifics(ProcessesToUpdate::All, true, names);
            let parent = |process: &sysinfo::Process| process.parent().map_or(0, Pid::as_u32);
            let parents: HashMap<u32, u32> =
                self.0.processes().iter().map(|(pid, process)| (pid.as_u32(), parent(process))).collect();
            let family: Vec<Pid> = descendants(root, &parents).into_iter().map(Pid::from_u32).collect();
            let numbers = ProcessRefreshKind::nothing().with_memory().with_cpu().without_tasks();
            self.0.refresh_processes_specifics(ProcessesToUpdate::Some(&family), true, numbers);
            family.iter().filter_map(|&pid| Some(process(pid, self.0.process(pid)?))).collect()
        }
    }

    #[cfg(target_os = "linux")]
    pub fn is_stopped(pid: u32) -> bool {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        // The name before it can hold anything, a bracket too.
        stat.rsplit(')').next().is_some_and(|rest| rest.trim_start().starts_with(['T', 't']))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn is_stopped(_: u32) -> bool {
        false
    }

    fn process(pid: Pid, found: &sysinfo::Process) -> Process {
        Process {
            pid: pid.as_u32(),
            path: found.exe().unwrap_or(found.name().as_ref()).to_string_lossy().into_owned(),
            memory: own_memory(pid.as_u32()).unwrap_or_else(|| found.memory()),
            seconds: found.accumulated_cpu_time() as f64 / 1000.0,
            wakeups: None,
        }
    }

    /// Without what it shares with others, as every process of a family would
    /// be counted with it.
    #[cfg(target_os = "linux")]
    fn own_memory(pid: u32) -> Option<u64> {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let kilobytes = |name: &str| -> Option<u64> {
            let line = status.lines().find_map(|line| line.strip_prefix(name))?;
            line.trim_start_matches(':').trim().trim_end_matches(" kB").parse().ok()
        };
        Some((kilobytes("RssAnon")? + kilobytes("RssShmem")? + kilobytes("VmSwap").unwrap_or(0)) << 10)
    }

    #[cfg(not(target_os = "linux"))]
    fn own_memory(_: u32) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_program_is_seen_with_its_children() {
        #[cfg(unix)]
        let mut child = Command::new("sleep").arg("20").spawn().unwrap();
        #[cfg(windows)]
        let mut child = Command::new("ping").args(["-n", "20", "127.0.0.1"]).spawn().unwrap();
        let name = if cfg!(windows) { "ping" } else { "sleep" };
        let mut sampler = Sampler::new(std::process::id(), vec![Group::new("pause", name)], None);
        let first = sampler.sample().unwrap();
        assert!(first.of(PROGRAM).memory_mb > 0.5, "{first:?}");
        assert_eq!(first.of(PROGRAM).cpu, 0.0);
        assert!(first.of("pause").processes >= 1, "{first:?}");

        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(400) {
            std::hint::black_box(0);
        }
        let second = sampler.sample().unwrap();
        assert!(second.of(PROGRAM).cpu > 30.0, "{second:?}");
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(Sampler::new(child.id(), Vec::new(), None).sample(), None);
    }

    #[test]
    fn a_circle_of_parents_ends() {
        let parents = HashMap::from([(5, 6), (6, 5), (7, 3), (3, 1)]);
        assert!(!is_descendant(9, 5, &parents));
        assert!(is_descendant(3, 7, &parents));
        assert!(!is_descendant(7, 3, &parents));
    }

    #[test]
    fn others_do_not_count_to_the_total() {
        let usage = |memory_mb| Usage { memory_mb, cpu: 1.0, processes: 1 };
        let usage = [(PROGRAM, 10.0), ("web", 5.0), (OTHERS, 100.0)].map(|(name, mb)| (name.to_owned(), usage(mb)));
        let sample = Sample { usage: usage.into(), ..Default::default() };
        assert_eq!(sample.total(), Usage { memory_mb: 15.0, cpu: 2.0, processes: 2 });
    }
}
