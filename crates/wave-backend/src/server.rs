//! `wavesrv` as a child process.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::{Duration, Instant};
use std::{fs, io};

use crate::client::{Client, ConnectError};

const START_LIMIT: Duration = Duration::from_secs(30);
/// How long `wavesrv` gets to write its store before it is killed.
const STOP_LIMIT: Duration = Duration::from_secs(5);
/// How much of its log tells why it ended.
const LAST_LINES: usize = 5;
/// The line with which `wavesrv` says that it is ready.
const READY: &str = "WAVESRV-ESTART";
/// And the one that says that the data directory is in use.
const LOCKED: &str = "error acquiring wave lock";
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

/// A running `wavesrv`; dropping it ends it and the programs it runs.
pub struct Server {
    process: Child,
    websocket: SocketAddr,
    web: SocketAddr,
    version: String,
    auth_key: String,
}

impl Server {
    /// Waits a while for an earlier `wavesrv` with the same data to end. After a
    /// crash of the app it may still be storing, and the lock can outlive the
    /// process by a moment, in a child that it was just starting.
    pub fn start(options: &ServerOptions) -> Result<Self, StartError> {
        let limit = Instant::now() + STOP_LIMIT;
        loop {
            match Self::try_start(options) {
                Err(StartError::Busy(_)) if Instant::now() < limit => thread::sleep(LOCK_RETRY_DELAY),
                result => return result,
            }
        }
    }

    fn try_start(options: &ServerOptions) -> Result<Self, StartError> {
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

        let auth_key = uuid::Uuid::new_v4().to_string();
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
            .env("WAVETERM_AUTH_KEY", &auth_key)
            .env("WAVETERM_NOPING", "1")
            .current_dir(&options.data)
            // It ends when its input does, so not even a crash here leaves it.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut process = command.spawn().map_err(failed(&options.program))?;

        let (ready, started) = channel();
        log(process.stdout.take().expect("piped above"), None);
        log(process.stderr.take().expect("piped above"), Some(ready));
        // From here on dropping it stops the process.
        let unknown = SocketAddr::from(([127, 0, 0, 1], 0));
        let mut server = Self { process, websocket: unknown, web: unknown, version: String::new(), auth_key };
        let line = started
            .recv_timeout(START_LIMIT)
            .unwrap_or_else(|_| Err("it did not get ready in time".into()))
            .map_err(|log| match log.contains(LOCKED) {
                true => StartError::Busy(options.data.clone()),
                false => StartError::Failed(log),
            })?;
        (server.websocket, server.web, server.version) =
            parse_ready(&line).ok_or_else(|| StartError::Failed(format!("unexpected line: {line}")))?;
        tracing::info!(version = server.version, "wavesrv is ready");
        Ok(server)
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    /// `route` is the client's address, for example `tab:<uuid>`.
    pub fn connect(&self, route: &str) -> Result<Client, ConnectError> {
        Client::connect(self.websocket, self.web, self.auth_key.clone(), route.into())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let limit = Instant::now() + STOP_LIMIT;
        while Instant::now() < limit {
            match self.process.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                _ => return,
            }
        }
        tracing::warn!("wavesrv did not end by itself");
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Reads the output to its end, or `wavesrv` would stop on a full pipe. Sends
/// the line that says it is ready, or the last ones when it ends before that.
fn log(output: impl Read + Send + 'static, mut ready: Option<Sender<Result<String, String>>>) {
    let body = move || {
        let mut last = VecDeque::new();
        for line in BufReader::new(output).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line);
            if line.starts_with(READY)
                && let Some(ready) = ready.take()
            {
                let _ = ready.send(Ok(line.into_owned()));
                continue;
            }
            tracing::debug!(target: "wavesrv", "{line}");
            if ready.is_some() {
                last.push_back(line.into_owned());
                if last.len() > LAST_LINES {
                    last.pop_front();
                }
            }
        }
        if let Some(ready) = ready {
            let _ = ready.send(Err(Vec::from(last).join("\n")));
        }
    };
    thread::Builder::new().name("wavesrv-log".into()).spawn(body).expect("a thread for the log");
}

/// `WAVESRV-ESTART ws:<address> web:<address> version:<version> buildtime:<n>`
fn parse_ready(line: &str) -> Option<(SocketAddr, SocketAddr, String)> {
    let field = |name: &str| line.split_whitespace().find_map(|word| word.strip_prefix(name));
    Some((field("ws:")?.parse().ok()?, field("web:")?.parse().ok()?, field("version:")?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_line_gives_addresses_and_version() {
        let line = "WAVESRV-ESTART ws:127.0.0.1:61520 web:127.0.0.1:61519 version:0.14.6-pj.34 buildtime:202612221012";
        let (websocket, web, version) = parse_ready(line).unwrap();
        assert_eq!((websocket.port(), web.port(), version.as_str()), (61520, 61519, "0.14.6-pj.34"));
        assert!(parse_ready("WAVESRV-ESTART ws:").is_none());
    }
}
