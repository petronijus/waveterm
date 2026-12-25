//! The reports on this computer: a list, and beside it the chosen one exactly
//! as GitHub would get it.

use blackbox::issue::{Text, compose};
use blackbox::redact::Redactor;
use blackbox::report::{Delivery, Report};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::tz::TimeZone;

use crate::flight;
use crate::icons::icon;
use crate::markdown::{MarkdownOptions, MarkdownView};
use crate::theme::Colors;
use crate::views::shared::notice::Notice;

const LIST: Pixels = px(260.0);

struct Chosen {
    id: String,
    title: SharedString,
    preview: Entity<MarkdownView>,
}

pub struct ReportsView {
    reports: Vec<Report>,
    is_loaded: bool,
    /// The one to show as soon as the reports are read.
    wanted: String,
    chosen: Option<Chosen>,
    is_sending: bool,
    notice: Entity<Notice>,
    reading: Task<()>,
    _events: Subscription,
}

impl ReportsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let events = flight::follow(cx, Self::read);
        let mut this = Self {
            reports: Vec::new(),
            is_loaded: false,
            wanted: String::new(),
            chosen: None,
            is_sending: false,
            notice: cx.new(|_| Notice::default()),
            reading: Task::ready(()),
            _events: events,
        };
        this.read(cx);
        this
    }

    pub fn count_new(&self) -> usize {
        self.reports.iter().filter(|report| report.delivery == Delivery::New).count()
    }

    /// Shows this report; nothing when the name is empty or is the shown one.
    pub fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        if !id.is_empty() && self.wanted != id {
            self.wanted = id.to_owned();
            self.show(cx);
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let reports = blocking::unblock(|| blackbox::inbox().map(|inbox| inbox.all()).unwrap_or_default());
        self.reading = cx.spawn(async move |this, cx| {
            let reports = reports.await;
            let _ = this.update(cx, |this, cx| {
                this.reports = reports;
                this.is_loaded = true;
                this.show(cx);
            });
        });
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        let wanted = self.reports.iter().find(|report| report.id == self.wanted).or(self.reports.first());
        let Some(report) = wanted else {
            self.chosen = None;
            return cx.notify();
        };
        self.wanted.clone_from(&report.id);
        let Text { title, body } = compose(report, &Redactor::new());
        match &mut self.chosen {
            Some(chosen) if chosen.id == report.id => {
                chosen.title = title.into();
                chosen.preview.update(cx, |preview, cx| preview.set_text(body.into(), cx));
            }
            _ => {
                let options = MarkdownOptions { scrolls: true, ..Default::default() };
                let preview = cx.new(|cx| MarkdownView::new(body.into(), options, cx));
                self.chosen = Some(Chosen { id: report.id.clone(), title: title.into(), preview });
            }
        }
        cx.notify();
    }

    fn send(&mut self, id: &str, cx: &mut Context<Self>) {
        self.is_sending = true;
        let sent = flight::send(id, cx);
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            this.update(cx, |this, cx| {
                this.is_sending = false;
                this.notice.update(cx, |notice, cx| match sent {
                    Ok(url) => notice.success(format!("Sent: {url}"), cx),
                    Err(error) => notice.failure(format!("Not sent: {error:#}"), cx),
                });
                flight::changed(cx);
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn act(&mut self, act: impl FnOnce(&blackbox::inbox::Inbox) -> anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Some(Err(error)) = blackbox::inbox().map(|inbox| act(&inbox)) {
            self.notice.update(cx, |notice, cx| notice.failure(format!("{error:#}"), cx));
        }
        flight::changed(cx);
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let rows = self.reports.iter().map(|report| {
            let is_chosen = self.chosen.as_ref().is_some_and(|chosen| chosen.id == report.id);
            let time = report.at.to_zoned_datetime(TimeZone::system()).strftime("%d %b %H:%M").to_string();
            let state = match &report.delivery {
                Delivery::New => "not sent".into(),
                Delivery::Sent { issue, .. } => format!("issue {issue}"),
                Delivery::Dismissed => "kept here".into(),
            };
            let often = if report.count > 1 { format!(" · {}×", report.count) } else { String::new() };
            let id = report.id.clone();
            div()
                .id(ElementId::Name(report.id.clone().into()))
                .role(Role::ListItem)
                .aria_label(report.title())
                .test_support()
                .px_3()
                .py_2()
                .cursor_pointer()
                .border_b_1()
                .border_color(colors.border)
                .when(is_chosen, |row| row.bg(colors.accent_background))
                .hover(|row| row.bg(colors.hover))
                .on_click(cx.listener(move |this, _, _, cx| this.choose(&id, cx)))
                .child(div().text_sm().truncate().child(report.title()))
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.secondary_text)
                        .child(format!("{} · {time}{often} · {state}", report.kind.name())),
                )
        });
        let rows: Vec<_> = rows.collect();
        div()
            .id("reports")
            .role(Role::List)
            .w(LIST)
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(colors.border)
            .children(rows)
    }

    fn render_buttons(&self, report: &Report, cx: &mut Context<Self>) -> impl IntoElement {
        let id = report.id.clone();
        let bar = div().flex().flex_wrap().gap_2();
        let bar = match &report.delivery {
            Delivery::Sent { url, .. } => {
                let url = url.clone();
                bar.child(
                    Button::new("open-issue").small().label("Open Issue").on_click(move |_, _, cx| cx.open_url(&url)),
                )
            }
            _ => bar,
        };
        let bar = bar.when(report.is_news(), |bar| {
            let label = if self.is_sending { "Sending…" } else { "Send to GitHub" };
            let id = id.clone();
            let report = report.clone();
            bar.child(
                Button::new("send-report")
                    .small()
                    .primary()
                    .label(label)
                    .disabled(self.is_sending)
                    .on_click(cx.listener(move |this, _, _, cx| this.send(&id, cx))),
            )
            .child(Button::new("send-in-browser").small().label("Send in Browser").on_click(
                move |_, _, cx| {
                    if let Some(page) = flight::page(&report, cx) {
                        cx.open_url(&page);
                    }
                },
            ))
        });
        let bar = bar.when(report.delivery == Delivery::New, |bar| {
            let id = id.clone();
            bar.child(Button::new("keep-report").small().label("Don't Send").on_click(
                cx.listener(move |this, _, _, cx| this.act(|inbox| inbox.set_delivery(&id, Delivery::Dismissed), cx)),
            ))
        });
        let folder = blackbox::inbox().map(|inbox| inbox.folder(&report.id));
        bar.children(folder.map(|folder| {
            Button::new("show-files").small().label("Show Files").on_click(move |_, _, cx| cx.reveal_path(&folder))
        }))
        .child(
            Button::new("delete-report")
                .small()
                .ghost()
                .icon(icon("trash"))
                .tooltip("Delete")
                .accessibility_label("Delete")
                .on_click(cx.listener(move |this, _, _, cx| this.act(|inbox| inbox.remove(&id), cx))),
        )
    }
}

impl Render for ReportsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let chosen = self.chosen.as_ref().and_then(|chosen| {
            let report = self.reports.iter().find(|report| report.id == chosen.id)?.clone();
            Some((report, chosen.title.clone(), chosen.preview.clone()))
        });
        let Some((report, title, preview)) = chosen else {
            let text = if self.is_loaded { "There are no reports: nothing went wrong so far." } else { "" };
            return div().p_4().text_sm().text_color(colors.secondary_text).child(text).into_any_element();
        };
        let detail = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(self.render_buttons(&report, cx))
                    .child(div().text_xs().text_color(colors.secondary_text).child(
                        "This is all that would be sent. The log and the memory of the program stay on this computer.",
                    )),
            )
            .child(div().flex_1().min_h_0().child(preview));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().flex().child(self.render_list(cx)).child(detail))
            .child(self.notice.clone())
            .into_any_element()
    }
}
