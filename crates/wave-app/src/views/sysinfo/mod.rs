//! Graphs of the processor and the memory of the block's computer, and of the
//! project that is being built.

pub(super) mod plot;
pub(super) mod series;

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize as _;
use wave_backend::Meta;
use wave_backend::rpc::{CommandEventReadHistoryData, TimeSeriesData, event};

use self::plot::{Drawn, Plot};
use self::series::{Chart, History, KINDS, charts, describe, highest};
use super::shared::connection::Connection;
use super::shared::path_picker::{PathPicker, PathPickerEvent, Place, hung};
use super::shared::{Seen, last_part};
use crate::icons::icon;
use crate::menu::Menu;
use crate::pane::{Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, Listener, call, listen};
use crate::theme::Colors;

const DEFAULT_POINTS: i64 = 120;
/// More would be longer than what wavesrv keeps.
const MOST_POINTS: i64 = 1024;
const LOWEST_CHART: Pixels = px(100.0);
const TRACKED: &str = "sysinfo:trackpath";

struct SysinfoView {
    context: PaneContext,
    connection: Entity<Connection>,
    history: Rc<History>,
    /// None while nobody sees the graphs: then nothing comes from the server.
    samples: Option<Listener>,
    _load: Option<Task<()>>,
    loading: bool,
    seen: Seen,
    /// The chart under the pointer, and where in the window that is.
    pointer: Option<(usize, Point<Pixels>)>,
    picker: Option<(Entity<PathPicker>, Subscription)>,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| SysinfoView::new(context, window, cx))))
}

impl EventEmitter<PaneEvent> for SysinfoView {}

impl Focusable for SysinfoView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.as_ref().map_or_else(|| self.focus.clone(), |(picker, _)| picker.focus_handle(cx))
    }
}

impl PaneView for SysinfoView {
    fn title(&self, cx: &App) -> SharedString {
        self.kind(cx).into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "chart-line".into()
    }

    fn header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let config = AppState::config(cx);
        let project = last_part(&config.settings.sysinfo_trackpath);
        let text = div().truncate().text_color(Colors::get(cx).secondary_text).child(format!("▸ {project}"));
        (!project.is_empty()).then(|| text.into_any_element())
    }

    fn actions(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let is_tracking = !AppState::config(cx).settings.sysinfo_trackpath.is_empty();
        let title = if is_tracking { "Change tracked project" } else { "Track a project's CPU/mem in this graph" };
        let button = Button::new("track")
            .ghost()
            .xsmall()
            .icon(icon("crosshair"))
            .tooltip(title)
            .accessibility_label(title)
            .on_click(cx.listener(|this, _, window, cx| this.open_picker(window, cx)));
        vec![button.into_any_element()]
    }

    fn menu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Menu {
        let current = self.kind(cx).to_string();
        let kinds = KINDS.into_iter().fold(Menu::new(), |menu, kind| {
            let this = cx.weak_entity();
            menu.checked(kind, kind == current, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.set_kind(kind, cx));
            })
        });
        Menu::new().submenu("Plot Type", kinds)
    }

    fn has_connection(&self, _: &App) -> bool {
        true
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        command == PaneCommand::Escape && self.close_picker(window, cx)
    }

    fn set_visible(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.seen.set_pane(visible);
        self.follow(cx);
    }
}

