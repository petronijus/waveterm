//! Why there is nothing else in a pane.

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::pane::{Pane, PaneEvent, PaneView};

struct MessageView {
    text: SharedString,
    focus: FocusHandle,
}

pub fn open(text: impl Into<SharedString>, cx: &mut App) -> Box<dyn Pane> {
    let text = text.into();
    Box::new(cx.new(|cx| MessageView { text, focus: cx.focus_handle() }))
}

impl EventEmitter<PaneEvent> for MessageView {}

impl Focusable for MessageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for MessageView {
    fn title(&self, _: &App) -> SharedString {
        "Not available".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "circle-exclamation".into()
    }
}

impl Render for MessageView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().track_focus(&self.focus).child(self.text.clone())
    }
}
