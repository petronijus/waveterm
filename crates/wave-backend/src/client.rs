//! Wave's RPC over the websocket of `wavesrv`.
//!
//! Two threads: one reads and hands out, and connects again when the
//! connection breaks (`wavesrv` drops it when the computer sleeps, and a new
//! `wavesrv` has other ports); the other writes, so sending never waits for the
//! network.

use std::collections::HashMap;
use std::io::Read;
use std::marker::PhantomData;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::generated::{RpcMessage, SubscriptionRequest, WaveEvent, WaveFile};
use crate::place::Place;

pub(crate) const AUTH_HEADER: &str = "X-AuthKey";
const CONTROL_ROUTE: &str = "$control";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// `wavesrv` sends a ping every 10 s; without one the connection is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(30);
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// Lets the server's own timeout, with its better message, come first.
const TIMEOUT_GRACE: Duration = Duration::from_millis(500);
const RECONNECT_DELAYS: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_millis(100),
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

#[derive(Debug, thiserror::Error)]
#[error("no connection to wavesrv: {0}")]
pub struct ConnectError(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    /// What the command itself answered.
    #[error("{0}")]
    Remote(String),
    #[error("{0} was not answered in time")]
    Timeout(String),
    #[error("the connection to wavesrv is lost")]
    Disconnected,
    #[error("unexpected answer: {0}")]
    Decode(String),
}

type Answer = Result<RpcMessage, RpcError>;
type EventHandler = Arc<dyn Fn(&WaveEvent) + Send + Sync>;
type ReconnectHandler = Arc<dyn Fn() + Send + Sync>;
type CommandHandler = Arc<dyn Fn(Request) + Send + Sync>;
type StartHandler = Arc<dyn Fn(bool) + Send + Sync>;

struct Subscriber {
    event: String,
    scope: Option<String>,
    handler: EventHandler,
}

struct Command {
    /// The address it is sent to; none for the client's own.
    route: Option<String>,
    name: String,
    handler: CommandHandler,
}

#[derive(Default)]
struct Subscribers {
    events: HashMap<u64, Subscriber>,
    reconnects: HashMap<u64, ReconnectHandler>,
    commands: HashMap<u64, Command>,
    /// With the block whose program they start.
    starts: HashMap<u64, (String, StartHandler)>,
}

impl Subscribers {
    /// What to ask the server for, for one event; none when nobody listens.
    fn request(&self, event: &str) -> Option<SubscriptionRequest> {
        let mut request = SubscriptionRequest { event: event.into(), ..Default::default() };
        let mut wanted = false;
        for subscriber in self.events.values().filter(|subscriber| subscriber.event == event) {
            wanted = true;
            match &subscriber.scope {
                None => request.all_scopes = true,
                Some(scope) if !request.scopes.contains(scope) => request.scopes.push(scope.clone()),
                Some(_) => {}
            }
        }
        if request.all_scopes {
            request.scopes.clear();
        }
        wanted.then_some(request)
    }

    /// Whether the client has this address besides its own.
    fn has_route(&self, route: &str) -> bool {
        self.commands.values().any(|command| command.route.as_deref() == Some(route))
    }
}

type Socket = WebSocket<TcpStream>;

pub(crate) struct Shared {
    place: Arc<Place>,
    auth_key: String,
    route: String,
    outgoing: Sender<String>,
    /// The writer's end of the connection; none while there is no connection.
    writer: Mutex<Option<Socket>>,
    writer_ready: Condvar,
    pending: Mutex<HashMap<String, Sender<Answer>>>,
    subscribers: Mutex<Subscribers>,
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Nobody may wait for a lost connection any more, see [`Client::leave`].
    leaving: AtomicBool,
    http: ureq::Agent,
}

/// A connection to `wavesrv`; dropping the last clone closes it.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
    _guard: Arc<CloseGuard>,
}

/// For a handler of the client's own: a [`Client`] there would keep the
/// connection open for ever.
#[derive(Clone)]
pub(crate) struct WeakClient {
    shared: Weak<Shared>,
    guard: Weak<CloseGuard>,
}

