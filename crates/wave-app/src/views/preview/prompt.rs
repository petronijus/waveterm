//! What opens over the text: the list of the commands, the way to a line, and
//! the question for a new name.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::command::{Command, CommandItem, CommandState};
use gpui_kit::component::input::{Enter, Escape, Input, InputEvent, InputState, Position, RopeExt as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::commands::{self, Run};
use super::editor::TextEditor;
use super::language::Spot;
use crate::theme::Colors;

const WIDTH: Pixels = px(440.0);
const NAME_WIDTH: Pixels = px(240.0);
const HEIGHT: Pixels = px(320.0);
/// Further in the names have no room.
const MAX_STEPS: usize = 10;

#[derive(Default)]
pub enum Overlay {
    #[default]
    None,
    Palette(Entity<CommandState>),
    Prompt(Prompt),
    Places(Places),
}

/// A list of places in the text; the chosen one is shown.
pub struct Places {
    state: Entity<CommandState>,
    label: &'static str,
    hint: SharedString,
    spots: Rc<Vec<(Spot, u32)>>,
    from: View,
}

/// The selections and how far the text is scrolled.
type View = (Vec<(Range<usize>, bool)>, f64);

#[derive(Clone)]
pub enum Asks {
    Line,
    /// For the name at this place.
    Name(Range<usize>),
}

pub struct Prompt {
    asks: Asks,
    input: Entity<InputState>,
    problem: Option<SharedString>,
    /// Goes back there when nothing is chosen.
    from: View,
    _typed: Subscription,
}

/// `12`, `12:5` or `:5`, counted from one; a line from the end is negative.
fn place(typed: &str, lines: usize, line: u32) -> Option<Position> {
    let mut parts = typed.trim().split([':', ',', '#']).map(str::trim);
    let line = match parts.next()? {
        "" => i64::from(line) + 1,
        first => first.parse::<i64>().ok()?,
    };
    let column = match parts.next() {
        None | Some("") => 1,
        Some(column) => column.parse::<u32>().ok()?,
    };
    let lines = lines as i64;
    let line = if line < 0 { lines + line + 1 } else { line };
    Some(Position::new(line.clamp(1, lines.max(1)) as u32 - 1, column.max(1) - 1))
}

impl TextEditor {
    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.overlay = Overlay::Palette(state);
        cx.notify();
    }

    pub(super) fn open_places(
        &mut self,
        hint: String,
        label: &'static str,
        spots: Vec<Spot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.state.read(cx);
        let from = (text.selections(), text.scroll_y_f64());
        let line = |spot: &Spot| text.text().offset_to_position(spot.range.start).line + 1;
        let spots =
            Rc::new(spots.into_iter().map(|spot| (line(&spot), spot)).map(|(line, spot)| (spot, line)).collect());
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        self.overlay = Overlay::Places(Places { state, label, hint: hint.into(), spots, from });
        cx.notify();
    }

    fn show_place(&mut self, at: usize, cx: &mut Context<Self>) {
        let Overlay::Places(Places { spots, .. }) = &self.overlay else { return };
        if let Some(range) = spots.get(at).map(|(spot, _)| spot.range.clone()) {
            self.go_to(range, cx);
        }
    }

    pub(super) fn open_prompt(&mut self, asks: Asks, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let from = (state.selections(), state.scroll_y_f64());
        let (value, hint) = match &asks {
            Asks::Line => {
                let at = state.cursor_position();
                let lines = state.text().lines_len();
                let hint = format!("Line {}, column {} of {lines} lines", at.line + 1, at.character + 1);
                (String::new(), hint)
            }
            Asks::Name(place) => (state.text().slice(place.clone()).to_string(), "New Name".into()),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let typed = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.look_ahead(cx);
            }
        });
        self.overlay = Overlay::Prompt(Prompt { asks, input, problem: None, from, _typed: typed });
        cx.notify();
    }

    /// Shows the line while its number is typed.
    fn look_ahead(&mut self, cx: &mut Context<Self>) {
        let Overlay::Prompt(prompt) = &mut self.overlay else { return };
        prompt.problem = None;
        if matches!(prompt.asks, Asks::Line) {
            let typed = prompt.input.read(cx).value();
            self.go_to_place(&typed, cx);
        }
        cx.notify();
    }

    fn go_to_place(&mut self, typed: &str, cx: &mut Context<Self>) -> bool {
        self.state.update(cx, |state, cx| {
            let Some(place) = place(typed, state.text().lines_len(), state.cursor_position().line) else {
                return false;
            };
            let offset = state.text().position_to_offset(&place);
            commands::reveal(state, offset..offset, cx);
            true
        })
    }

    pub(super) fn refuse(&mut self, problem: String, cx: &mut Context<Self>) {
        if let Overlay::Prompt(prompt) = &mut self.overlay {
            prompt.problem = Some(problem.into());
            cx.notify();
        }
    }

    fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::Prompt(prompt) = &self.overlay else { return };
        let typed = prompt.input.read(cx).value();
        match prompt.asks.clone() {
            Asks::Line if typed.trim().is_empty() => _ = self.close_overlay(window, cx),
            Asks::Line => {
                if self.go_to_place(&typed, cx) {
                    self.close_overlay(window, cx);
                } else {
                    self.refuse("Type a line number, or a line and a column such as 12:5.".into(), cx);
                }
            }
            Asks::Name(place) => {
                let old = self.state.read(cx).text().slice(place.clone()).to_string();
                if *typed == old {
                    self.close_overlay(window, cx);
                } else {
                    self.rename(&place, typed.trim().into(), window, cx);
                }
            }
        }
    }

    /// Closes what is open and leaves the text as it was seen before.
    pub(super) fn cancel_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Overlay::Prompt(Prompt { asks: Asks::Line, from: (selections, scroll), .. })
        | Overlay::Places(Places { from: (selections, scroll), .. }) = &self.overlay
        {
            let (selections, scroll) = (selections.clone(), *scroll);
            self.state.update(cx, |state, cx| {
                state.set_selections(selections, cx);
                state.set_scroll_y_f64(scroll, cx);
            });
        }
        self.close_overlay(window, cx)
    }

    pub(super) fn render_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        match &self.overlay {
            Overlay::None => None,
            Overlay::Palette(state) => Some(self.render_palette(state, cx).into_any_element()),
            Overlay::Prompt(prompt) => Some(self.render_prompt(prompt, cx)),
            Overlay::Places(places) => Some(render_places(places, cx).into_any_element()),
        }
    }

    fn render_palette(&self, state: &Entity<CommandState>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let items = self.commands().map(|(does, label)| {
            let keys = commands::keys_of(does, cx);
            CommandItem::new().label(label).action(Box::new(Run(does))).child(move |_, _| {
                let keys = keys.clone().map(|keys| Kbd::label(keys).flex_none());
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().truncate().child(label))
                    .children(keys)
            })
        });
        let this = cx.weak_entity();
        let palette = Command::new(state)
            .items(items)
            .placeholder("Type the name of a command")
            .aria_label("Command Palette")
            .max_h(HEIGHT)
            .on_cancel(move |window, cx| _ = this.update(cx, |this, cx| this.cancel_overlay(window, cx)));
        top("command-palette", cx).w(WIDTH).child(palette).test_support()
    }

    fn render_prompt(&self, prompt: &Prompt, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let label = match prompt.asks {
            Asks::Line => "Go to Line/Column",
            Asks::Name(_) => "New Name",
        };
        let problem = prompt.problem.clone().map(|problem| {
            div()
                .id("prompt-problem")
                .role(Role::Alert)
                .aria_label(problem.clone())
                .test_support()
                .px_2()
                .pb_1p5()
                .text_xs()
                .text_color(colors.error)
                .child(problem)
        });
        let place = match &prompt.asks {
            Asks::Name(place) => self.state.read(cx).range_to_bounds(place),
            Asks::Line => None,
        };
        let empty = match place {
            Some(_) => panel("prompt", cx).w(NAME_WIDTH),
            None => top("prompt", cx).w(WIDTH),
        };
        let panel = empty
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                cx.stop_propagation();
                this.answer(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.cancel_overlay(window, cx);
            }))
            .child(div().p_1p5().child(Input::new(&prompt.input).small().aria_label(label)))
            .children(problem);
        match place {
            // Right below the name.
            Some(place) => {
                deferred(anchored().position(place.bottom_left()).snap_to_window().child(panel.test_support()))
                    .into_any_element()
            }
            None => panel.test_support().into_any_element(),
        }
    }
}

