//! `wavesrv` as a child process, started again when it ends by itself.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{fs, io};

use parking_lot::{Condvar, Mutex};
use serde_json::Value;
use shared_child::SharedChild;

use crate::client::{Client, ConnectError};
use crate::place::{Addresses, Place};

const START_LIMIT: Duration = Duration::from_secs(30);
/// How long `wavesrv` gets to write its store before it is killed.
const STOP_LIMIT: Duration = Duration::from_secs(5);
/// How long the end of its log gets to arrive after it ended.
const LOG_LIMIT: Duration = Duration::from_millis(500);
/// Before each new start when it ends by itself. After the last one it is not
/// started again unless the user wants it.
const RESTART_DELAYS: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
/// Whoever ran this long gets all the attempts again.
const STEADY: Duration = Duration::from_secs(60);
/// How much of its log tells why it ended.
const LAST_LINES: usize = 5;
/// The line with which `wavesrv` says that it is ready.
const READY: &str = "WAVESRV-ESTART";
/// What it asks of the application follows this in a line of its log.
const EVENT: &str = "WAVESRV-EVENT:";
/// And the one that says that the data directory is in use.
const LOCKED: &str = "error acquiring wave lock";
/// Of a crash with very many goroutines the first ones matter.
const LONGEST_CRASH: usize = 256 << 10;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(50);
/// The first settings of a new configuration: Wave's usage statistics go to
/// Wave's makers, and this is not their app.
const FIRST_SETTINGS: &str = "{\n    \"telemetry:enabled\": false\n}\n";

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("{path}: {error}", path = path.display())]
    File { path: PathBuf, error: io::Error },
    #[error("another copy is running with the data in {}", .0.display())]
    Busy(PathBuf),
    #[error("wavesrv did not start: {0}")]
    Failed(String),
    #[error(transparent)]
    Connect(#[from] ConnectError),
}

#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// The program; `wsh` for all systems lies beside it, in a directory
    /// called `bin`.
    pub program: PathBuf,
    /// One running server per data directory.
    pub data: PathBuf,
    pub config: PathBuf,
}

/// What a [`Server`] says after its start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerEvent {
    /// It ended by itself, for this reason, and is started again.
    Ended { reason: String, last_words: LastWords },
    /// It runs again. Its clients find it by themselves.
    Restarted,
    /// It keeps ending, see [`Connector::try_again`].
    GaveUp(String),
    /// `wavesrv` asks the application for some things in its log, not over the
    /// RPC, for example `electron:newwindow`.
    Asked { what: String, data: Value },
}

/// What is left of a `wavesrv` that ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastWords {
    pub version: String,
    /// The status or the signal.
    pub status: String,
    /// From the first line of a crash on, with the stacks; without a crash the
    /// last lines of its log.
    pub said: String,
}

type EventHandler = Arc<dyn Fn(ServerEvent) + Send + Sync>;

/// A running `wavesrv`; dropping it ends it and the programs it runs. One that
/// ends by itself is started again.
pub struct Server {
    supervisor: Arc<Supervisor>,
    watcher: Option<JoinHandle<()>>,
    version: String,
}

impl Server {
    pub fn start(options: &ServerOptions) -> Result<Self, StartError> {
        Self::start_watched(options, |_| {})
    }

    /// `on_event` runs on threads of the server, one of which reads its log: it
    /// must not wait.
    pub fn start_watched(
        options: &ServerOptions,
        on_event: impl Fn(ServerEvent) + Send + Sync + 'static,
    ) -> Result<Self, StartError> {
        Self::start_with(options, &RESTART_DELAYS, on_event)
    }

