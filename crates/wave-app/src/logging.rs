//! The log: `waveapp.log` in the data directory, where `wsh wavepath log` and
//! Wave's documentation look for it, with what `wavesrv` says in it. A panic is
//! written there too. Standard error has only what `RUST_LOG` asks for.
//!
//! The file is written directly, without a thread in between: that takes
//! microseconds, and nothing is lost when the app dies in the next moment.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use parking_lot::{Mutex, MutexGuard};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt};

use crate::package;

const FILE: &str = "waveapp.log";
/// Full logs go there as `waveapp.<n>.log`.
const OLDER: &str = "logs";
const LIMIT: u64 = 10 << 20;
const KEPT: usize = 5;
/// `wavesrv` logs through the app, and it says little.
const LEVELS: &str = "info,wavesrv=debug";

pub fn start(directory: &Path) {
    let output = fmt::layer().with_writer(io::stderr).with_filter(EnvFilter::from_default_env());
    let (log, problem) = match Log::open(directory) {
        Ok(log) => (Some(Shared(Arc::new(Mutex::new(log)))), None),
        Err(error) => (None, Some(error)),
    };
    let levels = std::env::var("RUST_LOG").ok().filter(|levels| !levels.is_empty());
    let levels = EnvFilter::try_new(levels.as_deref().unwrap_or(LEVELS)).unwrap_or_else(|_| EnvFilter::new(LEVELS));
    let file = log.map(|log| fmt::layer().with_ansi(false).with_timer(Clock).with_writer(log).with_filter(levels));
    // Its last lines are in a report too, where they stay on this computer.
    let trail = blackbox::tracing::Trail.with_filter(EnvFilter::new(LEVELS));
    tracing_subscriber::registry().with(file).with(output).with(trail).init();
    if let Some(error) = problem {
        tracing::warn!(%error, "there is no log file in {}", directory.display());
    }
    let others = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        others(panic);
    }));
    tracing::info!(kind = ?package::kind(), os = std::env::consts::OS, "{} {}", package::NAME, package::VERSION);
}

/// The local time, as Wave writes it.
struct Clock;

impl FormatTime for Clock {
    fn format_time(&self, line: &mut Writer<'_>) -> std::fmt::Result {
        write!(line, "{}", Timestamp::now().to_zoned_datetime(TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S%.3f"))
    }
}

fn report(panic: &PanicHookInfo) {
    let thread = std::thread::current();
    let backtrace = std::backtrace::Backtrace::force_capture();
    tracing::error!("thread '{}' {panic}\n{backtrace}", thread.name().unwrap_or("<unnamed>"));
}

struct Log {
    directory: PathBuf,
    file: File,
    size: u64,
}

impl Log {
    fn open(directory: &Path) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let file = append(&directory.join(FILE))?;
        let size = file.metadata()?.len();
        Ok(Self { directory: directory.to_path_buf(), file, size })
    }

    /// Without the new file the old one just goes on.
    fn rotate(&mut self) -> io::Result<()> {
        let older = self.directory.join(OLDER);
        fs::create_dir_all(&older)?;
        let mut numbers: Vec<u32> =
            fs::read_dir(&older)?.filter_map(|entry| entry.ok()?.file_name().to_str().and_then(number)).collect();
        numbers.sort_unstable();
        let next = numbers.last().map_or(1, |last| last + 1);
        let current = self.directory.join(FILE);
        fs::rename(&current, older.join(format!("waveapp.{next}.log")))?;
        self.file = append(&current)?;
        self.size = 0;
        numbers.push(next);
        for number in &numbers[..numbers.len().saturating_sub(KEPT)] {
            fs::remove_file(older.join(format!("waveapp.{number}.log")))?;
        }
        Ok(())
    }
}

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.size >= LIMIT {
            // It is tried again after as many bytes, not with every line.
            self.size = 0;
            let _ = self.rotate();
        }
        let written = self.file.write(bytes)?;
        self.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

fn append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    // Commands with their arguments are in there.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn number(name: &str) -> Option<u32> {
    name.strip_prefix("waveapp.")?.strip_suffix(".log")?.parse().ok()
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Log>>);

/// None when the lock is taken for long: a panic in the middle of a line must
/// not wait for itself.
struct Line<'a>(Option<MutexGuard<'a, Log>>);

const PATIENCE: Duration = Duration::from_millis(200);

impl<'a> MakeWriter<'a> for Shared {
    type Writer = Line<'a>;

    fn make_writer(&'a self) -> Line<'a> {
        Line(self.0.try_lock_for(PATIENCE))
    }
}

impl Write for Line<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.as_mut().map_or(Ok(bytes.len()), |log| log.write(bytes))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.as_mut().map_or(Ok(()), |log| log.flush())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use std::sync::Arc;

    use parking_lot::Mutex;
    use tracing_subscriber::prelude::*;

    use super::{Clock, FILE, KEPT, LIMIT, Log, OLDER, Shared, number, report};

    #[test]
    fn a_crash_leaves_its_place_and_backtrace() {
        let directory = tempfile::tempdir().unwrap();
        let log = Shared(Arc::new(Mutex::new(Log::open(directory.path()).unwrap())));
        let file = tracing_subscriber::fmt::layer().with_ansi(false).with_timer(Clock).with_writer(log);
        // For this thread only: other tests run beside it.
        tracing::subscriber::with_default(tracing_subscriber::registry().with(file), || {
            let others = Arc::new(std::panic::take_hook());
            let (this, theirs) = (std::thread::current().id(), others.clone());
            std::panic::set_hook(Box::new(move |panic| match std::thread::current().id() == this {
                true => report(panic),
                false => theirs(panic),
            }));
            assert!(std::panic::catch_unwind(|| panic!("a crash on purpose")).is_err());
            std::panic::set_hook(Box::new(move |panic| others(panic)));
        });
        let log = fs::read_to_string(directory.path().join(FILE)).unwrap();
        assert!(log.contains("ERROR") && log.contains("a crash on purpose"), "{log}");
        assert!(log.contains("logging.rs") && log.contains("a_crash_leaves_its_place_and_backtrace"), "{log}");
    }

    #[test]
    fn a_full_log_makes_room_and_the_oldest_goes() {
        let directory = tempfile::tempdir().unwrap();
        let older = directory.path().join(OLDER);
        fs::create_dir(&older).unwrap();
        for number in 3..3 + KEPT {
            fs::write(older.join(format!("waveapp.{number}.log")), "old").unwrap();
        }
        fs::write(older.join("notes.txt"), "not ours").unwrap();
        fs::write(directory.path().join(FILE), "before\n").unwrap();

        let mut log = Log::open(directory.path()).unwrap();
        log.write_all(b"still there\n").unwrap();
        log.size = LIMIT;
        log.write_all(b"after\n").unwrap();

        let read = |name: &str| fs::read_to_string(directory.path().join(name)).unwrap();
        assert_eq!(read(FILE), "after\n");
        assert_eq!(read(&format!("{OLDER}/waveapp.{}.log", 3 + KEPT)), "before\nstill there\n");
        let mut left: Vec<_> = fs::read_dir(&older)
            .unwrap()
            .filter_map(|entry| entry.unwrap().file_name().to_str().and_then(number))
            .collect();
        left.sort_unstable();
        assert_eq!(left, (4..4 + KEPT as u32).collect::<Vec<_>>());
        assert_eq!(read(&format!("{OLDER}/notes.txt")), "not ours");
    }
}
