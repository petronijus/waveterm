//! A terminal whose program `wavesrv` runs, as the controller of a block. The
//! program may be on another computer, and it may be older than this app.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::Mutex;
use wave_term::{Feed, Link, Notify, Session, Size, SpawnError, Theme};

use crate::client::{Client, RpcError, Subscription};
use crate::generated::{
    BlockControllerRuntimeStatus, CommandBlockInputData, CommandControllerResyncData, RuntimeOpts, TermSize,
    WSFileEventData, event,
};
use crate::json::ORef;

/// The block's file with everything the program wrote, or its newest 2 MiB.
const OUTPUT_FILE: &str = "term";
/// How often to ask whether the program takes input yet, and for how long.
const RETRY_DELAY: Duration = Duration::from_millis(10);
const START_LIMIT: Duration = Duration::from_secs(3);
/// Clears the screen and the history: what is left when `wavesrv` empties the
/// file.
const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";

/// Opens the terminal of a block and starts its program if it does not run.
/// What the program wrote before comes first. The block's name is known to the
/// program, and stays: dropping the session leaves the block as it is.
pub fn open_terminal(
    client: &Client,
    tab: &str,
    block: &str,
    size: Size,
    theme: Theme,
    notify: Notify,
) -> Result<Session, SpawnError> {
    let output = Arc::new(Mutex::new(None::<Output>));
    let (input, queue) = channel();
    let link =
        BlockLink { input: input.clone(), _subscriptions: subscribe(client, tab, block, &output, input.clone()) };
    let reply = Box::new(move |bytes| {
        let _ = input.send(Input::Bytes(bytes));
    });
    let (session, feed) = Session::attach(size, theme, Box::new(link), reply, notify)?;
    *output.lock() = Some(Output { feed, position: 0, waiting: Some(Vec::new()), is_running: false });

    let program = Program { client: client.clone(), block: block.into(), size };
    let tab = tab.to_string();
    let body = move || {
        if let Err(error) = catch_up(&program.client, &program.block, &output) {
            tracing::warn!(%error, block = program.block, "the terminal's past could not be read");
        }
        if let Err(error) = resync(&program.client, &tab, &program.block, size) {
            // The place where the program's own errors would be.
            let text = format!("\r\n\x1b[31mThe program could not be started: {error}\x1b[0m\r\n");
            if let Some(output) = output.lock().as_mut() {
                output.feed.output(text.as_bytes());
            }
        }
        // The subscriptions keep the output; this thread must not, or the
        // input would never end.
        let output = {
            let weak = Arc::downgrade(&output);
            drop(output);
            weak
        };
        program.send_input(&queue, || {
            if let Some(output) = output.upgrade()
                && let Some(output) = output.lock().as_mut()
            {
                output.is_running = true;
            }
        });
    };
    thread::Builder::new().name("block-input".into()).spawn(body).expect("a thread for the terminal");
    Ok(session)
}

struct Output {
    feed: Feed,
    /// How far into the output file the terminal is.
    position: i64,
    /// Output that came while the file was being read.
    waiting: Option<Vec<Vec<u8>>>,
    /// A status of an earlier run must not end this one.
    is_running: bool,
}

impl Output {
    fn append(&mut self, bytes: Vec<u8>) {
        match &mut self.waiting {
            Some(waiting) => waiting.push(bytes),
            None => {
                self.position += bytes.len() as i64;
                self.feed.output(&bytes);
            }
        }
    }

    /// Takes the file's content from [`Self::position`] on, then what came
    /// while it was read.
    fn catch_up(&mut self, past: &[u8], end: i64) {
        self.feed.replay(past);
        self.position = end;
        let waiting = self.waiting.take().unwrap_or_default();
        let known = already_in(past, &waiting);
        for bytes in waiting.into_iter().skip(known) {
            self.append(bytes);
        }
    }
}

