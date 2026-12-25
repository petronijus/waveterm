//! The `waveai` block of older versions of Wave, which now only leads to the
//! panel.

use gpui_kit::component::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::aipanel::FocusAi;
use crate::icons::icon;
use crate::pane::{Pane, PaneContext, PaneEvent, PaneView};
use crate::theme::Colors;

struct AiView {
    focus: FocusHandle,
}

pub fn open(_: PaneContext, _: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| AiView { focus: cx.focus_handle() })))
}

impl EventEmitter<PaneEvent> for AiView {}

impl Focusable for AiView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for AiView {
    fn title(&self, _: &App) -> SharedString {
        "Wave AI".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "sparkles".into()
    }
}

impl Render for AiView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        div()
            .size_full()
            .p_6()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_center()
            .child(icon("sparkles").size_8().text_color(colors.accent))
            .child(div().text_lg().font_semibold().child("This legacy Wave AI block is no longer supported"))
            .child(div().max_w(px(480.0)).text_sm().text_color(colors.secondary_text).child(
                "This older AI widget has been retired. Please use the modern Wave AI panel for AI chats, terminal \
                 context, tools, and uploads going forward.",
            ))
            .child(
                Button::new("open-ai-panel")
                    .primary()
                    .label("Open Wave AI panel")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(FocusAi), cx)),
            )
    }
}
