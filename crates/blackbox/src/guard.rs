//! The guard: the program's own executable, started a second time, that looks
//! at the first from outside. What it takes for a report is still there when
//! the program is broken or gone.

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::inbox::{Inbox, read_json, write_json};
use crate::issue::GitHub;
use crate::line::{Ear, Heard, Target};
use crate::page::{GaugeKind, Page};
use crate::redact::Redactor;
use crate::report::{Cause, Crumb, Delivery, Kind, Program, Report, SCHEMA};
use crate::stack::{self, Blamed, Dump, Own};
use crate::vitals::{Group, PROGRAM, Sample, Sampler};

pub(crate) const GUARD: &str = "--blackbox-guard";
pub(crate) const READER: &str = "--blackbox-read";
pub(crate) const PAGE: &str = "page";
pub(crate) const SESSION: &str = "session.json";
const PENDING: &str = "pending";
/// Its guard holds it as long as it lives.
const LOCK: &str = "guard";

const TICK: Duration = Duration::from_secs(1);
const SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// The last ones that a report has: five minutes.
const SAMPLES_TOLD: usize = 30;
const CRUMBS_TOLD: usize = 200;
/// Reading a large program's debug information takes some seconds.
const READING: Duration = Duration::from_secs(120);
/// A panic that ends the program belongs to its end.
const AFTER_PANIC: Duration = Duration::from_secs(5);
/// A hang is reported by then, whether it ends or not.
const LONGEST_HANG: f64 = 60.0;
const BUSY_CPU: f32 = 90.0;
const BUSY_SAMPLES: usize = 30;
const MB: f64 = 1024.0 * 1024.0;

/// When a report goes to GitHub.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum When {
    /// Only when somebody has read it and says so.
    #[default]
    Ask,
    /// A fault goes at once.
    Always,
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sending {
    /// `owner/name`
    pub repo: Option<String>,
    pub when: When,
}

/// What the guard has to know about the program.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub pid: u32,
    pub line: String,
    pub program: Program,
    pub started: Timestamp,
    /// The folder of the reports.
    pub inbox: PathBuf,
    pub own: Own,
    pub groups: Vec<Group>,
    pub hang_after: Option<f64>,
    pub memory_limit_mb: Option<f32>,
    pub sending: Sending,
}

/// What a program says about its panic or error.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Words {
    pub reason: String,
    pub message: String,
    pub place: Option<String>,
    pub is_main: bool,
}

/// What the guard tells the program, a line of JSON for each.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum News {
    /// A report is new or was counted: its id.
    Report(String),
    /// It is an issue now, at this address.
    Sent { id: String, url: String },
    /// It could not be sent.
    Unsent { id: String, why: String },
}

/// A dump that still has to be read. It is on the disk until then, so that
/// nothing is lost when the guard has to stop.
#[derive(Debug, Serialize, Deserialize)]
struct Pending {
    report: Report,
    dumps: Vec<PathBuf>,
    blamed: Blamed,
    main_thread: u32,
}

struct Guard {
    folder: PathBuf,
    session: Session,
    page: &'static Page,
    ear: Ear,
    inbox: Inbox,
    samples: Vec<Sample>,
    counts: Vec<(String, f64)>,
    counted: Instant,
    /// Tells pending dumps apart.
    number: u32,
}

pub fn run(folder: &Path) -> Result<()> {
    let lock = File::create(folder.join(LOCK))?;
    lock.lock()?;
    let session: Session = read_json(&folder.join(SESSION))?;
    let page: &'static Page = Box::leak(Box::new(Page::open(&folder.join(PAGE))?));
    let ear = Ear::new(&session.line, page, session.pid)?;
    let inbox = Inbox::at(&session.inbox);
    let mut guard = Guard {
        folder: folder.to_owned(),
        session,
        page,
        ear,
        inbox,
        samples: Vec::new(),
        counts: Vec::new(),
        counted: Instant::now(),
        number: 0,
    };
    guard.watch()?;
    fs::remove_dir_all(folder).with_context(|| format!("cannot remove {}", folder.display()))
}

