//! A text field above a list of what may be picked, for a click or the
//! keyboard. Its owner fills the list whenever the text changes.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{
    Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::icons::icon;
use crate::pane::FirstClick as _;
use crate::theme::Colors;

const PAGE: isize = 10;

#[derive(Clone, Default)]
pub struct Choice {
    pub icon: SharedString,
    pub icon_color: Option<Hsla>,
    pub label: SharedString,
    /// The characters of the label that match the text.
    pub matches: Vec<usize>,
    /// The one that is in use.
    pub current: bool,
}

pub enum PickerEvent {
    /// The text is another one: [`Picker::set_choices`] is expected.
    Text(SharedString),
    /// Which choice, or none when there is nothing to choose from.
    Picked(Option<usize>),
    /// Tab: complete the text with this choice.
    Complete(usize),
    Closed,
}

pub struct Picker {
    name: SharedString,
    input: Entity<InputState>,
    choices: Vec<Choice>,
    /// Said instead of an empty list; empty until there was an answer.
    nothing: SharedString,
    selected: usize,
    scroll: ScrollHandle,
    _input: Subscription,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Picker {
    /// `placeholder` is its name for screen readers too.
    pub fn new(placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let on_input = cx.subscribe(&input, |this, input, event, cx| match event {
            InputEvent::Change => {
                this.selected = 0;
                cx.emit(PickerEvent::Text(input.read(cx).value()));
            }
            InputEvent::PressEnter { .. } => {
                let picked = (this.selected < this.choices.len()).then_some(this.selected);
                cx.emit(PickerEvent::Picked(picked));
            }
            _ => {}
        });
        Self {
            name: placeholder.into(),
            input,
            choices: Vec::new(),
            nothing: SharedString::default(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _input: on_input,
        }
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    /// Puts another text into the field; its choices are asked for as if it
    /// had been typed.
    pub fn set_text(&mut self, text: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.into();
        self.selected = 0;
        self.input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
        cx.emit(PickerEvent::Text(text));
    }

    pub fn set_choices(&mut self, choices: Vec<Choice>, nothing: &'static str, cx: &mut Context<Self>) {
        self.choices = choices;
        self.nothing = nothing.into();
        self.selected = self.selected.min(self.choices.len().saturating_sub(1));
        cx.notify();
    }

    fn select(&mut self, by: isize, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if !self.choices.is_empty() {
            self.selected = self.selected.saturating_add_signed(by).min(self.choices.len() - 1);
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }

    fn render_choice(&self, at: usize, choice: &Choice, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let bold = |color: Option<Hsla>| HighlightStyle { color, font_weight: Some(FontWeight::BOLD), ..default() };
        let label = &choice.label;
        let highlights: Vec<_> = if choice.current {
            vec![(0..label.len(), bold(None))]
        } else {
            let is_match = |(at, _): &(usize, (usize, char))| choice.matches.contains(at);
            let matching = label.char_indices().enumerate().filter(is_match);
            matching.map(|(_, (byte, c))| (byte..byte + c.len_utf8(), bold(Some(colors.link)))).collect()
        };
        div()
            .id(("choice", at))
            .role(Role::ListBoxOption)
            .aria_label(label.clone())
            .aria_selected(at == self.selected)
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(28.0))
            .px_2()
            .rounded(px(4.0))
            .cursor_pointer()
            .when(at == self.selected, |row| row.bg(colors.highlight))
            .when(at != self.selected, |row| row.hover(|style| style.bg(colors.hover)))
            .child(
                icon(&choice.icon)
                    .size_3p5()
                    .flex_none()
                    .text_color(choice.icon_color.unwrap_or(colors.secondary_text)),
            )
            .child(
                div().flex_1().min_w_0().truncate().child(StyledText::new(label.clone()).with_highlights(highlights)),
            )
            .when(choice.current, |row| row.child(icon("check").size_3p5().flex_none().text_color(colors.accent)))
            .ignore_first_click()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(PickerEvent::Picked(Some(at)))))
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let choices: Vec<_> =
            self.choices.iter().enumerate().map(|(at, choice)| self.render_choice(at, choice, cx)).collect();
        let nothing = choices.is_empty() && !self.nothing.is_empty();
        div()
            .occlude()
            .flex()
            .flex_col()
            .max_h_full()
            .p_1p5()
            .gap_1p5()
            .rounded(px(6.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .text_xs()
            .text_color(colors.text)
            // Before the text field, which has its own idea of these keys.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.select(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.select(1, cx)))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| this.select(-PAGE, cx)))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| this.select(PAGE, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| {
                cx.stop_propagation();
                if this.selected < this.choices.len() {
                    cx.emit(PickerEvent::Complete(this.selected));
                }
            }))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(PickerEvent::Closed);
            }))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Closed)))
            .child(
                Input::new(&self.input)
                    .small()
                    .text_xs()
                    .aria_label(self.name.clone())
                    .suffix(icon("magnifying-glass").xsmall().text_color(colors.grey_text)),
            )
            .when(!choices.is_empty(), |picker| {
                picker.child(
                    div()
                        .id("choices")
                        .role(Role::ListBox)
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .children(choices),
                )
            })
            .when(nothing, |picker| {
                picker.child(
                    div().flex().justify_center().p_4().text_color(colors.secondary_text).child(self.nothing.clone()),
                )
            })
    }
}

fn default<T: Default>() -> T {
    T::default()
}
