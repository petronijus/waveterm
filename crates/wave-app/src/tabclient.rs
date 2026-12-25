//! What others ask of a tab, at the address `tab:<uuid>`. `wavesrv` knows one
//! connection by an address, so everything in the app that answers there
//! shares it: see [`serve`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, PoisonError};

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::*;
use serde_json::Value;
use wave_backend::rpc::{BlockJobStatusData, CommandGetRTInfoData, ConnStatus, FocusedBlockData};
use wave_backend::{Client, Meta, ORef, Request, RpcError, Subscription as Serving};

use crate::state::AppState;
use crate::window::AppWindow;

type Asked = (&'static str, Request);

/// Who answers which command. The newest one does: a tab that moved to another
/// window is still known in the old one.
struct Handlers<T>(Vec<(u64, &'static str, T)>);

impl<T> Handlers<T> {
    fn of(&self, command: &str) -> Option<&T> {
        self.0.iter().rev().find(|(_, name, _)| *name == command).map(|(_, _, handler)| handler)
    }

    fn remove(&mut self, id: u64) {
        self.0.retain(|(owner, _, _)| *owner != id);
    }
}

type Shared = Arc<Mutex<Handlers<UnboundedSender<Asked>>>>;

/// The connection of one tab.
struct Route {
    handlers: Shared,
    /// None until it is connected.
    client: RefCell<Option<Client>>,
    serving: RefCell<HashMap<&'static str, Serving>>,
}

impl Route {
    fn open(tab: &str, cx: &App) -> Rc<Self> {
        let handlers = Arc::new(Mutex::new(Handlers(Vec::new())));
        let route = Rc::new(Self { handlers, client: RefCell::default(), serving: RefCell::default() });
        let Some(connector) = AppState::connector(cx) else { return route };
        let address = format!("tab:{tab}");
        let connecting = blocking::unblock(move || connector.connect(&address));
        let this = Rc::downgrade(&route);
        cx.spawn(async move |_| match (connecting.await, this.upgrade()) {
            (Ok(client), Some(this)) => {
                *this.client.borrow_mut() = Some(client);
                this.serve_all();
            }
            (Err(error), _) => tracing::warn!(%error, "a tab cannot be reached by others"),
            // Closed meanwhile.
            (Ok(_), None) => {}
        })
        .detach();
        route
    }

    /// Tells the connection about the commands that are new.
    fn serve_all(&self) {
        let client = self.client.borrow();
        let Some(client) = &*client else { return };
        let commands: Vec<&'static str> = lock(&self.handlers).0.iter().map(|(_, command, _)| *command).collect();
        let mut serving = self.serving.borrow_mut();
        for command in commands {
            serving.entry(command).or_insert_with(|| {
                let handlers = Arc::clone(&self.handlers);
                client.serve(command, move |request| {
                    let handler = lock(&handlers).of(command).cloned();
                    let unanswered = match handler {
                        Some(handler) => {
                            handler.unbounded_send((command, request)).err().map(|error| error.into_inner().1)
                        }
                        None => Some(request),
                    };
                    if let Some(request) = unanswered {
                        request.answer(Err(format!("nothing in this tab answers {command}")));
                    }
                })
            });
        }
    }
}

fn lock<T>(handlers: &Mutex<Handlers<T>>) -> std::sync::MutexGuard<'_, Handlers<T>> {
    handlers.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct Routes {
    open: HashMap<String, Weak<Route>>,
    next_id: u64,
}

impl Global for Routes {}

/// The commands that somebody took over with [`serve`], until it is dropped.
/// The connection ends with the last of them.
#[must_use]
pub struct Requests {
    id: u64,
    route: Rc<Route>,
    asked: UnboundedReceiver<Asked>,
}

impl Requests {
    pub async fn next(&mut self) -> Option<Asked> {
        self.asked.next().await
    }
}

impl Drop for Requests {
    fn drop(&mut self) {
        lock(&self.route.handlers).remove(self.id);
    }
}

/// Takes these commands of a tab. Each request must be answered.
pub fn serve(tab: &str, commands: &[&'static str], cx: &mut App) -> Requests {
    let known = cx.default_global::<Routes>().open.get(tab).and_then(Weak::upgrade);
    let route = known.unwrap_or_else(|| Route::open(tab, cx));
    let routes = cx.default_global::<Routes>();
    routes.open.retain(|_, route| route.strong_count() > 0);
    routes.open.insert(tab.to_string(), Rc::downgrade(&route));
    routes.next_id += 1;
    let id = routes.next_id;
    let (sender, asked) = unbounded();
    lock(&route.handlers).0.extend(commands.iter().map(|command| (id, *command, sender.clone())));
    route.serve_all();
    Requests { id, route, asked }
}

const COMMANDS: [&str; 3] = ["getfocusedblockdata", "setblockfocus", "captureblockscreenshot"];

impl AppWindow {
    /// Answers for the panes of a tab, until the task is dropped.
    pub(crate) fn answer_others(tab: String, window: &Window, cx: &mut Context<Self>) -> Task<()> {
        let mut requests = serve(&tab, &COMMANDS, cx);
        cx.spawn_in(window, async move |this, cx| {
            while let Some((command, request)) = requests.next().await {
                let answered = this.update_in(cx, |this, window, cx| this.answer(&tab, command, request, window, cx));
                if answered.is_err() {
                    return;
                }
            }
        })
    }

    fn answer(&self, tab: &str, command: &str, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(tab) else { return request.answer(Err(format!("tab {tab} is not open"))) };
        match command {
            "getfocusedblockdata" => {
                let Some(block) = view.read(cx).active_block() else { return request.answer(Ok(Value::Null)) };
                let meta = view.read(cx).block_meta(&block).map(|meta| meta.read(cx).all().clone());
                let client = self.client().clone();
                let act = move || {
                    let data = focused_block(&client, block, meta.unwrap_or_default());
                    request.answer(serde_json::to_value(data).map_err(|error| error.to_string()));
                };
                blocking::unblock(act).detach();
            }
            "setblockfocus" => {
                let block = request.data.as_str().unwrap_or_default().to_string();
                let found = view.update(cx, |view, cx| view.focus_block(&block, window, cx));
                request.answer(match found {
                    true => Ok(Value::Null),
                    false => Err(format!("Block not found in tab: {block}")),
                });
            }
            "captureblockscreenshot" => {
                let block = request.data["blockid"].as_str().unwrap_or_default().to_string();
                let unanswered =
                    view.update(cx, |view, cx| view.ask_block(&block, "captureblockscreenshot", request, window, cx));
                if let Some(request) = unanswered {
                    request.answer(Err(format!("block {block} has no picture of itself")));
                }
            }
            other => request.answer(Err(format!("unknown command {other}"))),
        }
    }
}

/// Asks `wavesrv` for what it knows better, so not for the interface's thread.
fn focused_block(client: &Client, block: String, meta: Meta) -> FocusedBlockData {
    let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let (view, controller, connection) = (text("view"), text("controller"), text("connection"));
    let job: Option<BlockJobStatusData> = (view == "term" && controller == "shell")
        .then(|| client.rpc().block_job_status(&block))
        .and_then(Result::unwrap_or_default);
    let status: Option<ConnStatus> = (!connection.is_empty())
        .then(|| client.rpc().conn_status())
        .and_then(Result::ok)
        .and_then(|all| all.into_iter().find(|status| status.connection == connection));
    let shell = (view == "term").then(|| shell_state(client, &block)).and_then(Result::ok).unwrap_or_default();
    FocusedBlockData {
        block_id: block,
        view_type: view,
        controller,
        conn_name: connection,
        block_meta: meta,
        term_job_status: job,
        conn_status: status,
        term_shell_integration_status: shell.0,
        term_last_command: shell.1,
    }
}

/// What the shell told about itself: its state and the last command.
fn shell_state(client: &Client, block: &str) -> Result<(String, String), RpcError> {
    let info = client.rpc().get_rt_info(&CommandGetRTInfoData { oref: ORef::new("block", block) })?;
    Ok(info.map(|info| (info.shell_state, info.shell_lastcmd)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::Handlers;

    #[test]
    fn the_newest_answers_and_the_older_one_when_it_is_gone() {
        let mut handlers = Handlers(vec![(1, "focus", "old"), (1, "context", "old"), (2, "focus", "new")]);
        assert_eq!(handlers.of("focus"), Some(&"new"));
        assert_eq!(handlers.of("context"), Some(&"old"));
        handlers.remove(2);
        assert_eq!(handlers.of("focus"), Some(&"old"));
        handlers.remove(1);
        assert_eq!(handlers.of("focus"), None);
    }
}
