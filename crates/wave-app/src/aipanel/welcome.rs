//! What the panel says before there is a chat.

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::link::Link;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::chat::Chat;
use crate::icons::icon;
use crate::theme::Colors;

const MODES_HELP: &str = "https://docs.waveterm.dev/waveai-modes";
const MAIN_KEY: &str = if cfg!(target_os = "macos") { "⌘" } else { "Alt" };

impl Chat {
    pub fn render_no_modes(cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        div()
            .size_full()
            .p_6()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_4()
            .text_center()
            .child(icon("sparkles").size_10().text_color(colors.accent))
            .child(div().text_lg().font_bold().child("Wave AI"))
            .child(div().max_w(px(380.0)).text_sm().text_color(colors.secondary_text).child(
                "Wave AI works with your own API key. Configure a mode for OpenAI, Anthropic, Google Gemini, \
                 OpenRouter, or a local model (Ollama, etc.) to get started.",
            ))
            .child(
                Button::new("ai-configure")
                    .primary()
                    .label("Configure AI Modes")
                    .on_click(cx.listener(|_, _, _, cx| Self::open_configuration(cx))),
            )
            .child(Link::new("ai-modes-help").href(MODES_HELP).text_sm().child("Wave AI modes documentation"))
    }

    pub fn render_builder_welcome(cx: &App) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let about = "The WaveApp builder helps create wave widgets that integrate seamlessly into Wave Terminal.";
        div()
            .px_6()
            .py_8()
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .child(icon("sparkles").size_10().text_color(colors.accent))
            .child(div().text_lg().font_bold().child("WaveApp Builder"))
            .child(div().max_w(px(448.0)).text_sm().text_color(colors.secondary_text).child(about))
    }

    pub fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let (secondary, accent) = (colors.secondary_text, colors.accent);
        let key = |key: &'static str| {
            div().px_1p5().rounded(px(4.0)).bg(colors.hover).border_1().border_color(colors.border).text_xs().child(key)
        };
        let keys = |keys: &[&'static str], what: &'static str| {
            div().flex().flex_wrap().items_center().gap_1().children(keys.iter().map(|name| key(name))).child(what)
        };
        let hint = |name: &str, content: Div| {
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(div().flex_none().pt_0p5().child(icon(name).size_4().text_color(accent)))
                .child(content.flex_1().min_w_0())
        };
        let focus: &[&str] = if cfg!(target_os = "windows") { &["Alt", "0"] } else { &["Ctrl", "Shift", "0"] };
        let context = div()
            .child(div().font_semibold().child("Widget Context"))
            .child(div().text_color(secondary).child("When ON, I can read your terminal and analyze widgets."))
            .child(div().text_color(secondary).child("When OFF, I'm sandboxed with no system access."));
        let shortcuts = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(keys(&[MAIN_KEY, "K"], "to start a new chat"))
            .child(keys(&[MAIN_KEY, "Shift", "A"], "to toggle panel"))
            .child(keys(focus, "to focus"));
        let card = div()
            .w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(8.0))
            .border_1()
            .border_color(accent.opacity(0.3))
            .bg(accent.opacity(0.08))
            .text_sm()
            .child(div().font_semibold().text_color(accent).child("Getting Started:"))
            .child(hint("plug", context))
            .child(hint("file-import", div().child("Drag & drop files or images for analysis")))
            .child(hint("keyboard", shortcuts));
        div().id("ai-welcome").size_full().overflow_y_scroll().p_2().child(self.render_modes(false, cx)).child(
            div()
                .max_w(px(480.0))
                .mx_auto()
                .px_2()
                .pt_4()
                .pb_4()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(icon("sparkles").size_10().text_color(accent))
                .child(div().text_lg().font_bold().child("Welcome to Wave AI"))
                .child(div().text_sm().text_center().text_color(secondary).child(
                    "Wave AI is your terminal assistant with context. I can read your terminal output, analyze \
                         widgets, access files, and help you solve problems faster.",
                ))
                .child(card)
                .child(
                    div()
                        .text_xs()
                        .text_center()
                        .text_color(colors.grey_text)
                        .child("Wave AI uses your own API key. Usage is billed by your configured provider."),
                ),
        )
    }
}
