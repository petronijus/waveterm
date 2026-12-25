//! What Wave costs, what held it up, and the reports of crashes and hangs.
//! Everything comes from the flight recorder, see [`crate::flight`].

mod numbers;
mod reports;

use std::rc::Rc;
use std::time::Duration;

use blackbox::report::Crumb;
use blackbox::vitals::Sample;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::tz::TimeZone;
use wave_backend::Meta;
use wave_backend::rpc::TimeSeriesData;

use self::reports::ReportsView;
use super::config::keep_width;
use super::shared::Seen;
use super::sysinfo::plot::{Drawn, Plot};
use super::sysinfo::series::{nearest, pieces};
use crate::flight::{self, Slow};
use crate::pane::{Pane, PaneContext, PaneEvent, PaneView};
use crate::theme::Colors;

/// As often as the guard looks.
const EVERY: Duration = Duration::from_secs(10);
const PAGES: [(&str, &str); 3] = [("performance", "Performance"), ("reports", "Reports"), ("trail", "Trail")];
const PAGE: &str = "debug:tab";
const REPORT: &str = "debug:report";
const CHART_HEIGHT: Pixels = px(170.0);
/// The width from which two graphs are beside each other.
const WIDE: Pixels = px(720.0);

struct DebugView {
    context: PaneContext,
    page: usize,
    samples: Vec<Sample>,
    points: Rc<Vec<TimeSeriesData>>,
    slow: Vec<Slow>,
    trail: Vec<Crumb>,
    /// The trail without it is what a report has.
    has_log: bool,
    reports: Entity<ReportsView>,
    seen: Seen,
    /// None while nobody sees the numbers.
    looking: Option<Task<()>>,
    pointer: Option<(usize, Point<Pixels>)>,
    width: Pixels,
    trail_scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| DebugView::new(context, window, cx))))
}

impl EventEmitter<PaneEvent> for DebugView {}

impl Focusable for DebugView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for DebugView {
    fn title(&self, _: &App) -> SharedString {
        "Debug".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "bug".into()
    }

    fn set_visible(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.seen.set_pane(visible);
        self.follow(cx);
    }
}

