//! A program on a PTY and the terminal it draws to.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::emulator::{Emulator, SelectionKind};
use crate::input::{KeyInput, MouseInput};
use crate::screen::Screen;
use crate::{Event, Size, Theme};

/// macOS's `openpty` fails now and then (error -6) when two threads are in it
/// at once.
static OPENING: Mutex<()> = Mutex::new(());

/// How long a program may hold the screen (DEC mode 2026) before it is shown
/// anyway.
const HOLD_LIMIT: Duration = Duration::from_millis(150);

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("the terminal could not be created: {0:?}")]
    Emulator(libghostty_vt::Error),
    #[error("no pseudoterminal: {0}")]
    Pty(String),
    #[error("{program} could not be started: {reason}")]
    Program { program: String, reason: String },
}

#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Program and arguments; the user's shell when empty.
    pub command: Vec<String>,
    pub directory: Option<PathBuf>,
    pub size: Size,
    pub theme: Theme,
}

/// Told that the session has something new. Called on the session's threads.
pub type Notify = Arc<dyn Fn(Event) + Send + Sync>;

struct Shared {
    emulator: Mutex<Emulator>,
    /// A [`Event::Changed`] is on its way and no screen was taken since, so
    /// another would tell the view nothing.
    announced: AtomicBool,
    notify: Notify,
}

impl Shared {
    fn announce(&self) {
        if !self.announced.swap(true, Ordering::AcqRel) {
            (self.notify)(Event::Changed);
        }
    }
}

/// Dropping it ends the program.
pub struct Session {
    shared: Arc<Shared>,
    /// Written by a thread of its own: a program that does not read its input
    /// must not block the interface.
    input: Sender<Vec<u8>>,
    pty: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl Session {
    pub fn spawn(options: SpawnOptions, notify: Notify) -> Result<Self, SpawnError> {
        let size = options.size.clamped();
        let emulator = Emulator::new(size, options.theme).map_err(SpawnError::Emulator)?;
        let pty = {
            let _opening = OPENING.lock();
            native_pty_system().openpty(pty_size(size)).map_err(|e| SpawnError::Pty(format!("{e:#}")))?
        };

        let mut command = match options.command.split_first() {
            Some((program, arguments)) => {
                let mut command = CommandBuilder::new(program);
                command.args(arguments);
                command
            }
            None => CommandBuilder::new_default_prog(),
        };
        if let Some(directory) = options.directory.or_else(std::env::home_dir) {
            command.cwd(directory);
        }
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "waveterm-next");
        command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));

        let mut child = pty.slave.spawn_command(command).map_err(|e| SpawnError::Program {
            program: options.command.first().cloned().unwrap_or_else(|| "the shell".into()),
            reason: format!("{e:#}"),
        })?;
        // With our copy open the reader would never see the program's end.
        drop(pty.slave);
        let killer = child.clone_killer();
        let reader = pty.master.try_clone_reader().map_err(|e| SpawnError::Pty(format!("{e:#}")))?;
        let writer = pty.master.take_writer().map_err(|e| SpawnError::Pty(format!("{e:#}")))?;

        let shared = Arc::new(Shared { emulator: Mutex::new(emulator), announced: AtomicBool::new(false), notify });
        let (input, input_queue) = channel::<Vec<u8>>();
        let (held, holds) = channel::<()>();

        start("pty-write", move || write_input(writer, input_queue));
        start("pty-hold", {
            let shared = Arc::clone(&shared);
            move || end_holds(&shared, holds)
        });
        start("pty-read", {
            let (shared, input) = (Arc::clone(&shared), input.clone());
            move || read_output(reader, &shared, &input, &held)
        });
        // Its own thread: on Windows the output does not end with the program.
        start("pty-wait", {
            let shared = Arc::clone(&shared);
            move || {
                let code = child.wait().map_or(-1, |status| status.exit_code() as i32);
                (shared.notify)(Event::Exited(code));
            }
        });
        Ok(Self { shared, input, pty: pty.master, killer })
    }

    /// The screen as it is now; [`Event::Changed`] comes again only after
    /// this was called.
    pub fn screen(&self) -> Screen {
        self.shared.announced.store(false, Ordering::Release);
        self.shared.emulator.lock().screen()
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.input.send(bytes);
        }
    }

    /// Returns whether the key meant anything to the terminal.
    pub fn key(&self, input: &KeyInput) -> bool {
        let bytes = self.shared.emulator.lock().encode_key(input);
        self.type_bytes(bytes)
    }

    /// Text from an input method.
    pub fn text(&self, text: &str) {
        self.type_bytes(text.as_bytes().to_vec());
    }

    pub fn paste(&self, text: &str) {
        let bytes = self.shared.emulator.lock().encode_paste(text);
        self.type_bytes(bytes);
    }

    fn type_bytes(&self, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() {
            return false;
        }
        self.shared.emulator.lock().scroll_to_bottom();
        self.write(bytes);
        true
    }

    /// Returns whether the program took the event; if not, it is the view's.
    pub fn mouse(&self, input: &MouseInput) -> bool {
        let mut emulator = self.shared.emulator.lock();
        let taken = emulator.wants_mouse();
        let bytes = emulator.encode_mouse(input);
        drop(emulator);
        self.write(bytes);
        taken
    }

    /// Turn the wheel by rows; positive scrolls back.
    pub fn scroll(&self, rows: i32) {
        let mut emulator = self.shared.emulator.lock();
        if emulator.wheel_sends_arrows() {
            let key = if rows > 0 { "up" } else { "down" };
            let bytes = emulator.encode_key(&KeyInput { key: key.into(), ..Default::default() });
            drop(emulator);
            self.write(bytes.repeat(rows.unsigned_abs() as usize));
        } else {
            emulator.scroll(rows);
            drop(emulator);
            self.shared.announce();
        }
    }

    pub fn resize(&self, size: Size) {
        let size = size.clamped();
        if self.shared.emulator.lock().resize(size) {
            if let Err(error) = self.pty.resize(pty_size(size)) {
                tracing::warn!(%error, "pty resize refused");
            }
            self.shared.announce();
        }
    }

    pub fn start_selection(&self, kind: SelectionKind, row: usize, column: usize) {
        self.shared.emulator.lock().start_selection(kind, row, column);
        self.shared.announce();
    }

    pub fn extend_selection(&self, row: usize, column: usize) {
        self.shared.emulator.lock().extend_selection(row, column);
        self.shared.announce();
    }

    pub fn selected_text(&self) -> Option<String> {
        self.shared.emulator.lock().selected_text()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Fails only when the program has already ended.
        let _ = self.killer.kill();
    }
}

