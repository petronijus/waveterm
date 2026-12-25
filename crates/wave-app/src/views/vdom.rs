//! An interface that a program describes with Wave's virtual DOM. The page
//! (`tools/web/src/vdom.jsx`) draws it; here is the way to the program, which
//! the page itself never learns.

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use wave_backend::rpc::{
    CommandWaitForRouteData, VDomBackendUpdate, VDomFrontendUpdate, VDomUrlRequestData, VDomUrlRequestResponse, event,
};
use wave_backend::{Client, RpcError, Subscription as Serving};
use wry::RequestAsyncResponder;
use wry::http::{Response, StatusCode};

use crate::pane::{Pane, PaneContext, PaneEvent, PaneView};
use crate::state::{AppState, Listener, call, listen};
use crate::webhost::pages::{OwnPage, refused};
use crate::webhost::{Page, PageEvent, PageOptions, Site, Store};

/// How long the program may take to be there.
const START_LIMIT: Duration = Duration::from_secs(4);

/// Programs may show pictures from anywhere.
const PAGE: OwnPage = OwnPage { name: "vdom", policy: "img-src 'self' data: blob: http: https:" };

struct Program {
    context: PaneContext,
    page: Entity<Page>,
    /// The program's address.
    route: String,
    is_focused: bool,
    is_over: bool,
    /// Where the program says that it has something new.
    _address: Option<(Client, Serving, Task<()>)>,
    _end: Listener,
    _subscriptions: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    let route = context.meta.read(cx).text("vdom:route").to_string();
    let resources = {
        let (client, route) = (context.client.clone(), route.clone());
        Box::new(move |url: String, responder: RequestAsyncResponder| {
            let (client, route) = (client.clone(), route.clone());
            blocking::unblock(move || {
                responder.respond(fetch(&client, &route, url).unwrap_or_else(|error| {
                    tracing::warn!(%error, "a file of a vdom program");
                    refused(StatusCode::BAD_GATEWAY).map(|_| Vec::new())
                }));
            })
            .detach();
        })
    };
    let site = Site::Own(PAGE, Some(resources));
    let page = Page::open(PageOptions { url: PAGE.url(), site, store: Store::Own, user_agent: None }, window, cx)?;
    Ok(Box::new(cx.new(|cx| Program::new(context, route, page, window, cx))))
}

impl EventEmitter<PaneEvent> for Program {}

impl Focusable for Program {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.page.focus_handle(cx)
    }
}

