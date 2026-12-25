//! The two dialogs about reports: one after a crash, which asks whether it may
//! be sent, and one for a problem that only the user can see.

use blackbox::issue::duration;
use blackbox::report::{Delivery, Kind, Report};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Meta;

use crate::package::NAME;
use crate::state::AppState;
use crate::theme::Colors;

const WIDTH: Pixels = px(520.0);
const WHAT_IT_HAS: &str = "A report has the functions that ran, memory and processor use, the system, and which kinds \
                           of commands came before. Your log, files and what is in your terminals stay on this computer.";

/// What happened, in a sentence.
pub fn headline(report: &Report) -> String {
    let subject = report.program.part.as_deref().unwrap_or(NAME);
    match report.kind {
        Kind::Crash => format!("{subject} quit unexpectedly"),
        Kind::Panic => format!("A part of {subject} failed"),
        Kind::Hang => {
            format!("{subject} did not answer for {}", duration(report.cause.seconds.unwrap_or_default()))
        }
        Kind::Busy => format!("{subject} kept a processor busy"),
        Kind::Memory => format!("{subject} took too much memory"),
        Kind::Killed => format!("Something ended {subject}"),
        Kind::Error => format!("{subject} noticed an error"),
        Kind::Asked => "Your report".into(),
    }
}

enum Stage {
    Asking,
    Sending,
    Sent(String),
    Failed(SharedString),
}

struct Offer {
    report: Report,
    stage: Stage,
    is_always: bool,
}

pub fn open(report: Report, window: &mut Window, cx: &mut App) {
    let offer = cx.new(|_| Offer { report, stage: Stage::Asking, is_always: false });
    window.open_dialog(cx, move |dialog, _, _| dialog.w(WIDTH).child(offer.clone()));
}

impl Offer {
    fn send(&mut self, cx: &mut Context<Self>) {
        if self.is_always {
            let changes: Meta = [("debug:reports".to_string(), "always".into())].into_iter().collect();
            AppState::backend(cx, |backend| {
                backend.run("allow reports", move |client| client.rpc().set_config(&changes));
            });
        }
        self.stage = Stage::Sending;
        let sent = super::send(&self.report.id, cx);
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            this.update(cx, |this, cx| {
                this.stage = match sent {
                    Ok(url) => Stage::Sent(url),
                    Err(error) => Stage::Failed(format!("{error:#}").into()),
                };
                super::changed(cx);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    fn dismiss(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Err(error)) =
            blackbox::inbox().map(|inbox| inbox.set_delivery(&self.report.id, Delivery::Dismissed))
        {
            tracing::warn!(error = format!("{error:#}"), "a report is not dismissed");
        }
        super::changed(cx);
        window.close_dialog(cx);
    }
}

impl Render for Offer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let id = self.report.id.clone();
        let see = Button::new("see-report").small().label("See Report").on_click(move |_, window, cx| {
            window.close_dialog(cx);
            super::show(&id, cx);
        });
        let text = |text: &str| div().text_sm().text_color(colors.secondary_text).child(text.to_owned());
        let is_sending = matches!(self.stage, Stage::Sending);
        let body = match &self.stage {
            Stage::Asking | Stage::Sending => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text(&format!(
                    "Send a report, so that it can be fixed? It becomes an issue in {} on GitHub, for everybody who can \
                     see that repository. {WHAT_IT_HAS}",
                    AppState::config(cx).settings.debug_reportrepo
                )))
                .child(
                    Checkbox::new("always-report")
                        .label("Send the next ones without a question")
                        .small()
                        .checked(self.is_always)
                        .on_click(cx.listener(|this, is_on: &bool, _, cx| {
                            this.is_always = *is_on;
                            cx.notify();
                        })),
                ),
            Stage::Sent(_) => div().child(text("The report was sent. Thank you.")),
            Stage::Failed(why) => {
                div().flex().flex_col().gap_2().child(text("The report could not be sent.")).child(text(why))
            }
        };
        let buttons = div().flex().justify_end().gap_2().pt_2();
        let buttons = match &self.stage {
            Stage::Asking | Stage::Sending => buttons
                .child(see)
                .child(
                    Button::new("dismiss-report")
                        .small()
                        .label("Don't Send")
                        .disabled(is_sending)
                        .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
                )
                .child(
                    Button::new("send-report")
                        .small()
                        .primary()
                        .label(if is_sending { "Sending…" } else { "Send Report" })
                        .disabled(is_sending)
                        .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                ),
            Stage::Sent(url) => {
                let url = url.clone();
                buttons.child(Button::new("open-issue").small().primary().label("Open Issue").on_click(
                    move |_, window, cx| {
                        cx.open_url(&url);
                        window.close_dialog(cx);
                    },
                ))
            }
            Stage::Failed(_) => {
                let page = super::page(&self.report, cx);
                buttons.child(see).children(page.map(|page| {
                    Button::new("open-in-browser").small().primary().label("Send in Browser").on_click(
                        move |_, window, cx| {
                            cx.open_url(&page);
                            window.close_dialog(cx);
                        },
                    )
                }))
            }
        };
        div()
            .id("report-offer")
            .role(Role::Dialog)
            .aria_label(headline(&self.report))
            .test_support()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(headline(&self.report)))
            .child(div().text_sm().child(self.report.title()))
            .child(body)
            .child(buttons)
    }
}

/// "Report a Problem": the user's words with everything that is known now.
struct Problem {
    words: Entity<TextareaState>,
    is_making: bool,
    failure: Option<SharedString>,
    _events: Subscription,
}

pub fn describe_problem(window: &mut Window, cx: &mut App) {
    let problem = cx.new(|cx| Problem::new(window, cx));
    window.open_dialog(cx, move |dialog, _, _| dialog.w(WIDTH).child(problem.clone()));
}

impl Problem {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let words = cx.new(|cx| {
            TextareaState::new(window, cx).rows(4).placeholder("What do you see, and what did you do before?")
        });
        words.update(cx, |words, cx| words.focus(window, cx));
        // The report opens by itself when it is there.
        let events = super::follow_in(window, cx, |this: &mut Self, window, cx| {
            if this.is_making {
                window.close_dialog(cx);
            }
        });
        Self { words, is_making: false, failure: None, _events: events }
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        let text = self.words.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        (self.is_making, self.failure) = (true, None);
        // Not on the main thread, so that its stack shows what it does
        // otherwise.
        let is_asked = blocking::unblock(move || blackbox::report_now(&text));
        cx.spawn(async move |this, cx| {
            if !is_asked.await {
                let _ = this.update(cx, |this, cx| {
                    this.is_making = false;
                    this.failure = Some("There is no recorder in this run, or it is busy. The log says more.".into());
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }
}

impl Render for Problem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let label = if self.is_making { "Looking at What Wave Does…" } else { "Make Report" };
        let make = Button::new("make-report")
            .small()
            .primary()
            .label(label)
            .disabled(self.is_making)
            .on_click(cx.listener(|this, _, _, cx| this.make(cx)));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Report a Problem"))
            .child(Textarea::new(&self.words).disabled(self.is_making).aria_label("What happened"))
            .child(div().text_sm().text_color(colors.secondary_text).child(format!(
                "Best while you can see it: the report has what {NAME} does at this moment. You see all of it before \
                 anything is sent."
            )))
            .children(self.failure.clone().map(|failure| div().text_sm().text_color(colors.error).child(failure)))
            .child(div().flex().justify_end().child(make))
    }
}
