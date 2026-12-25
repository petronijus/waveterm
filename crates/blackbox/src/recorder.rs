//! The program's side: what it starts, notes and measures. Before
//! [`Recorder::start`] and when that failed, everything here does nothing.

use std::fs::{self, File};
use std::io::{BufRead as _, BufReader};
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use jiff::Timestamp;
use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::guard::{self, News, SESSION, Sending, Session, Words};
use crate::inbox::{Inbox, read_json, write_json};
use crate::line::Caller;
use crate::page::{Gauge, GaugeKind, Page};
use crate::report::{Cause, Crumb, Kind, Program, Report, SCHEMA};
use crate::stack::Own;
use crate::vitals::{Group, Sample};
use crate::{foreign, stack, system};

const PANICS_A_MINUTE: usize = 5;
/// Of what a part of the program said last, for the trail.
const LINES_KEPT: usize = 100;
/// The last [`set_sending`], in the folder of the reports.
const SENDING: &str = "sending.json";

/// What to record, and what happens with a report.
pub struct Recorder {
    program: Program,
    folder: PathBuf,
    own: Vec<String>,
    groups: Vec<Group>,
    hang_after: Option<Duration>,
    memory_limit_mb: Option<f32>,
    sending: Option<Sending>,
    on_event: Option<Listener>,
}

type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// What became of a report while the program runs.
#[derive(Debug, Clone)]
pub enum Event {
    Reported(Box<Report>),
    Sent { id: String, url: String },
    Unsent { id: String, why: String },
}

struct Running {
    page: &'static Page,
    session: Mutex<Session>,
    folder: PathBuf,
    guard: u32,
    caller: Caller,
    /// One call at a time.
    calling: Mutex<Vec<Instant>>,
    state: Mutex<Map<String, Value>>,
    inbox: Inbox,
    listener: Option<Listener>,
}

static RUNNING: OnceLock<Running> = OnceLock::new();

impl Recorder {
    /// `folder` is where the reports are kept: a place of the program's own.
    pub fn new(name: &str, version: &str, folder: impl Into<PathBuf>) -> Self {
        Self {
            program: Program { name: name.into(), version: version.into(), ..Default::default() },
            folder: folder.into(),
            own: Vec::new(),
            groups: Vec::new(),
            hang_after: Some(Duration::from_secs(2)),
            memory_limit_mb: None,
            sending: None,
            on_event: None,
        }
    }

    /// The crates that are the program's own code. Without them it is what does
    /// not come from the toolchain or a package.
    pub fn own(mut self, crates: &[&str]) -> Self {
        self.own = crates.iter().map(|&name| name.to_owned()).collect();
        self
    }

    /// When the program was built: a fault in a version that was built before
    /// its issue was closed opens nothing again.
    pub fn built(mut self, at: Timestamp) -> Self {
        self.program.built = Some(at);
        self
    }

    /// Processes of the program that are measured on their own.
    pub fn group(mut self, name: &str, path: &str) -> Self {
        self.groups.push(Group::new(name, path));
        self
    }

    /// How long the main loop may take before it is a hang. The loop has to be
    /// watched, see [`watch_main_loop`].
    pub fn hang_after(mut self, limit: Option<Duration>) -> Self {
        self.hang_after = limit;
        self
    }

    pub fn memory_limit_mb(mut self, limit: Option<f32>) -> Self {
        self.memory_limit_mb = limit;
        self
    }

    /// What happens with a report. Without it that is what [`set_sending`] said
    /// in an earlier run, so that a crash right after the start is sent too.
    pub fn sending(mut self, sending: Sending) -> Self {
        self.sending = Some(sending);
        self
    }

    /// Hears of reports, those of an earlier run too, on a thread that is not
    /// the main one.
    pub fn on_event(mut self, listener: impl Fn(Event) + Send + Sync + 'static) -> Self {
        self.on_event = Some(Arc::new(listener));
        self
    }

