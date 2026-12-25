//! A program that knows nothing about the recorder: what can be seen of it
//! from outside.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use blackbox::inbox::Inbox;
use blackbox::issue::{GitHub, duration};
use blackbox::redact::Redactor;
use blackbox::report::{Crumb, Kind, Program, Report};
use blackbox::vitals::{Sample, Sampler};
use blackbox::{When, stack, system_report};
use parking_lot::Mutex;
use serde::Deserialize;

/// What it said last. A traceback fits, a log does not matter.
const REMEMBERED: usize = 256 << 10;
const LINES_TOLD: usize = 60;
const SAMPLES: usize = 30;

#[derive(clap::Args)]
pub struct Arguments {
    /// The name of the program, instead of the command's
    #[arg(long)]
    name: Option<String>,
    /// Its version, instead of what git says about this folder
    #[arg(long)]
    app_version: Option<String>,
    /// Where issues go: owner/name
    #[arg(long)]
    repo: Option<String>,
    /// When a crash becomes an issue: ask, always or never
    #[arg(long, value_parser = when)]
    when: Option<When>,
    /// The program and its arguments
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

fn when(text: &str) -> Result<When, String> {
    match text {
        "ask" => Ok(When::Ask),
        "always" => Ok(When::Always),
        "never" => Ok(When::Never),
        _ => Err("it is ask, always or never".into()),
    }
}

/// `blackbox.toml`
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Project {
    name: Option<String>,
    version: Option<String>,
    repo: Option<String>,
    when: Option<When>,
}

impl Project {
    fn find() -> Result<Self> {
        let here = std::env::current_dir()?;
        let Some(file) = here.ancestors().map(|folder| folder.join("blackbox.toml")).find(|file| file.is_file()) else {
            return Ok(Self::default());
        };
        toml::from_str(&std::fs::read_to_string(&file)?).with_context(|| format!("in {}", file.display()))
    }
}

pub fn run(arguments: Arguments, folder: Option<PathBuf>) -> Result<ExitCode> {
    let project = Project::find()?;
    let sending = super::sending(arguments.repo.or(project.repo), arguments.when.or(project.when))?;
    let command = &arguments.command[0];
    let basename = Path::new(command).file_stem().map(|name| name.to_string_lossy().into_owned());
    let name = arguments.name.or(project.name).or(basename).unwrap_or_else(|| command.clone());
    let version = arguments.app_version.or(project.version).or_else(git_version).unwrap_or_default();
    let folder = match folder {
        Some(folder) => folder,
        None => super::home()?.join(name.replace(['/', '\\', ':'], "-")),
    };

    let mut child = Command::new(command)
        .args(&arguments.command[1..])
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot run {command}"))?;
    let started = Instant::now();
    pass_signals(&child);
    let said = listen(&mut child)?;
    let samples: Arc<Mutex<Vec<Sample>>> = Arc::default();
    let (done, is_done) = channel::<()>();
    let (pid, shared) = (child.id(), samples.clone());
    let measuring = std::thread::spawn(move || {
        let mut sampler = Sampler::new(pid, Vec::new(), None);
        let mut pause = Duration::from_secs(1);
        while is_done.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
            // One that has just ended has nothing left to measure.
            let Some(sample) = sampler.sample().filter(|sample| sample.total().memory_mb > 0.0) else { break };
            let mut samples = shared.lock();
            samples.push(sample);
            if samples.len() > SAMPLES {
                samples.remove(0);
            }
            pause = Duration::from_secs(10);
        }
    });
    let status = child.wait()?;
    drop(done);
    let _ = measuring.join();
    let said = said.finish();

    let program = Program { name, version, ..Default::default() };
    if let Some(mut report) = judge(status, &said, pid, program) {
        report.uptime_seconds = started.elapsed().as_secs();
        report.vitals = std::mem::take(&mut samples.lock());
        let lines: Vec<&str> = said.lines().collect();
        let crumb = |line: &&str| Crumb { at: report.at, text: (*line).into(), private: true };
        report.trail = lines[lines.len().saturating_sub(LINES_TOLD)..].iter().map(crumb).collect();
        let frames = report.blamed().map_or(&[][..], |thread| &thread.frames);
        let cause = &report.cause;
        report.fingerprint = stack::fingerprint(report.kind, None, &cause.reason, &cause.message, frames);
        tell(report, &Inbox::at(folder), &sending)?;
    }
    Ok(code(status))
}

fn tell(report: Report, inbox: &Inbox, sending: &blackbox::Sending) -> Result<()> {
    let report = inbox.add(report, None)?;
    eprintln!("blackbox: {} after {}", report.title(), duration(report.uptime_seconds as f64));
    match &sending.repo {
        Some(repo) if sending.when == When::Always && report.kind.is_fault() && report.is_news() => {
            let sent = GitHub::new(repo).and_then(|github| github.tell(inbox, &report, &Redactor::new()));
            match sent {
                Ok(outcome) => eprintln!("blackbox: {}", super::told(&outcome)),
                Err(error) => eprintln!("blackbox: not sent: {error:#}"),
            }
        }
        repo => {
            let repo = repo.as_deref().unwrap_or("owner/name");
            eprintln!(
                "blackbox: see it with `blackbox show {0}`, send it with `blackbox send {0} --repo {repo}`",
                report.id
            );
        }
    }
    Ok(())
}