impl WeakClient {
    pub(crate) fn upgrade(&self) -> Option<Client> {
        Some(Client { _guard: self.guard.upgrade()?, shared: self.shared.upgrade()? })
    }
}

struct CloseGuard(Arc<Shared>);

impl Drop for CloseGuard {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
        if let Some(socket) = self.0.writer.lock().take() {
            let _ = socket.get_ref().shutdown(std::net::Shutdown::Both);
        }
        self.0.writer_ready.notify_all();
        // Wakes a reader that waits for another wavesrv.
        self.0.place.wake();
        // Wakes a writer that waits for something to send.
        let _ = self.0.outgoing.send(String::new());
    }
}

/// Ends when dropped.
#[must_use]
pub struct Subscription {
    shared: Weak<Shared>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let Some(shared) = self.shared.upgrade() else { return };
        // Let go of the handler only after the lock: it may own a subscription.
        let _command;
        let mut subscribers = shared.subscribers.lock();
        _command = subscribers.commands.remove(&self.id);
        if let Some(Command { route: Some(route), .. }) = &_command
            && !subscribers.has_route(route)
        {
            shared.send(&announce("routeunannounce", route));
        }
        subscribers.reconnects.remove(&self.id);
        subscribers.starts.remove(&self.id);
        if let Some(gone) = subscribers.events.remove(&self.id) {
            shared.update_subscription(&subscribers, &gone.event);
        }
    }
}

/// A file of the block store, from `start` to its end.
#[derive(Debug, Clone, PartialEq)]
pub struct FileContent {
    pub info: WaveFile,
    /// Where `data` begins. Later than asked when the file keeps only its
    /// newest part.
    pub start: i64,
    pub data: Vec<u8>,
}

impl Client {
    /// `route` is this client's address, for example `tab:<uuid>`; one address
    /// has one connection.
    pub(crate) fn connect(place: Arc<Place>, auth_key: String, route: String) -> Result<Self, ConnectError> {
        let (outgoing, queue) = channel();
        let http = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build().into();
        let shared = Arc::new(Shared {
            place,
            auth_key,
            route,
            outgoing,
            writer: Mutex::new(None),
            writer_ready: Condvar::new(),
            pending: Mutex::default(),
            subscribers: Mutex::default(),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            leaving: AtomicBool::new(false),
            http,
        });
        let reader = shared.open()?;
        shared.place.add(&shared);
        start("rpc-write", {
            let shared = Arc::clone(&shared);
            move || shared.write_loop(&queue)
        });
        start("rpc-read", {
            let shared = Arc::clone(&shared);
            move || shared.read_loop(reader)
        });
        Ok(Self { _guard: Arc::new(CloseGuard(Arc::clone(&shared))), shared })
    }

    pub(crate) fn clone_weak(&self) -> WeakClient {
        WeakClient { shared: Arc::downgrade(&self.shared), guard: Arc::downgrade(&self._guard) }
    }

