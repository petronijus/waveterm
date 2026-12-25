//! A terminal pane: draws a [`wave_term::Screen`] and sends input back. The
//! program belongs to the block, and `wavesrv` runs it.

mod aliases;
mod boxes;
mod clipboard;
mod command;
mod fonts;
mod grid;
mod header;
mod input;
mod links;
mod menu;
mod projects;
mod requests;
mod search;
mod settings;
mod subblock;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarHandle, ScrollbarMode};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{
    BackgroundConfigType, Badge, BadgeEvent, BlockControllerRuntimeStatus, BlockJobStatusData, ObjRTInfo, WaveEvent,
    event,
};
use wave_backend::{BlockTerminal, Meta, ORef, TerminalEvent, TerminalLook, open_terminal};
use wave_term::{Event, ShellEvent};

use self::grid::{Grid, Look, Marks};
use self::input::Pointer;
use self::links::Hover;
use self::requests::Requests;
use self::search::Search;
use self::settings::Settings;
use self::subblock::SubBlock;
use crate::files::DraggedFile;
use crate::menu::Menu;
use crate::pane::{Chrome, FirstClick as _, Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, Listener, call, listen};
use crate::suggestions::Suggestions;
use crate::theme::{self, Colors, TerminalSurface};
use crate::{connections, zoom};

/// As xterm does it.
const BLINK: Duration = Duration::from_millis(600);
/// Two clicks start a program only once.
const RESTARTING: Duration = Duration::from_millis(300);
const SCROLLBAR: Pixels = px(6.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Ready,
    Running,
}

/// What the shell says about itself. Without its integration, nothing.
#[derive(Default)]
struct Shell {
    activity: Option<Activity>,
    last_command: Option<String>,
    agent: Option<&'static str>,
}

impl Shell {
    fn is_at(activity: Activity, command: Option<String>) -> Self {
        let agent = command.as_deref().filter(|_| activity == Activity::Running).and_then(command::agent);
        Self { activity: Some(activity), last_command: command, agent }
    }

    /// Whether something a header shows is another now.
    fn follow(&mut self, event: &ShellEvent) -> bool {
        match event {
            ShellEvent::Prompt => *self = Self::is_at(Activity::Ready, self.last_command.take()),
            ShellEvent::Command(command) => *self = Self::is_at(Activity::Running, command.clone()),
            ShellEvent::Done(_) => self.agent = None,
            ShellEvent::Reset => (self.activity, self.agent) = (None, None),
            ShellEvent::About(_) | ShellEvent::InputEmpty(_) => return false,
        }
        true
    }
}

impl From<&ObjRTInfo> for Shell {
    fn from(known: &ObjRTInfo) -> Self {
        let command = Some(known.shell_lastcmd.clone()).filter(|command| !command.is_empty());
        match known.shell_state.as_str() {
            _ if !known.shell_integration => Self::default(),
            "ready" => Self::is_at(Activity::Ready, command),
            "running-command" => Self::is_at(Activity::Running, command),
            _ => Self::default(),
        }
    }
}

#[derive(Default)]
struct Blink {
    is_dark: bool,
    /// Since the last turn. A cursor nobody draws does not blink.
    was_drawn: bool,
    task: Option<Task<()>>,
}