/// The main loop as seen from outside: how long the same turn lasts.
#[derive(Default)]
struct Turn {
    number: u64,
    seconds: f64,
}

impl Turn {
    /// Tells how long the last turn took when it is over.
    fn look(&mut self, turns: u64, passed: Duration) -> Option<f64> {
        let is_working = turns % 2 == 1;
        if is_working && turns == self.number {
            // A computer that slept makes the time jump, and that is no hang.
            self.seconds += passed.as_secs_f64().min(TICK.as_secs_f64() * 1.5);
            return None;
        }
        self.number = turns;
        Some(std::mem::take(&mut self.seconds)).filter(|&seconds| seconds > 0.0)
    }
}

impl Guard {
    /// After a crash that a program can outlive: gives it a second to end by
    /// itself, and then ends it.
    fn see_it_end(&mut self) -> bool {
        let is_gone = |heard| matches!(heard, Some(Heard::Gone));
        if is_gone(self.ear.next(Duration::from_secs(1))) {
            return true;
        }
        #[cfg(unix)]
        // SAFETY: the program is the one that started this guard, and its end
        // of the line is open.
        unsafe {
            libc::kill(self.session.pid.cast_signed(), libc::SIGABRT)
        };
        is_gone(self.ear.next(Duration::from_secs(5)))
    }

