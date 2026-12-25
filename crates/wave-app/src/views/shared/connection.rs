//! The connection a block runs on, followed through its metadata and the
//! connection's own state.

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use serde::Deserialize as _;
use wave_backend::rpc::{ConnStatus, event};
use wave_backend::{Client, Subscription as Listening};

use crate::pane::PaneContext;
use crate::state::{Listener, call, listen};

const LOCAL: &str = "local";
const META_KEY: &str = "connection";

pub enum ConnectionEvent {
    /// The block runs on another one now.
    Switched,
    /// It works again, or no longer: see [`Connection::is_connected`].
    Status,
}

pub struct Connection {
    client: Client,
    name: String,
    connected: bool,
    _changes: Listener,
    _reconnect: (Listening, Task<()>),
    _meta: Subscription,
}

impl EventEmitter<ConnectionEvent> for Connection {}

impl Connection {
    pub fn new(context: &PaneContext, cx: &mut App) -> Entity<Self> {
        let PaneContext { client, meta, .. } = context;
        cx.new(|cx: &mut Context<Self>| {
            let changes = listen(cx, client, event::CONNCHANGE, None, |this, event, cx| {
                if let Ok(status) = ConnStatus::deserialize(&event.data)
                    && status.connection == this.name
                {
                    this.set_connected(status.connected, cx);
                }
            });
            // What changed while there was no connection to wavesrv, nobody told us.
            let (sender, mut back) = unbounded();
            let listening = client.on_reconnect(move || {
                let _ = sender.unbounded_send(());
            });
            let reconnect = cx.spawn(async move |this, cx| {
                while back.next().await.is_some() {
                    if this.update(cx, |this, cx| this.ask(cx)).is_err() {
                        return;
                    }
                }
            });
            let observed = cx.observe(meta, |this, meta, cx| {
                let name = meta.read(cx).text(META_KEY);
                if this.name != name {
                    this.name = name.to_string();
                    this.connected = is_local(&this.name);
                    this.ask(cx);
                    cx.emit(ConnectionEvent::Switched);
                }
            });
            let name = meta.read(cx).text(META_KEY).to_string();
            let mut this = Self {
                client: client.clone(),
                connected: is_local(&name),
                name,
                _changes: changes,
                _reconnect: (listening, reconnect),
                _meta: observed,
            };
            this.ask(cx);
            this
        })
    }

    /// `local`, or the name of the other computer.
    pub fn name(&self) -> &str {
        if self.name.is_empty() { LOCAL } else { &self.name }
    }

    pub fn is_local(&self) -> bool {
        is_local(&self.name)
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// The address of the helper that runs there.
    pub fn route(&self) -> String {
        // Another local shell, such as `local:gitbash`, has no helper of its own.
        format!("conn:{}", if self.is_local() { LOCAL } else { &self.name })
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        if self.is_local() {
            return;
        }
        let name = self.name.clone();
        let status = call(&self.client, move |client| {
            let all = client.rpc().conn_status()?;
            // There is no WSL on most computers, which is no reason to know nothing.
            let all = all.into_iter().chain(client.rpc().wsl_status().unwrap_or_default());
            Ok(all.into_iter().find(|status| status.connection == name))
        });
        let name = self.name.clone();
        cx.spawn(async move |this, cx| {
            let status = status.await;
            let _ = this.update(cx, |this, cx| match status {
                Ok(status) if this.name == name => this.set_connected(status.is_some_and(|s| s.connected), cx),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, "the state of the connection is unknown"),
            });
        })
        .detach();
    }

    fn set_connected(&mut self, connected: bool, cx: &mut Context<Self>) {
        if self.connected != connected {
            self.connected = connected;
            cx.emit(ConnectionEvent::Status);
            cx.notify();
        }
    }
}

fn is_local(name: &str) -> bool {
    name.is_empty() || name == LOCAL || name.starts_with("local:")
}
