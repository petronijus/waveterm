//! What `wavesrv` could not read in the configuration, for the frame of the
//! window and for the settings.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::parts::icon_button;
use crate::icons::icon;
use crate::state::AppState;
use crate::theme::Colors;

/// A button that is there only while the configuration has errors, and lists
/// them. Whoever shows it draws again on [`crate::state::AppEvent::Config`].
pub fn config_error_button(cx: &App) -> Option<Button> {
    let color = Colors::get(cx).error;
    (!AppState::config(cx).config_errors.is_empty()).then(|| {
        icon_button("config-errors", "circle-exclamation", "Config Errors")
            .icon(icon("circle-exclamation").text_color(color))
            .on_click(|_, window, cx| show_config_errors(window, cx))
    })
}

fn show_config_errors(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, _, cx| {
        let errors = AppState::config(cx).config_errors.clone();
        let colors = Colors::get(cx);
        let rows = errors.into_iter().map(|error| {
            div()
                .text_sm()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(error.file))
                .child(div().text_color(colors.secondary_text).child(error.err))
        });
        dialog.title("Configuration Errors").w(px(560.0)).child(
            div().id("config-error-list").max_h(px(360.0)).overflow_y_scroll().flex().flex_col().gap_3().children(rows),
        )
    });
}
