//! The line between the program and its guard, and what each system needs so
//! that one process can read the stacks of another.
//!
//! The program holds the writing end of a pipe: when it is gone, however that
//! came, the pipe ends. A byte in it means that a call in the page is open. On
//! macOS the calls go as Mach messages instead, as only these can carry the
//! right to read the program's memory.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
mod pipe;

#[cfg(target_os = "macos")]
pub use mac::{Caller, Ear, Target};
#[cfg(not(target_os = "macos"))]
pub use pipe::{Caller, Ear, Target};

use crate::page::Call;
use std::time::{Duration, Instant};

/// How long a program that dies waits for its guard to look at it.
const CRASH_PATIENCE: Duration = Duration::from_secs(15);
/// And one that lives on: somebody may sit before it.
const REPORT_PATIENCE: Duration = Duration::from_secs(5);

/// What the guard hears.
pub enum Heard {
    /// A call for a report, about a thread.
    Report(u32),
    Crash(Box<Target>),
    /// The program is there no more.
    Gone,
}

/// Works in a crash too: it takes no lock and no memory.
fn wait(call: &Call, number: u32, patience: Duration) -> bool {
    let start = Instant::now();
    while !call.is_answered(number) {
        if start.elapsed() > patience {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}
