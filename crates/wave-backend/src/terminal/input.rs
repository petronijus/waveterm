//! The way from the keyboard to the program of a block.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::json;
use wave_term::Size;

use super::output::SharedRunning;
use super::term_size;
use crate::client::{Client, RpcError};
use crate::generated::{
    BlockControllerRuntimeStatus, CommandBlockInputData, CommandControllerResyncData, CommandSetRTInfoData, RuntimeOpts,
};
use crate::json::{Meta, ORef};

/// A connection to another computer may ask for a password first.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// How `wavesrv` begins the error when the block's computer is not connected.
const NO_CONNECTION: &str = "cannot start shellproc";
/// How often to ask whether the program takes input yet, and for how long.
const RETRY_DELAY: Duration = Duration::from_millis(10);
const START_LIMIT: Duration = Duration::from_secs(3);
/// How long a new view gets to say how large it is. A shell that starts in
/// the wrong size draws its prompt twice.
const FIRST_SIZE_LIMIT: Duration = Duration::from_millis(250);
/// What is typed before a shell's prompt waits for it, but no longer than this:
/// the shell may never show one that is known as such.
const PROMPT_LIMIT: Duration = Duration::from_secs(3);
/// A shell that wrote something and then nothing for so long has its prompt,
/// or its start asks for something.
const PROMPT_PAUSE: Duration = Duration::from_millis(300);
const PROMPT_POLL: Duration = Duration::from_millis(20);
/// Enough for the program to read one part before the next comes.
const PART_DELAY: Duration = Duration::from_millis(15);

pub(super) enum Input {
    Typed(Vec<u8>),
    /// Each in a message of its own, with a pause between them.
    Apart(Vec<Vec<u8>>),
    /// The terminal's own answer to a question of the program.
    Reply(Vec<u8>),
    Size(Size),
    /// Something about the shell, for `wavesrv`.
    Known(Meta),
    /// Another program runs.
    Started,
    /// The program should run; with `is_forced` another one than now.
    Start {
        is_forced: bool,
    },
}

#[derive(Debug, PartialEq)]
struct Part {
    bytes: Vec<u8>,
    is_alone: bool,
}

/// What waits to be sent to the program.
#[derive(Default)]
struct Unsent {
    typed: VecDeque<Part>,
    replies: Vec<u8>,
    size: Option<Size>,
}

impl Unsent {
    fn type_bytes(&mut self, bytes: Vec<u8>) {
        match self.typed.back_mut() {
            Some(last) if !last.is_alone => last.bytes.extend(bytes),
            _ => self.typed.push_back(Part { bytes, is_alone: false }),
        }
    }

    fn type_apart(&mut self, parts: Vec<Vec<u8>>) {
        self.typed.extend(parts.into_iter().map(|bytes| Part { bytes, is_alone: true }));
    }
}

/// The far end of the input: the program of a block.
pub(super) struct Program {
    pub client: Client,
    tab: String,
    pub block: String,
    queue: Receiver<Input>,
    running: SharedRunning,
    unsent: Unsent,
    /// The last size the program was told, or will be told first.
    size: Size,
    /// Wanted, and whether instead of one that runs.
    start: Option<bool>,
    /// Another program runs, which has not shown its prompt yet.
    has_started: bool,
    is_shell: bool,
}

/// Nobody can type any more: the view is gone.
struct Closed;

impl Program {
    pub(super) fn new(
        client: Client,
        tab: &str,
        block: String,
        queue: Receiver<Input>,
        running: SharedRunning,
        size: Option<Size>,
    ) -> Self {
        let unsent = Unsent { size, ..Default::default() };
        Self {
            client,
            tab: tab.into(),
            block,
            queue,
            running,
            unsent,
            size: size.unwrap_or_default(),
            start: None,
            has_started: false,
            is_shell: false,
        }
    }