pub struct TerminalView {
    context: PaneContext,
    terminal: Arc<BlockTerminal>,
    focus: FocusHandle,
    settings: Settings,
    surface: TerminalSurface,
    grid: Grid,
    scroll: ScrollPlace,
    /// What the program calls itself.
    program: SharedString,
    shell: Shell,
    status: Option<BlockControllerRuntimeStatus>,
    /// The session that a shell on another computer has there.
    remote_session: Option<BlockJobStatusData>,
    is_restarting: bool,
    is_magnified: bool,
    /// The folder the shell said it is in.
    reported_folder: Option<String>,
    /// The folder of the block's metadata, to see when it changes.
    known_folder: String,
    /// Of the computer that the block runs on, for `~`.
    home: String,
    tmux_sessions: Vec<String>,
    pointer: Pointer,
    hover: Option<Hover>,
    /// Text an input method is still composing.
    marked: Option<String>,
    /// Files are on their way; what is typed meanwhile is dropped.
    is_uploading: bool,
    blink: Blink,
    /// The next frame of an animated image.
    animation: Option<Task<()>>,
    search: Option<Search>,
    picker: Option<(Entity<Suggestions>, Subscription)>,
    /// A program's own interface instead of the terminal.
    app: Option<SubBlock>,
    /// And one above it.
    toolbar: Option<SubBlock>,
    toolbar_height: Option<String>,
    /// The tab is the one that is shown, and nothing lies over the pane.
    is_visible: bool,
    is_clear: bool,
    /// Which of the two gets the keyboard.
    shows_app: bool,
    requests: Option<Requests>,
    _listeners: Vec<Listener>,
    _subscriptions: Vec<Subscription>,
    _events: Task<()>,
}

impl EventEmitter<PaneEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match (self.app_shown(cx), &self.search) {
            (Some(app), _) => app.pane.focus_handle(cx),
            (None, Some(search)) => search.focus_handle(cx),
            (None, None) => self.focus.clone(),
        }
    }
}

impl PaneView for TerminalView {
    fn title(&self, cx: &App) -> SharedString {
        if self.is_app(cx) {
            return "Wave App".into();
        }
        if self.program.is_empty() { "Terminal".into() } else { self.program.clone() }
    }

    fn icon(&self, cx: &App) -> SharedString {
        if self.is_app(cx) { "bolt" } else { "terminal" }.into()
    }

    fn chrome(&self, cx: &App) -> Chrome {
        let meta = self.context.meta.read(cx);
        let own = || serde_json::from_value::<BackgroundConfigType>(Value::Object(meta.all().clone())).ok();
        Chrome {
            // The folder or the command says more, as in Wave.
            no_title: !self.is_app(cx) && !meta.text(if self.is_command(cx) { "cmd" } else { "cmd:cwd" }).is_empty(),
            color: Some(self.surface.background),
            background: if meta.text("bg").is_empty() { None } else { own() },
            ..Chrome::default()
        }
    }

    fn header(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.render_header(window, cx)
    }

    fn actions(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.render_actions(window, cx)
    }

    fn prepare_menu(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        self.ask_for_tmux_sessions(cx)
    }

    fn menu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Menu {
        self.settings_menu(cx)
    }

    fn has_connection(&self, cx: &App) -> bool {
        self.is_shell(cx)
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(app) = self.app_shown(cx) {
            return app.pane.command(command, window, cx);
        }
        match command {
            PaneCommand::Search => self.open_search(window, cx),
            PaneCommand::Escape => return self.close_overlay(window, cx),
        }
        true
    }

    fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.is_shell(cx) && !self.is_uploading {
            // As it came: a program that reads the keys itself drops a paste
            // that comes together with anything else.
            self.terminal.send_apart(vec![text.as_bytes().to_vec()]);
        }
    }

    fn set_magnified(&mut self, magnified: bool, _: &mut Context<Self>) {
        self.is_magnified = magnified;
    }

    fn set_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_visible = visible;
        self.show_sub_blocks(window, cx);
    }

    /// Not with a block inside: that may hold a web page, whose native view is
    /// where the last frame drew it.
    fn keeps_picture(&self) -> bool {
        self.app.is_none() && self.toolbar.is_none()
    }

    fn show_native(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_clear = shown;
        self.show_sub_blocks(window, cx);
    }

    fn release_keyboard(&mut self, cx: &mut Context<Self>) {
        for sub in [&self.app, &self.toolbar].into_iter().flatten() {
            sub.pane.release_keyboard(cx);
        }
    }
}