    fn watch(&mut self) -> Result<()> {
        let mut sampler = Sampler::new(self.session.pid, self.session.groups.clone(), Some(std::process::id()));
        let mut next_sample = Instant::now() + Duration::from_secs(2);
        let mut looked = Instant::now();
        let mut turn = Turn::default();
        let mut hang: Vec<PathBuf> = Vec::new();
        let mut panic: Option<(Instant, Words, PathBuf, u32)> = None;
        let mut busy = 0;
        let mut memory_limit = self.session.memory_limit_mb;
        loop {
            // Without a main loop to look at there is nothing to do in between.
            let is_watching = self.session.hang_after.is_some() && self.page.turns() > 0;
            let until_sample = next_sample.saturating_duration_since(Instant::now());
            let patience = if is_watching || panic.is_some() { TICK.min(until_sample) } else { until_sample };
            match self.ear.next(patience) {
                Some(Heard::Crash(target)) => {
                    let may_survive = target.may_survive();
                    let dump = self.dump(*target);
                    if let Some((number, ..)) = self.page.crash_call().pending() {
                        self.page.crash_call().answer(number);
                    }
                    let is_gone = may_survive && self.see_it_end();
                    // An abort is often the end of a panic, and that says why.
                    let (cause, dump) = match (panic.take(), dump) {
                        (Some((at, words, shot, thread)), dump) if at.elapsed() < AFTER_PANIC => {
                            if let Ok(dump) = dump {
                                let _ = fs::remove_file(dump);
                            }
                            (words.into(), Ok((shot, Blamed::Thread(thread))))
                        }
                        (_, dump) => (Cause::default(), dump.map(|dump| (dump, Blamed::Crashed))),
                    };
                    self.file(Kind::Crash, cause, dump)?;
                    // Its end is told already.
                    while !is_gone && !matches!(self.ear.next(Duration::from_secs(60)), Some(Heard::Gone) | None) {}
                    return Ok(());
                }
                Some(Heard::Report(thread)) => {
                    let Some((number, kind, _)) = self.page.report_call().pending() else { continue };
                    let words = self.page.words().and_then(|words| serde_json::from_slice(&words).ok());
                    let words: Words = words.unwrap_or_default();
                    let dump = self.dump(self.ear.target());
                    self.page.report_call().answer(number);
                    if let Some((_, words, shot, thread)) = panic.take() {
                        self.file(Kind::Panic, words.into(), Ok((shot, Blamed::Thread(thread))))?;
                    }
                    match dump {
                        Ok(dump) if kind == PANIC => panic = Some((Instant::now(), words, dump, thread)),
                        dump => {
                            let kind = match kind {
                                PANIC => Kind::Panic,
                                ASKED => Kind::Asked,
                                _ => Kind::Error,
                            };
                            // Who asked says nothing about what somebody saw.
                            let blamed = if kind == Kind::Asked { Blamed::Main } else { Blamed::Thread(thread) };
                            self.file(kind, words.into(), dump.map(|dump| (dump, blamed)))?;
                        }
                    }
                }
                Some(Heard::Gone) => {
                    let said_goodbye = self.page.said_goodbye();
                    if let Some((_, words, shot, thread)) = panic.take() {
                        // The end of the main thread is the end of the program.
                        let kind = if words.is_main || !said_goodbye { Kind::Crash } else { Kind::Panic };
                        return self.file(kind, words.into(), Ok((shot, Blamed::Thread(thread))));
                    }
                    if !hang.is_empty() {
                        let remark = "It was ended while it did not answer.";
                        return self.hung(turn.seconds, hang, Some(remark));
                    }
                    if !said_goodbye {
                        let reason = "The program was gone without a word: something ended it from outside.";
                        let cause = Cause { reason: reason.into(), ..Default::default() };
                        self.file(Kind::Killed, cause, Err(anyhow::Error::msg("")))?;
                    }
                    return Ok(());
                }
                None => (),
            }

            if panic.as_ref().is_some_and(|(at, ..)| at.elapsed() >= AFTER_PANIC)
                && let Some((_, words, shot, thread)) = panic.take()
            {
                self.file(Kind::Panic, words.into(), Ok((shot, Blamed::Thread(thread))))?;
            }

            if let Some(limit) = self.session.hang_after.filter(|_| is_watching) {
                let over = turn.look(self.page.turns(), looked.elapsed());
                // Who holds it, such as a debugger, makes it hang.
                if turn.seconds >= limit && hang.len() < 2 && !crate::vitals::is_stopped(self.session.pid) {
                    match self.dump(self.ear.target()) {
                        Ok(dump) => hang.push(dump),
                        Err(error) => eprintln!("a hang cannot be looked at: {error:#}"),
                    }
                }
                if let Some(seconds) = over.filter(|_| !hang.is_empty()) {
                    self.hung(seconds, std::mem::take(&mut hang), None)?;
                } else if turn.seconds >= LONGEST_HANG && !hang.is_empty() {
                    let remark = "It still did not answer when this was written.";
                    self.hung(turn.seconds, std::mem::take(&mut hang), Some(remark))?;
                    // The rest of this turn is the same hang.
                    turn.seconds = f64::NEG_INFINITY;
                }
            }
            looked = Instant::now();

            if Instant::now() < next_sample {
                continue;
            }
            next_sample = Instant::now() + SAMPLE_EVERY;
            let Some(mut sample) = sampler.sample() else { continue };
            self.measure(&mut sample);
            if let Ok(line) = serde_json::to_string(&sample) {
                self.page.add_vitals(&line);
            }
            let memory = sample.total().memory_mb;
            busy = if sample.of(PROGRAM).cpu >= BUSY_CPU { busy + 1 } else { 0 };
            self.samples.push(sample);
            if self.samples.len() > SAMPLES_TOLD {
                self.samples.remove(0);
            }
            if busy == BUSY_SAMPLES {
                let cause = Cause {
                    reason: format!("More than {BUSY_CPU:.0} % of a processor for five minutes"),
                    seconds: Some(SAMPLE_EVERY.as_secs_f64() * BUSY_SAMPLES as f64),
                    ..Default::default()
                };
                let blamed = if self.page.turns() % 2 == 1 { Blamed::Main } else { Blamed::Busy };
                let dump = self.dump(self.ear.target()).map(|dump| (dump, blamed));
                self.file(Kind::Busy, cause, dump)?;
            }
            if let Some(limit) = memory_limit.filter(|&limit| memory > limit) {
                let reason = format!("More than {limit:.0} MB of memory");
                let cause = Cause { reason, message: format!("It has {memory:.0} MB."), ..Default::default() };
                self.file(Kind::Memory, cause, Err(anyhow::Error::msg("")))?;
                // The next one only when it is much worse.
                memory_limit = Some(memory.max(limit) * 2.0);
            }
        }
    }