fn render_places(places: &Places, cx: &mut Context<TextEditor>) -> impl IntoElement + use<> {
    let quiet = Colors::get(cx).secondary_text;
    let items = (0..places.spots.len()).map(|at| {
        let spots = Rc::clone(&places.spots);
        CommandItem::new().label(places.spots[at].0.name.clone()).child(move |_, _| {
            let (spot, line) = &spots[at];
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .pl(px(12.0) * spot.depth.min(MAX_STEPS) as f32)
                .child(div().flex_1().truncate().child(spot.name.clone()))
                .child(div().flex_none().text_xs().text_color(quiet).child(format!("{} {line}", spot.detail)))
        })
    });
    let (this, chosen, canceled) = (cx.weak_entity(), cx.weak_entity(), cx.weak_entity());
    let list = Command::new(&places.state)
        .items(items)
        .placeholder(places.hint.clone())
        .aria_label(places.label)
        .max_h(HEIGHT)
        .on_select(move |at, _, cx| _ = this.update(cx, |this, cx| this.show_place(at.row, cx)))
        .on_confirm(move |at, window, cx| {
            _ = chosen.update(cx, |this, cx| {
                this.show_place(at.row, cx);
                this.close_overlay(window, cx);
            });
        })
        .on_cancel(move |window, cx| _ = canceled.update(cx, |this, cx| this.cancel_overlay(window, cx)));
    top("places", cx).w(WIDTH).child(list).test_support()
}

fn panel(id: &'static str, cx: &mut Context<TextEditor>) -> Stateful<Div> {
    let colors = Colors::get(cx);
    div()
        .id(id)
        .occlude()
        .font_family(cx.theme().font_family.clone())
        .text_sm()
        .text_color(colors.text)
        .rounded_lg()
        .bg(colors.modal)
        .border_1()
        .border_color(colors.border)
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down_out(cx.listener(|this, _, window, cx| _ = this.close_overlay(window, cx)))
}

/// In the middle of the upper edge, as Monaco has it.
fn top(id: &'static str, cx: &mut Context<TextEditor>) -> Stateful<Div> {
    panel(id, cx).max_w(relative(0.95)).absolute().top_0().left_0().right_0().mx_auto()
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn a_place_is_a_line_and_a_column() {
        let at = |typed| place(typed, 20, 4).map(|place| (place.line + 1, place.character + 1));
        assert_eq!(at("12"), Some((12, 1)));
        assert_eq!(at(" 12:5"), Some((12, 5)));
        assert_eq!(at(":7"), Some((5, 7)));
        assert_eq!((at("99"), at("-1"), at("0")), (Some((20, 1)), Some((20, 1)), Some((1, 1))));
        assert_eq!((at("a"), at("1:b")), (None, None));
    }
}
