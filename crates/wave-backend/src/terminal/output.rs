//! The way from the program of a block to the screen.
//!
//! Each terminal draws its output on a thread of its own. The connection's
//! thread only hands it over: a program that writes without end must not hold
//! up what is meant for others.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use wave_term::{Feed, Size, Snapshot};

use super::sequencer::{Sequencer, Terminal};
use super::term_size;
use crate::client::{Client, RpcError, WeakClient};
use crate::generated::{BlockControllerRuntimeStatus, TermSize, WaveEvent};
use crate::json::Meta;

/// The block's file with everything the program wrote, or its newest 2 MiB.
const OUTPUT_FILE: &str = "term";
/// What the terminal had at some point of that file, to begin there and not at
/// its start. `wavesrv` throws it away when it empties the file.
const SNAPSHOT_FILE: &str = "cache:term:full";
/// A snapshot is written after so much new output, once it paused for a while.
const SNAPSHOT_BYTES: usize = 100 << 10;
const SNAPSHOT_PAUSE: Duration = Duration::from_secs(5);
/// A program that never pauses gets one before the file loses what is missing
/// in the last, but not more often than this.
const SNAPSHOT_MOST_BYTES: usize = 1 << 20;
const SNAPSHOT_INTERVAL: Duration = Duration::from_secs(30);
/// Clears the screen and the history: what is left when `wavesrv` empties the
/// file.
const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";
/// The most output that waits to be drawn. What comes beyond that is read from
/// the file later.
const MOST_WAITING: usize = 16 << 20;

pub(super) type SharedFeed = Arc<Mutex<Feed>>;

/// How the block's program is, as far as the input needs to know.
#[derive(Default)]
pub(super) struct Running {
    is_running: bool,
    /// The app replaces the program: the end of the old one means nothing.
    pub is_replaced: bool,
    /// Of the status; an older one may come later.
    version: Option<i64>,
    /// Its line editor reads what is typed.
    pub has_prompt: bool,
    /// When it last wrote something.
    pub wrote_at: Option<Instant>,
}

pub(super) type SharedRunning = Arc<Mutex<Running>>;

impl Running {
    /// Whether a program started that did not run before. None if the status
    /// is older than what is known, or means nothing.
    pub(super) fn update(&mut self, status: &BlockControllerRuntimeStatus) -> Option<bool> {
        if self.version.is_some_and(|version| status.version < version) {
            return None;
        }
        if self.is_replaced && status.shell_proc_status == "done" {
            self.is_running = false;
            return None;
        }
        self.version = Some(status.version);
        let was_running = std::mem::replace(&mut self.is_running, status.shell_proc_status == "running");
        let has_started = self.is_running && !was_running;
        if has_started {
            (self.has_prompt, self.wrote_at) = (false, None);
        }
        Some(has_started)
    }

    /// Before a start, which `is_forced` even when a program runs. Returns
    /// whether another one will run after it, as far as that is known.
    pub(super) fn start(&mut self, is_forced: bool) -> bool {
        // Also without force one that runs may have to make room: when the
        // block is on another computer now.
        self.is_replaced = true;
        let is_new = is_forced || !self.is_running;
        if is_new {
            (self.is_running, self.has_prompt, self.wrote_at) = (false, false, None);
        }
        is_new
    }

    /// It ended with its `wavesrv`, which cannot tell.
    pub(super) fn is_gone(&mut self) {
        self.is_running = false;
    }

    fn on_output(&mut self, has_line_editor: bool) {
        self.wrote_at = Some(Instant::now());
        // Only until the first prompt: a program that runs later may turn it
        // off again.
        self.has_prompt |= has_line_editor;
    }
}

enum Change {
    Append {
        offset: i64,
        data64: String,
    },
    Truncate,
    /// Something may be missing.
    Check,
    /// Another `wavesrv` runs. The sender is told when the terminal is ready
    /// for the output of the next program.
    Restarted(Box<dyn FnOnce() + Send>),
}

/// `WSFileEventData` in Wave's `wps` package. The generated type is older than
/// the offset.
#[derive(Deserialize)]
struct FileChange {
    #[serde(rename = "filename")]
    file: String,
    #[serde(rename = "fileop")]
    operation: String,
    #[serde(default)]
    data64: String,
    /// Where in the file the data begins. Unknown from an old `wavesrv`.
    offset: Option<i64>,
}

/// Hands the changes of the file over to the thread that draws them.
#[derive(Clone)]
pub(super) struct Changes {
    sender: Sender<Change>,
    state: Arc<Waiting>,
}

#[derive(Default)]
struct Waiting {
    bytes: AtomicUsize,
    will_check: AtomicBool,
}

pub(super) struct Queue {
    receiver: Receiver<Change>,
    state: Arc<Waiting>,
}

pub(super) fn changes() -> (Changes, Queue) {
    let (sender, receiver) = channel();
    let state = Arc::<Waiting>::default();
    (Changes { sender, state: Arc::clone(&state) }, Queue { receiver, state })
}