    /// Commands for the server itself.
    pub fn rpc(&self) -> Caller<'_> {
        Caller { client: self, route: None, timeout: DEFAULT_TIMEOUT, answered: true }
    }

    /// Calls `handler` for an event, of one scope (an object reference such as
    /// `block:<uuid>`) or of all. It runs on the connection's thread: a
    /// command that waits for its answer would never get it there.
    pub fn subscribe(
        &self,
        event: &str,
        scope: Option<&str>,
        handler: impl Fn(&WaveEvent) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let subscriber = Subscriber { event: event.into(), scope: scope.map(Into::into), handler: Arc::new(handler) };
        let mut subscribers = self.shared.subscribers.lock();
        subscribers.events.insert(id, subscriber);
        // Under the lock, so that two requests cannot overtake each other.
        self.shared.update_subscription(&subscribers, event);
        Subscription { shared: Arc::downgrade(&self.shared), id }
    }

    /// How many times `wavesrv` was started. Another number after a lost
    /// connection is back means that the programs it ran are gone.
    pub fn server_starts(&self) -> u64 {
        self.shared.place.starts()
    }

    /// Waits while the connection is lost. False when it will not come back:
    /// after [`Client::leave`].
    pub fn wait_until_connected(&self) -> bool {
        let shared = &self.shared;
        let mut writer = shared.writer.lock();
        while writer.is_none() && !shared.leaving.load(Ordering::Acquire) {
            shared.writer_ready.wait(&mut writer);
        }
        writer.is_some()
    }

    /// The app quits: whoever waits for a lost connection stops waiting.
    pub fn leave(&self) {
        // Under the lock, or somebody may be about to wait and miss it.
        let _writer = self.shared.writer.lock();
        self.shared.leaving.store(true, Ordering::Release);
        self.shared.writer_ready.notify_all();
    }

    /// Calls `handler` after a lost connection is back. Events of the time
    /// between are gone.
    pub fn on_reconnect(&self, handler: impl Fn() + Send + Sync + 'static) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.shared.subscribers.lock().reconnects.insert(id, Arc::new(handler));
        Subscription { shared: Arc::downgrade(&self.shared), id }
    }

    /// Starts the program of a block's terminal in the size that the terminal
    /// has, when it does not run; with `force` also instead of the one that
    /// runs. Does nothing when no terminal shows the block, of this client or
    /// another one of the same server.
    pub fn start_terminal(&self, block: &str, force: bool) {
        for client in self.shared.place.clients() {
            let handlers: Vec<StartHandler> = {
                let subscribers = client.subscribers.lock();
                subscribers.starts.values().filter(|(name, _)| name == block).map(|(_, h)| Arc::clone(h)).collect()
            };
            handlers.iter().for_each(|handler| handler(force));
        }
    }

    pub(crate) fn on_terminal_start(
        &self,
        block: &str,
        handler: impl Fn(bool) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.shared.subscribers.lock().starts.insert(id, (block.into(), Arc::new(handler)));
        Subscription { shared: Arc::downgrade(&self.shared), id }
    }

    /// Answers a command that others send to this client's address. `handler`
    /// runs on the connection's thread and must not wait there: the request may
    /// be answered later, from anywhere.
    pub fn serve(&self, command: &str, handler: impl Fn(Request) + Send + Sync + 'static) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let command = Command { route: None, name: command.into(), handler: Arc::new(handler) };
        self.shared.subscribers.lock().commands.insert(id, command);
        Subscription { shared: Arc::downgrade(&self.shared), id }
    }

    /// Like [`Client::serve`], for a command sent to another address that this
    /// client has as well, such as `feblock:<uuid>`, for as long as something
    /// is served there.
    pub fn serve_at(
        &self,
        route: &str,
        command: &str,
        handler: impl Fn(Request) + Send + Sync + 'static,
    ) -> Subscription {
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let command = Command { route: Some(route.into()), name: command.into(), handler: Arc::new(handler) };
        let mut subscribers = self.shared.subscribers.lock();
        if !subscribers.has_route(route) {
            self.shared.send(&announce("routeannounce", route));
        }
        subscribers.commands.insert(id, command);
        Subscription { shared: Arc::downgrade(&self.shared), id }
    }

    /// Where `wavesrv` serves HTTP, and the key it wants.
    pub(crate) fn web(&self) -> (SocketAddr, &str) {
        (self.shared.place.addresses().web, &self.shared.auth_key)
    }

    /// Hands an event to the handlers of this client as if the server had sent
    /// it, on this thread.
    pub(crate) fn publish_here(&self, event: &WaveEvent) {
        self.shared.hand_out(event);
    }

    /// A file of a block, from `offset` on; none when there is no such file.
    pub fn read_file(&self, zone: &str, name: &str, offset: i64) -> Result<Option<FileContent>, RpcError> {
        let failed = |error: &dyn std::fmt::Display| RpcError::Remote(format!("{name} of {zone}: {error}"));
        let mut response = self
            .shared
            .http
            .get(format!("http://{}/wave/file", self.shared.place.addresses().web))
            .query("zoneid", zone)
            .query("name", name)
            .query("offset", offset.to_string())
            .header(AUTH_HEADER, &self.shared.auth_key)
            .call();
        if matches!(response, Err(ureq::Error::StatusCode(404))) {
            return Ok(None);
        }
        let response = response.as_mut().map_err(|error| failed(error))?;
        if response.status() == 204 {
            return Ok(None);
        }
        let header = response.headers().get("X-ZoneFileInfo").ok_or_else(|| failed(&"no file information"))?;
        let info = BASE64_STANDARD.decode(header.as_bytes()).map_err(|error| RpcError::Decode(error.to_string()))?;
        let info: WaveFile = serde_json::from_slice(&info).map_err(|error| RpcError::Decode(error.to_string()))?;
        let data = response.body_mut().with_config().limit(u64::MAX).read_to_vec().map_err(|error| failed(&error))?;
        Ok(Some(FileContent { start: info.size - data.len() as i64, info, data }))
    }
}

