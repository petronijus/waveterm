//! The app's code, `app.go`.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::project::{Project, ProjectEvent};
use crate::theme::Colors;

gpui_kit::actions!([Save]);

const CONTEXT: &str = "BuilderCode";

pub struct Code {
    project: Entity<Project>,
    editor: Entity<EditorState>,
    is_edited: bool,
    _events: [Subscription; 3],
}

pub fn init(cx: &mut App) {
    let save = if cfg!(target_os = "macos") { "cmd-s" } else { "alt-s" };
    cx.bind_keys([KeyBinding::new(save, Save, Some(CONTEXT))]);
}

impl Code {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| EditorState::new(window, cx).language("go").folding(true));
        let events = [
            cx.subscribe(&editor, |this, editor, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.is_edited = editor.read(cx).value() != this.project.read(cx).code;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&project, window, |this, project, event, window, cx| {
                if matches!(event, ProjectEvent::Code) {
                    let code = project.read(cx).code.clone();
                    this.is_edited = false;
                    this.editor.update(cx, |editor, cx| {
                        if editor.value() != code {
                            // Formatting moves little, so the place stays.
                            let (scroll, caret) = (editor.scroll_offset(), editor.selected_range().start);
                            let caret = code.floor_char_boundary(caret);
                            editor.set_value(code, window, cx);
                            editor.set_selected_range(caret..caret, cx);
                            editor.set_scroll_offset(scroll, cx);
                        }
                    });
                    cx.notify();
                }
            }),
            cx.observe(&project, |_, _, cx| cx.notify()),
        ];
        Self { project, editor, is_edited: false, _events: events }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.is_edited {
            let code = self.editor.read(cx).value();
            self.project.update(cx, |project, cx| project.save(&code, cx));
        }
    }
}

impl Focusable for Code {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for Code {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.project.read(cx).is_loading {
            let color = Colors::get(cx).secondary_text;
            let page = div().size_full().flex().items_center().justify_center();
            return page.text_color(color).child("Loading app.go...").into_any_element();
        }
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Save, _, cx| this.save(cx)))
            .relative()
            .size_full()
            .child(Editor::new(&self.editor).appearance(false).bordered(false).aria_label("app.go").size_full())
            .child(
                div().absolute().top_1().right_4().child(
                    Button::new("save")
                        .primary()
                        .small()
                        .label("Save")
                        .disabled(!self.is_edited)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            )
            .into_any_element()
    }
}