    /// Starts the guard and catches crashes and panics from now on. Has to be
    /// called on the main thread, once.
    pub fn start(self) -> Result<()> {
        if RUNNING.get().is_some() {
            bail!("the recorder runs already");
        }
        let id = crate::new_id();
        let sessions = self.folder.join("sessions");
        let folder = sessions.join(format!("{id}-{}", std::process::id()));
        fs::create_dir_all(&folder).with_context(|| format!("cannot create {}", folder.display()))?;
        only_for_me(&self.folder)?;
        let page: &'static Page = Box::leak(Box::new(Page::create(&folder.join(guard::PAGE))?));
        page.set_main_thread(crate::this_thread());
        let session = Session {
            pid: std::process::id(),
            line: format!("dev.blackbox.{id}.{}", std::process::id()),
            program: self.program,
            started: Timestamp::now(),
            inbox: self.folder.clone(),
            own: Own(self.own),
            groups: self.groups,
            hang_after: self.hang_after.map(|limit| limit.as_secs_f64()),
            memory_limit_mb: self.memory_limit_mb,
            sending: self.sending.or_else(|| read_json(&self.folder.join(SENDING)).ok()).unwrap_or_default(),
        };
        write_json(&folder.join(SESSION), &session)?;

        let mut command = Command::new(std::env::current_exe()?);
        command.arg(guard::GUARD).arg(&folder).stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(File::create(self.folder.join("guard.log")).map_or_else(|_| Stdio::null(), Stdio::from));
        // Ctrl+C in a terminal is for the program, and its end is the guard's
        // most important moment.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        crate::hide_window(&mut command);
        let mut child = command.spawn().context("the guard does not start")?;
        let news = child.stdout.take().context("the guard is silent")?;
        let pipe = child.stdin.take().context("the guard is deaf")?;
        let guard = child.id();
        let caller = Caller::new(page, pipe, guard, &session.line)?;

        let inbox = Inbox::at(&self.folder);
        let (sending, reports, listener) = (session.sending.clone(), inbox.clone(), self.on_event.clone());
        std::thread::Builder::new().name("blackbox news".into()).spawn(move || {
            let tell = |news| hear(news, &reports, listener.as_ref());
            if let Err(error) = guard::tidy(&sessions, &reports, &sending, &tell) {
                eprintln!("blackbox: {error:#}");
            }
            BufReader::new(news)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str(&line).ok())
                .for_each(tell);
            // It ends after the program, or it broke.
            let _ = child.wait();
        })?;

        let running = Running {
            page,
            session: Mutex::new(session),
            folder,
            guard,
            caller,
            calling: Mutex::default(),
            state: Mutex::default(),
            inbox,
            listener: self.on_event,
        };
        if RUNNING.set(running).is_err() {
            bail!("the recorder runs already");
        }
        extern "C" fn ends() {
            goodbye();
        }
        // SAFETY: the function is there until the end.
        unsafe { at_exit(ends) };
        let others = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            others(panic);
            on_panic(panic);
        }));
        Ok(())
    }
}

fn hear(news: News, reports: &Inbox, listener: Option<&Listener>) {
    let Some(listener) = listener else { return };
    listener(match news {
        News::Report(id) => match reports.find(&id) {
            Ok(report) => Event::Reported(Box::new(report)),
            Err(error) => return eprintln!("blackbox: {error:#}"),
        },
        News::Sent { id, url } => Event::Sent { id, url },
        News::Unsent { id, why } => Event::Unsent { id, why },
    });
}

#[cfg(unix)]
use libc::atexit as at_exit;

#[cfg(windows)]
unsafe extern "C" {
    #[link_name = "atexit"]
    fn at_exit(callback: extern "C" fn()) -> i32;
}

