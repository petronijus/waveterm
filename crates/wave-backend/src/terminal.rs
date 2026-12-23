//! A terminal whose program `wavesrv` runs, as the controller of a block. The
//! program may be on another computer, and it may be older than this app.

mod input;
mod output;
mod sequencer;

use std::fmt::Display;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;

use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use wave_term::{Event, Link, Options, Session, ShellEvent, Size, SpawnError, Theme};

use self::input::{Input, Program};
use self::output::{Changes, SharedFeed, SharedRunning};
use crate::client::{Client, Subscription};
use crate::generated::{BlockControllerRuntimeStatus, CommandGetRTInfoData, ObjRTInfo, TermSize, WaveEvent, event};
use crate::json::{Meta, ORef};

pub enum TerminalEvent {
    Screen(Event),
    /// How the block's program is; also when it is the same as before.
    Status(BlockControllerRuntimeStatus),
    /// What was known of the shell when the terminal opened.
    Shell(Box<ObjRTInfo>),
}

/// Called on the terminal's threads, which must not be held up.
pub type TerminalNotify = Arc<dyn Fn(TerminalEvent) + Send + Sync>;

/// The terminal of a block. Dropping it leaves the block as it is.
pub struct BlockTerminal {
    session: Session,
    input: Sender<Input>,
}

impl Deref for BlockTerminal {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.session
    }
}

impl BlockTerminal {
    /// Ends the block's program, if it runs, and starts it again.
    pub fn restart(&self) {
        let _ = self.input.send(Input::Start { is_forced: true });
    }

    /// Starts the program if it should run and does not.
    pub fn resync(&self) {
        let _ = self.input.send(Input::Start { is_forced: false });
    }
}

/// How a terminal begins.
#[derive(Debug, Clone, Copy, Default)]
pub struct TerminalLook {
    /// Without it, the first [`Session::resize`] gives it.
    pub size: Option<Size>,
    pub theme: Theme,
    pub options: Options,
}

/// Opens the terminal of a block and starts its program if it does not run.
/// What the program wrote before comes first. The program goes on when the
/// terminal is dropped.
///
/// `block` may wait for the block to be made; what is typed until then is
/// kept.
pub fn open_terminal(
    client: &Client,
    tab: &str,
    block: impl FnOnce() -> Result<String, String> + Send + 'static,
    look: TerminalLook,
    notify: TerminalNotify,
) -> Result<BlockTerminal, SpawnError> {
    let (input, queue) = channel();
    let first_size = look.size.unwrap_or_default();
    let subscriptions = Arc::new(Mutex::new(None));
    let view = Arc::downgrade(&subscriptions);
    let link = BlockLink { input: input.clone(), _subscriptions: subscriptions };
    let reply = {
        let input = input.clone();
        Box::new(move |bytes| {
            let _ = input.send(Input::Reply(bytes));
        })
    };
    let on_event = {
        let (notify, input) = (Arc::clone(&notify), input.clone());
        Arc::new(move |event: Event| {
            let known = match &event {
                Event::Shell(event) => describe(event),
                Event::Directory(_) => Meta::from_iter([("shell:hascurcwd".to_string(), true.into())]),
                _ => Meta::new(),
            };
            if !known.is_empty() {
                let _ = input.send(Input::Known(known));
            }
            notify(TerminalEvent::Screen(event));
        })
    };
    let (session, feed) = Session::attach(first_size, look.theme, look.options, Box::new(link), reply, on_event)?;
    let feed = Arc::new(Mutex::new(feed));
    let terminal = BlockTerminal { session, input: input.clone() };

    let client = client.clone();
    let tab = tab.to_string();
    let body = move || {
        let block = match block() {
            Ok(block) => block,
            Err(error) => return complain(&feed, &error),
        };
        let (changes, waiting) = output::changes();
        let running = SharedRunning::default();
        {
            let Some(view) = view.upgrade() else { return };
            *view.lock() = Some(subscribe(&client, &block, &changes, &running, input, &notify));
        }
        let mut program = Program::new(client, &tab, block, queue, Arc::clone(&running), look.size);
        // Before the past is drawn, as that is best done in the right size.
        if !program.wait_for_size() {
            return;
        }
        let Program { client, block, .. } = &program;
        let position = output::load(client, block, &feed);
        {
            let (client, block) = (client.clone_weak(), block.clone());
            let (feed, running) = (Arc::clone(&feed), Arc::clone(&running));
            let draw = move || output::draw(client, block, feed, running, waiting, position);
            thread::Builder::new().name("block-output".into()).spawn(draw).expect("a thread for the terminal");
        }
        // What came between the read of the file and the subscription.
        changes.check();
        let oref = ORef::new("block", block);
        if let Ok(Some(known)) = client.rpc().get_rt_info(&CommandGetRTInfoData { oref }) {
            notify(TerminalEvent::Shell(Box::new(known)));
        }
        // The input ends when nobody has the other ends of these any more.
        drop(changes);
        let feed = {
            let weak = Arc::downgrade(&feed);
            drop(feed);
            weak
        };
        let complain = move |error: &str| {
            if let Some(feed) = feed.upgrade() {
                complain(&feed, &error);
            }
        };
        program.run(complain, move |status| notify(TerminalEvent::Status(status)));
    };
    thread::Builder::new().name("block-input".into()).spawn(body).expect("a thread for the terminal");
    Ok(terminal)
}

