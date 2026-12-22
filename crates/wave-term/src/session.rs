//! A program and the terminal it draws to. The program runs on a local PTY
//! ([`Session::spawn`]) or behind a [`Link`] of the caller's.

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

/// The way to a program that is not on a local PTY. Dropped with the session.
/// Called on the interface's thread, so neither may block.
pub trait Link: Send + Sync {
    fn write(&self, bytes: Vec<u8>);
    fn resize(&self, size: Size);
}

/// Where a program's output goes in.
pub struct Feed {
    shared: Arc<Shared>,
    /// The terminal's answers to what the program asks it.
    reply: Box<dyn Fn(Vec<u8>) + Send>,
    held: Sender<()>,
    replies: Vec<u8>,
    events: Vec<Event>,
}

impl Feed {
    pub fn output(&mut self, bytes: &[u8]) {
        let mut emulator = self.shared.emulator.lock();
        emulator.advance(bytes, &mut self.replies, &mut self.events);
        let is_held = emulator.is_held();
        drop(emulator);
        if !self.replies.is_empty() {
            (self.reply)(std::mem::take(&mut self.replies));
        }
        for event in self.events.drain(..) {
            (self.shared.notify)(event);
        }
        if is_held {
            let _ = self.held.send(());
        } else {
            self.shared.announce();
        }
    }

    /// Output from the past: it draws, but what it asked was answered then,
    /// and its bells and clipboard requests are over.
    pub fn replay(&mut self, bytes: &[u8]) {
        self.shared.emulator.lock().advance(bytes, &mut self.replies, &mut self.events);
        self.replies.clear();
        for event in self.events.drain(..) {
            if matches!(event, Event::Title(_)) {
                (self.shared.notify)(event);
            }
        }
        self.shared.announce();
    }

    pub fn exited(&self, code: i32) {
        (self.shared.notify)(Event::Exited(code));
    }
}

struct LocalProgram {
    /// Written by a thread of its own: a program that does not read its input
    /// must not block the interface.
    input: Sender<Vec<u8>>,
    pty: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

impl Link for LocalProgram {
    fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }

    fn resize(&self, size: Size) {
        if let Err(error) = self.pty.lock().resize(pty_size(size)) {
            tracing::warn!(%error, "pty resize refused");
        }
    }
}

impl Drop for LocalProgram {
    fn drop(&mut self) {
        // Fails only when the program has already ended.
        let _ = self.killer.get_mut().kill();
    }
}

/// Dropping it ends a program on a local PTY.
pub struct Session {
    shared: Arc<Shared>,
    link: Box<dyn Link>,
}

impl Session {
    /// A terminal for a program that runs elsewhere. `reply` sends the
    /// terminal's own answers; it is called from [`Feed::output`].
    pub fn attach(
        size: Size,
        theme: Theme,
        link: Box<dyn Link>,
        reply: Box<dyn Fn(Vec<u8>) + Send>,
        notify: Notify,
    ) -> Result<(Self, Feed), SpawnError> {
        let emulator = Emulator::new(size.clamped(), theme).map_err(SpawnError::Emulator)?;
        let shared = Arc::new(Shared { emulator: Mutex::new(emulator), announced: AtomicBool::new(false), notify });
        let (held, holds) = channel::<()>();
        start("term-hold", {
            let shared = Arc::clone(&shared);
            move || end_holds(&shared, holds)
        });
        let feed = Feed { shared: Arc::clone(&shared), reply, held, replies: Vec::new(), events: Vec::new() };
        Ok((Self { shared, link }, feed))
    }

    pub fn spawn(options: SpawnOptions, notify: Notify) -> Result<Self, SpawnError> {
        let size = options.size.clamped();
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

        let (input, input_queue) = channel::<Vec<u8>>();
        let program = LocalProgram { input: input.clone(), pty: Mutex::new(pty.master), killer: Mutex::new(killer) };
        let reply = Box::new(move |bytes| {
            let _ = input.send(bytes);
        });
        let (session, feed) = Self::attach(size, options.theme, Box::new(program), reply, Arc::clone(&notify))?;

        start("pty-write", move || write_input(writer, input_queue));
        start("pty-read", move || read_output(reader, feed));
        // Its own thread: on Windows the output does not end with the program.
        start("pty-wait", move || {
            let code = child.wait().map_or(-1, |status| status.exit_code() as i32);
            notify(Event::Exited(code));
        });
        Ok(session)
    }

    /// The screen as it is now; [`Event::Changed`] comes again only after
    /// this was called.
    pub fn screen(&self) -> Screen {
        self.shared.announced.store(false, Ordering::Release);
        self.shared.emulator.lock().screen()
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.link.write(bytes);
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
            self.link.resize(size);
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

fn start(name: &str, body: impl FnOnce() + Send + 'static) {
    thread::Builder::new().name(name.into()).spawn(body).expect("a thread for the session");
}

fn read_output(mut reader: Box<dyn Read + Send>, mut feed: Feed) {
    let mut buffer = vec![0; 64 << 10];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => feed.output(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // Linux reports the end of the program's side as EIO.
            Err(_) => return,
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