    /// Adds what the program measured itself.
    fn measure(&mut self, sample: &mut Sample) {
        let passed = self.counted.elapsed().as_secs_f64().max(0.001);
        self.counted = Instant::now();
        for (name, kind, value) in self.page.read_gauges() {
            let value = if kind == GaugeKind::Count {
                let before = self.counts.iter_mut().find(|(known, _)| *known == name);
                let before = match before {
                    Some((_, before)) => std::mem::replace(before, value),
                    None => {
                        self.counts.push((name.clone(), value));
                        0.0
                    }
                };
                (value - before) / passed
            } else {
                value
            };
            sample.gauges.insert(name, value);
        }
    }

    fn dump(&mut self, target: Target) -> Result<PathBuf> {
        self.number += 1;
        let path = self.folder.join(format!("{}.dmp", self.number));
        let start = Instant::now();
        target.dump(self.page.main_thread(), &path)?;
        let size = fs::metadata(&path)?.len() as f64 / MB;
        eprintln!("a dump of {size:.1} MB took {:.0} ms", start.elapsed().as_secs_f64() * 1000.0);
        Ok(path)
    }

    fn hung(&mut self, seconds: f64, dumps: Vec<PathBuf>, remark: Option<&str>) -> Result<()> {
        let cause = Cause {
            reason: "The main loop did not answer".into(),
            seconds: Some(seconds),
            remarks: remark.into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        self.store(Kind::Hang, cause, dumps, Blamed::Main)
    }

    fn file(&mut self, kind: Kind, mut cause: Cause, dump: Result<(PathBuf, Blamed)>) -> Result<()> {
        match dump {
            Ok((dump, blamed)) => self.store(kind, cause, vec![dump], blamed),
            Err(error) => {
                let why = format!("{error:#}");
                if !why.is_empty() {
                    cause.remarks.push(format!("Its stacks could not be read: {why}"));
                }
                self.store(kind, cause, Vec::new(), Blamed::Main)
            }
        }
    }

    fn store(&mut self, kind: Kind, cause: Cause, dumps: Vec<PathBuf>, blamed: Blamed) -> Result<()> {
        let mut report = described(kind, cause, &self.session, self.page);
        report.vitals.clone_from(&self.samples);
        self.number += 1;
        let path = self.folder.join(format!("{PENDING}.{}.json", self.number));
        let pending = Pending { report, dumps, blamed, main_thread: self.page.main_thread() };
        write_json(&path, &pending)?;
        // The program may have changed its mind about sending.
        let session: Session = read_json(&self.folder.join(SESSION))?;
        finish(&path, &session, &self.inbox, &tell)
    }
}

/// What happened, oldest first: at most this many of what the program told, and
/// of its log.
pub(crate) fn crumbs(page: &Page, most: usize) -> Vec<Crumb> {
    let parts = [page.trail(), page.log_lines()];
    let last = parts.iter().flat_map(|lines| &lines[lines.len().saturating_sub(most)..]);
    let mut crumbs: Vec<Crumb> = last.filter_map(|line| serde_json::from_str(line).ok()).collect();
    crumbs.sort_by_key(|crumb| crumb.at);
    crumbs
}

/// All that is known without a look at the memory.
fn described(kind: Kind, cause: Cause, session: &Session, page: &Page) -> Report {
    let now = Timestamp::now();
    Report {
        schema: SCHEMA,
        id: crate::new_id(),
        kind,
        fingerprint: String::new(),
        at: now,
        program: session.program.clone(),
        system: crate::system::describe(),
        uptime_seconds: now.duration_since(session.started).as_secs().max(0).cast_unsigned(),
        cause,
        threads: Vec::new(),
        vitals: Vec::new(),
        trail: crumbs(page, CRUMBS_TOLD),
        state: page.state().and_then(|state| serde_json::from_slice(&state).ok()).unwrap_or_default(),
        count: 1,
        delivery: Default::default(),
    }
}

/// The kinds of calls for a report.
pub(crate) const PANIC: u32 = 1;
pub(crate) const ERROR: u32 = 2;
pub(crate) const ASKED: u32 = 3;

impl From<Words> for Cause {
    fn from(words: Words) -> Self {
        Self { reason: words.reason, message: words.message, place: words.place, ..Default::default() }
    }
}

/// Reads the dumps of a pending report, stores it and sends it.
fn finish(path: &Path, session: &Session, inbox: &Inbox, tell: &dyn Fn(News)) -> Result<()> {
    let Pending { mut report, dumps, blamed, main_thread } = read_json(path)?;
    let mut read: Vec<Dump> = Vec::new();
    for dump in &dumps {
        let start = Instant::now();
        let (own, symbols) = (session.own.clone(), inbox.symbols());
        match ask_reader(&Reading { dump: dump.clone(), blamed, main_thread, own, symbols }) {
            Ok(dump) => read.push(dump),
            Err(error) => report.cause.remarks.push(format!("Its stacks could not be read: {error:#}")),
        }
        eprintln!("reading a dump took {:.1} s", start.elapsed().as_secs_f64());
    }
    take_stacks(&mut report, read);
    let dump = dumps.last().filter(|dump| dump.exists());
    let report = inbox.add(report, dump.map(PathBuf::as_path))?;
    for dump in dumps {
        let _ = fs::remove_file(dump);
    }
    fs::remove_file(path)?;
    tell(News::Report(report.id.clone()));
    deliver(&report, &session.sending, inbox, tell);
    Ok(())
}

/// Puts what the dumps say into the report. A hang has two of them.
fn take_stacks(report: &mut Report, read: Vec<Dump>) {
    let mut cause: Vec<crate::report::Frame> = Vec::new();
    let mut read = read.into_iter();
    let (first, second) = (read.next(), read.next());
    if let Some(mut dump) = first {
        if report.cause.reason.is_empty() {
            report.cause.reason = dump.reason;
        }
        if let Some(thread) = dump.threads.iter_mut().find(|thread| thread.blamed) {
            stack::trim_panic(&mut thread.frames);
            cause.clone_from(&thread.frames);
        }
        report.threads = dump.threads;
    }
    if let Some(dump) = second
        && let Some(position) = dump.threads.iter().position(|thread| thread.blamed)
    {
        let later = &dump.threads[position];
        let shared = stack::common(&cause, &later.frames);
        report.cause.remarks.push(if shared.len() == later.frames.len() && shared.len() == cause.len() {
            "A second later it was at the same place: it waited there.".into()
        } else {
            let at = stack::culprit(&shared).map(|frame| format!(" inside of `{}`", stack::short(&frame.function)));
            format!("A second later it was at another place{}: it worked.", at.unwrap_or_default())
        });
        if stack::culprit(&shared).is_some_and(|frame| frame.own) {
            cause = shared;
        }
        let mut threads = dump.threads;
        let mut before = report.threads.iter().find(|thread| thread.blamed).cloned().unwrap_or_default();
        before.name += ", a second before";
        before.blamed = false;
        before.frames.truncate(before.frames.len().saturating_sub(cause.len()).max(12));
        threads.insert(position + 1, before);
        // The title names what it did all the time.
        if let Some(place) = stack::culprit(&cause) {
            report.cause.place = Some(stack::short(&place.function));
        }
        report.threads = threads;
    }
    let cause_of = &report.cause;
    let part = report.program.part.as_deref();
    report.fingerprint = match report.kind {
        // Each has something else to say.
        Kind::Asked => report.id.clone(),
        kind => stack::fingerprint(kind, part, &cause_of.reason, &cause_of.message, &cause),
    };
}

/// Sends a report when that is wanted and possible.
pub(crate) fn deliver(report: &Report, sending: &Sending, inbox: &Inbox, tell: &dyn Fn(News)) {
    let Some(repo) = sending.repo.as_ref().filter(|_| sending.when == When::Always) else { return };
    if !report.kind.is_fault() || !report.is_news() {
        return;
    }
    let sent = GitHub::new(repo).and_then(|github| github.tell(inbox, report, &Redactor::new()));
    let id = report.id.clone();
    tell(match sent {
        Ok(outcome) => News::Sent { id, url: outcome.url().into() },
        Err(error) => News::Unsent { id, why: format!("{error:#}") },
    });
}

/// The guard to its program.
fn tell(news: News) {
    if let Ok(line) = serde_json::to_string(&news) {
        let mut out = std::io::stdout().lock();
        // The program may be gone, and then nobody listens.
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }
}

/// What the reader is asked: the guard stays small, and lives on when a broken
/// dump breaks its reader.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Reading {
    dump: PathBuf,
    blamed: Blamed,
    main_thread: u32,
    own: Own,
    symbols: PathBuf,
}

