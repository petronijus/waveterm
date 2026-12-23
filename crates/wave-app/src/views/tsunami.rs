//! A Tsunami app: a program that `wavesrv` builds and runs for the block, and
//! its page.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use wave_backend::rpc::{
    AppMeta, BlockControllerRuntimeStatus, CommandControllerResyncData, CommandGetRTInfoData,
    CommandMakeDraftFromLocalData, event,
};
use wave_backend::{ORef, RpcError};

use super::web::{Browser, Flavor};
use crate::builder;
use crate::menu::Menu;
use crate::pane::{Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::{Listener, call, listen};
use crate::theme::{self, Colors};
use crate::webhost::Store;

/// How long an old program gets to end.
const PAUSE: Duration = Duration::from_millis(300);

struct Tsunami {
    context: PaneContext,
    focus: FocusHandle,
    /// Once the block exists.
    name: Option<String>,
    status: BlockControllerRuntimeStatus,
    app: AppMeta,
    is_restarting: bool,
    /// With the port it shows.
    browser: Option<(i64, Entity<Browser>, Subscription)>,
    _events: Vec<Listener>,
    _meta: Subscription,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| Tsunami::new(context, window, cx))))
}

impl EventEmitter<PaneEvent> for Tsunami {}

impl Focusable for Tsunami {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.browser.as_ref().map_or_else(|| self.focus.clone(), |(_, browser, _)| Focusable::focus_handle(browser, cx))
    }
}