impl Program {
    fn new(
        context: PaneContext,
        route: String,
        page: Entity<Page>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = page.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe(&page, |this, _, event, cx| match event {
                PageEvent::Message(message) => this.on_message(message, cx),
                PageEvent::NewWindow(url) | PageEvent::Leaves(url) => cx.open_url(url),
                PageEvent::Focused => cx.emit(PaneEvent::Focused),
                PageEvent::Changed | PageEvent::Arrived(_) => {}
            }),
            cx.on_focus_in(&focus, window, |this, _, cx| this.set_focused(true, cx)),
            cx.on_focus_out(&focus, window, |this, _, _, cx| this.set_focused(false, cx)),
        ];
        let end = listen(cx, &context.client, event::ROUTE_DOWN, Some(&route), |this, _, cx| this.end(cx));
        let is_there = CommandWaitForRouteData {
            route_id: route.clone(),
            wait_ms: START_LIMIT.as_millis().try_into().unwrap_or_default(),
        };
        let is_there = call(&context.client, move |client| {
            client.rpc().timeout(START_LIMIT + Duration::from_secs(1)).wait_for_route(&is_there)
        });
        cx.spawn(async move |this, cx| {
            let is_there = is_there.await;
            let _ = this.update(cx, |this, cx| match is_there {
                Ok(true) => this.tell(json!({ "type": "changed" }), cx),
                Ok(false) => this.end(cx),
                Err(error) => tracing::warn!(%error, "waiting for a vdom program"),
            });
        })
        .detach();
        let this = Self {
            context,
            page,
            route,
            is_focused: focus.contains_focused(window, cx),
            is_over: false,
            _address: None,
            _end: end,
            _subscriptions: subscriptions,
        };
        this.be_reachable(cx);
        this
    }

    /// Programs know the pane by an address that is made from its block.
    fn be_reachable(&self, cx: &mut Context<Self>) {
        let Some(connector) = AppState::connector(cx) else { return };
        let block = self.context.block.clone();
        let (sender, mut news) = unbounded();
        let connected = blocking::unblock(move || {
            let client = connector.connect(&format!("feblock:{}", block.wait()?)).map_err(|error| error.to_string())?;
            let serving = client.serve("vdomasyncinitiation", move |request| {
                request.answer(Ok(Value::Null));
                let _ = sender.unbounded_send(());
            });
            Ok::<_, String>((client, serving))
        });
        cx.spawn(async move |this, cx| {
            let connected = connected.await;
            let _ = this.update(cx, |this, cx| match connected {
                Ok((client, serving)) => {
                    let task = cx.spawn(async move |this, cx| {
                        while news.next().await.is_some() {
                            let changed = json!({ "type": "changed" });
                            if this.update(cx, |this: &mut Self, cx| this.tell(changed, cx)).is_err() {
                                return;
                            }
                        }
                    });
                    this._address = Some((client, serving, task));
                }
                Err(error) => tracing::warn!(error, "a vdom program cannot reach its pane"),
            });
        })
        .detach();
    }

    fn set_focused(&mut self, is_focused: bool, cx: &mut Context<Self>) {
        self.is_focused = is_focused;
        self.tell(json!({ "type": "focused", "value": is_focused }), cx);
    }

    fn tell(&self, message: Value, cx: &mut Context<Self>) {
        self.page.update(cx, |page, cx| page.send(message, cx));
    }

    fn end(&mut self, cx: &mut Context<Self>) {
        if self.is_over {
            return;
        }
        self.is_over = true;
        self._address = None;
        self.tell(json!({ "type": "end" }), cx);
        if !self.context.meta.read(cx).get("vdom:persist").unwrap_or(false) {
            cx.emit(PaneEvent::Close);
        }
    }

    fn on_message(&mut self, message: &Value, cx: &mut Context<Self>) {
        match message["type"].as_str().unwrap_or_default() {
            "ready" => self.start(cx),
            "render" => self.render_program(&message["update"], cx),
            _ => {}
        }
    }

    fn start(&self, cx: &mut Context<Self>) {
        let block = self.context.block.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(block) = blocking::unblock(move || block.wait()).await {
                let _ = this.update(cx, |this, cx| {
                    if !this.is_over {
                        let start = json!({ "type": "start", "block": block, "focused": this.is_focused });
                        this.tell(start, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn render_program(&self, update: &Value, cx: &mut Context<Self>) {
        let update = match VDomFrontendUpdate::deserialize(update) {
            Ok(update) => update,
            Err(error) => return tracing::warn!(%error, "unreadable update for a vdom program"),
        };
        let route = self.route.clone();
        let answer = call(&self.context.client, move |client| {
            let parts = client.rpc().route(&route).v_dom_render(&update)?;
            parts.filter_map(Result::transpose).collect::<Result<Vec<VDomBackendUpdate>, RpcError>>()
        });
        cx.spawn(async move |this, cx| {
            let parts = answer.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "a vdom program did not draw");
                Vec::new()
            });
            let _ = this.update(cx, |this, cx| this.tell(json!({ "type": "answer", "parts": parts }), cx));
        })
        .detach();
    }
}

/// A file that the program serves under `vdom://`.
fn fetch(client: &Client, route: &str, url: String) -> Result<Response<Vec<u8>>, String> {
    let request = VDomUrlRequestData { method: "GET".into(), url, ..VDomUrlRequestData::default() };
    let parts = client.rpc().route(route).v_dom_url_request(&request).map_err(|error| error.to_string())?;
    let mut status = StatusCode::OK;
    let mut response = Response::builder();
    let mut body = Vec::new();
    for (index, part) in parts.enumerate() {
        let VDomUrlRequestResponse { status_code, headers, body: part } = part.map_err(|error| error.to_string())?;
        if index == 0 {
            if status_code != 0 {
                status = u16::try_from(status_code)
                    .ok()
                    .and_then(|code| StatusCode::from_u16(code).ok())
                    .ok_or_else(|| format!("status {status_code}"))?;
            }
            for (name, value) in headers {
                response = response.header(name, value);
            }
        }
        body.extend(BASE64_STANDARD.decode(part).map_err(|error| error.to_string())?);
    }
    response.status(status).body(body).map_err(|error| error.to_string())
}

impl PaneView for Program {
    fn title(&self, _: &App) -> SharedString {
        "Wave App".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "bolt".into()
    }

    fn show_native(&mut self, shown: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.page.read(cx).set_visible(shown, cx);
    }
}

impl Render for Program {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.page.clone())
    }
}