/// The terminal of the block's program.
pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    let (sender, events) = unbounded();
    let notify = Arc::new(move |event| {
        // The view is gone when nobody receives.
        let _ = sender.unbounded_send(event);
    });
    let config = AppState::config(cx);
    let settings = Settings::of(context.meta.read(cx).all(), &config);
    let look = TerminalLook {
        // The first frame knows it.
        size: None,
        theme: theme::terminal(&config, &settings.theme, cx),
        options: settings.options,
    };
    let block = context.block.clone();
    let terminal = open_terminal(&context.client, &context.tab, move || block.wait(), look, notify)?;
    Ok(Box::new(cx.new(|cx| TerminalView::new(context, terminal, settings, events, window, cx))))
}

impl TerminalView {
    fn new(
        context: PaneContext,
        terminal: BlockTerminal,
        settings: Settings,
        mut events: UnboundedReceiver<TerminalEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update_in(cx, |this, window, cx| this.on_event(event, window, cx)).is_err() {
                    return;
                }
            }
        });
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.observe_in(&context.meta, window, Self::on_meta),
            cx.observe_global::<Colors>(Self::restyle),
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, _, cx| match event {
                AppEvent::Config => {
                    this.restyle(cx);
                    // The star of a folder.
                    cx.emit(PaneEvent::Changed);
                }
                AppEvent::Object(update) => this.on_object(update, cx),
                _ => {}
            }),
            cx.observe_window_activation(window, Self::on_focus_changed),
            cx.on_focus(&focus, window, Self::on_focus_changed),
            cx.on_blur(&focus, window, Self::on_focus_changed),
            cx.on_release_in(window, |this, window, _| this.grid.release(window)),
        ];
        let terminal = Arc::new(terminal);
        let config = AppState::config(cx);
        let mut this = Self {
            grid: Grid::new(fonts::font(&settings.font_family, cx), settings.font_size),
            surface: theme::terminal_surface(&config, &settings.theme, settings.transparency, cx),
            scroll: ScrollPlace { terminal: Arc::clone(&terminal), shown: Rc::default() },
            known_folder: context.meta.read(cx).text("cmd:cwd").to_string(),
            home: String::new(),
            context,
            terminal,
            focus,
            settings,
            program: SharedString::default(),
            shell: Shell::default(),
            status: None,
            remote_session: None,
            is_restarting: false,
            is_magnified: false,
            reported_folder: None,
            tmux_sessions: Vec::new(),
            pointer: Pointer::default(),
            hover: None,
            marked: None,
            is_uploading: false,
            blink: Blink::default(),
            animation: None,
            search: None,
            picker: None,
            app: None,
            toolbar: None,
            toolbar_height: None,
            is_visible: true,
            is_clear: true,
            shows_app: false,
            requests: None,
            _listeners: Vec::new(),
            _subscriptions: subscriptions,
            _events: events,
        };
        this.find_home(cx);
        this.follow_sub_blocks(window, cx);
        this.on_block_known(window, cx);
        this
    }

    /// What needs the block's name, which a new one gets from `wavesrv`.
    fn on_block_known(&self, window: &mut Window, cx: &mut Context<Self>) {
        let block = self.context.block.clone();
        let name = blocking::unblock(move || block.wait());
        cx.spawn_in(window, async move |this, cx| {
            // The terminal says why there is none.
            let Ok(name) = name.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                this.requests = Some(Requests::serve(&this.context.client, &name, window, cx));
                let client = &this.context.client;
                let scope = ORef::new("block", &name).to_string();
                let on_session = |this: &mut Self, event: &WaveEvent, _: &mut Context<Self>| {
                    this.set_remote_session(serde_json::from_value(event.data.clone()).ok());
                };
                this._listeners.push(listen(cx, client, event::BLOCK_JOBSTATUS, Some(&scope), on_session));
                let session = call(client, move |client| client.rpc().block_job_status(&name));
                cx.spawn(async move |this, cx| {
                    let session = session.await?;
                    this.update(cx, |this, _| this.set_remote_session(session))
                })
                .detach_and_log_err(cx);
            });
        })
        .detach();
    }

    fn set_remote_session(&mut self, session: Option<BlockJobStatusData>) {
        let version = |session: &Option<BlockJobStatusData>| session.as_ref().map(|session| session.version_ts);
        if version(&session) > version(&self.remote_session) {
            self.remote_session = session;
        }
    }

    fn on_event(&mut self, event: TerminalEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Screen(event) => self.on_screen_event(event, window, cx),
            TerminalEvent::Status(status) => {
                if self.status.as_ref().is_none_or(|known| known.version < status.version) {
                    self.status = Some(status);
                    cx.emit(PaneEvent::Changed);
                }
            }
            TerminalEvent::Shell(known) => {
                // Only until the shell speaks itself.
                if self.shell.activity.is_none() {
                    self.shell = Shell::from(&*known);
                    cx.emit(PaneEvent::Changed);
                }
            }
        }
    }

    fn on_screen_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Changed => {
                cx.notify();
                self.check_link();
                self.search_again(cx);
            }
            Event::Title(title) => {
                self.program = title.into();
                cx.emit(PaneEvent::Changed);
            }
            Event::Bell => {
                if self.settings.bell_sounds {
                    window.play_system_bell();
                }
                if self.settings.bell_marks {
                    self.mark_bell(cx);
                }
            }
            Event::Copy(text) => {
                if !self.settings.guards_clipboard || self.is_active(window) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            Event::Directory(folder) => {
                self.reported_folder = Some(folder.clone());
                // The prompt after `wsh setmeta view=…` comes when the folder
                // already belongs to another view.
                if self.text(cx, "view") == "term" {
                    self.set_meta(json!({ "cmd:cwd": folder }), cx);
                }
            }
            Event::Shell(event) => {
                if self.shell.follow(&event) {
                    cx.emit(PaneEvent::Changed);
                }
            }
            // Of a program without a block.
            Event::Exited(_) => {}
        }
    }

    fn mark_bell(&self, cx: &mut Context<Self>) {
        let Some(block) = self.context.block.get() else { return };
        let oref = ORef::new("block", &block).to_string();
        let badge = Badge {
            badge_id: uuid::Uuid::now_v7().to_string(),
            icon: "bell".into(),
            color: "#fbbf24".into(),
            priority: 1.0,
            ..Default::default()
        };
        let data = BadgeEvent { oref: oref.clone(), badge: Some(badge), ..Default::default() };
        let event = WaveEvent {
            event: event::BADGE.into(),
            scopes: vec![oref],
            data: serde_json::to_value(data).expect("a badge is JSON"),
            ..Default::default()
        };
        self.ask(cx, move |client| client.rpc().event_publish(&event));
    }

    /// Something `wavesrv` does without an answer that matters here.
    fn ask(
        &self,
        cx: &App,
        act: impl FnOnce(&wave_backend::Client) -> Result<(), wave_backend::RpcError> + Send + 'static,
    ) {
        let done = call(&self.context.client, act);
        cx.spawn(async move |_| {
            if let Err(error) = done.await {
                tracing::warn!(%error, "wavesrv refused a terminal's wish");
            }
        })
        .detach();
    }

    fn on_meta(&mut self, _: Entity<crate::pane::BlockMeta>, window: &mut Window, cx: &mut Context<Self>) {
        if self.text(cx, "view") != "term" {
            // The tab is about to put another view here, and the rest is for that.
            return;
        }
        self.restyle(cx);
        let had_keyboard = self.has_keyboard(window, cx);
        self.follow_sub_blocks(window, cx);
        self.pass_keyboard(had_keyboard, window, cx);
        let folder = self.text(cx, "cmd:cwd");
        if folder != self.known_folder {
            self.known_folder.clone_from(&folder);
            // Set by somebody else, such as a project in the connections.
            if self.is_shell(cx) && !folder.is_empty() && self.reported_folder.as_ref() != Some(&folder) {
                self.change_folder(&folder);
            }
        }
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    /// The settings, the theme or the block's own wishes are others.
    fn restyle(&mut self, cx: &mut Context<Self>) {
        let config = AppState::config(cx);
        let settings = Settings::of(self.context.meta.read(cx).all(), &config);
        if (settings.font_size, &settings.font_family) != (self.settings.font_size, &self.settings.font_family) {
            self.grid.set_font(fonts::font(&settings.font_family, cx), settings.font_size);
        }
        self.terminal.set_theme(theme::terminal(&config, &settings.theme, cx));
        self.terminal.set_options(settings.options);
        self.surface = theme::terminal_surface(&config, &settings.theme, settings.transparency, cx);
        self.settings = settings;
        cx.notify();
    }

    fn is_remote(&self, cx: &App) -> bool {
        is_remote(&self.connection(cx))
    }

    fn text(&self, cx: &App, key: &str) -> String {
        self.context.meta.read(cx).text(key).to_string()
    }

    fn set_meta(&self, changes: Value, cx: &mut Context<Self>) {
        let Value::Object(changes) = changes else { return };
        self.context.meta.update(cx, |meta, cx| meta.set(changes, cx));
    }

    /// Runs one command, instead of a shell.
    fn is_command(&self, cx: &App) -> bool {
        self.context.meta.read(cx).text("controller") == "cmd"
    }

    /// Shows a program's own interface.
    fn is_app(&self, cx: &App) -> bool {
        self.context.meta.read(cx).text("term:mode") == "vdom"
    }

    fn app_shown(&self, cx: &App) -> Option<&SubBlock> {
        self.app.as_ref().filter(|_| self.is_app(cx))
    }

    fn is_shell(&self, cx: &App) -> bool {
        !self.is_command(cx) && !self.is_app(cx)
    }

    fn connection(&self, cx: &App) -> String {
        self.text(cx, "connection")
    }

    /// `running`, `done` or, before the first start, `init`.
    fn program_state(&self) -> &str {
        self.status.as_ref().map_or("init", |status| &status.shell_proc_status)
    }

    fn change_folder(&self, folder: &str) {
        self.terminal.send(command::change_folder(folder).into_bytes());
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_restarting, true) {
            return;
        }
        connections::restart_shell(&self.context.meta, None, cx);
        cx.emit(PaneEvent::Changed);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTARTING).await;
            this.update(cx, |this, cx| {
                this.is_restarting = false;
                cx.emit(PaneEvent::Changed);
            })
        })
        .detach();
    }

    /// Gets the keyboard, in a window that has it.
    fn is_active(&self, window: &Window) -> bool {
        window.is_window_active() && self.focus.is_focused(window)
    }

    fn on_focus_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.set_focused(self.is_active(window));
        cx.notify();
    }

    /// Whether there was something to close.
    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_open = self.search.take().is_some() | self.picker.take().is_some();
        if was_open {
            window.focus(&self.focus, cx);
            cx.notify();
        }
        was_open
    }

    /// Fits the grid to `bounds` and takes the current screen.
    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(size) = self.grid.fit(bounds, zoom::factor(cx), window) {
            self.terminal.resize(size);
        }
        self.grid.take(self.terminal.screen(), window);
        let screen = &self.grid.screen;
        self.scroll.shown.set(Shown {
            bounds,
            row: self.grid.cell().height,
            top: screen.top,
            rows: screen.rows.len(),
            total: screen.total,
        });
        self.animation = screen.next_frame.map(|after| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(after).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        if screen.cursor.is_some_and(|cursor| cursor.blinks) && self.is_active(window) {
            self.blink.was_drawn = true;
            if self.blink.task.is_none() {
                self.blink.task = Some(self.start_blinking(cx));
            }
        } else {
            self.blink = Blink::default();
        }
    }

    fn start_blinking(&self, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let turn = this.update(cx, |this, cx| {
                    let is_drawn = std::mem::take(&mut this.blink.was_drawn);
                    if is_drawn {
                        this.blink.is_dark = !this.blink.is_dark;
                        cx.notify();
                    } else {
                        this.blink = Blink::default();
                    }
                    is_drawn
                });
                if !matches!(turn, Ok(true)) {
                    return;
                }
            }
        })
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let look = Look {
            selection: self.surface.selection,
            background: Colors::get(cx).modal,
            is_focused: self.is_active(window),
            hides_cursor: self.blink.is_dark,
        };
        let screen = &self.grid.screen;
        let matches = self.search.as_ref().map(|search| search.visible(screen.top, screen.rows.len(), screen.columns));
        let link = self.hover.as_ref().map(|hover| hover.spans());
        let marks = Marks { matches: matches.unwrap_or_default(), link: link.unwrap_or_default() };
        self.grid.paint(&look, &marks, self.marked.as_deref(), window, cx);
    }

    fn render_grid(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (prepared, painted) = (cx.entity(), cx.entity());
        let canvas = canvas(
            move |bounds, window, cx| {
                prepared.update(cx, |this, cx| this.prepare(bounds, window, cx));
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |bounds, hitbox, window, cx| {
                let view = painted.read(cx);
                let style = if view.hover.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam };
                window.set_cursor_style(style, &hitbox);
                let focus = view.focus.clone();
                window.handle_input(&focus, ElementInputHandler::new(bounds, painted.clone()), cx);
                // A selection goes on when the pointer leaves the pane.
                let view = painted.downgrade();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase.bubble() {
                        let is_over = hitbox.is_hovered(window);
                        let _ = view.update(cx, |this, cx| this.on_mouse_move(event, is_over, cx));
                    }
                });
                let view = painted.downgrade();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.bubble() {
                        let _ = view.update(cx, |this, cx| this.on_mouse_up(event, cx));
                    }
                });
                painted.update(cx, |this, cx| this.paint(window, cx));
            },
        );
        div()
            .id("terminal")
            .role(Role::Terminal)
            .aria_label("Terminal")
            .test_support()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            // Too small for a grid, it keeps the one it had.
            .overflow_hidden()
            .pt(px(5.0))
            .pr(px(1.0))
            .pb(px(5.0))
            .pl(px(4.0))
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &crate::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &crate::Paste, _, cx| this.paste_clipboard(cx)))
            .on_key_down(cx.listener(Self::on_key))
            .ignore_first_click()
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                window.focus(&this.focus, cx);
                this.drop_files(paths.paths().to_vec(), window, cx);
            }))
            .on_drop::<DraggedFile>(cx.listener(|this, file: &DraggedFile, window, cx| {
                // Elsewhere there is no such path.
                if file.connection == this.connection(cx) || !is_remote(&file.connection) && !this.is_remote(cx) {
                    window.focus(&this.focus, cx);
                    this.paste(&format!("{} ", command::quote(&file.path)), cx);
                }
            }))
            .child(canvas.size_full())
            .child(self.render_scrollbar(cx))
    }

    fn render_scrollbar(&self, cx: &App) -> impl IntoElement + use<> {
        let thumb = Colors::get(cx).text.opacity(0.3);
        div().absolute().top_0().right_0().bottom_0().w(SCROLLBAR).child(
            Scrollbar::vertical(&self.scroll).id("scrollback").mode(ScrollbarMode::Scrolling).styles(move |styles| {
                styles.thumb(|style| style.bg(thumb).width(SCROLLBAR).inset(px(0.0)).radius(px(3.0)))
            }),
        )
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = div().relative().size_full().flex().flex_col();
        // Also from the program's own interface, which has the keyboard then.
        let view = view.capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            if input::switches_app(event) && this.toggle_app(cx) {
                cx.stop_propagation();
            }
        }));
        let toolbar = self.toolbar.as_ref().map(|toolbar| {
            let height = subblock::length(self.toolbar_height.as_deref().unwrap_or("1.5em"), window.rem_size());
            let border = Colors::get(cx).border;
            div()
                .flex_none()
                .w_full()
                .h(height)
                .overflow_hidden()
                .border_b_1()
                .border_color(border)
                .child(toolbar.pane.view())
        });
        let view = view.children(toolbar);
        if let Some(app) = self.app_shown(cx) {
            return view.child(div().flex_1().min_h_0().w_full().child(app.pane.view()));
        }
        view.child(self.render_grid(cx))
            .children(self.search.as_ref().map(|search| self.render_search(search, cx)))
            .children(self.hover.as_ref().and_then(|hover| hover.tooltip(cx)))
            .children(self.picker.as_ref().map(|(picker, _)| picker.clone()))
    }
}

