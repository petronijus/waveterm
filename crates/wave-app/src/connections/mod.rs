//! Connections to other computers: their state, which the whole app shares
//! ([`Connections`]), the button in a pane's header, the notice over a pane
//! whose connection is not well, the dialog that chooses another one, and the
//! questions `wavesrv` asks while it connects.
//!
//! `wavesrv` does the connecting and tries again by itself. The app asks it for
//! a connection when a pane that needs one is shown, and again whenever the
//! user turns to it ([`prompts`]).

mod chooser;
mod notice;
mod pane;
mod prompts;
mod session;
mod status;
mod suggestions;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::*;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use wave_backend::rpc::{BlockJobStatusData, ConnExtData, ConnRequest, ConnStatus, UserInputRequest, event};
use wave_backend::{Client, Meta, RpcError};

use self::pane::PaneConnection;
pub use self::prompts::{Prompts, ServerNotice};
use crate::backend::BlockName;
use crate::pane::BlockMeta;
use crate::state::{AppEvent, AppState, Listener, Status, call, listen, listen_reconnect};

/// Connecting may ask the user something.
const CONNECT_LIMIT: Duration = Duration::from_secs(60);
/// `wavesrv` stops waiting first.
const PROMPT_GRACE: Duration = Duration::from_secs(1);

/// In the header of a pane, after its icon.
pub fn button(meta: &Entity<BlockMeta>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let pane = pane_of(meta, window, cx);
    Some(pane.update(cx, |pane, cx| pane.button(window, cx)))
}

/// Over the content of a pane.
pub fn overlay(meta: &Entity<BlockMeta>, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let pane = pane_of(meta, window, cx);
    Some(pane.update(cx, |pane, cx| pane.overlay(window, cx)))
}

/// Opens the dialog that chooses the connection of a pane on the screen.
pub fn choose(meta: Entity<BlockMeta>, window: &mut Window, cx: &mut App) {
    if let Some(pane) = entity(cx).read(cx).pane(&meta, cx) {
        pane.update(cx, |pane, cx| pane.choose(window, cx));
    }
}

/// Cancels the question that the connection of a pane asks. False when there
/// is none: for a key that has another meaning then.
pub fn dismiss_prompt(meta: &Entity<BlockMeta>, cx: &mut App) -> bool {
    let name = meta.read(cx).text("connection").to_string();
    entity(cx).update(cx, |connections, cx| {
        let Some(id) = connections.prompt_of(&name).map(|prompt| prompt.request_id.clone()) else { return false };
        connections.answer(&id, Answer::Cancel, cx);
        true
    })
}

/// Whether a question lies over the panes of a window, which native views would
/// cover.
pub fn is_asking(window: &Window, cx: &App) -> bool {
    !entity(cx).read(cx).prompts_in(window.window_handle().window_id(), cx).is_empty()
}

/// Starts the shell of a pane again, even when it runs. With `durable`, as one
/// that outlives its connection or as one that does not, from now on.
pub fn restart_shell(meta: &Entity<BlockMeta>, durable: Option<bool>, cx: &mut App) {
    if let Some(durable) = durable {
        let changes = json!({ "term:durable": durable });
        meta.update(cx, |meta, cx| meta.set(changes.as_object().expect("one above").clone(), cx));
    }
    start_shell(meta, true, cx);
}

/// In order with changes of the block's metadata, which say where and how.
fn start_shell(meta: &Entity<BlockMeta>, force: bool, cx: &App) {
    let block = meta.read(cx).block().clone();
    AppState::backend(cx, |backend| {
        backend.run("start a shell", move |client| {
            if let Some(block) = block.get() {
                client.start_terminal(&block, force);
            }
            Ok(())
        });
    });
}

/// The computer woke up: connections that looked alive may be dead.
pub fn system_resumed(cx: &mut App) {
    ask("tell wavesrv that the computer woke up", cx, |client| client.rpc().no_answer().notify_system_resume());
    look_again(cx);
}