/// How many of the waiting pieces the file already had when it was read. An
/// event does not say where in the file its bytes are, so this compares: the
/// most pieces that together are the end of the file.
fn already_in(past: &[u8], waiting: &[Vec<u8>]) -> usize {
    (1..=waiting.len()).rev().find(|&count| past.ends_with(&waiting[..count].concat())).unwrap_or(0)
}

type SharedOutput = Arc<Mutex<Option<Output>>>;

fn subscribe(
    client: &Client,
    tab: &str,
    block: &str,
    output: &SharedOutput,
    input: Sender<Input>,
) -> [Subscription; 3] {
    let scope = ORef::new("block", block).to_string();
    let on_file = {
        let output = Arc::clone(output);
        move |event: &crate::generated::WaveEvent| {
            let Ok(change) = serde_json::from_value::<WSFileEventData>(event.data.clone()) else { return };
            if change.file_name != OUTPUT_FILE {
                return;
            }
            let mut output = output.lock();
            let Some(output) = output.as_mut() else { return };
            match change.file_op.as_str() {
                "append" => match BASE64_STANDARD.decode(&change.data64) {
                    Ok(bytes) => output.append(bytes),
                    Err(error) => tracing::warn!(%error, "unreadable output"),
                },
                "truncate" => {
                    output.position = 0;
                    if let Some(waiting) = &mut output.waiting {
                        waiting.clear();
                    }
                    output.feed.replay(CLEAR);
                }
                other => tracing::debug!(operation = other, "change of the output file ignored"),
            }
        }
    };
    let on_status = {
        let output = Arc::clone(output);
        move |event: &crate::generated::WaveEvent| {
            let Ok(status) = serde_json::from_value::<BlockControllerRuntimeStatus>(event.data.clone()) else { return };
            let mut output = output.lock();
            let Some(output) = output.as_mut() else { return };
            match status.shell_proc_status.as_str() {
                "running" => {
                    output.is_running = true;
                    let _ = input.send(Input::Started);
                }
                "done" if std::mem::take(&mut output.is_running) => {
                    output.feed.exited(status.shell_proc_exit_code as i32);
                }
                _ => {}
            }
        }
    };
    let on_reconnect = {
        let (client, tab, block, output) = (client.clone_weak(), tab.to_string(), block.to_string(), output.clone());
        move || {
            let Some(client) = client.upgrade() else { return };
            if let Some(output) = output.lock().as_mut() {
                output.waiting.get_or_insert_default();
            }
            let (tab, block, output) = (tab.clone(), block.clone(), output.clone());
            let body = move || {
                if let Err(error) = catch_up(&client, &block, &output) {
                    tracing::warn!(%error, block, tab, "the terminal's output could not be read again");
                }
            };
            thread::Builder::new().name("block-catch-up".into()).spawn(body).expect("a thread for the terminal");
        }
    };
    [
        client.subscribe(event::BLOCKFILE, Some(&scope), on_file),
        client.subscribe(event::CONTROLLERSTATUS, Some(&scope), on_status),
        client.on_reconnect(on_reconnect),
    ]
}

fn catch_up(client: &Client, block: &str, output: &SharedOutput) -> Result<(), RpcError> {
    let position = output.lock().as_ref().map_or(0, |output| output.position);
    let file = client.read_file(block, OUTPUT_FILE, position);
    let mut output = output.lock();
    let Some(output) = output.as_mut() else { return Ok(()) };
    match file {
        Ok(Some(file)) => output.catch_up(&file.data, file.info.size),
        Ok(None) => output.catch_up(&[], position),
        Err(error) => {
            output.catch_up(&[], position);
            return Err(error);
        }
    }
    Ok(())
}

fn resync(client: &Client, tab: &str, block: &str, size: Size) -> Result<(), RpcError> {
    client.rpc().timeout(Duration::from_secs(60)).controller_resync(&CommandControllerResyncData {
        tab_id: tab.into(),
        block_id: block.into(),
        rt_opts: Some(RuntimeOpts { term_size: term_size(size), ..Default::default() }),
        ..Default::default()
    })
}

fn term_size(size: Size) -> TermSize {
    TermSize { rows: size.rows.into(), cols: size.columns.into() }
}