/// The content of a file of this or another computer while it comes in, see
/// [`Client::stream_file`]. Reading it waits.
pub struct FileStream {
    pub mime_type: String,
    /// Of what follows, which is a part when a range was asked for.
    pub length: Option<u64>,
    /// `bytes 0-99/1000`, for a part.
    pub content_range: Option<String>,
    pub body: Box<dyn Read + Send>,
}

impl Client {
    /// The file at a `wsh://` address, or the part of it that `range` names as
    /// HTTP writes it: `bytes=0-99`.
    pub fn stream_file(&self, uri: &str, range: Option<&str>) -> Result<FileStream, RpcError> {
        let failed = |error: ureq::Error| RpcError::Remote(error.to_string());
        let (web, auth_key) = self.web();
        let request = self.shared.http.get(format!("http://{web}/wave/stream-file")).query("path", uri);
        let request = request.header(AUTH_HEADER, auth_key);
        let request = range.into_iter().fold(request, |request, range| request.header("Range", range));
        // A film may play for hours.
        let config = request.config().timeout_global(None).timeout_connect(Some(CONNECT_TIMEOUT));
        let mut response = config.http_status_as_error(false).build().call().map_err(failed)?;
        if !response.status().is_success() {
            let text = response.body_mut().read_to_string().map_err(failed)?;
            return Err(RpcError::Remote(text.trim().to_string()));
        }
        let header = |name: &str| Some(response.headers().get(name)?.to_str().ok()?.to_string());
        Ok(FileStream {
            mime_type: header("Content-Type").unwrap_or_default(),
            length: header("Content-Length").and_then(|length| length.parse().ok()),
            content_range: header("Content-Range"),
            body: Box::new(response.into_body().into_reader()),
        })
    }

    pub(crate) fn post<T: DeserializeOwned>(&self, path: &str, body: &Value) -> Result<T, RpcError> {
        let failed = |error: ureq::Error| RpcError::Remote(format!("{path}: {error}"));
        let mut response = self
            .shared
            .http
            .post(format!("http://{}{path}", self.shared.place.addresses().web))
            .header(AUTH_HEADER, &self.shared.auth_key)
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(failed)?;
        let text = response.body_mut().with_config().limit(u64::MAX).read_to_string().map_err(failed)?;
        serde_json::from_str(&text).map_err(|error| RpcError::Decode(error.to_string()))
    }
}

/// How the next commands are sent. The commands themselves are methods
/// generated from Wave's Go code.
#[derive(Clone, Copy)]
pub struct Caller<'a> {
    client: &'a Client,
    route: Option<&'a str>,
    timeout: Duration,
    answered: bool,
}

impl<'a> Caller<'a> {
    /// To somebody else than the server, for example `conn:<name>`.
    pub fn route(self, route: &'a str) -> Self {
        Self { route: Some(route), ..self }
    }

    pub fn timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// Returns at once, with a default value; nobody learns of a failure.
    pub fn no_answer(self) -> Self {
        Self { answered: false, ..self }
    }