/// In the place where the program's own errors would be.
fn complain(feed: &SharedFeed, error: &dyn Display) {
    let text = format!("\r\n\x1b[31mThe program could not be started: {error}\x1b[0m\r\n");
    feed.lock().output(text.as_bytes());
}

fn subscribe(
    client: &Client,
    block: &str,
    changes: &Changes,
    running: &SharedRunning,
    input: Sender<Input>,
    notify: &TerminalNotify,
) -> [Subscription; 4] {
    let scope = ORef::new("block", block).to_string();
    let on_file = {
        let changes = changes.clone();
        move |event: &WaveEvent| changes.on_event(event)
    };
    let on_controller = {
        let (running, notify, input) = (Arc::clone(running), Arc::clone(notify), input.clone());
        move |event: &WaveEvent| {
            let Ok(status) = BlockControllerRuntimeStatus::deserialize(&event.data) else { return };
            let Some(has_started) = running.lock().update(&status) else { return };
            if has_started {
                let _ = input.send(Input::Started);
            }
            notify(TerminalEvent::Status(status));
        }
    };
    let on_reconnect = {
        let known_starts = AtomicU64::new(client.server_starts());
        let (client, changes, running, input) =
            (client.clone_weak(), changes.clone(), Arc::clone(running), input.clone());
        move || {
            let Some(client) = client.upgrade() else { return };
            let starts = client.server_starts();
            if known_starts.swap(starts, Ordering::Relaxed) == starts {
                return changes.check();
            }
            running.lock().is_gone();
            let input = input.clone();
            changes.restart(move || {
                let _ = input.send(Input::Start { is_forced: false });
            });
        }
    };
    let on_start = move |is_forced| {
        let _ = input.send(Input::Start { is_forced });
    };
    [
        client.subscribe(event::BLOCKFILE, Some(&scope), on_file),
        client.subscribe(event::CONTROLLERSTATUS, Some(&scope), on_controller),
        client.on_reconnect(on_reconnect),
        client.on_terminal_start(block, on_start),
    ]
}

fn term_size(size: Size) -> TermSize {
    TermSize { rows: size.rows.into(), cols: size.columns.into() }
}

/// What `wavesrv` and others learn about the shell of a block; null forgets.
fn describe(event: &ShellEvent) -> Meta {
    let mut known = Meta::new();
    let mut tell = |key: &str, value: Value| {
        known.insert(format!("shell:{key}"), value);
    };
    match event {
        ShellEvent::Prompt => tell("state", "ready".into()),
        ShellEvent::Command(command) => {
            tell("state", "running-command".into());
            tell("lastcmd", command.clone().into());
            tell("lastcmdexitcode", Value::Null);
        }
        ShellEvent::Done(code) => tell("lastcmdexitcode", (*code).into()),
        ShellEvent::About(shell) => {
            for (key, text) in [("type", &shell.shell), ("version", &shell.version), ("uname", &shell.uname)] {
                if !text.is_empty() {
                    tell(key, text.as_str().into());
                }
            }
            for (key, is_so) in [("integration", shell.integration), ("omz", shell.omz)] {
                if let Some(is_so) = is_so {
                    tell(key, is_so.into());
                }
            }
            if let Some(comp) = &shell.comp {
                tell("comp", comp.as_str().into());
            }
        }
        ShellEvent::InputEmpty(is_empty) => tell("inputempty", (*is_empty).into()),
        ShellEvent::Reset => {}
    }
    known
}

struct BlockLink {
    input: Sender<Input>,
    /// None until the block is known.
    _subscriptions: Arc<Mutex<Option<[Subscription; 4]>>>,
}

impl Link for BlockLink {
    fn write(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Typed(bytes));
    }

    fn write_apart(&self, parts: Vec<Vec<u8>>) {
        let _ = self.input.send(Input::Apart(parts));
    }

    fn resize(&self, size: Size) {
        let _ = self.input.send(Input::Size(size));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wave_term::ShellInfo;

    use super::*;

    #[test]
    fn what_a_shell_says_is_told_to_wavesrv() {
        let about = ShellInfo { shell: "zsh".into(), integration: Some(false), ..Default::default() };
        for (event, expected) in [
            (ShellEvent::Prompt, json!({ "shell:state": "ready" })),
            (
                ShellEvent::Command(Some("make".into())),
                json!({ "shell:state": "running-command", "shell:lastcmd": "make", "shell:lastcmdexitcode": null }),
            ),
            (
                ShellEvent::Command(None),
                json!({ "shell:state": "running-command", "shell:lastcmd": null, "shell:lastcmdexitcode": null }),
            ),
            (ShellEvent::Done(Some(2)), json!({ "shell:lastcmdexitcode": 2 })),
            (ShellEvent::Done(None), json!({ "shell:lastcmdexitcode": null })),
            (ShellEvent::About(about), json!({ "shell:type": "zsh", "shell:integration": false })),
            (ShellEvent::InputEmpty(false), json!({ "shell:inputempty": false })),
            (ShellEvent::Reset, json!({})),
        ] {
            assert_eq!(Value::Object(describe(&event)), expected, "{event:?}");
        }
    }
}
