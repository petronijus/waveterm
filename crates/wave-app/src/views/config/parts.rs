//! What the settings are put together from.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::theme::{Colors, text_on};

/// Of the labels before a field, so that the fields stand in one column.
const LABEL: Pixels = px(130.0);
/// The width from which a split is side by side, and what a side keeps of it.
const BESIDE: Pixels = px(520.0);
const LEAST: Pixels = px(220.0);

pub fn section(title: &'static str) -> Div {
    div().flex().flex_col().gap_2().child(heading(title))
}

pub fn heading(title: &'static str) -> Div {
    div().text_base().font_weight(FontWeight::SEMIBOLD).child(title)
}

/// Explains what is above it.
pub fn help(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().text_color(Colors::get(cx).secondary_text).child(text.into())
}

pub fn row(label: &'static str, field: impl IntoElement) -> Div {
    let label = div().w(LABEL).flex_shrink_0().text_sm().child(label);
    div().flex().items_center().gap_2().child(label).child(div().flex_1().min_w_0().child(field))
}

pub fn toggle(
    id: &'static str,
    label: &'static str,
    is_on: bool,
    change: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Switch {
    Switch::new(id).label(label).checked(is_on).small().on_change(move |is_on, window, cx| change(*is_on, window, cx))
}

/// A small button with an icon and no text; `label` is its tooltip.
pub fn icon_button(id: impl Into<ElementId>, name: &str, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    Button::new(id).icon(icon(name)).small().ghost().tooltip(label.clone()).accessibility_label(label)
}

/// One of a few choices that exclude each other.
pub fn choice(
    id: &'static str,
    label: &'static str,
    is_chosen: bool,
    choose: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let colors = Colors::get(cx);
    div()
        .id(id)
        .role(Role::Tab)
        .aria_label(label)
        .aria_selected(is_chosen)
        .px_3()
        .py_1()
        .rounded(cx.theme().radius)
        .cursor_pointer()
        .text_sm()
        .map(|this| match is_chosen {
            true => this.bg(colors.accent).text_color(text_on(colors.accent)),
            false => this.text_color(colors.secondary_text).hover(|this| this.text_color(colors.text)),
        })
        .on_click(move |_, window, cx| choose(window, cx))
        .child(label)
        .test_support()
}

/// A bar over the content that says what went wrong.
pub fn problem_bar(
    id: &'static str,
    text: SharedString,
    dismiss: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let colors = Colors::get(cx);
    let on = text_on(colors.error);
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(text.clone())
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_4()
        .py_1p5()
        .text_sm()
        .bg(colors.error)
        .text_color(on)
        .child(div().min_w_0().child(text))
        .child(
            div()
                .id("dismiss")
                .role(Role::Button)
                .aria_label("Dismiss")
                .flex_shrink_0()
                .p_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|this| this.bg(black().opacity(0.2)))
                .on_click(move |_, window, cx| dismiss(window, cx))
                .child(icon("xmark").small().text_color(on))
                .test_support(),
        )
}

/// For `on_prepaint`: keeps the width a view was drawn with, for one that has
/// another shape in a small pane.
pub fn keep_width<V: 'static>(
    width: fn(&mut V) -> &mut Pixels,
    cx: &Context<V>,
) -> impl Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static {
    let view = cx.weak_entity();
    move |bounds, window, cx| {
        let _ = view.update(cx, |view, cx| {
            let width = width(view);
            if *width != bounds.size.width {
                *width = bounds.size.width;
                // A notify while drawing would be lost.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        });
    }
}

/// Controls and the text they change, side by side, or above each other where
/// neither would have room.
pub fn split(
    id: &'static str,
    state: &Entity<ResizableState>,
    width: Pixels,
    left: impl IntoElement,
    right: impl IntoElement,
    cx: &App,
) -> AnyElement {
    if width < BESIDE {
        let border = Colors::get(cx).border;
        let half = || div().flex_1().min_h_0();
        let above = half().border_b_1().border_color(border).child(left);
        return div().size_full().flex().flex_col().child(above).child(half().child(right)).into_any_element();
    }
    h_resizable(id)
        .with_state(state)
        .child(resizable_panel().size(width * 0.5).size_range(LEAST..width - LEAST).child(left))
        .child(resizable_panel().child(right))
        .into_any_element()
}
