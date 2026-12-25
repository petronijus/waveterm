//! The processes of the block's computer: sorted, filtered, paused, and sent
//! signals.

mod format;

use std::ops::Range;
use std::time::Duration;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{
    CommandRemoteProcessListData, CommandRemoteProcessSignalData, ProcessInfo, ProcessListResponse,
};

use super::shared::connection::{Connection, ConnectionEvent};
use super::shared::notice::Notice;
use super::shared::{Seen, tooltip};
use crate::icons::icon;
use crate::menu::Menu;
use crate::pane::{FirstClick as _, Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::call;
use crate::theme::Colors;

const ROW: Pixels = px(24.0);
/// Rows fetched above and below the ones in sight.
const OVERSCAN: usize = 100;
/// The next ones are fetched when fewer than these are left.
const MARGIN: usize = 25;
/// Before the first layout.
const ROWS_IN_SIGHT: usize = 50;
const INTERVALS: [(&str, Duration); 3] = [
    ("1 second", Duration::from_secs(1)),
    ("2 seconds", Duration::from_secs(2)),
    ("5 seconds", Duration::from_secs(5)),
];
/// CPU use is a difference between two snapshots, so the first has none.
const RETRY_WITHOUT_CPU: Duration = Duration::from_secs(1);
const KEEP_ALIVE: Duration = Duration::from_secs(10);
const STALLED_AFTER: Duration = Duration::from_secs(5);
/// The summary fits on one line from here.
const WIDE: Pixels = px(600.0);
const SIGNALS: [&str; 6] = ["SIGTERM", "SIGINT", "SIGHUP", "SIGKILL", "SIGUSR1", "SIGUSR2"];

#[cfg(target_os = "macos")]
const SEARCH: &str = "Search (Cmd-F)";
#[cfg(not(target_os = "macos"))]
const SEARCH: &str = "Search (Alt-F)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Pid,
    Command,
    Status,
    User,
    Threads,
    Cpu,
    Memory,
}

impl Column {
    const ALL: [Self; 7] = [Self::Pid, Self::Command, Self::Status, Self::User, Self::Threads, Self::Cpu, Self::Memory];

    /// What `platform` can tell.
    fn on(platform: &str) -> Vec<Self> {
        let hidden: &[Self] = match platform {
            "windows" => &[Self::Status, Self::User, Self::Threads],
            "darwin" => &[Self::Status],
            _ => &[],
        };
        Self::ALL.into_iter().filter(|column| !hidden.contains(column)).collect()
    }

    /// As wavesrv calls it.
    fn key(self) -> &'static str {
        match self {
            Self::Pid => "pid",
            Self::Command => "command",
            Self::Status => "status",
            Self::User => "user",
            Self::Threads => "threads",
            Self::Cpu => "cpu",
            Self::Memory => "mem",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pid => "PID",
            Self::Command => "Command",
            Self::Status => "Status",
            Self::User => "User",
            Self::Threads => "NT",
            Self::Cpu => "CPU%",
            Self::Memory => "Memory",
        }
    }

    fn width(self) -> Pixels {
        match self {
            Self::Command => px(120.0),
            Self::Status => px(75.0),
            Self::User => px(80.0),
            Self::Threads => px(40.0),
            Self::Pid | Self::Cpu => px(70.0),
            Self::Memory => px(90.0),
        }
    }

    fn is_number(self) -> bool {
        matches!(self, Self::Pid | Self::Threads | Self::Cpu | Self::Memory)
    }

    /// The busiest first; names and numbers of processes from the start.
    fn starts_descending(self) -> bool {
        matches!(self, Self::Threads | Self::Cpu | Self::Memory)
    }

    fn cell(self) -> Div {
        let cell = div().flex().items_center().px_2().min_w(self.width());
        let cell = if self == Self::Command { cell.flex_1().w_0() } else { cell.flex_none().w(self.width()) };
        cell.when(self.is_number(), |cell| cell.justify_end())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sort {
    column: Column,
    descending: bool,
}

impl Sort {
    fn by(self, column: Column) -> Self {
        let descending = if self.column == column { !self.descending } else { column.starts_descending() };
        Self { column, descending }
    }
}

struct ProcessView {
    context: PaneContext,
    connection: Entity<Connection>,
    /// A piece of the list, whose first row is `start`.
    list: Option<ProcessListResponse>,
    start: usize,
    in_sight: Range<usize>,
    sort: Sort,
    interval: Duration,
    paused: bool,
    selected: Option<i64>,
    error: Option<SharedString>,
    stalled: bool,
    search: Option<(Entity<InputState>, Subscription)>,
    notice: Entity<Notice>,
    wide: bool,
    seen: Seen,
    /// Counts the questions: only the last one's answer matters.
    question: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _loop: Option<Task<()>>,
    _once: Option<Task<()>>,
    _stall: Option<Task<()>>,
    _events: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| ProcessView::new(context, window, cx))))
}