impl Changes {
    pub(super) fn on_event(&self, event: &WaveEvent) {
        let Ok(change) = FileChange::deserialize(&event.data) else { return };
        if change.file != OUTPUT_FILE {
            return;
        }
        match (change.operation.as_str(), change.offset) {
            ("append", Some(offset)) if self.state.bytes.load(Ordering::Relaxed) < MOST_WAITING => {
                self.state.bytes.fetch_add(change.data64.len(), Ordering::Relaxed);
                self.send(Change::Append { offset, data64: change.data64 });
            }
            ("append", _) => self.check(),
            ("truncate", _) => self.send(Change::Truncate),
            (other, _) => tracing::debug!(operation = other, "change of the output file ignored"),
        }
    }

    /// Reads the file for output that no event told of.
    pub(super) fn check(&self) {
        if !self.state.will_check.swap(true, Ordering::AcqRel) {
            self.send(Change::Check);
        }
    }

    /// The file is that of another `wavesrv` now, see
    /// [`Sequencer::go_on_from_file`]. Calls `then` when that is settled.
    pub(super) fn restart(&self, then: impl FnOnce() + Send + 'static) {
        self.send(Change::Restarted(Box::new(then)));
    }

    fn send(&self, change: Change) {
        let _ = self.sender.send(change);
    }
}