/// Brings back the connections of the panes on the screen that are down: the
/// network is there again, for example. Showing a pane does this by itself, and
/// so does turning to a window.
pub fn look_again(cx: &mut App) {
    entity(cx).update(cx, |_, cx| cx.emit(ConnectionEvent::LookAgain));
}

pub enum ConnectionEvent {
    /// Panes with a connection came onto the screen or left it, or there is
    /// reason to believe that a connection would work now.
    LookAgain,
    /// A pane wants another block, over the others.
    Open(Entity<BlockMeta>, Meta),
}

pub enum Answer {
    Text(String, bool),
    Confirm(bool, bool),
    Cancel,
}

pub struct Connections {
    /// `user@host` of this computer.
    here: SharedString,
    statuses: HashMap<String, ConnStatus>,
    /// Durable sessions by block.
    sessions: HashMap<String, BlockJobStatusData>,
    /// Which statuses changed while all of them are being read: what is read
    /// may be older.
    heard: Option<HashSet<String>>,
    prompts: Vec<UserInputRequest>,
    /// Those on the screen.
    panes: Vec<(WindowId, WeakEntity<PaneConnection>)>,
    has_git_bash: bool,
    /// Which start of `wavesrv` all of this is from.
    starts: u64,
    _events: Vec<Listener>,
}

impl EventEmitter<ConnectionEvent> for Connections {}

struct Shared(Entity<Connections>);

impl Global for Shared {}

pub fn entity(cx: &App) -> Entity<Connections> {
    cx.global::<Shared>().0.clone()
}

/// Once, after [`AppState`].
pub fn init(cx: &mut App) {
    let connections = cx.new(|cx: &mut Context<Connections>| {
        cx.subscribe(&AppState::entity(cx), |this, state, event, cx| {
            if let (AppEvent::Status, Status::Running { client, .. }) = (event, state.read(cx).status()) {
                let client = client.clone();
                this.start(&client, cx);
            }
        })
        .detach();
        cx.on_app_quit(|this, _| {
            this._events.clear();
            async {}
        })
        .detach();
        let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default();
        Connections {
            here: format!("{user}@{}", gethostname::gethostname().to_string_lossy()).into(),
            statuses: HashMap::new(),
            sessions: HashMap::new(),
            heard: None,
            prompts: Vec::new(),
            panes: Vec::new(),
            has_git_bash: false,
            starts: 0,
            _events: Vec::new(),
        }
    });
    cx.set_global(Shared(connections));
    prompts::watch_network(cx);
}

impl Connections {
    fn start(&mut self, client: &Client, cx: &mut Context<Self>) {
        self.starts = client.server_starts();
        self._events = vec![
            listen(cx, client, event::CONNCHANGE, None, |this, event, cx| match read::<ConnStatus>(&event.data) {
                Some(status) => this.on_status(status, cx),
                None => tracing::warn!("unreadable state of a connection"),
            }),
            listen(cx, client, event::BLOCK_JOBSTATUS, None, |this, event, cx| {
                if let Some(session) = read::<BlockJobStatusData>(&event.data) {
                    this.on_session(session, cx);
                }
            }),
            listen(cx, client, event::USERINPUT, None, |this, event, cx| match read::<UserInputRequest>(&event.data) {
                Some(request) => this.on_prompt(request, cx),
                None => tracing::warn!("unreadable question from wavesrv"),
            }),
            listen_reconnect(cx, client, {
                let client = client.clone();
                move |this, cx| {
                    let starts = client.server_starts();
                    if std::mem::replace(&mut this.starts, starts) != starts {
                        // Whoever asked is gone, and so are the connections.
                        this.prompts.clear();
                        this.statuses.clear();
                        this.sessions.clear();
                    }
                    this.load(&client, cx);
                    cx.notify();
                }
            }),
        ];
        self.load(client, cx);
        if cfg!(windows) {
            let found = call(client, |client| client.rpc().find_git_bash(false));
            cx.spawn(async move |this, cx| {
                let found = found.await.is_ok_and(|path| !path.is_empty());
                this.update(cx, |this, _| this.has_git_bash = found)
            })
            .detach_and_log_err(cx);
        }
    }