    /// False when the view is gone.
    pub(super) fn wait_for_size(&mut self) -> bool {
        let limit = Instant::now() + FIRST_SIZE_LIMIT;
        while self.unsent.size.is_none() {
            match self.queue.recv_timeout(limit.saturating_duration_since(Instant::now())) {
                Ok(input) => self.take(input),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return false,
            }
        }
        // More of them come while the window takes its shape.
        self.take_all();
        true
    }

    /// Starts the program, and sends it what is typed until nobody can type any
    /// more.
    pub(super) fn run(mut self, complain: impl Fn(&str), report: impl Fn(BlockControllerRuntimeStatus)) {
        self.start.get_or_insert(false);
        loop {
            if let Some(is_forced) = self.start.take()
                && let Err(error) = self.start(is_forced, &report)
            {
                complain(&error.to_string());
            }
            if self.send_to_one().is_err() {
                return;
            }
        }
    }

    fn start(&mut self, is_forced: bool, report: &impl Fn(BlockControllerRuntimeStatus)) -> Result<(), RpcError> {
        self.update_status(report);
        // Said here and not by the status, which may come after the program
        // took its first input.
        self.has_started = self.running.lock().start(is_forced);
        let started = self.client.rpc().timeout(START_TIMEOUT).controller_resync(&CommandControllerResyncData {
            force_restart: is_forced,
            tab_id: self.tab.clone(),
            block_id: self.block.clone(),
            rt_opts: Some(RuntimeOpts { term_size: term_size(self.size), ..Default::default() }),
            ..Default::default()
        });
        self.running.lock().is_replaced = false;
        // One that ended at once would be missed otherwise.
        self.update_status(report);
        let controller = self.client.block(&self.block).map(|mut block| block.meta.remove("controller"));
        self.is_shell = controller.is_ok_and(|controller| controller != Some("cmd".into()));
        match started {
            // The connection of the pane says how it is itself, and wants the
            // program again when it is up.
            Err(RpcError::Remote(error)) if error.contains(NO_CONNECTION) => {
                tracing::info!(error, block = self.block, "the program waits for its connection");
                Ok(())
            }
            // The next connection to `wavesrv` starts it.
            Err(RpcError::Disconnected) => Ok(()),
            started => started,
        }
    }

    /// Events tell of changes only, and those of the time before are gone.
    fn update_status(&mut self, report: &impl Fn(BlockControllerRuntimeStatus)) {
        let status = match self.client.service("block", "GetControllerStatus", "", json!([self.block])) {
            Ok(Some(status)) => status,
            Ok(None) => return,
            Err(error) => return tracing::warn!(%error, block = self.block, "the program's status is unknown"),
        };
        let news = self.running.lock().update(&status);
        if let Some(has_started) = news {
            self.has_started |= has_started;
            report(status);
        }
    }

    /// Until another program starts, or should.
    ///
    /// Sends one message at a time and waits for its answer, because an older
    /// `wavesrv` handles each in a goroutine of its own: two that are on their
    /// way together may arrive in either order. What is typed meanwhile goes
    /// in the next message.
    fn send_to_one(&mut self) -> Result<(), Closed> {
        self.wait_until_ready()?;
        if std::mem::take(&mut self.has_started) && self.is_shell {
            self.wait_for_prompt()?;
        }
        while !self.has_started && self.start.is_none() {
            self.send_urgent();
            while let Some(part) = self.unsent.typed.pop_front() {
                self.send_bytes(&part.bytes);
                if part.is_alone {
                    thread::sleep(PART_DELAY);
                }
            }
            self.wait()?;
            self.take_all();
        }
        Ok(())
    }

    fn wait(&mut self) -> Result<(), Closed> {
        let input = self.queue.recv().map_err(|_| Closed)?;
        self.take(input);
        Ok(())
    }

    fn wait_at_most(&mut self, limit: Duration) -> Result<(), Closed> {
        match self.queue.recv_timeout(limit) {
            Ok(input) => self.take(input),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(Closed),
        }
        Ok(())
    }

    fn take_all(&mut self) {
        while let Ok(input) = self.queue.try_recv() {
            self.take(input);
        }
    }

