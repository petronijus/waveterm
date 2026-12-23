//! A dialog that asks before something is done to the app, does it, and says
//! how that went.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::{Client, RpcError};

use crate::state::call;
use crate::theme::Colors;

pub enum Field {
    None,
    Name(Entity<InputState>),
    /// Of several lines.
    Text(Entity<TextareaState>),
}

impl Field {
    fn value(&self, cx: &App) -> String {
        match self {
            Self::None => String::new(),
            Self::Name(input) => input.read(cx).value().trim().to_string(),
            Self::Text(input) => input.read(cx).value().to_string(),
        }
    }

    fn is_missing(&self, cx: &App) -> bool {
        !matches!(self, Self::None) && self.value(cx).trim().is_empty()
    }
}

/// On a thread that may wait, with what is in the field. A text is shown in
/// the end; without one the dialog closes.
type Act = Box<dyn FnOnce(&Client) -> Result<Option<(&'static str, String)>, RpcError> + Send>;

pub struct Asked {
    pub title: &'static str,
    pub text: AnyElementOf,
    pub field: Field,
    pub yes: &'static str,
    /// Makes what is to be done from the field's value, or says why it cannot;
    /// None when there is nothing to do.
    pub act: Rc<dyn Fn(String) -> Result<Option<Act>, &'static str>>,
    pub done: Rc<dyn Fn(&mut App)>,
}

/// Drawn anew each time.
pub type AnyElementOf = Rc<dyn Fn(&App) -> AnyElement>;

pub fn act(act: impl FnOnce(&Client) -> Result<Option<(&'static str, String)>, RpcError> + Send + 'static) -> Act {
    Box::new(act)
}

struct Question {
    client: Client,
    asked: Asked,
    is_busy: bool,
    error: Option<SharedString>,
    /// How it went.
    outcome: Option<(&'static str, SharedString)>,
    focus: FocusHandle,
    _typed: Option<Subscription>,
}

pub fn ask(client: Client, asked: Asked, window: &mut Window, cx: &mut App) {
    let question = cx.new(|cx| Question::new(client, asked, window, cx));
    let focus = question.focus_handle(cx);
    window.open_dialog(cx, move |dialog, _, _| dialog.w(px(500.0)).child(question.clone()));
    // The dialog has taken it for itself.
    window.focus(&focus, cx);
}

impl Focusable for Question {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.asked.field {
            Field::None => self.focus.clone(),
            Field::Name(input) => input.focus_handle(cx),
            Field::Text(input) => input.focus_handle(cx),
        }
    }
}

impl Question {
    fn new(client: Client, asked: Asked, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let typed = match &asked.field {
            Field::None => None,
            Field::Name(input) => Some(cx.subscribe_in(input, window, Self::on_field)),
            Field::Text(input) => Some(cx.subscribe(input, |_, _, _: &InputEvent, cx| cx.notify())),
        };
        Self { client, asked, is_busy: false, error: None, outcome: None, focus: cx.focus_handle(), _typed: typed }
    }

    fn on_field(&mut self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                self.error = None;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => self.go(window, cx),
            _ => {}
        }
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.outcome.is_some() {
            return window.close_dialog(cx);
        }
        if self.is_busy || self.asked.field.is_missing(cx) {
            return;
        }
        let act = match (self.asked.act)(self.asked.field.value(cx)) {
            Ok(Some(act)) => act,
            Ok(None) => return window.close_dialog(cx),
            Err(problem) => {
                self.error = Some(problem.into());
                return cx.notify();
            }
        };
        self.is_busy = true;
        self.error = None;
        cx.notify();
        let gone = call(&self.client, act);
        cx.spawn_in(window, async move |this, cx| {
            let gone = gone.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match gone {
                    Ok(outcome) => {
                        (this.asked.done)(cx);
                        match outcome {
                            Some((title, text)) => {
                                this.outcome = Some((title, text.into()));
                                window.focus(&this.focus, cx);
                            }
                            None => window.close_dialog(cx),
                        }
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let is_over = self.outcome.is_some();
        let (title, text) = match &self.outcome {
            Some((title, text)) => (*title, text.clone().into_any_element()),
            None => (self.asked.title, (self.asked.text)(cx)),
        };
        let field = match &self.asked.field {
            _ if is_over => None,
            Field::None => None,
            Field::Name(input) => Some(Input::new(input).disabled(self.is_busy).aria_label("Name").into_any_element()),
            Field::Text(input) => {
                Some(Textarea::new(input).disabled(self.is_busy).aria_label("Value").into_any_element())
            }
        };
        let yes = if is_over { "OK" } else { self.asked.yes };
        let is_unready = self.is_busy || (!is_over && self.asked.field.is_missing(cx));
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.go(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .gap_4()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(text)
            .children(field)
            .children(self.error.clone().map(|error| div().text_sm().text_color(colors.error).child(error)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(!is_over, |row| {
                        row.child(
                            Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                    })
                    .child(
                        Button::new("yes")
                            .primary()
                            .label(yes)
                            .disabled(is_unready)
                            .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
                    ),
            )
    }
}