impl Tsunami {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let block = context.block.clone();
        cx.spawn_in(window, async move |this, cx| {
            // That it could not be made the tab says.
            if let Ok(name) = blocking::unblock(move || block.wait()).await {
                let _ = this.update_in(cx, |this, window, cx| this.on_block(name, window, cx));
            }
        })
        .detach();
        let on_meta = cx.observe(&context.meta, |_, _, cx| cx.notify());
        Self {
            context,
            focus: cx.focus_handle(),
            name: None,
            status: BlockControllerRuntimeStatus::default(),
            app: AppMeta::default(),
            is_restarting: false,
            browser: None,
            _events: Vec::new(),
            _meta: on_meta,
        }
    }

    fn on_block(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.context.client.clone();
        let oref = ORef::new("block", &name);
        let scope = Some(format!("block:{name}"));
        let window = window.window_handle();
        self._events = vec![
            listen(cx, &client, event::CONTROLLERSTATUS, scope.as_deref(), move |this, event, cx| {
                this.read_status(&event.data, window, cx);
            }),
            listen(cx, &client, event::TSUNAMI_UPDATEMETA, scope.as_deref(), |this, event, cx| {
                this.read_app(&event.data, cx);
            }),
        ];
        self.name = Some(name.clone());
        let now = call(&client, move |client| {
            let status: Value = client.service("block", "GetControllerStatus", "", json!([name]))?;
            Ok((status, client.rpc().get_rt_info(&CommandGetRTInfoData { oref })?))
        });
        cx.spawn(async move |this, cx| {
            let now = now.await;
            let _ = this.update(cx, |this, cx| {
                match now {
                    Ok((status, info)) => {
                        this.read_status(&status, window, cx);
                        this.read_app(&info.unwrap_or_default().tsunami_appmeta, cx);
                    }
                    Err(error) => tracing::warn!(%error, "the state of a Tsunami app"),
                }
                if this.problems(cx).is_empty() {
                    this.resync(false, cx);
                }
            });
        })
        .detach();
    }

    fn read_status(&mut self, status: &Value, window: AnyWindowHandle, cx: &mut Context<Self>) {
        let Ok(status) = BlockControllerRuntimeStatus::deserialize(status) else { return };
        // They may come out of order.
        if !self.status.block_id.is_empty() && self.status.version >= status.version {
            return;
        }
        self.status = status;
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| this.update(cx, |this, cx| this.show_page(window, cx)));
        });
    }

    fn read_app(&mut self, app: &Value, cx: &mut Context<Self>) {
        if let Ok(app) = AppMeta::deserialize(app) {
            self.app = app;
            cx.emit(PaneEvent::Changed);
        }
    }

    /// The page of the program that runs now, or none.
    fn show_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let port = self.status.tsunami_port;
        let runs = self.status.shell_proc_status == "running" && port != 0 && self.problems(cx).is_empty();
        let shown = self.browser.as_ref().map(|(port, ..)| *port);
        if shown != runs.then_some(port) {
            let had_keyboard = self.focus_handle(cx).contains_focused(window, cx);
            self.browser = None;
            if let (true, Some(name)) = (runs, &self.name) {
                match self.open_page(port, name, window, cx) {
                    Ok((browser, events)) => self.browser = Some((port, browser, events)),
                    Err(error) => tracing::warn!(%error, "no page for a Tsunami app"),
                }
            }
            if had_keyboard {
                window.focus(&self.focus_handle(cx), cx);
            }
        }
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    fn open_page(
        &self,
        port: i64,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<(Entity<Browser>, Subscription)> {
        let home = Url::parse(&format!("http://localhost:{port}/?clientid=wave:{name}"))?;
        let flavor = Flavor::Program { home, store: Store::Memory(format!("tsunami:{name}")) };
        let browser = Browser::open(self.context.clone(), flavor, window, cx)?;
        let events = cx.subscribe(&browser, |_, _, event: &PaneEvent, cx| cx.emit(event.clone()));
        Ok((browser, events))
    }

    /// Lets `wavesrv` start what should run.
    fn resync(&self, force: bool, cx: &mut Context<Self>) {
        let data = self.resync_data(force, cx);
        self.ask("start a Tsunami app", cx, move |client| client.rpc().controller_resync(&data));
    }

    fn resync_data(&self, force: bool, cx: &App) -> CommandControllerResyncData {
        CommandControllerResyncData {
            force_restart: force,
            tab_id: self.context.tab.to_string(),
            block_id: self.name.clone().unwrap_or_default(),
            conn_name: self.context.meta.read(cx).text("connection").into(),
            rt_opts: None,
        }
    }

    fn ask(
        &self,
        what: &'static str,
        cx: &mut Context<Self>,
        ask: impl FnOnce(&wave_backend::Client) -> Result<(), RpcError> + Send + 'static,
    ) {
        let answer = call(&self.context.client, ask);
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = answer.await {
                    tracing::warn!(%error, "could not {what}");
                }
            })
            .detach();
    }

    /// Whether it may; not twice in a moment.
    fn restarting(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_restarting || self.name.is_none() {
            return false;
        }
        self.is_restarting = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                this.is_restarting = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        if self.restarting(cx) {
            self.resync(true, cx);
        }
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        if self.restarting(cx) {
            let data = self.resync_data(false, cx);
            self.ask("restart a Tsunami app", cx, move |client| {
                client.rpc().controller_destroy(&data.block_id)?;
                std::thread::sleep(PAUSE);
                client.rpc().controller_resync(&data)
            });
        }
    }

    fn stop(&self, cx: &mut Context<Self>) {
        if let Some(name) = self.name.clone() {
            self.ask("stop a Tsunami app", cx, move |client| client.rpc().controller_destroy(&name));
        }
    }

    /// Its source becomes a draft, which the app builder opens.
    fn remix(&self, cx: &mut Context<Self>) {
        let local = CommandMakeDraftFromLocalData { local_app_id: self.app_id(cx) };
        let draft = call(&self.context.client, move |client| client.rpc().make_draft_from_local(&local));
        cx.spawn(async move |_, cx| match draft.await {
            Ok(draft) => cx.update(|cx| builder::open(&draft.unwrap_or_default().draft_app_id, cx)),
            Err(error) => tracing::warn!(%error, "no draft of a Tsunami app"),
        })
        .detach();
    }

    fn app_id(&self, cx: &App) -> String {
        self.context.meta.read(cx).text("tsunami:appid").into()
    }

    /// What is wrong with the block.
    fn problems(&self, cx: &App) -> Vec<&'static str> {
        let meta = self.context.meta.read(cx);
        let has_app = !meta.text("tsunami:apppath").is_empty() || !meta.text("tsunami:appid").is_empty();
        let mut problems = Vec::new();
        if !has_app {
            problems.push("App path or app ID must be set (tsunami:apppath or tsunami:appid)");
        }
        if meta.text("controller") != "tsunami" {
            problems.push("Invalid controller (must be 'tsunami')");
        }
        problems
    }
}

