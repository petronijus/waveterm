//! What the panels of the builder are put together from.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::theme::Colors;

/// A state that fills a tab: a sign, a title, an explanation, and what is
/// added below.
pub fn state(sign: Option<AnyElement>, title: &'static str, color: Hsla) -> Stateful<Div> {
    div()
        .id("state")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .px_8()
        .py_4()
        .text_center()
        .children(sign)
        .child(
            div()
                .id(title)
                .test_support()
                .role(Role::Status)
                .aria_label(title)
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(title),
        )
}

pub fn explanation(text: &'static str, cx: &App) -> Div {
    div().max_w(px(440.0)).text_color(Colors::get(cx).secondary_text).child(text)
}

pub fn sign(name: &str, color: Hsla) -> AnyElement {
    icon(name).size(px(48.0)).text_color(color).into_any_element()
}

/// A message of a program, as it came.
pub fn quote(text: SharedString, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::get(cx);
    div()
        .id("quote")
        .max_w(px(640.0))
        .max_h(px(384.0))
        .overflow_y_scroll()
        .p_4()
        .rounded(cx.theme().radius_lg)
        .bg(colors.panel)
        .border_1()
        .border_color(colors.error.opacity(0.3))
        .text_left()
        .text_sm()
        .font_family(cx.theme().mono_font_family.clone())
        .text_color(colors.secondary_text)
        .child(base::SelectableText::new("quote-text", text))
}

/// A line of text on a tint of its colour.
pub fn note(text: impl Into<SharedString>, tint: Hsla, color: Hsla, cx: &App) -> Div {
    div()
        .flex_none()
        .p_2()
        .rounded(cx.theme().radius)
        .bg(tint.opacity(0.1))
        .border_1()
        .border_color(tint.opacity(0.3))
        .text_sm()
        .text_color(color)
        .child(text.into())
}

/// A small button with an icon and no text; `label` is its tooltip.
pub fn icon_button(id: impl Into<ElementId>, name: &str, label: &'static str) -> Button {
    Button::new(id).icon(icon(name)).small().ghost().tooltip(label).accessibility_label(label)
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    let size = (size * 10.0).round() / 10.0;
    format!("{size} {}", UNITS[unit])
}

/// How long ago something was, in milliseconds since 1970.
pub fn ago(then: i64) -> String {
    if then == 0 {
        return "never".into();
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as i64);
    describe_age((now - then).max(0) / 60_000)
}

fn describe_age(minutes: i64) -> String {
    const HOUR: i64 = 60;
    const DAY: i64 = 24 * HOUR;
    let (count, unit) = match minutes {
        ..1 => return "Just now".into(),
        1..HOUR => (minutes, "min"),
        HOUR..DAY => (minutes / HOUR, "hr"),
        _ if minutes < 7 * DAY => (minutes / DAY, "day"),
        _ if minutes < 30 * DAY => (minutes / (7 * DAY), "week"),
        _ if minutes < 365 * DAY => (minutes / (30 * DAY), "month"),
        _ => (minutes / (365 * DAY), "year"),
    };
    format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::{describe_age, format_size};

    #[test]
    fn sizes_have_one_digit_after_the_point_at_most() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5 MB");
    }

    #[test]
    fn ages_are_told_in_the_largest_unit() {
        assert_eq!(describe_age(0), "Just now");
        assert_eq!(describe_age(1), "1 min ago");
        assert_eq!(describe_age(125), "2 hrs ago");
        assert_eq!(describe_age(1440 * 8), "1 week ago");
        assert_eq!(describe_age(1440 * 800), "2 years ago");
    }
}