    fn request(&self, command: &str, data: &(impl Serialize + ?Sized)) -> Result<RpcMessage, RpcError> {
        Ok(RpcMessage {
            command: command.into(),
            req_id: if self.answered { uuid::Uuid::new_v4().to_string() } else { String::new() },
            timeout: self.timeout.as_millis() as i64,
            route: self.route.unwrap_or_default().into(),
            source: self.client.shared.route.clone(),
            data: serde_json::to_value(data).map_err(|error| RpcError::Decode(error.to_string()))?,
            ..Default::default()
        })
    }

    pub(crate) fn call<T: DeserializeOwned + Default>(
        &self,
        command: &str,
        data: &(impl Serialize + ?Sized),
    ) -> Result<T, RpcError> {
        let message = self.request(command, data)?;
        let shared = &self.client.shared;
        if !self.answered {
            shared.send(&message);
            return Ok(T::default());
        }
        let answers = shared.ask(&message)?;
        let answer = answers.recv_timeout(self.timeout + TIMEOUT_GRACE);
        shared.pending.lock().remove(&message.req_id);
        match answer {
            Ok(answer) => decode(answer?.data),
            Err(RecvTimeoutError::Timeout) => Err(RpcError::Timeout(command.into())),
            Err(RecvTimeoutError::Disconnected) => Err(RpcError::Disconnected),
        }
    }

    pub(crate) fn stream<T: DeserializeOwned + Default>(
        &self,
        command: &str,
        data: &(impl Serialize + ?Sized),
    ) -> Result<Stream<T>, RpcError> {
        let message = Caller { answered: true, ..*self }.request(command, data)?;
        let shared = Arc::clone(&self.client.shared);
        let answers = shared.ask(&message)?;
        Ok(Stream { shared, id: message.req_id, answers, done: false, item: PhantomData })
    }
}

/// A command that somebody sent to this client, see [`Client::serve`].
pub struct Request {
    shared: Weak<Shared>,
    id: String,
    /// The address of who asks.
    pub source: String,
    pub data: Value,
}

impl Request {
    /// Not answering lets the other side wait until its own time limit.
    pub fn answer(&self, answer: Result<Value, String>) {
        let Some(shared) = self.shared.upgrade().filter(|_| !self.id.is_empty()) else { return };
        let (data, error) = match answer {
            Ok(data) => (data, String::new()),
            Err(error) => (Value::Null, error),
        };
        shared.send(&RpcMessage {
            res_id: self.id.clone(),
            source: shared.route.clone(),
            data,
            error,
            ..Default::default()
        });
    }
}

/// The answers of a command that sends more than one. Waits for the next one;
/// dropping it tells the server to stop.
pub struct Stream<T> {
    shared: Arc<Shared>,
    id: String,
    answers: Receiver<Answer>,
    done: bool,
    item: PhantomData<fn() -> T>,
}

impl<T: DeserializeOwned + Default> Iterator for Stream<T> {
    type Item = Result<T, RpcError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.answers.recv() {
            Ok(Ok(message)) => {
                self.done = !message.cont;
                if self.done && message.data.is_null() {
                    return None;
                }
                Some(decode(message.data))
            }
            Ok(Err(error)) => {
                self.done = true;
                Some(Err(error))
            }
            Err(_) => {
                self.done = true;
                Some(Err(RpcError::Disconnected))
            }
        }
    }
}

impl<T> Drop for Stream<T> {
    fn drop(&mut self) {
        self.shared.pending.lock().remove(&self.id);
        if !self.done {
            self.shared.send(&RpcMessage { req_id: self.id.clone(), cancel: true, ..Default::default() });
        }
    }
}

fn decode<T: DeserializeOwned + Default>(data: Value) -> Result<T, RpcError> {
    if data.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(data).map_err(|error| RpcError::Decode(error.to_string()))
}

