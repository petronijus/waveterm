//! A program and the terminal it draws to. The program runs on a local PTY
//! ([`Session::spawn`]) or behind a [`Link`] of the caller's.

use std::io::{Read, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::buffer::{Hyperlink, Query, find, join_lines};
use crate::emulator::{Emulator, Match, SelectionKind, Snapshot};
use crate::image::decode_iterm;
use crate::input::{KeyInput, MouseInput};
use crate::scanner::{Piece, Scanner};
use crate::screen::Screen;
use crate::shell::{ShellEvent, parse_directory};
use crate::{Event, Options, Size, Theme, sixel};

/// macOS's `openpty` fails now and then (error -6) when two threads are in it
/// at once.
static OPENING: Mutex<()> = Mutex::new(());

/// How long a program may hold the screen (DEC mode 2026) before it is shown
/// anyway.
const HOLD_LIMIT: Duration = Duration::from_millis(150);
/// Rows that are read at once. Drawing and output wait for that long.
const READ_ROWS: usize = 1000;
/// Places of one search that are shown; the newest, if there are more.
const MATCH_LIMIT: usize = 10_000;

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
    pub options: Options,
}

/// Told that the session has something new. Called on the session's threads.
pub type Notify = Arc<dyn Fn(Event) + Send + Sync>;

struct Shared {
    emulator: Mutex<Emulator>,
    /// A [`Event::Changed`] is on its way and no screen was taken since, so
    /// another would tell the view nothing.
    announced: AtomicBool,
    /// When the last output came, in milliseconds since 1970.
    updated: AtomicU64,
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

    /// Each part in a write of its own, with a pause between them that lets
    /// the program read one before the next comes. What is written after this
    /// comes after all of them.
    fn write_apart(&self, parts: Vec<Vec<u8>>) {
        parts.into_iter().for_each(|part| self.write(part));
    }

    fn resize(&self, size: Size);
}

/// Where a program's output goes in.
pub struct Feed {
    shared: Arc<Shared>,
    /// The terminal's answers to what the program asks it.
    reply: Box<dyn Fn(Vec<u8>) + Send>,
    scanner: Scanner,
    held: Sender<()>,
    replies: Vec<u8>,
    events: Vec<Event>,
}

