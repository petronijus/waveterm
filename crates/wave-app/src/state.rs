//! What the whole application shares: `wavesrv`, the connection to it, Wave's
//! configuration, and the changes in its store. Also how the interface calls
//! `wavesrv` without waiting ([`call`]) and hears from it ([`listen`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::anyhow;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::*;
use serde_json::Value;
use wave_backend::rpc::{FullConfigType, WaveEvent, event};
use wave_backend::{Client, Connector, RpcError, ServerEvent, Subscription as Listening};

use crate::backend::{Backend, Started};
use crate::{connections, flight, theme, vault};

pub enum Status {
    Starting,
    /// `wavesrv` could not start, and why.
    Failed(SharedString),
    Running {
        client: Client,
        connector: Connector,
    },
}

/// Of a `wavesrv` that ran once. [`Status`] stays as it is meanwhile: clients
/// find the new one by themselves, and views go on.
#[derive(Debug, Clone, PartialEq)]
pub enum Health {
    Fine,
    /// It ended by itself, and why; it is started again.
    Restarting(SharedString),
    /// It runs again, which the user has not acknowledged yet.
    Restarted(SharedString),
    /// It keeps ending: [`AppState::restart_server`].
    Stopped(SharedString),
}

pub enum AppEvent {
    /// [`AppState::status`] is another one.
    Status,
    /// [`AppState::health`] is another one.
    Health,
    /// The configuration changed; the theme is applied already.
    Config,
    /// An object of the store changed.
    Object(ObjectUpdate),
    /// The connection to `wavesrv` was lost and is back, and nobody told what
    /// changed meanwhile.
    Reconnected,
    /// `wavesrv` wants something of the application, such as another window.
    Asked { what: SharedString, data: Value },
}

/// `value` is the whole object, or null when it was deleted.
#[derive(Clone)]
pub struct ObjectUpdate {
    pub otype: SharedString,
    pub oid: SharedString,
    pub value: Arc<Value>,
}

pub struct AppState {
    /// None once the app quits.
    backend: Rc<RefCell<Option<Backend>>>,
    status: Status,
    health: Health,
    config: Arc<FullConfigType>,
    _events: Vec<Listener>,
}

impl EventEmitter<AppEvent> for AppState {}

struct Shared(Entity<AppState>);

impl Global for Shared {}

impl AppState {
    /// Once, before the first window.
    pub fn start(cx: &mut App) {
        let (backend, started) = Backend::start();
        theme::start(cx);
        let state = cx.new(|cx: &mut Context<Self>| {
            cx.spawn(async move |this, cx| {
                let started = started.await.unwrap_or_else(|_| Err(anyhow!("wavesrv's thread is gone")));
                this.update(cx, |this, cx| this.on_started(started, cx))
            })
            .detach_and_log_err(cx);
            cx.on_app_quit(|this, _| {
                this.status = Status::Starting;
                this._events.clear();
                // Not yet: the windows close next, and what their views still
                // want to store goes through it.
                let backend = Rc::clone(&this.backend);
                async move { drop(backend.take()) }
            })
            .detach();
            Self {
                backend: Rc::new(RefCell::new(Some(backend))),
                status: Status::Starting,
                health: Health::Fine,
                config: Arc::default(),
                _events: Vec::new(),
            }
        });
        cx.set_global(Shared(state));
        connections::init(cx);
    }