/// Draws what comes, until the view is gone. The terminal has the file up to
/// `position`.
pub(super) fn draw(
    client: WeakClient,
    block: String,
    feed: SharedFeed,
    running: SharedRunning,
    queue: Queue,
    position: i64,
) {
    let mut sequencer = Sequencer::new(position);
    let mut place = Place { client, block, feed, running, written: 0 };
    let mut saved_at = Instant::now();
    loop {
        let change = if place.written < SNAPSHOT_BYTES {
            queue.receiver.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            queue.receiver.recv_timeout(SNAPSHOT_PAUSE)
        };
        let has_paused = matches!(change, Err(RecvTimeoutError::Timeout));
        match change {
            Ok(Change::Append { offset, data64 }) => {
                queue.state.bytes.fetch_sub(data64.len(), Ordering::Relaxed);
                match BASE64_STANDARD.decode(&data64) {
                    Ok(bytes) => sequencer.append(offset, &bytes, &mut place),
                    Err(error) => tracing::warn!(%error, "unreadable output"),
                }
            }
            Ok(Change::Truncate) => sequencer.truncate(&mut place),
            Ok(Change::Check) => {
                // First: what comes from here on may not be in the file yet.
                queue.state.will_check.store(false, Ordering::Release);
                sequencer.check(&mut place);
            }
            Ok(Change::Restarted(then)) => {
                sequencer.go_on_from_file(&mut place);
                then();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let is_urgent = place.written >= SNAPSHOT_MOST_BYTES && saved_at.elapsed() >= SNAPSHOT_INTERVAL;
        if has_paused || is_urgent {
            place.save(sequencer.position());
            saved_at = Instant::now();
        }
    }
}

struct Place {
    client: WeakClient,
    block: String,
    feed: SharedFeed,
    running: SharedRunning,
    /// New output since the last snapshot.
    written: usize,
}

impl Terminal for Place {
    fn read(&mut self, offset: i64) -> Option<(Vec<u8>, i64)> {
        match self.client.upgrade()?.read_file(&self.block, OUTPUT_FILE, offset) {
            Ok(Some(file)) => Some((file.data, file.info.size)),
            Ok(None) => Some((Vec::new(), 0)),
            Err(error) => {
                tracing::warn!(%error, block = self.block, "the terminal's output could not be read again");
                None
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        self.written += bytes.len();
        let has_line_editor = {
            let mut feed = self.feed.lock();
            feed.output(bytes);
            feed.has_line_editor()
        };
        self.running.lock().on_output(has_line_editor);
    }

    fn clear(&mut self) {
        self.written = 0;
        self.feed.lock().replay(CLEAR);
    }
}

impl Place {
    /// Writes down what the terminal has, so that it opens fast, and with more
    /// than the file keeps.
    fn save(&mut self, offset: i64) {
        self.written = 0;
        let Some(snapshot) = self.feed.lock().snapshot() else { return };
        let Some(client) = self.client.upgrade() else { return };
        if let Err(error) = save(&client, &self.block, &snapshot, offset) {
            tracing::warn!(%error, block = self.block, "the terminal's state could not be saved");
        }
    }
}

fn save(client: &Client, block: &str, snapshot: &Snapshot, offset: i64) -> Result<(), RpcError> {
    let modes: Vec<_> = snapshot.modes.iter().map(u16::to_string).collect();
    let size = term_size(snapshot.size);
    let arguments = json!([block, snapshot.text, "full", offset, size, modes.join(",")]);
    client.service::<Value>("block", "SaveTerminalState", "", arguments).map(drop)
}

/// Draws what the program wrote before this terminal was opened. Returns up to
/// where in the file that is.
pub(super) fn load(client: &Client, block: &str, feed: &SharedFeed) -> i64 {
    let read = |name, offset| {
        client.read_file(block, name, offset).unwrap_or_else(|error| {
            tracing::warn!(%error, block, "the terminal's past could not be read");
            None
        })
    };
    let cached = read(SNAPSHOT_FILE, 0).and_then(|file| parse_snapshot(&file.data, &file.info.meta));
    let from = cached.as_ref().map_or(0, |(_, offset)| *offset);
    let past = read(OUTPUT_FILE, from);
    let mut feed = feed.lock();
    if let Some((snapshot, _)) = &cached {
        feed.restore(snapshot);
    }
    match past {
        Some(file) => {
            feed.replay(&file.data);
            file.info.size
        }
        None => from,
    }
}

fn parse_snapshot(text: &[u8], meta: &Meta) -> Option<(Snapshot, i64)> {
    if text.is_empty() {
        return None;
    }
    let offset = meta.get("ptyoffset").and_then(Value::as_i64)?;
    let size = TermSize::deserialize(meta.get("termsize")?).ok()?;
    let modes = meta.get("decmodes").and_then(Value::as_str).unwrap_or_default();
    let snapshot = Snapshot {
        text: String::from_utf8_lossy(text).into_owned(),
        size: Size { columns: size.cols.try_into().ok()?, rows: size.rows.try_into().ok()?, ..Size::default() },
        modes: modes.split(',').filter_map(|mode| mode.trim().parse().ok()).collect(),
    };
    Some((snapshot, offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves_own_snapshots_are_read() {
        let meta = json!({
            "ptyoffset": 4096,
            "termsize": { "rows": 30, "cols": 100 },
            "decmodes": "25,1000,1006,2004",
        });
        let Value::Object(meta) = meta else { unreachable!() };
        let (snapshot, offset) = parse_snapshot(b"text", &meta).unwrap();
        assert_eq!((offset, snapshot.size.columns, snapshot.size.rows), (4096, 100, 30));
        assert_eq!((snapshot.text.as_str(), &snapshot.modes[..]), ("text", &[25, 1000, 1006, 2004][..]));
        assert_eq!(parse_snapshot(b"", &meta), None);
        assert_eq!(parse_snapshot(b"text", &Meta::new()), None);
    }

    fn event(data: Value) -> WaveEvent {
        WaveEvent { data, ..Default::default() }
    }

    fn taken(queue: &Queue) -> Vec<&'static str> {
        let name = |change| match change {
            Change::Append { .. } => "append",
            Change::Truncate => "truncate",
            Change::Check => "check",
            Change::Restarted(_) => "restarted",
        };
        queue.receiver.try_iter().map(name).collect()
    }

    #[test]
    fn output_without_a_place_is_read_from_the_file() {
        let (changes, queue) = changes();
        let append = json!({ "filename": "term", "fileop": "append", "data64": "YQ==" });
        changes.on_event(&event(append.clone()));
        changes.on_event(&event(append.clone()));
        assert_eq!(taken(&queue), ["check"], "one read is enough for both");
        queue.state.will_check.store(false, Ordering::Release);
        changes.on_event(&event(append));
        changes.on_event(&event(json!({ "filename": "other", "fileop": "append", "offset": 0 })));
        changes.on_event(&event(json!({ "filename": "term", "fileop": "truncate", "offset": 0 })));
        assert_eq!(taken(&queue), ["check", "truncate"]);
    }

    #[test]
    fn output_does_not_pile_up() {
        let (changes, queue) = changes();
        let data = "A".repeat(MOST_WAITING / 2);
        for _ in 0..5 {
            let append = json!({ "filename": "term", "fileop": "append", "data64": data, "offset": 0 });
            changes.on_event(&event(append));
        }
        assert_eq!(taken(&queue), ["append", "append", "check"]);
    }

    #[test]
    fn a_start_is_noticed_once_and_old_news_are_ignored() {
        let status = |version, status: &str| BlockControllerRuntimeStatus {
            version,
            shell_proc_status: status.into(),
            ..Default::default()
        };
        let mut running = Running::default();
        assert_eq!(running.update(&status(1, "init")), Some(false));
        assert_eq!(running.update(&status(2, "running")), Some(true));
        running.on_output(true);
        assert_eq!(running.update(&status(3, "running")), Some(false));
        assert!(running.has_prompt);
        assert_eq!(running.update(&status(2, "done")), None);
        assert_eq!(running.update(&status(4, "done")), Some(false));
        assert_eq!(running.update(&status(5, "running")), Some(true));
        assert!(!running.has_prompt);

        running.is_replaced = true;
        assert_eq!(running.update(&status(6, "done")), None, "it makes room for the next one");
        running.is_replaced = false;
        assert_eq!(running.update(&status(7, "running")), Some(true));
        running.is_gone();
        assert_eq!(running.update(&status(8, "running")), Some(true));
    }
}
