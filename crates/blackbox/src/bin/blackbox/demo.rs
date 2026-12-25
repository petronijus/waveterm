//! Faults on purpose. They show that reports work on this computer, and the
//! tests use them.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use anyhow::Result;
use blackbox::{GaugeKind, Recorder};

/// A hang of two seconds is one here. Until it is seen, the question whether the
/// loop still answers takes two more, and the guard looks once a second.
const LONG_MS: u64 = 6500;

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum How {
    /// Writes where it must not
    Crash,
    Abort,
    /// Another program aborts it
    #[cfg(unix)]
    Aborted,
    /// Calls itself until the stack is full
    Overflow,
    /// A thread panics, the program goes on
    Panic,
    /// The main thread panics
    PanicMain,
    /// The main loop waits for long
    Hang,
    /// The main loop works for long
    Spin,
    /// Reports an error and goes on
    Error,
    /// Is killed
    Kill,
    /// Ends as it should
    Exit,
}

pub fn run(how: How, folder: PathBuf) -> Result<()> {
    Recorder::new("Demo", env!("CARGO_PKG_VERSION"), folder)
        .on_event(|event| println!("{event:?}"))
        .sending(super::sending(std::env::var("BLACKBOX_DEMO_REPO").ok(), Some(blackbox::When::Always))?)
        .built(jiff::Timestamp::now())
        .start()?;
    blackbox::note(&format!("a demo of {how:?}"));
    blackbox::note_private("a line of the log");
    blackbox::set("windows", 2);
    blackbox::gauge("demos", GaugeKind::Level).put(1.0);
    let (post, posted) = channel::<Box<dyn FnOnce() + Send>>();
    let to_loop = post.clone();
    blackbox::watch_loop(move |work| drop(to_loop.send(work)));
    // The guard needs a moment to get up.
    std::thread::sleep(Duration::from_millis(300));
    match how {
        How::Crash => drop(std::thread::Builder::new().name("worker".into()).spawn(|| load(3))?.join()),
        How::Abort => std::process::abort(),
        #[cfg(unix)]
        How::Aborted => {
            let kill = format!("kill -ABRT {}", std::process::id());
            std::process::Command::new("sh").args(["-c", &kill]).status()?;
            std::thread::sleep(Duration::from_secs(20));
        }
        How::Overflow => println!("{}", deeper(0)),
        How::Panic => {
            drop(std::thread::Builder::new().name("worker".into()).spawn(|| unlucky(7))?.join());
            std::thread::sleep(Duration::from_secs(8));
        }
        How::PanicMain => unlucky(7),
        How::Hang => drop(post.send(Box::new(waits))),
        How::Spin => drop(post.send(Box::new(works))),
        How::Error => {
            blackbox::error("the store", "no room for \"a name\"");
        }
        #[cfg(unix)]
        // SAFETY: that is what it is for.
        How::Kill => unsafe {
            libc::raise(libc::SIGKILL);
        },
        #[cfg(windows)]
        How::Kill => {
            drop(std::process::Command::new("taskkill").args(["/f", "/pid", &std::process::id().to_string()]).status())
        }
        How::Exit => (),
    }
    if matches!(how, How::Hang | How::Spin) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(LONG_MS + 2000) {
            if let Ok(work) = posted.recv_timeout(Duration::from_secs(1)) {
                work();
            }
        }
    }
    Ok(())
}

#[inline(never)]
fn load(depth: u32) {
    if depth == 0 {
        broken()
    } else {
        load(depth - 1)
    }
    std::hint::black_box(depth);
}

#[inline(never)]
fn broken() {
    // SAFETY: it is not; that is what it is for.
    unsafe { std::ptr::null_mut::<u32>().add(4).write_volatile(1) }
}

#[inline(never)]
fn deeper(depth: u64) -> u64 {
    std::hint::black_box([depth; 64]);
    if depth == u64::MAX { depth } else { deeper(depth + 1) + 1 }
}

#[inline(never)]
fn unlucky(number: u32) {
    let numbers = [1, 2, 3];
    println!("{}", numbers[std::hint::black_box(number as usize)]);
}

#[inline(never)]
fn waits() {
    std::thread::sleep(Duration::from_millis(LONG_MS));
    std::hint::black_box(1);
}

#[inline(never)]
fn works() {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(LONG_MS) {
        std::hint::black_box((0..1000).map(|number| f64::from(number).sqrt()).sum::<f64>());
    }
}