impl PaneView for Tsunami {
    fn icon_color(&self, _: &App) -> Option<Hsla> {
        theme::parse(&self.app.icon_color)
    }

    fn is_audible(&self, cx: &App) -> bool {
        self.browser.as_ref().is_some_and(|(_, browser, _)| browser.read(cx).is_audible(cx))
    }

    fn title(&self, _: &App) -> SharedString {
        if self.app.title.is_empty() { "WaveApp".into() } else { self.app.title.clone().into() }
    }

    fn icon(&self, _: &App) -> SharedString {
        if self.app.icon.is_empty() { "cube".into() } else { self.app.icon.clone().into() }
    }

    fn menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Menu {
        let this = cx.weak_entity();
        let act = |act: fn(&mut Self, &mut Context<Self>)| {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, act);
            }
        };
        let mut menu = Menu::new()
            .item("Stop WaveApp", act(|this, cx| this.stop(cx)))
            .item("Restart WaveApp", act(Self::restart))
            .item("Restart WaveApp and Force Rebuild", act(Self::rebuild))
            .separator();
        if self.app_id(cx).starts_with("local/") {
            menu = menu.item("Remix WaveApp in Builder", act(|this, cx| this.remix(cx)));
        }
        match &self.browser {
            Some((_, browser, _)) => menu.section(browser.update(cx, |browser, cx| browser.menu(window, cx))),
            None => menu,
        }
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let browser = self.browser.as_ref().map(|(_, browser, _)| browser.clone());
        browser.is_some_and(|browser| browser.update(cx, |browser, cx| browser.command(command, window, cx)))
    }

    fn show_native(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, browser, _)) = &self.browser {
            browser.update(cx, |browser, cx| browser.show_native(shown, window, cx));
        }
    }
}

impl Render for Tsunami {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = div().size_full();
        if let Some((_, browser, _)) = &self.browser {
            return pane.child(browser.clone()).into_any_element();
        }
        let colors = Colors::get(cx);
        let meta = self.context.meta.read(cx);
        let app = [meta.text("tsunami:apppath"), meta.text("tsunami:appid")].into_iter().find(|app| !app.is_empty());
        let problems = self.problems(cx);
        let is_ended = matches!(self.status.shell_proc_status.as_str(), "" | "init" | "done");
        let start = problems.is_empty() && is_ended && !self.is_restarting;
        let start = start.then(|| {
            Button::new("start")
                .primary()
                .small()
                .label("Start")
                .disabled(self.name.is_none())
                .on_click(cx.listener(|this, _, _, cx| this.rebuild(cx)))
        });
        let is_starting = self.is_restarting && problems.is_empty();
        pane.id("tsunami")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .p_4()
            .text_center()
            .child(div().text_3xl().font_weight(FontWeight::BOLD).child("Tsunami"))
            .children(app.map(|app| div().text_sm().opacity(0.7).child(app.to_string())))
            .children(problems.into_iter().map(|problem| div().text_sm().text_color(colors.error).child(problem)))
            .children(start)
            .when(is_starting, |pane| pane.child(div().text_sm().text_color(colors.success).child("Starting...")))
            .into_any_element()
    }
}
