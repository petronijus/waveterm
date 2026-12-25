//! What went wrong, or needs a decision, over the content of the pane.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::theme::Colors;

type Act = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Problem {
    pub title: SharedString,
    pub text: SharedString,
    is_question: bool,
    choices: Vec<(SharedString, Act)>,
}

impl Problem {
    pub fn error(title: impl Into<SharedString>, text: impl ToString) -> Self {
        Self { title: title.into(), text: text.to_string().into(), is_question: false, choices: Vec::new() }
    }

    pub fn question(title: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self { title: title.into(), text: text.into(), is_question: true, choices: Vec::new() }
    }

    pub fn choice(mut self, label: impl Into<SharedString>, act: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.choices.push((label.into(), Rc::new(act)));
        self
    }

    /// `close` is called for every choice too, before it acts.
    pub fn render(&self, close: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
        let colors = Colors::get(cx);
        let close: Act = Rc::new(close);
        let (name, color) = if self.is_question {
            ("triangle-exclamation", colors.warning)
        } else {
            ("circle-exclamation", colors.error)
        };
        let choices = self.choices.iter().enumerate().map(|(at, (label, act))| {
            let (close, act) = (Rc::clone(&close), Rc::clone(act));
            Button::new(("problem-choice", at)).outline().xsmall().label(label.clone()).on_click(
                move |_, window, cx| {
                    close(window, cx);
                    act(window, cx);
                },
            )
        });
        let has_choices = !self.choices.is_empty();
        let dismiss = Button::new("problem-close").ghost().xsmall().icon(icon("xmark")).accessibility_label("Dismiss");
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .p_2()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("problem")
                    .role(Role::Alert)
                    .aria_label(self.title.clone())
                    .test_support()
                    .occlude()
                    .w_full()
                    .max_w(px(640.0))
                    .flex()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(colors.modal)
                    .border_1()
                    .border_color(color.opacity(0.6))
                    .shadow_lg()
                    .text_xs()
                    .text_color(colors.text)
                    .child(icon(name).size_4().text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                            .child(
                                div()
                                    .id("problem-text")
                                    .max_h(px(80.0))
                                    .overflow_y_scroll()
                                    .text_color(colors.secondary_text)
                                    .child(self.text.clone()),
                            )
                            .when(has_choices, |this| this.child(div().flex().gap_2().children(choices))),
                    )
                    .child(Clipboard::new("problem-copy").value(self.text.clone()))
                    .child(dismiss.on_click(move |_, window, cx| close(window, cx))),
            )
            .into_any_element()
    }
}