fn ask_reader(reading: &Reading) -> Result<Dump> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(READER).arg(serde_json::to_string(reading)?);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    crate::hide_window(&mut command);
    let mut child = command.spawn()?;
    let mut out = child.stdout.take().context("it has no output")?;
    let text = std::thread::spawn(move || {
        let mut text = Vec::new();
        out.read_to_end(&mut text).map(|_| text)
    });
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > READING {
            child.kill()?;
            child.wait()?;
            bail!("it took longer than {} s", READING.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = text.join().ok().context("its output was lost")??;
    serde_json::from_slice(&text).context("the reader did not finish")
}

pub(crate) fn read(request: &str) -> Result<()> {
    let Reading { dump, blamed, main_thread, own, symbols } = serde_json::from_str(request)?;
    let dump = stack::read(&dump, blamed, main_thread, &own, &symbols)?;
    serde_json::to_writer(std::io::stdout().lock(), &dump).context("nobody listens")
}

/// Goes through what earlier runs left behind: reports that their guards could
/// not finish, as the computer was switched off or the guard ended.
pub(crate) fn tidy(sessions: &Path, inbox: &Inbox, sending: &Sending, tell: &dyn Fn(News)) -> Result<()> {
    let mut unfinished = Vec::new();
    for folder in fs::read_dir(sessions)?.flatten().map(|entry| entry.path()) {
        let Ok(mut session) = read_json::<Session>(&folder.join(SESSION)) else { continue };
        let is_new = Timestamp::now().duration_since(session.started).as_secs() < 60;
        let is_guarded = File::open(folder.join(LOCK)).is_ok_and(|lock| lock.try_lock().is_err());
        if crate::is_running(session.pid) {
            continue;
        }
        if is_guarded {
            // It writes about the end that brought us here.
            unfinished.push((folder, session.started));
            continue;
        }
        if is_new {
            continue;
        }
        session.sending = sending.clone();
        let mut is_told = false;
        for file in fs::read_dir(&folder)?.flatten().map(|entry| entry.path()) {
            let is_pending = file.extension().is_some_and(|kind| kind == "json")
                && file.file_name().is_some_and(|name| name.to_string_lossy().starts_with(PENDING));
            if is_pending {
                is_told = true;
                if let Err(error) = finish(&file, &session, inbox, tell) {
                    eprintln!("an old report is lost: {error:#}");
                }
            }
        }
        // Both died at once. That it was a crash is still known.
        if !is_told
            && let Ok(page) = Page::open(&folder.join(PAGE))
            && page.crash_call().was_asked()
        {
            let remarks = vec!["Its guard ended before it could look at the program.".into()];
            let cause = Cause { reason: "A crash".into(), remarks, ..Default::default() };
            let mut report = described(Kind::Crash, cause, &session, &page);
            report.fingerprint = stack::fingerprint(Kind::Crash, None, &report.cause.reason, "", &[]);
            let report = inbox.add(report, None)?;
            tell(News::Report(report.id.clone()));
            deliver(&report, sending, inbox, tell);
        }
        fs::remove_dir_all(&folder)?;
    }
    for (folder, started) in unfinished {
        // It is gone when that guard was quicker.
        if let Ok(lock) = File::open(folder.join(LOCK)) {
            lock.lock()?;
        }
        for report in inbox.all().into_iter().filter(|report| report.at >= started && report.delivery == Delivery::New)
        {
            tell(News::Report(report.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{Frame, Thread};

    #[test]
    fn a_turn_that_goes_on_is_measured() {
        let mut turn = Turn::default();
        assert_eq!(turn.look(2, TICK), None);
        assert_eq!(turn.look(3, TICK), None);
        assert_eq!(turn.look(3, TICK), None);
        // The computer slept for an hour.
        assert_eq!(turn.look(3, Duration::from_secs(3600)), None);
        assert_eq!(turn.look(4, TICK), Some(2.5));
        assert_eq!(turn.look(4, TICK), None);
        assert_eq!(turn.look(7, TICK), None);
        assert_eq!(turn.look(9, TICK), None);
    }

    #[test]
    fn what_a_guard_left_behind_is_told() {
        let folder = tempfile::tempdir().unwrap();
        let sessions = folder.path().join("sessions");
        let inbox = Inbox::at(folder.path());
        let mut session = Session {
            // No system has a process with that number.
            pid: i32::MAX.cast_unsigned(),
            line: String::new(),
            program: Program { name: "Tool".into(), ..Default::default() },
            started: Timestamp::now() - jiff::SignedDuration::from_hours(1),
            inbox: folder.path().into(),
            own: Own::default(),
            groups: Vec::new(),
            hang_after: None,
            memory_limit_mb: None,
            sending: Sending::default(),
        };
        let mut leave = |name: &str, started: Option<Timestamp>| {
            let folder = sessions.join(name);
            fs::create_dir_all(&folder).unwrap();
            session.started = started.unwrap_or(session.started);
            write_json(&folder.join(SESSION), &session).unwrap();
            (Page::create(&folder.join(PAGE)).unwrap(), folder)
        };
        let (_, pending) = leave("pending", None);
        let report = crate::inbox::tests::report("");
        let report = Pending { report, dumps: Vec::new(), blamed: Blamed::Main, main_thread: 0 };
        write_json(&pending.join("pending.3.json"), &report).unwrap();
        leave("crashed", None).0.crash_call().ask(0, 0);
        leave("switched off", None);
        let (_, guarded) = leave("guarded", None);
        let lock = File::create(guarded.join(LOCK)).unwrap();
        lock.lock().unwrap();
        let late = std::thread::spawn({
            let inbox = inbox.clone();
            move || {
                std::thread::sleep(Duration::from_millis(300));
                let mut report = crate::inbox::tests::report("late");
                (report.at, report.cause.reason) = (Timestamp::now(), "Late".into());
                inbox.add(report, None).unwrap();
                drop(lock);
            }
        });
        leave("new", Some(Timestamp::now()));

        let told = std::cell::RefCell::new(std::collections::BTreeSet::new());
        let tell = |news: News| {
            if let News::Report(id) = news {
                told.borrow_mut().insert(id);
            }
        };
        tidy(&sessions, &inbox, &Sending::default(), &tell).unwrap();
        late.join().unwrap();
        assert_eq!(told.into_inner().len(), 3);
        let mut reasons: Vec<String> = inbox.all().into_iter().map(|report| report.cause.reason).collect();
        reasons.sort();
        assert_eq!(reasons, ["A crash", "Late", "SIGSEGV"]);
        let mut left: Vec<_> = fs::read_dir(&sessions).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["guarded", "new"]);
    }

    #[test]
    fn a_hang_is_named_by_what_it_did_all_the_time() {
        let frame = |function: &str, own| Frame { function: function.into(), own, ..Default::default() };
        let dump = |top: &str| Dump {
            reason: String::new(),
            threads: vec![Thread {
                name: "main".into(),
                blamed: true,
                frames: vec![frame(top, false), frame("app::load", true), frame("main", false)],
            }],
        };
        let mut report = crate::inbox::tests::report("");
        report.kind = Kind::Hang;
        take_stacks(&mut report, vec![dump("read"), dump("parse")]);
        assert_eq!(report.cause.place.as_deref(), Some("app::load"));
        assert!(report.cause.remarks[0].contains("inside of `app::load`"), "{:?}", report.cause.remarks);
        assert_eq!(report.threads.len(), 2);
        let fingerprint = report.fingerprint.clone();
        take_stacks(&mut report, vec![dump("write"), dump("write")]);
        assert_eq!(report.fingerprint, fingerprint);
        assert!(report.cause.remarks[1].contains("it waited there"), "{:?}", report.cause.remarks);
    }
}