    fn take(&mut self, input: Input) {
        match input {
            Input::Typed(bytes) => self.unsent.type_bytes(bytes),
            Input::Apart(parts) => self.unsent.type_apart(parts),
            Input::Reply(bytes) => self.unsent.replies.extend(bytes),
            Input::Size(size) => {
                self.size = size;
                self.unsent.size = Some(size);
            }
            Input::Started => self.has_started = true,
            Input::Start { is_forced } => self.start = Some(is_forced || self.start == Some(true)),
            Input::Known(data) => {
                let oref = ORef::new("block", &self.block);
                let told = self.client.rpc().set_rt_info(&CommandSetRTInfoData { oref, data, delete: false });
                if let Err(error) = told {
                    tracing::warn!(%error, block = self.block, "what the shell said is lost");
                }
            }
        }
    }

    /// `wavesrv` says that it started a program before the program can take
    /// input, and throws away what comes too early. So this repeats the size
    /// until it is accepted, or the program should be started again.
    fn wait_until_ready(&mut self) -> Result<(), Closed> {
        while self.start.is_none() {
            let give_up = Instant::now() + START_LIMIT;
            while self.start.is_none() && Instant::now() < give_up {
                let size = self.unsent.size.unwrap_or(self.size);
                if self.request(size_message(size)).is_ok() {
                    self.unsent.size = None;
                    return Ok(());
                }
                self.wait_at_most(RETRY_DELAY)?;
            }
            // Nothing runs, and asking for ever would cost power. What is typed
            // now is for nobody: a shell that starts in an hour, when its
            // computer is back, must not run it.
            self.has_started = false;
            while !self.has_started && self.start.is_none() {
                self.unsent.typed.clear();
                self.unsent.replies.clear();
                self.wait()?;
            }
        }
        Ok(())
    }

    /// Until a shell reads its input itself, the system shows what is typed,
    /// and the shell shows it again after its prompt. So what is typed waits.
    fn wait_for_prompt(&mut self) -> Result<(), Closed> {
        let limit = Instant::now() + PROMPT_LIMIT;
        while self.start.is_none() {
            self.send_urgent();
            if self.unsent.typed.is_empty() {
                // Nothing to hold back, so nothing to look for either.
                self.wait()?;
                continue;
            }
            let is_ready = {
                let running = self.running.lock();
                running.has_prompt || running.wrote_at.is_some_and(|at| at.elapsed() >= PROMPT_PAUSE)
            };
            if is_ready || Instant::now() >= limit {
                return Ok(());
            }
            self.wait_at_most(PROMPT_POLL)?;
        }
        Ok(())
    }

    /// What must not wait for the prompt: the shell may wait for it.
    fn send_urgent(&mut self) {
        if let Some(size) = self.unsent.size.take() {
            self.send(size_message(size));
        }
        if !self.unsent.replies.is_empty() {
            let bytes = std::mem::take(&mut self.unsent.replies);
            self.send_bytes(&bytes);
        }
    }

    fn send_bytes(&self, bytes: &[u8]) {
        self.send(CommandBlockInputData { input_data64: BASE64_STANDARD.encode(bytes), ..Default::default() });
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

fn size_message(size: Size) -> CommandBlockInputData {
    CommandBlockInputData { term_size: Some(term_size(size)), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_joined_but_parts_stay_apart() {
        let mut unsent = Unsent::default();
        unsent.type_bytes(b"a".to_vec());
        unsent.type_bytes(b"b".to_vec());
        unsent.type_apart(vec![b"1".to_vec(), b"2".to_vec()]);
        unsent.type_bytes(b"c".to_vec());
        unsent.type_bytes(b"d".to_vec());
        let parts: Vec<_> = unsent.typed.iter().map(|part| (&part.bytes[..], part.is_alone)).collect();
        assert_eq!(parts, [(&b"ab"[..], false), (b"1", true), (b"2", true), (b"cd", false)]);
    }
}
