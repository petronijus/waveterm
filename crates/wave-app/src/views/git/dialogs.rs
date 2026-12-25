//! What the git pane asks before it goes on.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::repository::{Credentials, Repository};
use crate::theme::Colors;

/// The dialog is done with.
pub struct Closed;

/// A box in the middle of the pane, over all of it. A click beside it is a no.
fn dialog(
    label: &'static str,
    focus: &FocusHandle,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + IntoElement + use<> {
    let colors = Colors::get(cx);
    div()
        .id("dialog")
        .role(Role::Dialog)
        .aria_label(label)
        .test_support()
        .track_focus(focus)
        .occlude()
        .w(px(288.0))
        .max_w_full()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(6.0))
        .border_1()
        .border_color(colors.border)
        .bg(colors.modal)
        .shadow_lg()
        .text_xs()
        .text_color(colors.text)
}

pub fn backdrop(content: impl IntoElement) -> impl IntoElement {
    div()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_2()
        .bg(black().opacity(0.5))
        .child(content)
}

/// Whether to throw changes away.
pub struct Discard {
    repository: Entity<Repository>,
    path: String,
    focus: FocusHandle,
}

impl EventEmitter<Closed> for Discard {}

impl Focusable for Discard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Discard {
    pub fn new(repository: Entity<Repository>, path: String, cx: &mut Context<Self>) -> Self {
        Self { repository, path, focus: cx.focus_handle() }
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.repository.update(cx, |repository, cx| repository.discard(self.path.clone(), cx));
        cx.emit(Closed);
    }
}

impl Render for Discard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dialog("Discard changes", &self.focus, cx)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => cx.emit(Closed),
                    "enter" => this.discard(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(Closed)))
            .child(format!("Discard changes to {}? This cannot be undone.", self.path))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Button::new("discard")
                            .danger()
                            .xsmall()
                            .label("Discard")
                            .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                    ),
            )
    }
}

/// Asks for a name and a token, and pushes with them.
pub struct Authenticate {
    repository: Entity<Repository>,
    host: String,
    username: Entity<InputState>,
    token: Entity<InputState>,
    save: bool,
    error: Option<SharedString>,
    busy: bool,
    focus: FocusHandle,
    _inputs: [Subscription; 2],
}

impl EventEmitter<Closed> for Authenticate {}

impl Focusable for Authenticate {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.username.focus_handle(cx)
    }
}

impl Authenticate {
    pub fn new(
        repository: Entity<Repository>,
        host: String,
        username: String,
        rejected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let username = cx.new(|cx| InputState::new(window, cx).default_value(username));
        let token = cx.new(|cx| InputState::new(window, cx).masked(true));
        let inputs = [&username, &token].map(|input| {
            cx.subscribe(input, |this, _, event, cx| match event {
                InputEvent::PressEnter { .. } => this.push(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
        });
        let error = rejected.then(|| "Stored credentials were rejected".into());
        let focus = cx.focus_handle();
        Self { repository, host, username, token, save: true, error, busy: false, focus, _inputs: inputs }
    }

    /// What was typed, when both are there.
    fn credentials(&self, cx: &App) -> Option<Credentials> {
        let username = self.username.read(cx).value().to_string();
        let token = self.token.read(cx).value().to_string();
        let is_complete = !username.trim().is_empty() && !token.trim().is_empty();
        is_complete.then_some(Credentials { username, token })
    }

    fn push(&mut self, cx: &mut Context<Self>) {
        let Some(credentials) = self.credentials(cx).filter(|_| !self.busy) else { return };
        self.busy = true;
        cx.notify();
        let push = self.repository.update(cx, |repository, cx| repository.push_with(Some(credentials.clone()), cx));
        cx.spawn(async move |this, cx| {
            let result = push.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if result.success {
                    if this.save {
                        this.repository.read(cx).store_credentials(&this.host, credentials, cx);
                    }
                    cx.emit(Closed);
                }
                this.error = Some(match result.output {
                    _ if result.auth_required => "Authentication failed — check your username and token".into(),
                    output if output.is_empty() => "Push failed".into(),
                    output => output.into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            cx.emit(Closed);
        }
    }
}

impl Render for Authenticate {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let title =
            if self.host.is_empty() { "Authenticate".into() } else { format!("Authenticate — {}", self.host) };
        let host = if self.host.is_empty() { "this host" } else { &self.host };
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(colors.secondary_text).child(label))
                .child(Input::new(input).small().text_xs().aria_label(label).disabled(self.busy))
        };
        let can_push = !self.busy && self.credentials(cx).is_some();
        dialog("Authenticate", &self.focus, cx)
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                cx.stop_propagation();
                this.close(cx);
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(title))
            .child(field("Username", &self.username))
            .child(field("Personal access token", &self.token))
            .child(Checkbox::new("save").xsmall().label(format!("Save for {host}")).checked(self.save).on_change(
                cx.listener(|this, save: &bool, _, cx| {
                    this.save = *save;
                    cx.notify();
                }),
            ))
            .children(self.error.clone().map(|error| {
                div()
                    .id("push-error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .test_support()
                    .max_h(px(120.0))
                    .overflow_y_scroll()
                    .text_color(colors.error)
                    .child(error)
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    )
                    .child(
                        Button::new("push-with")
                            .primary()
                            .xsmall()
                            .label(if self.busy { "Pushing…" } else { "Push" })
                            .disabled(!can_push)
                            .on_click(cx.listener(|this, _, _, cx| this.push(cx))),
                    ),
            )
    }
}