    pub fn entity(cx: &App) -> Entity<Self> {
        cx.global::<Shared>().0.clone()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn health(&self) -> &Health {
        &self.health
    }

    /// The user read that it was started again.
    pub fn acknowledge_restart(&mut self, cx: &mut Context<Self>) {
        if matches!(self.health, Health::Restarted(_)) {
            self.set_health(Health::Fine, cx);
        }
    }

    /// After [`Health::Stopped`].
    pub fn restart_server(&mut self, cx: &mut Context<Self>) {
        if let (Health::Stopped(reason), Status::Running { connector, .. }) = (&self.health, &self.status) {
            connector.try_again();
            self.set_health(Health::Restarting(reason.clone()), cx);
        }
    }

    fn set_health(&mut self, health: Health, cx: &mut Context<Self>) {
        flight::note(match health {
            Health::Fine | Health::Restarted(_) => "wavesrv runs",
            Health::Restarting(_) => "wavesrv is started again",
            Health::Stopped(_) => "wavesrv keeps ending",
        });
        self.health = health;
        cx.emit(AppEvent::Health);
        cx.notify();
    }

    fn on_server_event(&mut self, event: ServerEvent, cx: &mut Context<Self>) {
        let health = match (event, &self.health) {
            (ServerEvent::Asked { what, data }, _) => {
                return cx.emit(AppEvent::Asked { what: what.into(), data });
            }
            (ServerEvent::Ended { reason, last_words }, _) => {
                flight::server_failed(last_words);
                Health::Restarting(reason.into())
            }
            (ServerEvent::GaveUp(reason), _) => Health::Stopped(reason.into()),
            (ServerEvent::Restarted, Health::Restarting(reason) | Health::Stopped(reason)) => {
                Health::Restarted(reason.clone())
            }
            (ServerEvent::Restarted, _) => return,
        };
        self.set_health(health, cx);
    }

    /// The app's connection; none until `wavesrv` runs. Its address is
    /// `electron`, as `wavesrv` calls the application there.
    pub fn client(cx: &App) -> Option<Client> {
        match &cx.global::<Shared>().0.read(cx).status {
            Status::Running { client, .. } => Some(client.clone()),
            _ => None,
        }
    }

    pub fn connector(cx: &App) -> Option<Connector> {
        match &cx.global::<Shared>().0.read(cx).status {
            Status::Running { connector, .. } => Some(connector.clone()),
            _ => None,
        }
    }

    /// All of Wave's configuration, its settings included. To follow changes,
    /// subscribe to [`AppEvent::Config`].
    pub fn config(cx: &App) -> Arc<FullConfigType> {
        Arc::clone(&cx.global::<Shared>().0.read(cx).config)
    }

    /// For changes of the store that must stay in order.
    pub fn backend<R>(cx: &App, act: impl FnOnce(&Backend) -> R) -> Option<R> {
        cx.global::<Shared>().0.read(cx).backend.borrow().as_ref().map(act)
    }

    fn on_started(&mut self, started: anyhow::Result<Started>, cx: &mut Context<Self>) {
        match started {
            Ok(Started { client, connector, config, mut events }) => {
                cx.spawn(async move |this, cx| {
                    while let Some(event) = events.next().await {
                        if this.update(cx, |this, cx| this.on_server_event(event, cx)).is_err() {
                            return;
                        }
                    }
                })
                .detach();
                self._events = vec![
                    listen(cx, &client, event::CONFIG, None, |this, event, cx| {
                        match serde_json::from_value(event.data["fullconfig"].clone()) {
                            Ok(config) => this.set_config(config, cx),
                            Err(error) => tracing::warn!(%error, "unreadable configuration"),
                        }
                    }),
                    listen(cx, &client, event::WAVEOBJ_UPDATE, None, |_, event, cx| {
                        let part = |key: &str| event.data[key].as_str().unwrap_or_default().to_string().into();
                        let value = Arc::new(event.data["obj"].clone());
                        cx.emit(AppEvent::Object(ObjectUpdate { otype: part("otype"), oid: part("oid"), value }));
                    }),
                    listen_reconnect(cx, &client, {
                        let client = client.clone();
                        // It may have changed while nobody told us.
                        move |_, cx| {
                            cx.emit(AppEvent::Reconnected);
                            let config = call(&client, |client| client.rpc().get_full_config());
                            cx.spawn(async move |this, cx| match config.await {
                                Ok(config) => this.update(cx, |this, cx| this.set_config(config, cx)),
                                Err(error) => {
                                    tracing::warn!(%error, "the configuration could not be read again");
                                    Ok(())
                                }
                            })
                            .detach_and_log_err(cx);
                        }
                    }),
                ];
                vault::serve(&client, cx).detach();
                self.status = Status::Running { client, connector };
                self.set_config(config, cx);
            }
            Err(error) => self.status = Status::Failed(format!("{error:#}").into()),
        }
        cx.emit(AppEvent::Status);
        cx.notify();
    }

    fn set_config(&mut self, config: FullConfigType, cx: &mut Context<Self>) {
        theme::configure(&config, cx);
        self.config = Arc::new(config);
        cx.emit(AppEvent::Config);
        cx.notify();
    }
}

/// Calls `wavesrv` on a thread that may wait, and gives the answer back to the
/// interface. Dropping the task forgets the answer, not the call.
pub fn call<T: Send + 'static>(
    client: &Client,
    ask: impl FnOnce(&Client) -> Result<T, RpcError> + Send + 'static,
) -> impl Future<Output = Result<T, RpcError>> + 'static {
    let client = client.clone();
    blocking::unblock(move || ask(&client))
}

/// Hears events for as long as it is kept.
pub struct Listener {
    _listening: Listening,
    _task: Task<()>,
}

/// Runs `handle` on the interface's thread for every event of `wavesrv`, of one
/// scope (such as `block:<uuid>`) or of all.
pub fn listen<V: 'static>(
    cx: &mut Context<V>,
    client: &Client,
    event: &str,
    scope: Option<&str>,
    mut handle: impl FnMut(&mut V, &WaveEvent, &mut Context<V>) + 'static,
) -> Listener {
    let (sender, events) = unbounded::<WaveEvent>();
    let listening = client.subscribe(event, scope, move |event| {
        let _ = sender.unbounded_send(event.clone());
    });
    forward(cx, listening, events, move |this, event, cx| handle(this, &event, cx))
}

/// Runs `handle` on the interface's thread after a lost connection is back.
/// Events of the time between are gone, and maybe `wavesrv` is another one
/// ([`Client::server_starts`]).
pub fn listen_reconnect<V: 'static>(
    cx: &mut Context<V>,
    client: &Client,
    mut handle: impl FnMut(&mut V, &mut Context<V>) + 'static,
) -> Listener {
    let (sender, events) = unbounded::<()>();
    let listening = client.on_reconnect(move || {
        let _ = sender.unbounded_send(());
    });
    forward(cx, listening, events, move |this, (), cx| handle(this, cx))
}

fn forward<V: 'static, E: 'static>(
    cx: &mut Context<V>,
    listening: Listening,
    mut events: UnboundedReceiver<E>,
    mut handle: impl FnMut(&mut V, E, &mut Context<V>) + 'static,
) -> Listener {
    let task = cx.spawn(async move |this, cx| {
        while let Some(event) = events.next().await {
            if this.update(cx, |this, cx| handle(this, event, cx)).is_err() {
                return;
            }
        }
    });
    Listener { _listening: listening, _task: task }
}
