//! One line at the bottom of a pane: how the last action went. Good news goes
//! away by itself, an error stays until it is closed.

use std::time::Duration;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::tooltip;
use crate::icons::icon;
use crate::theme::Colors;

const SHOWN_FOR: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Notice {
    current: Option<(SharedString, bool)>,
    _expiry: Option<Task<()>>,
}

impl Notice {
    pub fn success(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.current = Some((text.into(), false));
        self._expiry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN_FOR).await;
            let _ = this.update(cx, Self::clear);
        }));
        cx.notify();
    }

    pub fn failure(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.current = Some((text.into(), true));
        self._expiry = None;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.current = None;
        cx.notify();
    }
}

impl Render for Notice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some((text, is_error)) = self.current.clone() else { return div().into_any_element() };
        let colors = Colors::get(cx);
        // Git says a lot; the rest is in the tooltip.
        let line = SharedString::from(text.split_whitespace().collect::<Vec<_>>().join(" "));
        div()
            .id("notice")
            .role(Role::Status)
            .aria_label(line.clone())
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(24.0))
            .border_t_1()
            .border_color(colors.border)
            .text_xs()
            .text_color(if is_error { colors.error } else { colors.secondary_text })
            .child(div().id("notice-text").flex_1().min_w_0().truncate().child(line).tooltip(tooltip(text)))
            .when(is_error, |bar| {
                bar.child(
                    Button::new("close-notice")
                        .ghost()
                        .xsmall()
                        .icon(icon("xmark"))
                        .accessibility_label("Dismiss")
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
            })
            .into_any_element()
    }
}