impl DebugView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let events = vec![
            cx.observe_window_visibility(window, |this, _, window, cx| {
                this.seen.update_window(window);
                this.follow(cx);
            }),
            cx.observe(&context.meta, |this, _, cx| this.follow_meta(cx)),
        ];
        let reports = cx.new(ReportsView::new);
        let mut this = Self {
            context,
            page: 0,
            samples: Vec::new(),
            points: Rc::default(),
            slow: Vec::new(),
            trail: Vec::new(),
            has_log: true,
            reports,
            seen: Seen::new(window),
            looking: None,
            pointer: None,
            width: px(0.0),
            trail_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _events: events,
        };
        this.follow_meta(cx);
        this.follow(cx);
        this
    }

    fn follow_meta(&mut self, cx: &mut Context<Self>) {
        let meta = self.context.meta.read(cx);
        let page = PAGES.iter().position(|(key, _)| *key == meta.text(PAGE)).unwrap_or_default();
        let report = meta.text(REPORT).to_owned();
        self.page = page;
        self.reports.update(cx, |reports, cx| reports.choose(&report, cx));
        cx.notify();
    }

    fn turn_to(&mut self, page: usize, cx: &mut Context<Self>) {
        let changes = Meta::from_iter([(PAGE.to_string(), PAGES[page].0.into())]);
        self.context.meta.update(cx, |meta, cx| meta.set(changes, cx));
        self.page = page;
        cx.notify();
    }

    /// Looks at the samples as often as there is a new one, while somebody sees
    /// them.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if !self.seen.get() {
            self.looking = None;
        } else if self.looking.is_none() {
            self.looking = Some(cx.spawn(async move |this, cx| {
                while this.update(cx, Self::look).is_ok() {
                    cx.background_executor().timer(EVERY).await;
                }
            }));
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        self.samples = blackbox::vitals();
        self.points = Rc::new(self.samples.iter().map(numbers::point).collect());
        self.slow = flight::slowest();
        self.trail = blackbox::trail();
        self.trail.retain(|crumb| self.has_log || !crumb.private);
        cx.notify();
    }

    fn render_performance(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        if self.samples.is_empty() {
            let text = if blackbox::guard().is_some() {
                "The first numbers come in a few seconds."
            } else {
                "Nothing is recorded in this run; the log says why."
            };
            return div().p_4().text_sm().text_color(colors.secondary_text).child(text).into_any_element();
        }
        let tiles = numbers::tiles(&self.samples).into_iter().map(|tile| {
            div()
                .id(tile.name)
                .role(Role::Figure)
                .aria_label(format!("{}: {}", tile.name, tile.value))
                .test_support()
                .flex_1()
                .min_w(px(150.0))
                .p_3()
                .rounded_md()
                .bg(colors.hover)
                .child(div().text_xs().text_color(colors.secondary_text).child(tile.name))
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .when(tile.is_bad, |value| value.text_color(colors.warning))
                        .child(tile.value),
                )
                .child(div().text_xs().text_color(colors.secondary_text).child(tile.detail))
        });
        let tiles = div().flex().flex_wrap().gap_2().children(tiles.collect::<Vec<_>>());
        let columns = if self.width >= WIDE { 2 } else { 1 };
        let charts: Vec<_> = (0..numbers::CHARTS.len()).map(|at| self.render_chart(at, cx)).collect();
        let charts = div().grid().grid_cols(columns).gap_2().children(charts);
        div()
            .id("performance")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(tiles)
            .child(charts)
            .child(self.render_slow(cx))
            .into_any_element()
    }

    fn render_chart(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let (title, keys) = numbers::CHARTS[at];
        let colors = Colors::get(cx);
        let Some(span) = numbers::span(&self.points) else { return div().into_any_element() };
        let lines: Vec<_> = keys
            .iter()
            .map(|key| Drawn {
                key: (*key).to_owned(),
                series: numbers::describe(key, &colors),
                pieces: pieces(self.points.iter(), key, numbers::LONGEST_STEP),
            })
            .filter(|line| !line.pieces.is_empty())
            .collect();
        let legend: Vec<_> = lines
            .iter()
            .filter(|_| keys.len() > 1)
            .map(|line| {
                let dot = div().size(px(7.0)).rounded_full().bg(line.series.color);
                div().flex().items_center().gap_1().child(dot).child(line.series.name.clone())
            })
            .collect();
        let is_empty = lines.is_empty();
        let points = Rc::clone(&self.points);
        let plot = Plot {
            title: SharedString::default(),
            highest: numbers::highest(&self.points, keys),
            lines,
            span,
            pointer: self.pointer.filter(|(chart, _)| *chart == at).map(|(_, place)| place),
            nearest: Rc::new(move |ts| {
                keys.iter()
                    .filter_map(|key| nearest(points.iter(), key, ts))
                    .min_by_key(|at| (at.ts - ts).abs())
                    .cloned()
            }),
        };
        div()
            .id(("chart", at))
            .role(Role::Figure)
            .aria_label(title)
            .test_support()
            .flex()
            .flex_col()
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_3()
                    .text_xs()
                    .text_color(colors.secondary_text)
                    .child(div().text_color(colors.text).child(title))
                    .children(legend),
            )
            .when(is_empty, |chart| {
                chart.child(div().text_xs().text_color(colors.grey_text).child("Nothing was measured yet."))
            })
            .child(
                canvas(|_, _, _| {}, move |bounds, (), window, cx| plot.paint(bounds, window, cx))
                    .w_full()
                    .h(CHART_HEIGHT),
            )
            .into_any_element()
    }

    fn render_slow(&self, cx: &App) -> impl IntoElement {
        let colors = Colors::get(cx);
        let cell = |text: String| div().w(px(80.0)).flex_shrink_0().text_right().child(text);
        let ms = |time: Duration| format!("{} ms", time.as_millis());
        let rows = self.slow.iter().take(20).map(|slow| {
            div()
                .flex()
                .gap_2()
                .py_0p5()
                .border_t_1()
                .border_color(colors.border)
                .child(div().flex_1().min_w_0().truncate().child(slow.what.clone()))
                .child(cell(format!("{}×", slow.count)))
                .child(cell(ms(slow.longest)))
                .child(cell(ms(slow.total)))
        });
        let head = div()
            .flex()
            .gap_2()
            .text_color(colors.secondary_text)
            .child(div().flex_1().child("What held Wave up for 100 ms or more"))
            .child(cell("times".into()))
            .child(cell("longest".into()))
            .child(cell("in all".into()));
        div()
            .id("stalls")
            .role(Role::Table)
            .aria_label("Stalls")
            .test_support()
            .text_xs()
            .child(head)
            .children(rows.collect::<Vec<_>>())
            .when(self.slow.is_empty(), |table| {
                table.child(div().py_1().text_color(colors.grey_text).child("Nothing in this run."))
            })
    }

    fn render_trail(&self, cx: &Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let rows = move |range: std::ops::Range<usize>, _: &mut Window, cx: &mut App| {
            let Some(this) = this.upgrade() else { return Vec::new() };
            let trail = &this.read(cx).trail;
            // The last one is what somebody looks for.
            let crumbs = range.filter_map(|at| trail.iter().rev().nth(at));
            crumbs
                .map(|crumb| {
                    let time = crumb.at.to_zoned_datetime(TimeZone::system()).strftime("%H:%M:%S%.3f").to_string();
                    div()
                        .w_full()
                        .h(px(20.0))
                        .px_3()
                        .flex()
                        .gap_3()
                        .text_xs()
                        .when(crumb.private, |row| row.text_color(colors.grey_text))
                        .child(div().w(px(78.0)).flex_shrink_0().text_color(colors.secondary_text).child(time))
                        .child(div().flex_1().min_w_0().truncate().child(crumb.text.clone()))
                })
                .collect()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .text_xs()
                    .text_color(colors.secondary_text)
                    .child(div().flex_1().min_w_0().child(
                        "The last things that happened. A report has the bright lines; the log stays on this computer.",
                    ))
                    .child(Checkbox::new("trail-log").small().label("Log").checked(self.has_log).on_click(
                        cx.listener(|this, is_on: &bool, _, cx| {
                            this.has_log = *is_on;
                            this.look(cx);
                        }),
                    )),
            )
            .child(uniform_list("trail", self.trail.len(), rows).track_scroll(&self.trail_scroll).flex_1())
            .into_any_element()
    }
}

impl Render for DebugView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let new = self.reports.read(cx).count_new();
        let tabs = PAGES.iter().map(|(key, name)| match *key {
            "reports" if new > 0 => Tab::new().label(format!("{name} ({new})")),
            _ => Tab::new().label(*name),
        });
        let bar = TabBar::new("debug-pages")
            .underline()
            .small()
            .px_3()
            .selected_index(self.page)
            .on_click(cx.listener(|this, page: &usize, _, cx| this.turn_to(*page, cx)))
            .children(tabs);
        let problem = Button::new("report-problem")
            .small()
            .label("Report a Problem…")
            .on_click(|_, window, cx| flight::describe_problem(window, cx));
        let content = match self.page {
            0 => self.render_performance(cx),
            1 => self.reports.clone().into_any_element(),
            _ => self.render_trail(cx),
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .on_prepaint(keep_width(|view: &mut Self| &mut view.width, cx))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .pr_3()
                    .child(div().flex_1().min_w_0().child(bar))
                    .child(problem),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