impl Shared {
    /// Connects, tells the server who we are and what we listen to, and only
    /// then lets the writer go on. Returns the reader's end.
    fn open(&self) -> Result<Socket, ConnectError> {
        let failed = |error: &dyn std::fmt::Display| ConnectError(error.to_string());
        let websocket = self.place.addresses().websocket;
        let stream = TcpStream::connect_timeout(&websocket, CONNECT_TIMEOUT).map_err(|error| failed(&error))?;
        stream.set_nodelay(true).map_err(|error| failed(&error))?;
        stream.set_read_timeout(Some(SILENCE_LIMIT)).map_err(|error| failed(&error))?;
        let mut request = format!("ws://{websocket}/ws?stableid={}", self.route)
            .into_client_request()
            .map_err(|error| failed(&error))?;
        let key = self.auth_key.parse().map_err(|_| failed(&"the key is not a header value"))?;
        request.headers_mut().insert(AUTH_HEADER, key);
        let config = WebSocketConfig::default().max_message_size(None).max_frame_size(None);
        let (reader, _) =
            tungstenite::client::client_with_config(request, stream, Some(config)).map_err(|error| failed(&error))?;

        // Both ends share one TCP stream. Only this one writes: the reader
        // would answer websocket pings, but wavesrv sends its own kind.
        let stream = reader.get_ref().try_clone().map_err(|error| failed(&error))?;
        let mut writer = WebSocket::from_raw_socket(stream, Role::Client, Some(config));
        let subscribers = self.subscribers.lock();
        let mut routes: Vec<&str> = subscribers.commands.values().filter_map(|it| it.route.as_deref()).collect();
        routes.sort_unstable();
        routes.dedup();
        let routes = std::iter::once(self.route.as_str()).chain(routes);
        let announcements = routes.map(|route| announce("routeannounce", route));
        let mut events: Vec<&str> = subscribers.events.values().map(|subscriber| subscriber.event.as_str()).collect();
        events.sort_unstable();
        events.dedup();
        let requests = events.iter().filter_map(|event| subscribers.request(event)).map(|r| self.subscribe_message(&r));
        for message in announcements.chain(requests) {
            writer.send(Message::text(envelope(&message))).map_err(|error| failed(&error))?;
        }
        *self.writer.lock() = Some(writer);
        self.writer_ready.notify_all();
        Ok(reader)
    }

    fn read_loop(self: &Arc<Self>, mut reader: Socket) {
        loop {
            let error = loop {
                match reader.read() {
                    Ok(Message::Text(text)) => self.receive(text.as_str()),
                    Ok(_) => {}
                    Err(error) => break error,
                }
            };
            if self.is_closed() {
                return;
            }
            tracing::warn!(%error, "connection to wavesrv lost");
            self.writer.lock().take();
            for (_, waiting) in self.pending.lock().drain() {
                let _ = waiting.send(Err(RpcError::Disconnected));
            }
            let mut delays =
                RECONNECT_DELAYS.iter().chain(std::iter::repeat(&RECONNECT_DELAYS[RECONNECT_DELAYS.len() - 1]));
            reader = loop {
                let delay = *delays.next().expect("the last delay repeats");
                self.place.wait_for_server(delay, || self.is_closed());
                if self.is_closed() {
                    return;
                }
                match self.open() {
                    Ok(reader) => break reader,
                    Err(error) => tracing::debug!(%error, "still no connection"),
                }
            };
            tracing::info!("connection to wavesrv is back");
            let handlers: Vec<_> = self.subscribers.lock().reconnects.values().cloned().collect();
            for handler in handlers {
                handler();
            }
        }
    }

