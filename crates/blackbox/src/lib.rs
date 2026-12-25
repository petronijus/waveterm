//! A flight recorder for programs.
//!
//! A program that starts a [`Recorder`] gets a guard: its own executable a
//! second time, which looks at it from outside. When the program crashes,
//! panics, stops to answer or is killed, the guard writes a report with the
//! stacks of all threads, the last minutes of memory and processor use, and
//! what the program did before. The report is a file on this computer. With
//! consent it becomes an issue on GitHub, without anything private in it.
//!
//! ```no_run
//! fn main() -> anyhow::Result<()> {
//!     // The guard is this program too, so this comes first.
//!     blackbox::guard_if_asked();
//!     blackbox::Recorder::new("Tool", env!("CARGO_PKG_VERSION"), "/var/tmp/tool").start()?;
//!     blackbox::note("started");
//!     Ok(())
//! }
//! ```
//!
//! The command `blackbox run` does the same for a program in any language that
//! knows nothing about it.

#[cfg(target_os = "macos")]
mod apple;
pub mod foreign;
mod guard;
pub mod inbox;
pub mod issue;
mod line;
#[cfg(target_os = "macos")]
mod main_loop;
mod page;
mod recorder;
pub mod redact;
pub mod report;
pub mod stack;
mod symbols;
pub mod system;
pub mod system_report;
#[cfg(feature = "tracing")]
pub mod tracing;
pub mod vitals;

pub use guard::{Sending, When};
pub use page::{Gauge, GaugeKind};
pub use recorder::*;

/// Makes this process the guard, or the reader of a dump, when it was started
/// as one. Has to be the first thing in `main`: before windows, settings or
/// threads.
pub fn guard_if_asked() {
    let mut arguments = std::env::args_os().skip(1);
    let Some(first) = arguments.next() else { return };
    let ended = if first == guard::GUARD {
        arguments.next().map(|folder| guard::run(folder.as_ref()))
    } else if first == guard::READER {
        arguments.next().map(|request| guard::read(&request.to_string_lossy()))
    } else {
        return;
    };
    match ended {
        Some(Ok(())) => std::process::exit(0),
        Some(Err(error)) => eprintln!("blackbox: {error:#}"),
        None => eprintln!("blackbox: an argument is missing"),
    }
    std::process::exit(1);
}

/// Sorts by time, and is short enough to type.
pub fn new_id() -> String {
    use std::hash::{BuildHasher as _, RandomState};
    let time = jiff::Timestamp::now().strftime("%y%m%d-%H%M%S");
    format!("{time}-{:04x}", RandomState::new().hash_one(std::process::id()) & 0xffff)
}

#[cfg(unix)]
fn is_running(pid: u32) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid.cast_signed(), 0) == 0 }
}

#[cfg(windows)]
fn is_running(pid: u32) -> bool {
    let mut system = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true) > 0
}

/// The number that a dump has for the thread that calls it.
#[cfg(target_os = "linux")]
fn this_thread() -> u32 {
    // SAFETY: it only asks.
    unsafe { libc::gettid() }.cast_unsigned()
}

#[cfg(windows)]
fn this_thread() -> u32 {
    unsafe extern "system" {
        safe fn GetCurrentThreadId() -> u32;
    }
    GetCurrentThreadId()
}

/// On macOS the numbers in a dump are the guard's names for the threads.
#[cfg(target_os = "macos")]
fn this_thread() -> u32 {
    0
}

/// Windows would open a console for each command.
fn hide_window(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}