impl EventEmitter<PaneEvent> for ProcessView {}

impl Focusable for ProcessView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for ProcessView {
    fn title(&self, _: &App) -> SharedString {
        "Processes".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "microchip".into()
    }

    fn menu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Menu {
        self.interval_menu(cx)
    }

    fn has_connection(&self, _: &App) -> bool {
        true
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match command {
            PaneCommand::Search => {
                self.open_search(window, cx);
                true
            }
            PaneCommand::Escape => self.close_search(window, cx),
        }
    }

    fn set_visible(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        let before = self.seen.get();
        self.seen.set_pane(visible);
        self.on_seen(before, cx);
    }
}

impl ProcessView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connection = Connection::new(&context, cx);
        let events = vec![
            cx.subscribe(&connection, |this, _, event, cx| {
                if matches!(event, ConnectionEvent::Switched) {
                    (this.list, this.start, this.selected, this.error) = (None, 0, None, None);
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                if this.paused {
                    this.fetch_once(false, cx);
                }
                this.run(cx);
                cx.notify();
            }),
            cx.observe_window_visibility(window, |this, _, window, cx| {
                let before = this.seen.get();
                this.seen.update_window(window);
                this.on_seen(before, cx);
            }),
        ];
        let mut this = Self {
            context,
            connection,
            list: None,
            start: 0,
            in_sight: 0..ROWS_IN_SIGHT,
            sort: Sort { column: Column::Cpu, descending: true },
            interval: INTERVALS[1].1,
            paused: false,
            selected: None,
            error: None,
            stalled: false,
            search: None,
            notice: cx.new(|_| Notice::default()),
            wide: false,
            seen: Seen::new(window),
            question: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _loop: None,
            _once: None,
            _stall: None,
            _events: events,
        };
        this.run(cx);
        this
    }

    /// Asks again and again, beginning now: for the list, or while paused only
    /// that the server keeps the order of the frozen one. That goes on unseen,
    /// or the rest of the list would come in another order later.
    fn run(&mut self, cx: &mut Context<Self>) {
        self._loop = None;
        self._stall = None;
        self.stalled = false;
        if !self.connection.read(cx).is_connected() || !(self.paused || self.seen.get()) {
            return;
        }
        self._loop = Some(if self.paused {
            cx.spawn(async move |this, cx| {
                while let Ok(kept) = this.update(cx, |this, cx| this.keep_alive(cx)) {
                    kept.await;
                    cx.background_executor().timer(KEEP_ALIVE).await;
                }
            })
        } else {
            cx.spawn(async move |this, cx| {
                while let Ok(answer) = this.update(cx, |this, cx| this.fetch(false, cx)) {
                    let has_cpu = answer.await;
                    let Ok(interval) = this.read_with(cx, |this, _| this.interval) else { return };
                    let pause = if has_cpu == Some(false) { interval.min(RETRY_WITHOUT_CPU) } else { interval };
                    cx.background_executor().timer(pause).await;
                }
            })
        });
    }

    fn on_seen(&mut self, before: bool, cx: &mut Context<Self>) {
        if self.seen.get() != before && !self.paused {
            self.run(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.paused { self.fetch_once(false, cx) } else { self.run(cx) }
    }

    fn fetch_once(&mut self, last_pid_order: bool, cx: &mut Context<Self>) {
        if self.connection.read(cx).is_connected() {
            let answer = self.fetch(last_pid_order, cx);
            self._once = Some(cx.spawn(async move |_, _| {
                answer.await;
            }));
        }
    }

    fn keep_alive(&self, cx: &Context<Self>) -> Task<()> {
        let route = self.connection.read(cx).route();
        let data = CommandRemoteProcessListData { widget_id: self.widget(cx), keep_alive: true, ..Default::default() };
        let answer = call(&self.context.client, move |client| client.rpc().route(&route).remote_process_list(&data));
        cx.spawn(async move |_, _| {
            if let Err(error) = answer.await {
                tracing::debug!(%error, "the paused process list is not kept");
            }
        })
    }

    /// The server remembers an order and the last CPU times for each of these.
    fn widget(&self, cx: &Context<Self>) -> String {
        format!("processes-{}", cx.entity_id())
    }

    /// Whether the answer knew the CPU use; none without an answer.
    fn fetch(&mut self, last_pid_order: bool, cx: &mut Context<Self>) -> Task<Option<bool>> {
        self.question += 1;
        let question = self.question;
        let start = self.in_sight.start.saturating_sub(OVERSCAN);
        let data = CommandRemoteProcessListData {
            widget_id: self.widget(cx),
            sort_by: self.sort.column.key().into(),
            sort_desc: self.sort.descending,
            start: start as i64,
            limit: (self.in_sight.len() + 2 * OVERSCAN) as i64,
            text_search: self.filter(cx).into(),
            last_pid_order,
            keep_alive: false,
        };
        let route = self.connection.read(cx).route();
        let answer = call(&self.context.client, move |client| client.rpc().route(&route).remote_process_list(&data));
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                if this.question != question {
                    return None;
                }
                cx.notify();
                match answer {
                    Ok(list) => {
                        let list = list.unwrap_or_default();
                        let has_cpu = list.has_cpu;
                        // After a long pause the server starts over; the old
                        // list is better than one without CPU use.
                        if has_cpu || !this.list.as_ref().is_some_and(|list| list.has_cpu) {
                            (this.list, this.start, this.error) = (Some(list), start, None);
                            this.watch_for_stall(cx);
                        }
                        Some(has_cpu)
                    }
                    Err(error) => {
                        this.error = Some(error.to_string().into());
                        None
                    }
                }
            })
            .ok()
            .flatten()
        })
    }

    fn watch_for_stall(&mut self, cx: &mut Context<Self>) {
        self.stalled = false;
        self._stall = (!self.paused).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(STALLED_AFTER).await;
                let _ = this.update(cx, |this, cx| {
                    this.stalled = true;
                    cx.notify();
                });
            })
        });
    }

    fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        if self.paused != paused {
            self.paused = paused;
            self.run(cx);
            cx.notify();
        }
    }

    fn set_sort(&mut self, column: Column, cx: &mut Context<Self>) {
        self.sort = self.sort.by(column);
        self.refresh(cx);
        cx.notify();
    }

    /// Fetches what was scrolled into sight, unless it is there.
    fn on_rows(&mut self, in_sight: Range<usize>, cx: &mut Context<Self>) {
        if self.in_sight == in_sight || in_sight.is_empty() {
            return;
        }
        self.in_sight = in_sight;
        let Some(list) = &self.list else { return };
        let needed = self.in_sight.start.saturating_sub(MARGIN)
            ..(self.in_sight.end + MARGIN).min(usize::try_from(list.filtered_count).unwrap_or_default());
        let known = self.start..self.start + list.processes.len();
        if needed.start < known.start || needed.end > known.end {
            self.fetch_once(self.paused, cx);
        }
    }

    fn filter(&self, cx: &App) -> SharedString {
        self.search.as_ref().map(|(input, _)| input.read(cx).value()).unwrap_or_default()
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter processes…"));
            let events = cx.subscribe(&input, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    this.refresh(cx);
                }
            });
            self.search = Some((input, events));
            cx.notify();
        }
        if let Some((input, _)) = &self.search {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let had_filter = !self.filter(cx).is_empty();
        let was_open = self.search.take().is_some();
        if was_open {
            window.focus(&self.focus, cx);
            cx.notify();
        }
        if had_filter {
            self.refresh(cx);
        }
        was_open
    }

    fn send_signal(&self, pid: i64, signal: &'static str, done: String, cx: &mut Context<Self>) {
        let route = self.connection.read(cx).route();
        let data = CommandRemoteProcessSignalData { pid, signal: signal.into() };
        let sent = call(&self.context.client, move |client| client.rpc().route(&route).remote_process_signal(&data));
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |this, cx| {
                this.notice.update(cx, |notice, cx| match sent {
                    Ok(()) => notice.success(format!("Process #{pid} {done}"), cx),
                    Err(error) => notice.failure(format!("Error: {error}"), cx),
                });
            });
        })
        .detach();
    }

    fn interval_menu(&self, cx: &Context<Self>) -> Menu {
        let intervals = INTERVALS.into_iter().fold(Menu::new(), |menu, (label, interval)| {
            let this = cx.weak_entity();
            menu.checked(label, interval == self.interval, move |_, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.interval = interval;
                    if !this.paused {
                        this.run(cx);
                    }
                });
            })
        });
        Menu::new().submenu("Refresh Interval", intervals)
    }

    /// The list stands still under the menu, or it would be about another row.
    fn show_menu(&mut self, pid: i64, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_paused(true, cx);
        self.selected = Some(pid);
        cx.notify();
        let mut menu = Menu::new()
            .item("Copy PID", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(pid.to_string())));
        if self.platform() != "windows" {
            let send = |signal: &'static str, done: String| {
                let this = cx.weak_entity();
                move |_: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| this.send_signal(pid, signal, done.clone(), cx));
                }
            };
            let signals = SIGNALS
                .into_iter()
                .fold(Menu::new(), |menu, signal| menu.item(signal, send(signal, format!("sent {signal}"))));
            menu = menu
                .separator()
                .submenu("Signal", signals)
                .separator()
                .item("Kill Process", send("SIGTERM", "Killed".into()));
        }
        menu.section(self.interval_menu(cx)).show(at, window, cx);
    }

    fn platform(&self) -> &str {
        self.list.as_ref().map_or("", |list| &list.platform)
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let (state, color) = match (&self.error, self.stalled) {
            _ if self.paused => ("Paused", colors.warning),
            (Some(_), _) => ("Error", colors.error),
            (None, true) => ("Stalled", colors.warning),
            (None, false) => ("Updating", colors.success),
        };
        let action = if self.paused { "Click to resume" } else { "Click to pause" };
        let bar = || div().w(px(3.5)).h(px(10.0)).rounded(px(1.0)).bg(color);
        div()
            .id("updating")
            .role(Role::Button)
            .aria_label(format!("{state}. {action}"))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_4()
            .cursor_pointer()
            .hover(|style| style.opacity(0.8))
            .map(|status| {
                if self.paused {
                    status.gap(px(3.0)).child(bar()).child(bar())
                } else {
                    status.child(div().size(px(9.0)).rounded_full().bg(color))
                }
            })
            .tooltip(tooltip(format!("{state} · {action}")))
            .ignore_first_click()
            .on_click(cx.listener(|this, _, _, cx| this.set_paused(!this.paused, cx)))
    }

    fn render_summary(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let wide = self.wide;
        // A name and a value: beside each other, or below when there is no room.
        let part = |id: &'static str, label: String, value: String| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .when(wide, |part| part.items_center().gap_1p5())
                .when(!wide, |part| part.flex_col())
                .child(label)
                .child(div().font_family(mono.clone()).text_size(px(11.0)).child(value))
        };
        let line = || div().w(px(1.0)).h(px(14.0)).flex_none().bg(colors.border);
        let mut parts: Vec<AnyElement> = Vec::new();
        if let Some(ProcessListResponse { summary, .. }) = &self.list {
            // Windows has no load, and leaves it out.
            if summary.load1 + summary.load5 + summary.load15 > 0.0 {
                let load = format::load([summary.load1, summary.load5, summary.load15]);
                parts.push(part("load", "Load".into(), load).into_any_element());
            }
            if summary.mem_total > 0 {
                let [used, total] = [summary.mem_used, summary.mem_total].map(|bytes| format::memory(bytes as f64));
                parts.push(part("memory", "Mem".into(), format!("{used} / {total}")).into_any_element());
            }
            let cores = summary.num_cpu;
            if cores > 0 {
                let percent = format!("{:>5.1}%", summary.cpu_sum / cores as f64);
                let unit = if cores == 1 { "core" } else { "cores" };
                let hint = format!("100% per core · {cores} {unit} = {}% max", cores * 100);
                parts.push(part("cpu", format!("CPU×{cores}"), percent).tooltip(tooltip(hint)).into_any_element());
            }
        }
        let count = match (&self.list, &self.error) {
            (Some(list), _) if list.filtered_count < list.total_count => {
                format!("{}/{}", list.filtered_count, list.total_count)
            }
            (Some(list), _) => list.total_count.to_string(),
            (None, Some(_)) => "Err".into(),
            (None, None) => "…".into(),
        };
        let is_searching = self.search.is_some();
        let mut bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .when(!wide, |bar| bar.gap_3())
            .px_2()
            .py_1()
            .overflow_hidden()
            .border_b_1()
            .border_color(colors.border)
            .text_xs()
            .whitespace_nowrap()
            .text_color(colors.secondary_text)
            .child(self.render_status(cx));
        for (at, part) in parts.into_iter().enumerate() {
            bar = bar.when(wide && at > 0, |bar| bar.child(line())).child(part);
        }
        bar.child(div().flex_1())
            .child(
                part("count", "Procs".into(), count.clone())
                    .role(Role::Status)
                    .aria_label(format!("Procs {count}"))
                    .test_support(),
            )
            .child(
                Button::new("search")
                    .ghost()
                    .xsmall()
                    .icon(icon("magnifying-glass"))
                    .selected(is_searching)
                    .tooltip(SEARCH)
                    .accessibility_label("Search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !this.close_search(window, cx) {
                            this.open_search(window, cx);
                        }
                    })),
            )
    }

    fn render_search(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (input, _) = self.search.as_ref()?;
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_1()
            .border_b_1()
            .border_color(Colors::get(cx).border)
            // Before the text field, which only gives up its selection.
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_search(window, cx);
            }))
            .child(Input::new(input).xsmall().appearance(false).aria_label("Filter processes"))
            .child(
                Button::new("close-search")
                    .ghost()
                    .xsmall()
                    .icon(icon("xmark"))
                    .accessibility_label("Close search")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_search(window, cx);
                    })),
            );
        Some(bar)
    }

    fn render_header(&self, columns: &[Column], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let cells = columns.iter().map(|&column| {
            let direction = match self.sort {
                Sort { column: by, descending } if by == column => {
                    if descending {
                        "↓"
                    } else {
                        "↑"
                    }
                }
                _ => "",
            };
            column
                .cell()
                .id(column.key())
                .role(Role::ColumnHeader)
                .aria_label(format!("{} {direction}", column.label()).trim_end().to_string())
                .test_support()
                .gap_1()
                .h_full()
                .cursor_pointer()
                .hover(|style| style.bg(colors.hover).text_color(colors.text))
                .child(div().truncate().child(column.label()))
                .when(!direction.is_empty(), |cell| cell.child(div().text_size(px(10.0)).child(direction)))
                .when(column == Column::Threads, |cell| cell.tooltip(tooltip("Num Threads")))
                .ignore_first_click()
                .on_click(cx.listener(move |this, _, _, cx| this.set_sort(column, cx)))
        });
        div()
            .flex()
            .flex_none()
            .h(ROW)
            .border_b_1()
            .border_color(colors.border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.secondary_text)
            .children(cells.collect::<Vec<_>>())
    }

    fn render_row(&self, at: usize, columns: &[Column], cx: &mut Context<Self>) -> AnyElement {
        let list = self.list.as_ref();
        let known = at.checked_sub(self.start).and_then(|at| list?.processes.get(at));
        // Scrolled there faster than the answer comes.
        let Some(process) = known else { return div().h(ROW).into_any_element() };
        let colors = Colors::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let has_cpu = list.is_some_and(|list| list.has_cpu);
        let pid = process.pid;
        let is_selected = self.selected == Some(pid);
        let cells = columns.iter().map(|&column| {
            let cell = column.cell().child(div().truncate().child(text_of(process, column, has_cpu)));
            let is_quiet = !matches!(column, Column::Command | Column::Cpu | Column::Memory);
            cell.when(column.is_number(), |cell| cell.font_family(mono.clone()).text_size(px(11.0)))
                .when(is_quiet, |cell| cell.text_color(colors.secondary_text))
                .when(process.gone && column == Column::Command, |cell| cell.italic().text_color(colors.grey_text))
        });
        div()
            .id(("process", pid as usize))
            .role(Role::Row)
            .aria_label(format!("{pid} {}", process.command))
            .aria_selected(is_selected)
            .test_support()
            .flex()
            .w_full()
            .h(ROW)
            .text_xs()
            .cursor_pointer()
            .when(is_selected, |row| row.bg(colors.highlight))
            .when(!is_selected, |row| row.hover(|style| style.bg(colors.hover)))
            .children(cells.collect::<Vec<_>>())
            .ignore_first_click()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = if this.selected == Some(pid) { None } else { Some(pid) };
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.show_menu(pid, event.position, window, cx);
                }),
            )
            .into_any_element()
    }

    fn render_table(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let columns = Column::on(self.platform());
        let narrowest = columns.iter().fold(px(0.0), |sum, column| sum + column.width());
        let count = self.list.as_ref().map_or(0, |list| usize::try_from(list.filtered_count).unwrap_or_default());
        let header = self.render_header(&columns, cx);
        let rows = cx.processor(move |this: &mut Self, range: Range<usize>, _, cx| {
            this.on_rows(range.clone(), cx);
            range.map(|at| this.render_row(at, &columns, cx)).collect::<Vec<_>>()
        });
        // Restricted, or the wheel would move the columns sideways while it scrolls the rows.
        div()
            .id("table")
            .role(Role::Table)
            .aria_label("Processes")
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .w_full()
                    .min_w(narrowest)
                    .child(header)
                    .child(uniform_list("rows", count, rows).track_scroll(&self.scroll).flex_1()),
            )
    }
}