impl SysinfoView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connection = Connection::new(&context, cx);
        let events = vec![
            cx.subscribe(&connection, |this, _, _, cx| {
                // Another computer, or the same one after a while.
                this.samples = None;
                this.history = Rc::new(History::new(this.history.points()));
                this.follow(cx);
                cx.notify();
            }),
            cx.observe(&context.meta, |this, _, cx| {
                let points = this.points(cx);
                if this.history.points() != points {
                    this.history = Rc::new(History::new(points));
                    this.load(cx);
                }
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }),
            cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    cx.emit(PaneEvent::Changed);
                    cx.notify();
                }
            }),
            cx.observe_window_visibility(window, |this, _, window, cx| {
                this.seen.update_window(window);
                this.follow(cx);
            }),
        ];
        let mut this = Self {
            context,
            connection,
            history: Rc::new(History::new(DEFAULT_POINTS)),
            samples: None,
            _load: None,
            loading: false,
            seen: Seen::new(window),
            pointer: None,
            picker: None,
            focus: cx.focus_handle(),
            _events: events,
        };
        this.history = Rc::new(History::new(this.points(cx)));
        this.follow(cx);
        this
    }

    fn kind<'a>(&self, cx: &'a App) -> &'a str {
        match self.context.meta.read(cx).text("sysinfo:type") {
            "" => KINDS[0],
            kind => kind,
        }
    }

    fn set_kind(&self, kind: &str, cx: &mut Context<Self>) {
        let metrics: Vec<_> = charts(kind, self.history.latest()).into_iter().map(|chart| chart.join("+")).collect();
        let changes = [("graph:metrics".to_string(), metrics.into()), ("sysinfo:type".to_string(), kind.into())];
        self.context.meta.update(cx, |meta, cx| meta.set(Meta::from_iter(changes), cx));
    }

    fn points(&self, cx: &App) -> i64 {
        let points = self.context.meta.read(cx).get::<f64>("graph:numpoints").unwrap_or_default() as i64;
        if points > 0 { points.min(MOST_POINTS) } else { DEFAULT_POINTS }
    }

    /// The name the samples of a computer go by.
    fn scope(&self, cx: &App) -> String {
        let connection = self.connection.read(cx);
        if connection.is_local() { "local".into() } else { connection.name().into() }
    }

    /// Listens to the samples while somebody sees them, and first asks for
    /// the ones that were missed.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if !self.seen.get() || !self.connection.read(cx).is_connected() {
            self.samples = None;
            self._load = None;
            self.loading = false;
        } else if self.samples.is_none() {
            let scope = self.scope(cx);
            let client = self.context.client.clone();
            self.samples = Some(listen(cx, &client, event::SYSINFO, Some(&scope), |this, event, cx| {
                let Ok(sample) = TimeSeriesData::deserialize(&event.data) else { return };
                if this.loading || sample.ts == 0 {
                    return;
                }
                if Rc::make_mut(&mut this.history).push(sample) { cx.notify() } else { this.load(cx) }
            }));
            self.load(cx);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.samples.is_none() {
            return;
        }
        self.loading = true;
        let max_items = self.history.points();
        let data = CommandEventReadHistoryData { event: event::SYSINFO.into(), scope: self.scope(cx), max_items };
        let events = call(&self.context.client, move |client| client.rpc().event_read_history(&data));
        self._load = Some(cx.spawn(async move |this, cx| {
            let events = events.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match events {
                    Ok(events) => {
                        let samples = events.into_iter().flatten();
                        let samples = samples.filter_map(|event| TimeSeriesData::deserialize(&event.data).ok());
                        Rc::make_mut(&mut this.history).replace(samples);
                    }
                    Err(error) => tracing::warn!(%error, "no history of the system's load"),
                }
                cx.notify();
            });
        }));
    }

    fn open_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tracked = AppState::config(cx).settings.sysinfo_trackpath.clone();
        let folder = if tracked.is_empty() { "~".to_string() } else { tracked };
        // Only the computer wavesrv runs on has a tracked project.
        let place = Place { route: None, connection: "local".into(), folder };
        let client = self.context.client.clone();
        let picker = cx.new(|cx| PathPicker::new(client, place, false, "Track project folder…", window, cx));
        let events = cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            if let PathPickerEvent::Picked { path, .. } = event {
                // Without a name for Docker it follows from the new path.
                let changes = [(TRACKED, path.as_str()), ("sysinfo:dockerproject", "")];
                let changes: Meta = changes.map(|(key, value)| (key.to_string(), value.into())).into_iter().collect();
                let done = call(&this.context.client, move |client| client.rpc().set_config(&changes));
                cx.spawn(async move |_, _| {
                    if let Err(error) = done.await {
                        tracing::warn!(%error, "the tracked project is not stored");
                    }
                })
                .detach();
            }
            this.close_picker(window, cx);
        });
        window.focus(&picker.focus_handle(cx), cx);
        self.picker = Some((picker, events));
        cx.notify();
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_open = self.picker.take().is_some();
        if was_open {
            window.focus(&self.focus, cx);
            cx.notify();
        }
        was_open
    }

    fn render_chart(&self, at: usize, chart: &Chart, is_one_of_many: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some((total, span)) = chart.first().cloned().zip(self.history.span()) else {
            return div().into_any_element();
        };
        let colors = Colors::get(cx);
        let latest = self.history.latest();
        let lines = chart.iter().map(|key| Drawn {
            key: key.clone(),
            series: describe(key, &colors),
            pieces: self.history.pieces(key),
        });
        let lines: Vec<_> = lines.collect();
        let names: Vec<_> = lines.iter().map(|line| line.series.name.as_str()).collect();
        let names = names.join("  ·  ");
        let plot = Plot {
            title: if is_one_of_many { names.clone().into() } else { SharedString::default() },
            lines,
            span,
            highest: highest(&total, latest),
            pointer: self.pointer.filter(|(chart, _)| *chart == at).map(|(_, place)| place),
            nearest: Rc::new({
                let history = Rc::clone(&self.history);
                move |ts| history.nearest(&total, ts).cloned()
            }),
        };
        div()
            .id(("chart", at))
            .role(Role::Figure)
            .aria_label(names)
            .test_support()
            .flex_1()
            .min_w_0()
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.pointer = Some((at, event.position));
                cx.notify();
            }))
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if !inside && this.pointer.is_some_and(|(chart, _)| chart == at) {
                    this.pointer = None;
                    cx.notify();
                }
            }))
            .child(canvas(|_, _, _| {}, move |bounds, (), window, cx| plot.paint(bounds, window, cx)).size_full())
            .into_any_element()
    }
}

impl Render for SysinfoView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_connected = self.connection.read(cx).is_connected();
        let hint = match (is_connected, self.history.latest()) {
            (false, _) => Some("Waiting for connection…"),
            (true, None) if !self.loading => Some("Waiting for data…"),
            _ => None,
        };
        let all = if hint.is_some() { Vec::new() } else { charts(self.kind(cx), self.history.latest()) };
        let columns = if all.len() > 2 { 2 } else { 1 };
        let mut rows = Vec::new();
        for (row, charts) in all.chunks(columns).enumerate() {
            let cells: Vec<_> = charts
                .iter()
                .enumerate()
                .map(|(column, chart)| self.render_chart(row * columns + column, chart, all.len() > 1, cx))
                .collect();
            // An odd last one is as wide as the others.
            let filler = (charts.len() < columns).then(|| div().flex_1());
            rows.push(div().flex_1().min_h(LOWEST_CHART).flex().gap_2().children(cells).children(filler));
        }
        div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .child(div().id("charts").size_full().flex().flex_col().gap_2().overflow_y_scroll().children(rows))
            .children(hint.map(|hint| {
                let color = Colors::get(cx).secondary_text;
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(color)
                    .child(hint)
            }))
            .children(self.picker.as_ref().map(|(picker, _)| hung(picker)))
    }
}
