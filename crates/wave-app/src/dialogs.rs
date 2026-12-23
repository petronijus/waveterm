//! Dialogs over a window: questions, messages and "About". While one is open
//! the window hides its web pages, which would lie above it ([`crate::window`]
//! sees that by itself, for every dialog of GPUI Kit).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::package::NAME as APP_NAME;
use crate::state::AppState;
use crate::theme::Colors;
use crate::updater::Updater;
use crate::{changelog, package};

const LINKS: [(&str, &str, &str); 4] = [
    ("code-branch", "Github", "https://github.com/wavetermdev/waveterm?ref=about"),
    ("globe", "Website", "https://www.waveterm.dev/?ref=about"),
    ("book-open", "Open Source", "https://github.com/wavetermdev/waveterm/blob/main/ACKNOWLEDGEMENTS.md"),
    ("heart", "Sponsor", "https://github.com/sponsors/wavetermdev"),
];

const TRANSLATION_HELP: &str =
    "https://docs.waveterm.dev/faq#why-does-wave-warn-me-about-arm64-translation-when-it-launches";

pub struct Question {
    pub title: SharedString,
    pub text: SharedString,
    /// The button that goes on; the other one is "Cancel".
    pub yes: SharedString,
}

/// Runs `then` when the answer is yes.
pub fn ask(question: Question, window: &mut Window, cx: &mut App, then: impl FnOnce(&mut Window, &mut App) + 'static) {
    let then = Rc::new(Cell::new(Some(then)));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let then = Rc::clone(&then);
        dialog
            .confirm()
            .title(question.title.clone())
            .description(question.text.clone())
            .ok_text(question.yes.clone())
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("Cancel")
            .on_ok(move |_, window, cx| {
                if let Some(then) = then.take() {
                    then(window, cx);
                }
                true
            })
    });
}

/// The build for another processor is slower than the right one.
pub fn warn_of_translation(window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |dialog, _, _| {
        dialog
            .confirm()
            .title("A performance issue was detected")
            .description(format!(
                "{APP_NAME} is running in ARM64 translation mode, which may impact performance. \
                 The native ARM64 version performs best on this computer."
            ))
            .ok_text("Learn More")
            .cancel_text("Dismiss")
            .on_ok(|_, _, cx| {
                cx.open_url(TRANSLATION_HELP);
                true
            })
    });
}

pub fn about(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, _, cx| {
        let colors = Colors::get(cx);
        let config = AppState::config(cx);
        let updater = Updater::entity(cx);
        let channel = updater.read(cx).named_channel();
        let line = |text: String| div().text_center().text_color(colors.secondary_text).child(text);
        let link = |(name, label, url): (&'static str, &'static str, &'static str)| {
            Button::new(label).small().icon(icon(name)).label(label).on_click(move |_, _, cx| cx.open_url(url))
        };
        dialog.w(px(400.0)).child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_5()
                .pt_4()
                .text_sm()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .child(icon("wave-logo-solid").size_10().text_color(colors.accent))
                        .child(div().text_xl().child(APP_NAME))
                        .child(line("Open-Source AI-Integrated Terminal\nBuilt for Seamless Workflows".into())),
                )
                .child(line(format!(
                    "Client Version {} (wavesrv {}, {})\nUpdate Channel: {channel}",
                    package::VERSION,
                    config.version,
                    config.build_time,
                )))
                .child(div().flex().flex_wrap().justify_center().gap_2().children(LINKS.map(link)).child(
                    Button::new("changelog").small().icon(icon("list")).label("What's New").on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                            changelog::open(window, cx);
                        },
                    ),
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.grey_text)
                        .child("\u{a9} 2026 Command Line Inc. and the fork's authors"),
                ),
        )
    });
}

/// A line of a popover's list that does something.
pub fn row(id: impl Into<ElementId>, name: &str, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let (colors, label) = (Colors::get(cx), label.into());
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(28.0))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(4.0))
        .hover(|style| style.bg(colors.hover))
        .cursor_pointer()
        .child(icon(name).size_3p5().text_color(colors.secondary_text))
        .child(div().flex_1().min_w_0().truncate().child(label))
}

/// A small button that shows only an icon.
pub fn icon_button(id: impl Into<ElementId>, name: &str, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(label.clone()).accessibility_label(label)
}