impl Feed {
    pub fn output(&mut self, bytes: &[u8]) {
        self.take(bytes, true);
        if !self.replies.is_empty() {
            (self.reply)(std::mem::take(&mut self.replies));
        }
        for event in self.events.drain(..) {
            (self.shared.notify)(event);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        self.shared.updated.store(now.as_millis() as u64, Ordering::Relaxed);
        if self.shared.emulator.lock().is_held() {
            let _ = self.held.send(());
        } else {
            self.shared.announce();
        }
    }

    /// Output from the past: it draws, but what it asked was answered then,
    /// and its bells and clipboard requests are over.
    pub fn replay(&mut self, bytes: &[u8]) {
        self.take(bytes, false);
        self.replies.clear();
        for event in self.events.drain(..) {
            if matches!(event, Event::Title(_)) {
                (self.shared.notify)(event);
            }
        }
        self.shared.announce();
    }

    /// Draws what was in a terminal before.
    pub fn restore(&mut self, snapshot: &Snapshot) {
        self.shared.emulator.lock().restore(snapshot);
        self.shared.announce();
    }

    fn take(&mut self, bytes: &[u8], is_live: bool) {
        let Self { shared, scanner, replies, events, .. } = self;
        // Images are decoded before the lock is taken, as that takes a while.
        scanner.scan(bytes, |piece| match piece {
            Piece::Bytes(bytes) => shared.emulator.lock().advance(bytes, replies, events),
            Piece::Alternate(bytes) => {
                let mut emulator = shared.emulator.lock();
                emulator.keep_primary();
                emulator.advance(bytes, replies, events);
            }
            Piece::Osc(7, data) => events.extend(parse_directory(&data).map(Event::Directory)),
            Piece::Osc(16162, data) => {
                let Some(event) = ShellEvent::parse(&data) else { return };
                if is_live {
                    shared.emulator.lock().on_shell(&event);
                }
                events.push(Event::Shell(event));
            }
            Piece::Osc(_, data) => {
                let size = shared.emulator.lock().size();
                if let Some(image) = decode_iterm(&data, size) {
                    shared.emulator.lock().show_image(&image);
                }
            }
            Piece::Sixel(parameters, data) => {
                let background = shared.emulator.lock().theme().background;
                if let Some(image) = sixel::decode(&parameters, &data, background) {
                    shared.emulator.lock().show_sixels(&image);
                }
            }
            Piece::Fixed(is_fixed) => shared.emulator.lock().fix_sixels(is_fixed),
            Piece::Graphics(parameters) => shared.emulator.lock().answer_about_sixels(&parameters, replies),
        });
    }

    /// Whether the program edits lines, as shells do once they have started.
    pub fn has_line_editor(&self) -> bool {
        self.shared.emulator.lock().has_line_editor()
    }

    /// None if the terminal cannot be written down.
    pub fn snapshot(&self) -> Option<Snapshot> {
        self.shared.emulator.lock().snapshot()
    }
}

/// Lines out of a terminal and its history.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lines {
    /// Rows the terminal has.
    pub total: usize,
    /// How many rows are below the last of `lines`.
    pub start: usize,
    pub lines: Vec<String>,
    /// When the terminal last changed, in milliseconds since 1970.
    pub updated: u64,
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
        options: Options,
        link: Box<dyn Link>,
        reply: Box<dyn Fn(Vec<u8>) + Send>,
        notify: Notify,
    ) -> Result<(Self, Feed), SpawnError> {
        let emulator = Emulator::new(size, theme, options).map_err(SpawnError::Emulator)?;
        let shared = Arc::new(Shared {
            emulator: Mutex::new(emulator),
            announced: AtomicBool::new(false),
            updated: AtomicU64::new(0),
            notify,
        });
        let (held, holds) = channel::<()>();
        start("term-hold", {
            let shared = Arc::clone(&shared);
            move || end_holds(&shared, holds)
        });
        let feed = Feed {
            shared: Arc::clone(&shared),
            reply,
            scanner: Scanner::new(),
            held,
            replies: Vec::new(),
            events: Vec::new(),
        };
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
        let (session, feed) =
            Self::attach(size, options.theme, options.options, Box::new(program), reply, Arc::clone(&notify))?;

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

    pub fn set_theme(&self, theme: Theme) {
        let mut emulator = self.shared.emulator.lock();
        if emulator.theme() == theme {
            return;
        }
        let report = emulator.set_theme(theme);
        drop(emulator);
        self.write(report);
        self.shared.announce();
    }

    pub fn set_options(&self, options: Options) {
        let mut emulator = self.shared.emulator.lock();
        if emulator.options() == options {
            return;
        }
        emulator.set_options(options);
        drop(emulator);
        self.shared.announce();
    }

    /// To the program, and nothing else.
    fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.link.write(bytes);
        }
    }

    /// What a key sends to the program; empty if it means nothing to it.
    pub fn key_bytes(&self, input: &KeyInput) -> Vec<u8> {
        self.shared.emulator.lock().encode_key(input)
    }

    /// What pasted text is to the program: marked as pasted, if it wants that.
    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        self.shared.emulator.lock().encode_paste(text)
    }

    /// Something the user typed or pasted: shows the place where it appears.
    pub fn send(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.show_cursor();
            self.link.write(bytes);
        }
    }

    /// Like [`Self::send`], each part as if it were typed on its own.
    pub fn send_apart(&self, parts: Vec<Vec<u8>>) {
        self.show_cursor();
        self.link.write_apart(parts);
    }

    fn show_cursor(&self) {
        self.shared.emulator.lock().scroll_to_bottom();
        self.shared.announce();
    }

    /// Whether the terminal has the keyboard, which some programs want to know.
    pub fn set_focused(&self, is_focused: bool) {
        let bytes = self.shared.emulator.lock().encode_focus(is_focused);
        self.write(bytes);
    }

    /// Whether a full-screen program hides the shell and its history.
    pub fn is_alternate(&self) -> bool {
        self.shared.emulator.lock().is_alternate()
    }

    /// The line that is being typed, up to the cursor.
    pub fn text_before_cursor(&self) -> String {
        self.shared.emulator.lock().text_before_cursor()
    }

    pub fn takes_bracketed_paste(&self) -> bool {
        self.shared.emulator.lock().takes_bracketed_paste()
    }

    /// Forgets the history and all rows but the one with the cursor.
    pub fn clear(&self) {
        self.shared.emulator.lock().clear();
        self.shared.announce();
    }

    pub fn wants_mouse(&self) -> bool {
        self.shared.emulator.lock().wants_mouse()
    }

    /// The address under a visible cell.
    pub fn link_at(&self, row: usize, column: usize) -> Option<Hyperlink> {
        self.shared.emulator.lock().link_at(row, column)
    }

    /// Searches the terminal and its history, which takes a while.
    pub fn find(&self, query: &Query) -> Vec<Match> {
        let mut rows = Vec::new();
        loop {
            let emulator = self.shared.emulator.lock();
            if rows.len() >= emulator.total_rows() {
                break;
            }
            rows.extend(emulator.text_rows(rows.len()..rows.len() + READ_ROWS));
        }
        let places = find(&rows, query, MATCH_LIMIT);
        let mut matches = Vec::with_capacity(places.len());
        for places in places.chunks(READ_ROWS) {
            let emulator = self.shared.emulator.lock();
            matches.extend(places.iter().map(|places| emulator.locate(&rows, *places)));
        }
        matches
    }

    /// Everything the terminal has, as text.
    pub fn contents(&self) -> String {
        self.lines(0, None).lines.join("\n")
    }

    /// Lines by their rows, counted from the last one up. Without an `end`, up
    /// to the oldest.
    pub fn lines(&self, start: usize, end: Option<usize>) -> Lines {
        let total = self.shared.emulator.lock().total_rows();
        let rows = total - end.unwrap_or(total).min(total)..total - start.min(total);
        self.read(rows, total)
    }

    /// The shell's last command with its output; everything, if the shell does
    /// not say where they begin. Only the last thousand lines.
    pub fn last_command(&self) -> Lines {
        const LINES: usize = 1000;
        let (rows, total) = {
            let emulator = self.shared.emulator.lock();
            (emulator.last_command(), emulator.total_rows())
        };
        let mut read = self.read(rows, total);
        let surplus = read.lines.len().saturating_sub(LINES);
        read.lines.drain(..surplus);
        read
    }

    fn read(&self, rows: Range<usize>, total: usize) -> Lines {
        let mut texts = Vec::new();
        for start in rows.clone().step_by(READ_ROWS) {
            texts.extend(self.shared.emulator.lock().text_rows(start..rows.end.min(start + READ_ROWS)));
        }
        Lines {
            total,
            start: total - rows.end,
            lines: join_lines(&texts, rows.end >= total),
            updated: self.shared.updated.load(Ordering::Relaxed),
        }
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

    /// To a row, counted from the oldest.
    pub fn scroll_to(&self, row: usize) {
        self.shared.emulator.lock().scroll_to(row);
        self.shared.announce();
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

    pub fn clear_selection(&self) {
        self.shared.emulator.lock().clear_selection();
        self.shared.announce();
    }

    /// The terminal's own line breaks are not in it.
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