/// Where the visible rows are among all of them, for the scrollbar.
#[derive(Clone)]
struct ScrollPlace {
    terminal: Arc<BlockTerminal>,
    shown: Rc<Cell<Shown>>,
}

#[derive(Clone, Copy, Default)]
struct Shown {
    bounds: Bounds<Pixels>,
    row: Pixels,
    top: usize,
    rows: usize,
    total: usize,
}

impl ScrollbarHandle for ScrollPlace {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.shown.get().bounds
    }

    fn offset(&self) -> Point<Pixels> {
        let shown = self.shown.get();
        point(px(0.0), -shown.row * shown.top as f32)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let shown = self.shown.get();
        if shown.row > px(0.0) {
            self.terminal.scroll_to((-offset.y / shown.row).round().max(0.0) as usize);
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        let Shown { bounds, row, rows, total, .. } = self.shown.get();
        // What the last row leaves free is not worth scrolling.
        let hidden = row * total.saturating_sub(rows) as f32;
        size(bounds.size.width, bounds.size.height + hidden)
    }
}

/// Whether a connection leads to another computer, over SSH.
fn is_remote(connection: &str) -> bool {
    !connection.is_empty()
        && connection != "local"
        && !connection.starts_with("local:")
        && !connection.starts_with("wsl://")
}

