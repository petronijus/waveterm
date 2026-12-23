//! What the build and the running app say.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::project::{Project, ProjectEvent};
use crate::menu::Menu;
use crate::theme::Colors;

/// The AI gets no more of the last lines.
const MAX_LINES: usize = 200;

pub struct AddContext(pub String);

pub struct Output {
    project: Entity<Project>,
    text: Entity<EditorState>,
    _said: Subscription,
}

impl EventEmitter<AddContext> for Output {}

impl Output {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            let state = EditorState::new(window, cx).language("text").line_number(false).soft_wrap(false);
            state.context_menu(false).placeholder("Waiting for output...")
        });
        let said = cx.subscribe_in(&project, window, |this, _, event, window, cx| {
            if matches!(event, ProjectEvent::Output) {
                this.show(window, cx);
            }
        });
        let mut this = Self { project, text, _said: said };
        this.show(window, cx);
        this
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lines: Vec<_> = self.project.read(cx).output().collect();
        let (text, count) = (lines.join("\n"), lines.len());
        self.text.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            // More than there is; it stops at the end.
            state.set_scroll_y_f64(-(count as f64) * 100.0, cx);
        });
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<SharedString> {
        Some(self.text.read(cx).selected_value()).filter(|text| !text.is_empty())
    }

    fn show_menu(&self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected(cx) else { return };
        let this = cx.weak_entity();
        let copied = selected.clone();
        Menu::new()
            .item("Copy", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.to_string())))
            .separator()
            .item("Add to Context", move |_, cx| {
                let text = AddContext(as_context(&selected));
                let _ = this.update(cx, |_, cx| cx.emit(text));
            })
            .show(at, window, cx);
    }

    fn send(&self, cx: &mut Context<Self>) {
        let mut lines: Vec<_> = self.project.read(cx).output().rev().take(MAX_LINES).collect();
        lines.reverse();
        cx.emit(AddContext(as_context(&lines.join("\n"))));
    }
}

fn as_context(text: &str) -> String {
    format!("from builder output:\n```\n{text}\n```\n")
}

impl Render for Output {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let shows_debug = self.project.read(cx).shows_debug;
        let bar =
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_4()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(colors.border)
                .child(div().flex_1().truncate().text_sm().font_weight(FontWeight::SEMIBOLD).child("Build Output"))
                .child(Checkbox::new("debug").label("Debug").small().checked(shows_debug).on_click(cx.listener(
                    |this, shows: &bool, window, cx| {
                        this.project.update(cx, |project, _| project.shows_debug = *shows);
                        this.show(window, cx);
                    },
                )))
                .child(
                    Button::new("send")
                        .primary()
                        .small()
                        .label("Send Output to AI")
                        .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                )
                .child(
                    Button::new("restart").primary().small().label("Restart App").on_click(
                        cx.listener(|this, _, _, cx| this.project.update(cx, |project, cx| project.start(cx))),
                    ),
                );
        div().size_full().flex().flex_col().bg(colors.background).child(bar).child(
            div()
                .flex_1()
                .min_h_0()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.show_menu(event.position, window, cx);
                    }),
                )
                // Like a terminal, as in Wave.
                .capture_any_mouse_up(cx.listener(|_, event: &MouseUpEvent, window, cx| {
                    if event.button == MouseButton::Left {
                        cx.defer_in(window, |this, _, cx| {
                            if let Some(selected) = this.selected(cx) {
                                cx.write_to_clipboard(ClipboardItem::new_string(selected.to_string()));
                            }
                        });
                    }
                }))
                .child(
                    Editor::new(&self.text)
                        .readonly(true)
                        .appearance(false)
                        .bordered(false)
                        .aria_label("Build output")
                        .size_full(),
                ),
        )
    }
}