    fn load(&mut self, client: &Client, cx: &mut Context<Self>) {
        self.heard = Some(HashSet::new());
        let statuses = call(client, |client| {
            let mut statuses = client.rpc().conn_status()?;
            // Fails where there is no WSL.
            statuses.extend(client.rpc().wsl_status().unwrap_or_default());
            Ok(statuses)
        });
        cx.spawn(async move |this, cx| {
            let statuses = statuses.await;
            this.update(cx, |this, cx| {
                let heard = this.heard.take().unwrap_or_default();
                match statuses {
                    Ok(statuses) => {
                        this.statuses.retain(|name, _| heard.contains(name));
                        for status in statuses {
                            this.statuses.entry(status.connection.clone()).or_insert(status);
                        }
                        this.drop_answered_prompts();
                        cx.notify();
                    }
                    Err(error) => tracing::warn!(%error, "the state of the connections could not be read"),
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn on_status(&mut self, status: ConnStatus, cx: &mut Context<Self>) {
        if status.connection.is_empty() {
            return;
        }
        if let Some(heard) = &mut self.heard {
            heard.insert(status.connection.clone());
        }
        self.statuses.insert(status.connection.clone(), status);
        self.drop_answered_prompts();
        cx.notify();
    }

    fn on_session(&mut self, session: BlockJobStatusData, cx: &mut Context<Self>) {
        let known = self.sessions.get(&session.block_id);
        if known.is_none_or(|known| known.version_ts < session.version_ts) {
            self.sessions.insert(session.block_id.clone(), session);
            cx.notify();
        }
    }

    fn on_prompt(&mut self, request: UserInputRequest, cx: &mut Context<Self>) {
        let limit = Duration::from_millis(request.timeout_ms.max(0).unsigned_abs()) + PROMPT_GRACE;
        let id = request.request_id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(limit).await;
            this.update(cx, |this, cx| this.forget_prompt(&id, cx))
        })
        .detach_and_log_err(cx);
        // One question per connection: the newer one is the one that counts.
        let is_older = |older: &UserInputRequest| {
            older.request_id == request.request_id
                || (!request.conn_name.is_empty() && older.conn_name == request.conn_name)
        };
        match self.prompts.iter().position(is_older) {
            Some(at) => self.prompts[at] = request,
            None => self.prompts.push(request),
        }
        cx.notify();
    }

    /// Of a connection that is up now, however that came about.
    fn drop_answered_prompts(&mut self) {
        let statuses = &self.statuses;
        let is_up = |name: &str| statuses.get(name).is_some_and(|status| status.connected);
        self.prompts.retain(|prompt| prompt.conn_name.is_empty() || !is_up(&prompt.conn_name));
    }

    fn forget_prompt(&mut self, id: &str, cx: &mut Context<Self>) {
        let count = self.prompts.len();
        self.prompts.retain(|prompt| prompt.request_id != id);
        if self.prompts.len() != count {
            cx.notify();
        }
    }

    fn answer(&mut self, id: &str, answer: Answer, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompts.iter().find(|prompt| prompt.request_id == id) else { return };
        let response = response(id, &prompt.conn_name, answer);
        self.forget_prompt(id, cx);
        ask("answer a question of wavesrv", cx, move |client| {
            client.service::<Value>("userinput", "SendUserInputResponse", "", json!([response])).map(drop)
        });
    }

    fn prompt_of(&self, name: &str) -> Option<&UserInputRequest> {
        self.prompts.iter().find(|prompt| !name.is_empty() && prompt.conn_name == name)
    }

    /// The questions that concern a window: of connections its panes use, and
    /// those that no pane anywhere would show. The one about a missing file of
    /// known hosts, for example, names an address and not a connection.
    fn prompts_in(&self, window: WindowId, cx: &App) -> Vec<UserInputRequest> {
        let names = self.names_in(window, cx);
        let concerns = |prompt: &&UserInputRequest| {
            names.contains(&prompt.conn_name) || !self.statuses.contains_key(&prompt.conn_name)
        };
        self.prompts.iter().filter(concerns).cloned().collect()
    }

    fn panes_in<'a>(&'a self, window: WindowId) -> impl Iterator<Item = Entity<PaneConnection>> + 'a {
        self.panes.iter().filter(move |(id, _)| *id == window).filter_map(|(_, pane)| pane.upgrade())
    }

    fn names_in(&self, window: WindowId, cx: &App) -> HashSet<String> {
        self.panes_in(window).map(|pane| pane.read(cx).name().to_string()).collect()
    }

    fn pane(&self, meta: &Entity<BlockMeta>, cx: &App) -> Option<Entity<PaneConnection>> {
        self.panes.iter().filter_map(|(_, pane)| pane.upgrade()).find(|pane| pane.read(cx).is_of(meta))
    }

    fn status(&self, name: &str) -> ConnStatus {
        self.statuses.get(name).cloned().unwrap_or_else(|| status::unknown(name))
    }

    /// What the user calls this computer.
    fn local_name(&self, cx: &App) -> SharedString {
        let named = AppState::config(cx).settings.conn_localhostdisplayname.clone();
        named.map_or_else(|| self.here.clone(), Into::into)
    }
}

/// How Wave's interface answers. Only for a refusal and a text does the name of
/// the connection matter: other panes may wait for the same password.
fn response(id: &str, connection: &str, answer: Answer) -> Value {
    let mut response = json!({ "type": "userinputresp", "requestid": id });
    let more = match answer {
        Answer::Text(text, checked) => json!({ "text": text, "checkboxstat": checked, "connname": connection }),
        Answer::Confirm(yes, checked) => json!({ "confirm": yes, "checkboxstat": checked }),
        Answer::Cancel => json!({ "errormsg": "Canceled by the user", "connname": connection }),
    };
    if let (Value::Object(response), Value::Object(more)) = (&mut response, more) {
        response.extend(more);
    }
    response
}

fn read<T: DeserializeOwned>(data: &Value) -> Option<T> {
    T::deserialize(data).ok()
}

/// Has `wavesrv` do something; its events tell what came of it.
fn ask(what: &'static str, cx: &App, act: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static) {
    let Some(client) = AppState::client(cx) else { return };
    let done = call(&client, act);
    cx.background_executor()
        .spawn(async move {
            if let Err(error) = done.await {
                tracing::info!(%error, "could not {what}");
            }
        })
        .detach();
}

/// Connects unless it is connected, or the user does not want it to be.
fn ensure(name: String, block: BlockName, cx: &App) {
    ask("get a connection", cx, move |client| {
        let log_block_id = block.wait().unwrap_or_default();
        client.rpc().timeout(CONNECT_LIMIT).conn_ensure(&ConnExtData { conn_name: name, log_block_id })
    });
}

/// Because the user said so. `force` drops one that looks alive.
fn connect(name: String, block: BlockName, force: bool, cx: &App) {
    ask("connect", cx, move |client| {
        let log_block_id = block.wait().unwrap_or_default();
        let request = ConnRequest { host: name, log_block_id, force, ..Default::default() };
        client.rpc().timeout(CONNECT_LIMIT).conn_connect(&request)
    });
}

/// Kept for as long as the pane is on the screen.
fn pane_of(meta: &Entity<BlockMeta>, window: &mut Window, cx: &mut App) -> Entity<PaneConnection> {
    let key = ("pane-connection", meta.entity_id());
    window.use_keyed_state(key, cx, |window, cx| PaneConnection::new(meta.clone(), window, cx))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Answer, response};

    #[test]
    fn answers_are_as_wave_sends_them() {
        assert_eq!(
            response("1", "me@host", Answer::Text("open sesame".into(), true)),
            json!({
                "type": "userinputresp", "requestid": "1", "text": "open sesame", "checkboxstat": true,
                "connname": "me@host",
            })
        );
        assert_eq!(
            response("1", "me@host", Answer::Confirm(false, false)),
            json!({ "type": "userinputresp", "requestid": "1", "confirm": false, "checkboxstat": false })
        );
        assert_eq!(
            response("1", "me@host", Answer::Cancel),
            json!({
                "type": "userinputresp", "requestid": "1", "errormsg": "Canceled by the user", "connname": "me@host",
            })
        );
    }
}