fn start(name: &str, body: impl FnOnce() + Send + 'static) {
    thread::Builder::new().name(name.into()).spawn(body).expect("a thread for the session");
}

fn read_output(mut reader: Box<dyn Read + Send>, shared: &Shared, input: &Sender<Vec<u8>>, held: &Sender<()>) {
    let mut buffer = vec![0; 64 << 10];
    let (mut replies, mut events) = (Vec::new(), Vec::new());
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            // Linux reports the end of the program's side as EIO.
            Err(_) => return,
        };
        let mut emulator = shared.emulator.lock();
        emulator.advance(&buffer[..count], &mut replies, &mut events);
        let is_held = emulator.is_held();
        drop(emulator);
        if !replies.is_empty() {
            let _ = input.send(std::mem::take(&mut replies));
        }
        for event in events.drain(..) {
            (shared.notify)(event);
        }
        if is_held {
            let _ = held.send(());
        } else {
            shared.announce();
        }
    }
}

fn write_input(mut writer: Box<dyn Write + Send>, queue: Receiver<Vec<u8>>) {
    for bytes in queue {
        if writer.write_all(&bytes).and_then(|()| writer.flush()).is_err() {
            return;
        }
    }
}

/// Show a screen whose program stopped sending in the middle of an update.
fn end_holds(shared: &Shared, holds: Receiver<()>) {
    while holds.recv().is_ok() {
        loop {
            match holds.recv_timeout(HOLD_LIMIT) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let mut emulator = shared.emulator.lock();
        if emulator.is_held() {
            emulator.release_hold();
            drop(emulator);
            shared.announce();
        }
    }
}

fn pty_size(size: Size) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.columns,
        pixel_width: size.columns.saturating_mul(size.cell_width),
        pixel_height: size.rows.saturating_mul(size.cell_height),
    }
}
