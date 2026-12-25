//! The windows in which WaveApps are written: the AI at the left, at the right
//! the app with its code, files and secrets, and below it what the build says.

mod apps;
mod code;
mod data;
mod files;
mod output;
mod parts;
mod preview;
mod project;
mod question;
mod secrets;
mod workspace;

use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use uuid::Uuid;
use wave_backend::rpc::CommandSetRTInfoData;
use wave_backend::{Client, Meta, ORef};

use self::apps::{Apps, Chosen};
use self::workspace::{SwitchApp, Workspace};
use crate::appmenu;
use crate::state::{AppEvent, AppState, call};

gpui_kit::actions!([NewBuilder, CloseBuilder]);

const CONTEXT: &str = "Builder";

/// Apps that are being written have a name of their own beside the finished
/// ones, which start with `local/`.
const DRAFT: &str = "draft/";

enum Shown {
    /// Until `wavesrv` runs.
    Nothing,
    Apps {
        apps: Entity<Apps>,
        _events: Subscription,
    },
    Workspace {
        workspace: Entity<Workspace>,
        _events: Subscription,
    },
}

struct Builder {
    /// What `wavesrv` calls this window.
    name: String,
    app: SharedString,
    shown: Shown,
    layout: workspace::Layout,
    focus: FocusHandle,
    _state: Subscription,
}

pub fn init(cx: &mut App) {
    let close = if cfg!(target_os = "macos") { "cmd-w" } else { "alt-w" };
    cx.bind_keys([KeyBinding::new(close, CloseBuilder, Some(CONTEXT))]);
    code::init(cx);
    cx.on_action(|_: &NewBuilder, cx| {
        if is_wanted(cx) {
            open("", cx);
        }
    });
}

/// Whether the app shows the ways into the builder.
pub fn is_wanted(cx: &App) -> bool {
    cfg!(debug_assertions) || AppState::config(cx).settings.feature_waveappbuilder
}

/// The builder with this app, or with the choice of one. There is one window
/// for each.
pub fn open(app: &str, cx: &mut App) {
    let app = SharedString::from(app.to_string());
    // Later, as one of them may be the one that asks.
    cx.defer(move |cx| {
        for window in cx.windows() {
            let found = window
                .update(cx, |_, window, cx| (of(window, cx)?.read(cx).app == app).then(|| window.activate_window()));
            if matches!(found, Ok(Some(()))) {
                return;
            }
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1200.0), px(760.0)), cx)),
            window_min_size: Some(size(px(800.0), px(500.0))),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Builder::new(app, window, cx)))
            .detach_and_log_err(cx);
    });
}

/// What a window shows, if it is one of these.
fn of(window: &Window, cx: &App) -> Option<Entity<Builder>> {
    window.root::<component::Root>().flatten()?.read(cx).view().clone().downcast().ok()
}

pub fn is_one(window: &Window, cx: &App) -> bool {
    of(window, cx).is_some()
}

/// Begins again with the same app, as the menu's Reload does.
pub fn reload(window: &mut Window, cx: &mut App) {
    if let Some(builder) = of(window, cx) {
        builder.update(cx, |builder, cx| {
            builder.shown = Shown::Nothing;
            let app = builder.app.clone();
            builder.choose(app, window, cx);
            cx.notify();
        });
    }
}

impl Builder {
    fn new(app: SharedString, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
            if matches!(event, AppEvent::Status) && matches!(this.shown, Shown::Nothing) {
                this.show(window, cx);
            }
        });
        cx.on_release(|this, cx| this.end(cx)).detach();
        cx.observe_window_activation(window, |_, _, cx| appmenu::on_windows_changed(cx)).detach();
        let mut this = Self {
            name: Uuid::new_v4().to_string(),
            app,
            shown: Shown::Nothing,
            layout: workspace::Layout::new(cx),
            focus: cx.focus_handle(),
            _state: state,
        };
        let app = this.app.clone();
        this.choose(app, window, cx);
        this
    }

    fn oref(&self) -> ORef {
        ORef::new("builder", &self.name)
    }

    /// Stops the app and forgets its build.
    fn end(&self, cx: &App) {
        let name = self.name.clone();
        AppState::backend(cx, |backend| {
            backend.run("end a builder", move |client| client.rpc().no_answer().delete_builder(&name));
        });
    }

    /// `wavesrv` first has to know which app this window builds.
    fn choose(&mut self, app: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.app = app;
        window.set_window_title(&title(&self.app));
        let Some(client) = AppState::client(cx) else { return };
        let told = call(&client, self.tell_app());
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = told.await {
                tracing::warn!(%error, "wavesrv does not know the builder's app");
            }
            this.update_in(cx, |this, window, cx| this.show(window, cx))
        })
        .detach_and_log_err(cx);
    }

    fn tell_app(&self) -> impl FnOnce(&Client) -> Result<(), wave_backend::RpcError> + Send + 'static {
        let app = if self.app.is_empty() { Value::Null } else { json!(self.app.as_ref()) };
        let data = Meta::from_iter([("builder:appid".to_string(), app)]);
        let info = CommandSetRTInfoData { oref: self.oref(), data, delete: false };
        move |client| client.rpc().set_rt_info(&info)
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        self.shown = if self.app.starts_with(DRAFT) {
            let workspace = cx
                .new(|cx| Workspace::new(client, self.name.clone(), self.app.clone(), self.layout.clone(), window, cx));
            let events = cx.subscribe_in(&workspace, window, |this, _, _: &SwitchApp, window, cx| {
                this.end(cx);
                this.shown = Shown::Nothing;
                this.choose(SharedString::default(), window, cx);
            });
            window.focus(&workspace.focus_handle(cx), cx);
            Shown::Workspace { workspace, _events: events }
        } else {
            let apps = cx.new(|cx| Apps::new(client, window, cx));
            let events = cx.subscribe_in(&apps, window, |this, _, Chosen(app), window, cx| {
                this.choose(app.clone(), window, cx);
            });
            window.focus(&apps.focus_handle(cx), cx);
            Shown::Apps { apps, _events: events }
        };
        cx.notify();
    }
}

impl Focusable for Builder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn title(app: &str) -> String {
    if app.is_empty() { "WaveApp Builder".into() } else { format!("WaveApp Builder ({app})") }
}

impl Render for Builder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.shown {
            Shown::Nothing => None,
            Shown::Apps { apps, .. } => Some(apps.clone().into_any_element()),
            Shown::Workspace { workspace, .. } => Some(workspace.clone().into_any_element()),
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            // Later: the window is still busy with the key.
            .on_action(|_: &CloseBuilder, window, cx| window.defer(cx, |window, _| window.remove_window()))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                TitleBar::new().child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(title(&self.app)),
                ),
            )
            .child(div().flex_1().min_h_0().children(content))
    }
}