fn text_of(process: &ProcessInfo, column: Column, has_cpu: bool) -> SharedString {
    match column {
        Column::Pid => process.pid.to_string().into(),
        Column::Command if process.gone => "(gone)".into(),
        _ if process.gone => SharedString::default(),
        Column::Command => process.command.clone().into(),
        Column::Status => process.status.clone().into(),
        Column::User => process.user.clone().into(),
        Column::Threads => format::threads(process.num_threads).into(),
        Column::Cpu if has_cpu => format::cpu(process.cpu).into(),
        Column::Cpu => SharedString::default(),
        Column::Memory => format::memory(process.mem as f64).into(),
    }
}

impl Render for ProcessView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let is_connected = self.connection.read(cx).is_connected();
        let this = cx.weak_entity();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if key.key == "space" && !key.modifiers.modified() && this.search.is_none() {
                    cx.stop_propagation();
                    this.set_paused(!this.paused, cx);
                }
            }))
            .on_prepaint(move |bounds, window, cx| {
                let wide = bounds.size.width >= WIDE;
                if this.read_with(cx, |this, _| this.wide != wide).unwrap_or_default() {
                    // What is being drawn cannot be drawn again before the next frame.
                    let this = this.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.wide = wide;
                            cx.notify();
                        });
                    });
                }
            })
            .child(self.render_summary(cx))
            .children(self.render_search(cx))
            .children(
                self.error
                    .clone()
                    .map(|error| div().flex_none().px_3().py_2().text_xs().text_color(colors.error).child(error)),
            )
            .when(is_connected, |view| view.child(self.render_table(cx)))
            .when(!is_connected, |view| {
                view.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(colors.secondary_text)
                        .child("Waiting for connection…"),
                )
            })
            .child(self.notice.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{Column, ProcessInfo, Sort, text_of};

    #[test]
    fn a_column_turns_around_and_a_new_one_begins_its_own_way() {
        let sort = Sort { column: Column::Cpu, descending: true };
        assert_eq!(sort.by(Column::Cpu), Sort { column: Column::Cpu, descending: false });
        assert_eq!(sort.by(Column::Memory), Sort { column: Column::Memory, descending: true });
        assert_eq!(sort.by(Column::Pid), Sort { column: Column::Pid, descending: false });
    }

    #[test]
    fn columns_depend_on_the_system() {
        assert_eq!(Column::on("linux"), Column::ALL);
        assert!(!Column::on("darwin").contains(&Column::Status));
        assert_eq!(Column::on("windows"), [Column::Pid, Column::Command, Column::Cpu, Column::Memory]);
    }

    #[test]
    fn a_process_that_ended_has_only_its_number() {
        let process = ProcessInfo { pid: 7, command: "sh".into(), gone: true, ..Default::default() };
        let texts = [Column::Pid, Column::Command, Column::Memory].map(|column| text_of(&process, column, true));
        assert_eq!(texts, ["7", "(gone)", ""]);
    }
}