/// Reports can hold private things.
#[cfg(unix)]
fn only_for_me(folder: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

/// A user's folders are their own there.
#[cfg(not(unix))]
fn only_for_me(_: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

fn on_panic(panic: &PanicHookInfo) {
    let thread = std::thread::current();
    let words = Words {
        reason: "panic".into(),
        message: panic.payload_as_str().unwrap_or("a value that is no text").into(),
        place: panic.location().map(|at| format!("{}:{}", at.file(), at.line())),
        is_main: thread.name() == Some("main"),
    };
    call(guard::PANIC, &words);
}

fn call(kind: u32, words: &Words) -> bool {
    let Some(running) = RUNNING.get() else { return false };
    let mut calls = running.calling.lock();
    calls.retain(|at| at.elapsed() < Duration::from_secs(60));
    // A program that panics all the time needs its time for itself.
    if calls.len() >= PANICS_A_MINUTE {
        return false;
    }
    calls.push(Instant::now());
    running.page.set_words(&serde_json::to_vec(words).unwrap_or_default());
    running.caller.report(kind)
}

pub(crate) fn page() -> Option<&'static Page> {
    RUNNING.get().map(|running| running.page)
}

fn crumb(text: &str, private: bool) {
    let Some(page) = page() else { return };
    let crumb = Crumb { at: Timestamp::now(), text: text.chars().take(2000).collect(), private };
    if let Ok(line) = serde_json::to_string(&crumb) {
        if private { page.log(&line) } else { page.note(&line) }
    }
}

/// Notes what the program does. It is a part of an issue, so it holds no names
/// of files, no addresses and nothing that somebody wrote.
pub fn note(text: &str) {
    crumb(text, false);
}

/// Notes something that stays on this computer, such as a line of the log.
pub fn note_private(text: &str) {
    crumb(text, true);
}

/// Keeps a fact about the program, such as a number of windows. It is a part of
/// an issue.
pub fn set(name: &str, value: impl Into<Value>) {
    let Some(running) = RUNNING.get() else { return };
    let value = value.into();
    let mut state = running.state.lock();
    if state.get(name) == Some(&value) {
        return;
    }
    state.insert(name.into(), value);
    running.page.set_state(&serde_json::to_vec(&*state).unwrap_or_default());
}

/// A number that is measured with memory and processor time.
pub fn gauge(name: &str, kind: GaugeKind) -> Gauge {
    page().map_or(Gauge::none(kind), |page| page.gauge(name, kind))
}

/// Reports something that the program noticed itself and should not have
/// happened. The program goes on.
pub fn error(reason: &str, message: &str) -> bool {
    call(guard::ERROR, &Words { reason: reason.into(), message: message.into(), ..Default::default() })
}

/// Reports what the user of the program saw, in the user's words, with
/// everything that is known at this moment. It is never sent by itself.
pub fn report_now(words: &str) -> bool {
    call(guard::ASKED, &Words { reason: words.into(), ..Default::default() })
}

/// Reports the end of a program that belongs to this one, from what it said
/// last. `how` it ended: a signal or a status. It takes as long as sending it
/// does, so it is not for the main thread.
pub fn part_failed(part: &str, version: &str, said: &str, how: &str) -> Result<()> {
    let Some(running) = RUNNING.get() else { return Ok(()) };
    let session = running.session.lock().clone();
    let mut report = failure(said, how, session.program);
    report.program.part = Some(part.into());
    report.program.version = version.into();
    report.uptime_seconds = Timestamp::now().duration_since(session.started).as_secs().max(0).cast_unsigned();
    report.vitals = vitals();
    report.state = running.state.lock().clone();
    report.trail = trail();
    let lines: Vec<&str> = said.lines().collect();
    let crumb = |line: &&str| Crumb { at: report.at, text: (*line).into(), private: true };
    report.trail.extend(lines[..lines.len().min(LINES_KEPT)].iter().map(crumb));
    let cause = &report.cause;
    let frames = report.blamed().map_or(&[][..], |thread| &thread.frames);
    report.fingerprint = stack::fingerprint(report.kind, Some(part), &cause.reason, &cause.message, frames);
    let report = running.inbox.add(report, None)?;
    let tell = |news| hear(news, &running.inbox, running.listener.as_ref());
    tell(News::Report(report.id.clone()));
    guard::deliver(&report, &session.sending, &running.inbox, &tell);
    Ok(())
}

/// A report about a program from its last words. The fingerprint is for the
/// caller, who knows more about it.
pub fn failure(said: &str, how: &str, program: Program) -> Report {
    let found = foreign::read(said);
    let is_killed = found.is_none() && ["SIGKILL", "SIGTERM"].iter().any(|signal| how.contains(signal));
    let mut cause = Cause { reason: how.into(), ..Default::default() };
    if is_killed {
        cause.message = "Something ended it from outside.".into();
    }
    let mut threads = Vec::new();
    if let Some(found) = found {
        cause = Cause {
            reason: found.reason,
            message: found.message,
            remarks: vec![format!("{} program; it ended with {how}.", found.language)],
            ..Default::default()
        };
        let blamed = crate::report::Thread { name: "main".into(), blamed: true, frames: found.frames };
        threads.push(blamed);
    }
    Report {
        schema: SCHEMA,
        id: crate::new_id(),
        kind: if is_killed { Kind::Killed } else { Kind::Crash },
        fingerprint: String::new(),
        at: Timestamp::now(),
        program,
        system: system::describe(),
        uptime_seconds: 0,
        cause,
        threads,
        vitals: Vec::new(),
        trail: Vec::new(),
        state: Map::new(),
        count: 1,
        delivery: Default::default(),
    }
}

/// Watches the main loop of a macOS app, from its main thread. It costs two
/// looks at the clock for each time the loop wakes. `after` hears at the end of
/// each turn how long that was: the place for what a program measures only
/// while it does something.
#[cfg(target_os = "macos")]
pub fn watch_main_loop(after: impl FnMut(Duration) + 'static) {
    crate::main_loop::watch(Box::new(after));
}

/// Watches a loop that runs what `post` gives it: every two seconds it gets
/// something to do and has to do it in time.
pub fn watch_loop(mut post: impl FnMut(Box<dyn FnOnce() + Send>) + Send + 'static) {
    let Some(page) = page() else { return };
    let watch = move || {
        loop {
            // The last one has to be done first.
            if page.turns().is_multiple_of(2) {
                page.turn(true);
                post(Box::new(move || page.turn(false)));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    };
    let _ = std::thread::Builder::new().name("blackbox loop".into()).spawn(watch);
}

/// Changes what happens with reports from now on.
pub fn set_sending(sending: Sending) -> Result<()> {
    let Some(running) = RUNNING.get() else { return Ok(()) };
    let mut session = running.session.lock();
    if session.sending == sending {
        return Ok(());
    }
    session.sending = sending;
    write_json(&session.inbox.join(SENDING), &session.sending)?;
    write_json(&running.folder.join(SESSION), &*session)
}

/// The last samples, a new one every ten seconds, oldest first.
pub fn vitals() -> Vec<Sample> {
    let lines = page().map(Page::vitals).unwrap_or_default();
    lines.iter().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// What happened, oldest first.
pub fn trail() -> Vec<Crumb> {
    page().map(|page| guard::crumbs(page, usize::MAX)).unwrap_or_default()
}

/// The facts that [`set`] keeps.
pub fn state() -> Map<String, Value> {
    RUNNING.get().map(|running| running.state.lock().clone()).unwrap_or_default()
}

/// The process of the guard, when there is one.
pub fn guard() -> Option<u32> {
    RUNNING.get().map(|running| running.guard)
}

/// The reports on this computer.
pub fn inbox() -> Option<Inbox> {
    RUNNING.get().map(|running| running.inbox.clone())
}

/// The program ends because it wants to. That is known when it returns from
/// `main` or calls `exit`; this is for one that ends in another way.
pub fn goodbye() {
    if let Some(page) = page() {
        page.say_goodbye();
    }
}