/// Metadata of a block with this view.
fn block(view: &str, more: Value) -> Meta {
    let mut meta = Meta::from_iter([("view".to_string(), view.into())]);
    if let Value::Object(more) = more {
        meta.extend(more);
    }
    meta
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::ObjRTInfo;
    use wave_term::ShellEvent;

    use super::{Activity, Shell, is_remote};

    #[test]
    fn a_shell_is_followed_through_its_commands() {
        let mut shell = Shell::default();
        assert!(shell.follow(&ShellEvent::Command(Some("claude --print".into()))));
        assert_eq!((shell.activity, shell.agent), (Some(Activity::Running), Some("claude")));
        shell.follow(&ShellEvent::Done(Some(0)));
        assert_eq!((shell.activity, shell.agent), (Some(Activity::Running), None));
        shell.follow(&ShellEvent::Prompt);
        assert_eq!((shell.activity, shell.last_command.as_deref()), (Some(Activity::Ready), Some("claude --print")));
        shell.follow(&ShellEvent::Reset);
        assert_eq!(shell.activity, None);
    }

    #[test]
    fn what_was_known_of_a_shell_counts_only_with_its_integration() {
        let known = |integration| ObjRTInfo {
            shell_integration: integration,
            shell_state: "running-command".into(),
            shell_lastcmd: "codex".into(),
            ..Default::default()
        };
        assert_eq!(Shell::from(&known(false)).activity, None);
        let shell = Shell::from(&known(true));
        assert_eq!((shell.activity, shell.agent), (Some(Activity::Running), Some("codex")));
    }

    #[test]
    fn other_computers_are_told_from_this_one() {
        assert!(is_remote("me@there") && is_remote("server"));
        for here in ["", "local", "local:git-bash", "wsl://Ubuntu"] {
            assert!(!is_remote(here), "{here}");
        }
    }
}