    fn write_loop(&self, queue: &Receiver<String>) {
        while let Ok(text) = queue.recv() {
            let mut writer = self.writer.lock();
            while writer.is_none() && !self.is_closed() {
                self.writer_ready.wait(&mut writer);
            }
            if self.is_closed() {
                return;
            }
            let socket = writer.as_mut().expect("the loop above waits for it");
            if let Err(error) = socket.send(Message::text(text)) {
                tracing::debug!(%error, "message not sent");
                // Wakes the reader, which connects again.
                let _ = socket.get_ref().shutdown(std::net::Shutdown::Both);
                *writer = None;
            }
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn send(&self, message: &RpcMessage) {
        let _ = self.outgoing.send(envelope(message));
    }

    fn ask(&self, message: &RpcMessage) -> Result<Receiver<Answer>, RpcError> {
        if self.is_closed() || self.writer.lock().is_none() {
            return Err(RpcError::Disconnected);
        }
        let (sender, answers) = channel();
        self.pending.lock().insert(message.req_id.clone(), sender);
        self.send(message);
        Ok(answers)
    }

    fn subscribe_message(&self, request: &SubscriptionRequest) -> RpcMessage {
        RpcMessage {
            command: "eventsub".into(),
            source: self.route.clone(),
            data: serde_json::to_value(request).expect("a request is JSON"),
            ..Default::default()
        }
    }

    fn update_subscription(&self, subscribers: &Subscribers, event: &str) {
        self.send(&match subscribers.request(event) {
            Some(request) => self.subscribe_message(&request),
            None => RpcMessage {
                command: "eventunsub".into(),
                source: self.route.clone(),
                data: json!(event),
                ..Default::default()
            },
        });
    }

    fn receive(self: &Arc<Self>, text: &str) {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct Incoming {
            r#type: String,
            eventtype: String,
            data: RpcMessage,
        }
        let incoming: Incoming = match serde_json::from_str(text) {
            Ok(incoming) => incoming,
            Err(error) => {
                tracing::warn!(%error, "unreadable message from wavesrv");
                return;
            }
        };
        if incoming.r#type == "ping" {
            let _ = self.outgoing.send(json!({ "type": "pong" }).to_string());
            return;
        }
        if incoming.eventtype != "rpc" {
            tracing::debug!(kind = incoming.r#type, "message ignored");
            return;
        }
        let message = incoming.data;
        if message.command == "eventrecv" {
            self.receive_event(message.data);
        } else if !message.command.is_empty() {
            self.receive_command(message);
        } else if !message.res_id.is_empty() {
            let answer = if message.error.is_empty() {
                Ok(message.clone())
            } else {
                Err(RpcError::Remote(message.error.clone()))
            };
            if let Some(waiting) = self.pending.lock().get(&message.res_id) {
                let _ = waiting.send(answer);
            }
        }
    }

    fn receive_event(&self, data: Value) {
        let event: WaveEvent = match serde_json::from_value(data) {
            Ok(event) => event,
            Err(error) => {
                tracing::warn!(%error, "unreadable event from wavesrv");
                return;
            }
        };
        self.hand_out(&event);
    }

    fn hand_out(&self, event: &WaveEvent) {
        let wants = |subscriber: &&Subscriber| {
            subscriber.event == event.event
                && subscriber.scope.as_ref().is_none_or(|scope| event.scopes.contains(scope))
        };
        // Called without the lock: a handler may subscribe or unsubscribe.
        let handlers: Vec<EventHandler> =
            self.subscribers.lock().events.values().filter(wants).map(|s| Arc::clone(&s.handler)).collect();
        for handler in handlers {
            handler(event);
        }
    }

    fn receive_command(self: &Arc<Self>, message: RpcMessage) {
        let handler = {
            let subscribers = self.subscribers.lock();
            let route = subscribers.has_route(&message.route).then_some(message.route.as_str());
            let is_it = |it: &&Command| it.name == message.command && it.route.as_deref() == route;
            subscribers.commands.values().find(is_it).map(|command| Arc::clone(&command.handler))
        };
        let RpcMessage { command, req_id: id, source, data, .. } = message;
        let request = Request { shared: Arc::downgrade(self), id, source, data };
        match handler {
            Some(handler) => handler(request),
            None => request.answer(Err(format!("command {command:?} is not supported here"))),
        }
    }
}

/// Tells the server that an address is, or is no longer, at this connection.
fn announce(command: &str, route: &str) -> RpcMessage {
    RpcMessage {
        command: command.into(),
        route: CONTROL_ROUTE.into(),
        source: route.into(),
        data: json!(route),
        ..Default::default()
    }
}

/// How RPC messages travel in the websocket, towards the server.
fn envelope(message: &RpcMessage) -> String {
    json!({ "wscommand": "rpc", "message": message }).to_string()
}

fn start(name: &str, body: impl FnOnce() + Send + 'static) {
    thread::Builder::new().name(name.into()).spawn(body).expect("a thread for the connection");
}