enum Input {
    Bytes(Vec<u8>),
    Size(Size),
    /// The program runs, or is about to.
    Started,
}

struct BlockLink {
    input: Sender<Input>,
    _subscriptions: [Subscription; 3],
}

impl Link for BlockLink {
    fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Bytes(bytes));
    }

    fn resize(&self, size: Size) {
        let _ = self.input.send(Input::Size(size));
    }
}

/// What waits to be sent to the program.
#[derive(Default)]
struct Unsent {
    bytes: Vec<u8>,
    size: Option<Size>,
}

impl Unsent {
    fn add(&mut self, input: Input) {
        match input {
            Input::Bytes(bytes) => self.bytes.extend(bytes),
            Input::Size(size) => self.size = Some(size),
            Input::Started => {}
        }
    }
}

/// The far end of the input: the program of a block.
struct Program {
    client: Client,
    block: String,
    size: Size,
}

impl Program {
    /// Sends one message at a time and waits for its answer, because `wavesrv`
    /// handles each in a goroutine of its own: two that are on their way
    /// together may arrive in either order. What is typed meanwhile goes in
    /// the next message. Ends when nobody can type any more.
    fn send_input(&self, queue: &Receiver<Input>, on_ready: impl Fn()) {
        let Some(mut unsent) = self.wait_until_ready(queue) else { return };
        on_ready();
        loop {
            if let Some(size) = unsent.size.take() {
                self.send(CommandBlockInputData { term_size: Some(term_size(size)), ..Default::default() });
            }
            if !unsent.bytes.is_empty() {
                let bytes = std::mem::take(&mut unsent.bytes);
                self.send(CommandBlockInputData { input_data64: BASE64_STANDARD.encode(bytes), ..Default::default() });
            }
            let Ok(input) = queue.recv() else { return };
            unsent.add(input);
            queue.try_iter().for_each(|input| unsent.add(input));
        }
    }

    /// `wavesrv` says that it started a program before the program can take
    /// input, and throws away what comes too early. So this repeats the size
    /// until it is accepted. Returns what was typed in the meantime.
    fn wait_until_ready(&self, queue: &Receiver<Input>) -> Option<Unsent> {
        let mut unsent = Unsent { size: Some(self.size), ..Default::default() };
        loop {
            let give_up = Instant::now() + START_LIMIT;
            while Instant::now() < give_up {
                let size = unsent.size.unwrap_or(self.size);
                let probe =
                    self.request(CommandBlockInputData { term_size: Some(term_size(size)), ..Default::default() });
                if probe.is_ok() {
                    unsent.size = None;
                    return Some(unsent);
                }
                match queue.recv_timeout(RETRY_DELAY) {
                    Ok(input) => unsent.add(input),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return None,
                }
            }
            // Nothing runs, and asking for ever would cost power.
            loop {
                match queue.recv().ok()? {
                    Input::Started => break,
                    input => unsent.add(input),
                }
            }
        }
    }

    fn send(&self, input: CommandBlockInputData) {
        // Not repeated: it is not known whether the program got it.
        if let Err(error) = self.request(input) {
            tracing::warn!(%error, block = self.block, "input lost");
        }
    }

    fn request(&self, input: CommandBlockInputData) -> Result<(), RpcError> {
        self.client.rpc().controller_input(&CommandBlockInputData { block_id: self.block.clone(), ..input })
    }
}

#[cfg(test)]
mod tests {
    use super::already_in;

    fn pieces(texts: &[&str]) -> Vec<Vec<u8>> {
        texts.iter().map(|text| text.as_bytes().to_vec()).collect()
    }

    #[test]
    fn output_that_the_file_already_had_is_not_shown_twice() {
        assert_eq!(already_in(b"one two three ", &pieces(&["two ", "three ", "four "])), 2);
        assert_eq!(already_in(b"one ", &pieces(&["two ", "three "])), 0);
        assert_eq!(already_in(b"", &pieces(&["one "])), 0);
        assert_eq!(already_in(b"one ", &[]), 0);
    }
}