/// Whether the end was a fault. A status alone is not one: many programs say
/// something with it.
fn judge(status: ExitStatus, said: &str, pid: u32, program: Program) -> Option<Report> {
    if status.success() {
        return None;
    }
    let (how, is_crash) = ended(status)?;
    let mut report = blackbox::failure(said, &how, program);
    if report.kind == Kind::Killed || !report.threads.is_empty() {
        return Some(report);
    }
    if !is_crash {
        return None;
    }
    eprintln!("blackbox: it crashed with {how}; looking for what the system says about it");
    if let Some(found) = system_report::find(pid) {
        report.cause.reason = found.reason;
        report.threads = found.threads;
    }
    Some(report)
}

/// How it ended, and whether the system stopped it for a fault. Nothing when
/// somebody ended it.
#[cfg(unix)]
fn ended(status: ExitStatus) -> Option<(String, bool)> {
    use std::os::unix::process::ExitStatusExt as _;
    let Some(signal) = status.signal() else {
        return Some((format!("status {}", status.code().unwrap_or_default()), false));
    };
    let name = match signal {
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGBUS => "SIGBUS",
        libc::SIGABRT => "SIGABRT",
        libc::SIGILL => "SIGILL",
        libc::SIGFPE => "SIGFPE",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGSYS => "SIGSYS",
        libc::SIGKILL => return Some(("SIGKILL".into(), false)),
        _ => return None,
    };
    Some((name.into(), true))
}

#[cfg(windows)]
fn ended(status: ExitStatus) -> Option<(String, bool)> {
    let code = status.code()?.cast_unsigned();
    // Ctrl+C is one of these too.
    const CONTROL_C: u32 = 0xC000_013A;
    match code {
        CONTROL_C => None,
        0xC000_0000.. => Some((format!("status {code:#010x}"), true)),
        _ => Some((format!("status {code}"), false)),
    }
}

/// The same status as the program's, as a shell would tell it.
fn code(status: ExitStatus) -> ExitCode {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(windows)]
    let signal: Option<i32> = None;
    let code = signal.map_or_else(|| status.code().unwrap_or(1), |signal| 128 + signal);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Keys such as Ctrl+C reach the program by themselves, and what it does then
/// is its own matter. A signal to this process is for the program.
#[cfg(unix)]
fn pass_signals(child: &Child) {
    use std::sync::atomic::{AtomicI32, Ordering};
    static CHILD: AtomicI32 = AtomicI32::new(0);
    extern "C" fn pass(signal: libc::c_int) {
        // SAFETY: a signal handler may send a signal.
        unsafe { libc::kill(CHILD.load(Ordering::Relaxed), signal) };
    }
    CHILD.store(child.id().cast_signed(), Ordering::Relaxed);
    // SAFETY: the handler only does what a signal handler may.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, pass as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, pass as *const () as libc::sighandler_t);
    }
}

#[cfg(windows)]
fn pass_signals(_: &Child) {}

struct Said {
    text: Arc<Mutex<Vec<u8>>>,
    thread: std::thread::JoinHandle<()>,
}

impl Said {
    fn finish(self) -> String {
        // Something that it started may still hold its standard error.
        let start = Instant::now();
        while !self.thread.is_finished() && start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        String::from_utf8_lossy(&self.text.lock()).into_owned()
    }
}

/// Passes on what the program says, and remembers the end of it.
fn listen(child: &mut Child) -> Result<Said> {
    let mut from = child.stderr.take().context("it has no standard error")?;
    let text: Arc<Mutex<Vec<u8>>> = Arc::default();
    let shared = text.clone();
    let thread = std::thread::spawn(move || {
        let mut bytes = [0; 8192];
        while let Ok(count @ 1..) = from.read(&mut bytes) {
            let mut out = std::io::stderr().lock();
            let _ = out.write_all(&bytes[..count]).and_then(|()| out.flush());
            let mut text = shared.lock();
            text.extend_from_slice(&bytes[..count]);
            if text.len() > 2 * REMEMBERED {
                let old = text.len() - REMEMBERED;
                text.drain(..old);
            }
        }
    });
    Ok(Said { text, thread })
}

fn git_version() -> Option<String> {
    let mut command = Command::new("git");
    command.args(["describe", "--always", "--dirty", "--tags"]).stdin(Stdio::null()).stderr(Stdio::null());
    let output = command.output().ok().filter(|output| output.status.success())?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()).filter(|version| !version.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_file_knows_its_words() {
        let project: Project = toml::from_str("name = 'Tool'\nrepo = 'a/b'\nwhen = 'always'").unwrap();
        assert_eq!((project.repo.as_deref(), project.when), (Some("a/b"), Some(When::Always)));
        assert!(toml::from_str::<Project>("repro = 'a/b'").is_err());
    }
}