    fn start_with(
        options: &ServerOptions,
        restart_delays: &'static [Duration],
        on_event: impl Fn(ServerEvent) + Send + Sync + 'static,
    ) -> Result<Self, StartError> {
        let supervisor = Arc::new(Supervisor {
            options: options.clone(),
            auth_key: uuid::Uuid::new_v4().to_string(),
            place: Arc::default(),
            restart_delays,
            on_event: Arc::new(on_event),
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        let running = supervisor.launch()?;
        supervisor.place.set_up(running.addresses);
        let version = running.version.clone();
        let watcher = thread::Builder::new()
            .name("wavesrv-watch".into())
            .spawn({
                let supervisor = Arc::clone(&supervisor);
                move || supervisor.watch(running)
            })
            .expect("a thread for the watcher");
        Ok(Self { supervisor, watcher: Some(watcher), version })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn connect(&self, route: &str) -> Result<Client, ConnectError> {
        self.connector().connect(route)
    }

    pub fn connector(&self) -> Connector {
        Connector { supervisor: Arc::clone(&self.supervisor) }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let process = {
            let mut state = self.supervisor.state.lock();
            state.is_stopping = true;
            self.supervisor.changed.notify_all();
            state.process.take()
        };
        if let Some(process) = process {
            process.stop();
        }
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

/// Makes connections to a [`Server`] that somebody else keeps.
#[derive(Clone)]
pub struct Connector {
    supervisor: Arc<Supervisor>,
}

impl Connector {
    /// `route` is the client's address, for example `tab:<uuid>`; one address
    /// has one connection.
    pub fn connect(&self, route: &str) -> Result<Client, ConnectError> {
        let supervisor = &self.supervisor;
        Client::connect(Arc::clone(&supervisor.place), supervisor.auth_key.clone(), route.into())
    }

    /// Where `wavesrv` serves HTTP now, and the value of the `X-AuthKey` header
    /// it wants. The key opens everything: it must never reach a web page.
    pub fn web(&self) -> (SocketAddr, &str) {
        (self.supervisor.place.addresses().web, &self.supervisor.auth_key)
    }

    /// Starts `wavesrv` again after [`ServerEvent::GaveUp`].
    pub fn try_again(&self) {
        self.supervisor.state.lock().is_retry_wanted = true;
        self.supervisor.changed.notify_all();
    }
}

/// `wavesrv` ends when its input does, so not even a crash here leaves it.
struct Process {
    child: Arc<SharedChild>,
    input: Option<ChildStdin>,
}

impl Process {
    fn stop(mut self) {
        drop(self.input.take());
        if matches!(self.child.wait_timeout(STOP_LIMIT), Ok(None)) {
            tracing::warn!("wavesrv did not end by itself");
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// One that got ready.
struct Running {
    child: Arc<SharedChild>,
    addresses: Addresses,
    version: String,
    log: Arc<Mutex<LogTail>>,
    log_ended: Receiver<Result<String, String>>,
}

impl Running {
    /// Returns why it ended.
    fn wait(&self) -> (String, LastWords) {
        let version = self.version.clone();
        let status = match self.child.wait() {
            Ok(status) => status,
            Err(error) => return (error.to_string(), LastWords { version, ..Default::default() }),
        };
        // The end of its log may still be on its way. A program that it left
        // behind can hold the log open for ever.
        let _ = self.log_ended.recv_timeout(LOG_LIMIT);
        let log = self.log.lock();
        let last_words = LastWords { version, status: status.to_string(), said: log.said() };
        (log.reason(&status.to_string(), status.code()), last_words)
    }
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    is_stopping: bool,
    is_retry_wanted: bool,
}

struct Supervisor {
    options: ServerOptions,
    auth_key: String,
    place: Arc<Place>,
    restart_delays: &'static [Duration],
    on_event: EventHandler,
    state: Mutex<State>,
    changed: Condvar,
}

impl Supervisor {
    fn watch(&self, mut running: Running) {
        let on_event = &self.on_event;
        let mut delays = self.restart_delays.iter();
        loop {
            let start = Instant::now();
            let (mut reason, last_words) = running.wait();
            self.place.set_down();
            if self.state.lock().is_stopping {
                return;
            }
            tracing::error!(reason, "wavesrv ended by itself");
            on_event(ServerEvent::Ended { reason: reason.clone(), last_words });
            if start.elapsed() > STEADY {
                delays = self.restart_delays.iter();
            }
            running = loop {
                let go_on = match delays.next() {
                    Some(delay) => self.pause(*delay),
                    None => {
                        self.state.lock().is_retry_wanted = false;
                        on_event(ServerEvent::GaveUp(reason.clone()));
                        delays = self.restart_delays.iter();
                        self.wait_for_retry()
                    }
                };
                if !go_on {
                    return;
                }
                match self.launch() {
                    Ok(running) => break running,
                    Err(error) => reason = error.to_string(),
                }
                tracing::error!(reason, "wavesrv does not start again");
            };
            self.place.set_up(running.addresses);
            on_event(ServerEvent::Restarted);
        }
    }

    /// False when the server is no longer wanted.
    fn pause(&self, delay: Duration) -> bool {
        let limit = Instant::now() + delay;
        let mut state = self.state.lock();
        while !state.is_stopping && !self.changed.wait_until(&mut state, limit).timed_out() {}
        !state.is_stopping
    }

    fn wait_for_retry(&self) -> bool {
        let mut state = self.state.lock();
        while !state.is_stopping && !state.is_retry_wanted {
            self.changed.wait(&mut state);
        }
        !state.is_stopping
    }

    /// Waits a while for an earlier `wavesrv` with the same data to end. After a
    /// crash of the app it may still be storing, and the lock can outlive the
    /// process by a moment, in a child that it was just starting.
    fn launch(&self) -> Result<Running, StartError> {
        let limit = Instant::now() + STOP_LIMIT;
        loop {
            match self.try_launch() {
                Err(StartError::Busy(_)) if Instant::now() < limit && self.pause(LOCK_RETRY_DELAY) => {}
                result => return result,
            }
        }
    }

    fn try_launch(&self) -> Result<Running, StartError> {
        let options = &self.options;
        let failed = |path: &Path| {
            let path = path.to_path_buf();
            move |error| StartError::File { path, error }
        };
        for directory in [&options.data, &options.config] {
            fs::create_dir_all(directory).map_err(failed(directory))?;
        }
        let settings = options.config.join("settings.json");
        match fs::File::create_new(&settings) {
            Ok(mut file) => io::Write::write_all(&mut file, FIRST_SETTINGS.as_bytes()).map_err(failed(&settings))?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(failed(&settings)(error)),
        }

        let app = options.program.parent().and_then(Path::parent).unwrap_or(Path::new("."));
        let mut command = Command::new(&options.program);
        // When this app was itself started from a Wave terminal.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("WAVETERM") {
                command.env_remove(name);
            }
        }
        command
            .env("WAVETERM_APP_PATH", app)
            .env("WAVETERM_RESOURCES_PATH", app)
            .env("WAVETERM_DATA_HOME", &options.data)
            .env("WAVETERM_CONFIG_HOME", &options.config)
            .env("WAVETERM_AUTH_KEY", &self.auth_key)
            .env("WAVETERM_ELECTRONEXECPATH", crate::node::path())
            .env("WAVETERM_NOPING", "1")
            .current_dir(&options.data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let child = Arc::new(SharedChild::spawn(&mut command).map_err(failed(&options.program))?);
        let log = Arc::new(Mutex::new(LogTail::default()));
        let (sender, lines) = channel();
        read_log(child.take_stdout().expect("piped above"), None, Arc::default(), Arc::clone(&self.on_event));
        read_log(child.take_stderr().expect("piped above"), Some(sender), Arc::clone(&log), Arc::clone(&self.on_event));

        let process = Process { input: child.take_stdin(), child: Arc::clone(&child) };
        // Whoever stops the server meanwhile must find the process.
        let unwanted = {
            let mut state = self.state.lock();
            match state.is_stopping {
                true => Some(process),
                false => state.process.replace(process),
            }
        };
        if let Some(process) = unwanted {
            process.stop();
        }

        let line = lines.recv_timeout(START_LIMIT).unwrap_or_else(|_| Err("it did not get ready in time".into()));
        let ready = match &line {
            Ok(line) => parse_ready(line).ok_or_else(|| StartError::Failed(format!("unexpected line: {line}"))),
            Err(log) if log.contains(LOCKED) => Err(StartError::Busy(options.data.clone())),
            Err(log) => Err(StartError::Failed(log.clone())),
        };
        match ready {
            Ok((addresses, version)) => {
                tracing::info!(version, "wavesrv is ready");
                Ok(Running { child, addresses, version, log, log_ended: lines })
            }
            Err(error) => {
                let process = self.state.lock().process.take();
                if let Some(process) = process {
                    process.stop();
                }
                Err(error)
            }
        }
    }
}

/// The end of what `wavesrv` said.
#[derive(Default)]
struct LogTail {
    last: VecDeque<String>,
    /// Go's own words when a program crashes, and the stacks that follow.
    crash: String,
}

impl LogTail {
    fn push(&mut self, line: &str) {
        // A signal in C code is told as `SIGSEGV: segmentation violation`.
        let starts = || {
            let start = line.split_once(": ").map_or("", |(start, _)| start);
            let is_signal = start.starts_with("SIG") && start.chars().all(|letter| letter.is_ascii_uppercase());
            is_signal || ["panic", "fatal error"].contains(&start)
        };
        if (!self.crash.is_empty() || starts()) && self.crash.len() < LONGEST_CRASH {
            self.crash += line;
            self.crash.push('\n');
        }
        self.last.push_back(line.into());
        if self.last.len() > LAST_LINES {
            self.last.pop_front();
        }
    }

    fn text(&self) -> String {
        self.last.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    fn said(&self) -> String {
        if self.crash.is_empty() { self.text() } else { self.crash.clone() }
    }

    /// Its last line says something only when it ended with an error of its own.
    fn reason(&self, status: &str, code: Option<i32>) -> String {
        let crash = self.crash.lines().next();
        let line = match code {
            Some(0) | None => crash,
            Some(_) => crash.or(self.last.back().map(String::as_str)),
        };
        line.map_or_else(|| status.into(), |line| format!("{status}: {line}"))
    }
}

#[derive(serde::Deserialize)]
struct Asked {
    eventtype: String,
    #[serde(default)]
    data: Value,
}

/// Reads the output to its end, or `wavesrv` would stop on a full pipe. Sends
/// the line that says it is ready, or the last ones when it ends before that;
/// the channel closes with the log.
fn read_log(
    output: impl Read + Send + 'static,
    listener: Option<Sender<Result<String, String>>>,
    tail: Arc<Mutex<LogTail>>,
    on_event: EventHandler,
) {
    let body = move || {
        let mut is_ready = false;
        for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if !is_ready
                && line.starts_with(READY)
                && let Some(listener) = &listener
            {
                is_ready = true;
                let _ = listener.send(Ok(line.into_owned()));
                continue;
            }
            if let Some(event) = line.strip_prefix(EVENT) {
                match serde_json::from_str::<Asked>(event) {
                    Ok(Asked { eventtype, data }) => on_event(ServerEvent::Asked { what: eventtype, data }),
                    Err(error) => tracing::warn!(%error, "unreadable event"),
                }
                continue;
            }
            tracing::debug!(target: "wavesrv", "{line}");
            tail.lock().push(&line);
        }
        if let Some(listener) = listener.filter(|_| !is_ready) {
            let _ = listener.send(Err(tail.lock().text()));
        }
    };
    thread::Builder::new().name("wavesrv-log".into()).spawn(body).expect("a thread for the log");
}

/// `WAVESRV-ESTART ws:<address> web:<address> version:<version> buildtime:<n>`
fn parse_ready(line: &str) -> Option<(Addresses, String)> {
    let field = |name: &str| line.split_whitespace().find_map(|word| word.strip_prefix(name));
    let addresses = Addresses { websocket: field("ws:")?.parse().ok()?, web: field("web:")?.parse().ok()? };
    Some((addresses, field("version:")?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_line_gives_addresses_and_version() {
        let line = "WAVESRV-ESTART ws:127.0.0.1:61520 web:127.0.0.1:61519 version:0.14.6-pj.34 buildtime:202612221012";
        let (Addresses { websocket, web }, version) = parse_ready(line).unwrap();
        assert_eq!((websocket.port(), web.port(), version.as_str()), (61520, 61519, "0.14.6-pj.34"));
        assert!(parse_ready("WAVESRV-ESTART ws:").is_none());
    }

    #[test]
    fn a_crash_tells_why_and_an_order_to_end_does_not() {
        let mut log = LogTail::default();
        log.push("2026/12/23 10:00:00 serving");
        assert_eq!(log.reason("signal: 9 (SIGKILL)", None), "signal: 9 (SIGKILL)");
        assert_eq!(log.reason("exit status: 1", Some(1)), "exit status: 1: 2026/12/23 10:00:00 serving");
        log.push("panic: out of cheese");
        for line in 0..2 * LAST_LINES {
            log.push(&format!("goroutine {line}"));
        }
        assert_eq!(log.reason("exit status: 2", Some(2)), "exit status: 2: panic: out of cheese");
        assert!(log.said().starts_with("panic: out of cheese\ngoroutine 0\n"));
        assert_eq!(log.last.len(), LAST_LINES);
    }

    #[cfg(unix)]
    #[test]
    fn one_that_keeps_ending_is_started_again_until_it_is_hopeless() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("wavesrv");
        let script =
            "#!/bin/sh\necho 'WAVESRV-ESTART ws:127.0.0.1:1 web:127.0.0.1:2 version:1' >&2\necho no luck >&2\nexit 7\n";
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let options =
            ServerOptions { program, data: directory.path().join("data"), config: directory.path().join("config") };
        let (sender, events) = channel();
        let on_event = move |event| {
            let _ = sender.send(event);
        };
        let server = Server::start_with(&options, &[Duration::ZERO; 2], on_event).unwrap();
        let last_words = LastWords { version: "1".into(), status: "exit status: 7".into(), said: "no luck".into() };
        let ended = ServerEvent::Ended { reason: "exit status: 7: no luck".into(), last_words };
        let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();
        for _ in 0..2 {
            assert_eq!((next(), next()), (ended.clone(), ServerEvent::Restarted));
        }
        assert_eq!((next(), next()), (ended.clone(), ServerEvent::GaveUp("exit status: 7: no luck".into())));
        server.connector().try_again();
        assert_eq!((next(), next()), (ServerEvent::Restarted, ended));
    }
}
