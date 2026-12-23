//! What a window shows about connections over all of its panes: the questions
//! that `wavesrv` asks while it connects, and that it ended by itself. Also
//! the place that knows when the user turns to the window, which is when
//! connections that are down are wanted again.

use std::time::Duration;

use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::UserInputRequest;

use super::status::{heartbeat, is_local, is_wsl};
use super::{Answer, ConnectionEvent, ensure, entity, look_again};
use crate::icons::icon;
use crate::state::{AppState, Health};
use crate::theme::Colors;

/// Several reasons to look come together: a window becomes visible and active,
/// and all panes of a tab appear at once.
const SETTLE: Duration = Duration::from_millis(200);

/// Over the panes of a window.
pub struct Prompts {
    cards: Vec<Entity<PromptCard>>,
    /// Who had the keyboard before the first question.
    before: Option<FocusHandle>,
    /// The next look at connections that are down.
    look: Task<()>,
    _events: Vec<Subscription>,
}

impl Prompts {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connections = entity(cx);
        let this = cx.weak_entity();
        let events = vec![
            cx.observe_in(&connections, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(&connections, window, |this, _, event, window, cx| {
                if matches!(event, ConnectionEvent::LookAgain) {
                    this.sync(window, cx);
                    this.look_in(SETTLE, window, cx);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.look_in(SETTLE, window, cx);
                }
            }),
            window.observe_window_visibility(move |visibility, window, cx| {
                let _ = this.update(cx, |this, cx| match visibility.is_visible() {
                    true => this.look_in(SETTLE, window, cx),
                    false => this.look = Task::ready(()),
                });
            }),
        ];
        Self { cards: Vec::new(), before: None, look: Task::ready(()), _events: events }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = entity(cx).read(cx).prompts_in(window.window_handle().window_id(), cx);
        let is_wanted = |card: &Entity<PromptCard>, cx: &App| {
            wanted.iter().any(|request| request.request_id == card.read(cx).request.request_id)
        };
        let had_keyboard = self.cards.iter().any(|card| card.read(cx).focus.contains_focused(window, cx));
        let count = self.cards.len();
        self.cards.retain(|card| is_wanted(card, cx));
        let mut is_changed = self.cards.len() != count;
        for request in wanted {
            if self.cards.iter().any(|card| card.read(cx).request.request_id == request.request_id) {
                continue;
            }
            is_changed = true;
            if self.cards.is_empty() && !had_keyboard {
                self.before = window.focused(cx);
            }
            let card = cx.new(|cx| PromptCard::new(request, window, cx));
            // The first one gets the answer; others wait for their turn.
            if self.cards.is_empty() {
                card.update(cx, |card, cx| card.take_keyboard(window, cx));
            }
            self.cards.push(card);
        }
        if !is_changed {
            return;
        }
        if had_keyboard && !self.cards.iter().any(|card| card.read(cx).focus.contains_focused(window, cx)) {
            match (self.cards.first(), self.before.take()) {
                (Some(card), before) => {
                    self.before = before;
                    card.clone().update(cx, |card, cx| card.take_keyboard(window, cx));
                }
                (None, Some(before)) => window.focus(&before, cx),
                (None, None) => {}
            }
        }
        cx.notify();
    }

    fn look_in(&mut self, delay: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.look = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |this, window, cx| this.look(window, cx));
        });
    }

    /// Asks for the connections of all panes on the screen that are down, and
    /// again later for as long as some are.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !window.visibility().is_visible() {
            return;
        }
        let connections = entity(cx);
        let mut seen = Vec::new();
        let mut next: Option<u64> = None;
        for pane in connections.read(cx).panes_in(window.window_handle().window_id()).collect::<Vec<_>>() {
            let pane = pane.read(cx);
            let name = pane.name().to_string();
            if is_local(&name) || is_wsl(&name) || seen.contains(&name) {
                continue;
            }
            let connections = connections.read(cx);
            if let Some(seconds) = heartbeat(&connections.status(&name), connections.prompt_of(&name).is_some()) {
                next = Some(next.map_or(seconds, |next| next.min(seconds)));
                ensure(name.clone(), pane.meta.read(cx).block().clone(), cx);
            }
            seen.push(name);
        }
        if let Some(seconds) = next {
            self.look_in(Duration::from_secs(seconds), window, cx);
        }
    }
}

impl Render for Prompts {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let layer = div().absolute().inset_0();
        if self.cards.is_empty() {
            return layer.invisible();
        }
        layer.flex().flex_wrap().items_center().justify_center().gap_6().children(self.cards.iter().cloned())
    }
}

struct PromptCard {
    request: UserInputRequest,
    input: Option<Entity<InputState>>,
    is_checked: bool,
    focus: FocusHandle,
    _events: Option<Subscription>,
}

impl PromptCard {
    fn new(request: UserInputRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = (request.response_type != "confirm")
            .then(|| cx.new(|cx| InputState::new(window, cx).masked(!request.public_text)));
        let events = input.as_ref().map(|input| {
            cx.subscribe(input, |this, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(cx);
                }
            })
        });
        Self { request, input, is_checked: false, focus: cx.focus_handle(), _events: events }
    }

    fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.input {
            Some(input) => input.update(cx, |input, cx| input.focus(window, cx)),
            None => window.focus(&self.focus, cx),
        }
    }

    fn submit(&self, cx: &mut App) {
        let answer = match &self.input {
            Some(input) => Answer::Text(input.read(cx).value().to_string(), self.is_checked),
            None => Answer::Confirm(true, self.is_checked),
        };
        self.answer(answer, cx);
    }

    /// The other button.
    fn refuse(&self, cx: &mut App) {
        self.answer(if self.input.is_some() { Answer::Cancel } else { Answer::Confirm(false, self.is_checked) }, cx);
    }

    fn answer(&self, answer: Answer, cx: &mut App) {
        let id = self.request.request_id.clone();
        // The card goes with the question, and is still busy.
        cx.defer(move |cx| entity(cx).update(cx, |connections, cx| connections.answer(&id, answer, cx)));
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => self.answer(Answer::Cancel, cx),
            "enter" if self.input.is_none() => self.submit(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for PromptCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let request = &self.request;
        let sign = match request.prompt_type.as_str() {
            "password" => Some(("key", colors.warning)),
            "passphrase" => Some(("lock", rgb(0x38bdf8).into())),
            "keyboard-interactive" => Some(("circle-question", colors.warning)),
            _ => None,
        };
        let or = |text: &str, otherwise: &str| {
            SharedString::from(if text.is_empty() { otherwise } else { text }.to_string())
        };
        let turn = (request.queue_total > 1).then(|| {
            let text = format!("({} of {})", request.queue_position.max(1), request.queue_total);
            div().text_size(px(10.0)).text_color(colors.grey_text).child(text)
        });
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .pt(px(10.0))
            .pb(px(6.0))
            .font_weight(FontWeight::BOLD)
            .children(sign.map(|(name, color)| icon(name).size_4().flex_none().text_color(color)))
            .child(div().min_w_0().child(request.title.clone()))
            .children(turn);
        let text = match request.markdown {
            true => TextView::markdown("prompt-text", request.query_text.clone()).selectable(true).into_any_element(),
            false => div().child(request.query_text.clone()).into_any_element(),
        };
        let label = or(&request.title, "Password input");
        let body = div()
            .id("prompt-body")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .px_4()
            .pt_1()
            .pb(px(12.0))
            .max_h(px(420.0))
            .overflow_y_scroll()
            .font_family(mono)
            .child(text)
            .children(
                self.input
                    .as_ref()
                    .map(|input| div().id("prompt-input").aria_label(label.clone()).child(Input::new(input))),
            )
            .when(!request.check_box_msg.is_empty(), |body| {
                body.child(
                    Checkbox::new("prompt-checkbox")
                        .small()
                        .label(request.check_box_msg.clone())
                        .checked(self.is_checked)
                        .on_click(cx.listener(|this, checked, _, cx| {
                            this.is_checked = *checked;
                            cx.notify();
                        })),
                )
            });
        let refuse = Button::new("prompt-cancel").small().ghost().label(or(&request.cancel_label, "Cancel"));
        let accept = Button::new("prompt-ok").small().primary().label(or(&request.ok_label, "Ok"));
        let footer = div()
            .flex()
            .justify_end()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(colors.border)
            .child(refuse.on_click(cx.listener(|this, _, _, cx| this.refuse(cx))))
            .child(accept.on_click(cx.listener(|this, _, _, cx| this.submit(cx))));
        div()
            .id("connection-prompt")
            .test_support()
            .role(Role::Dialog)
            .aria_label(or(&request.title, "Question"))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .occlude()
            .min_w(px(360.0))
            .max_w(px(480.0))
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .text_size(px(13.0))
            .text_color(colors.text)
            .child(header)
            .child(body)
            .child(footer)
    }
}

/// Above the panes, for as long as `wavesrv` does not run and until the user
/// has read that it ended.
pub struct ServerNotice {
    _events: Subscription,
}

impl ServerNotice {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { _events: cx.observe(&AppState::entity(cx), |_, _, cx| cx.notify()) }
    }
}

impl Render for ServerNotice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let state = AppState::entity(cx);
        let button = |label: &'static str| Button::new(label).xsmall().outline().label(label);
        let warning = || icon("triangle-exclamation").size_4().flex_none();
        let (sign, text, action) = match state.read(cx).health().clone() {
            Health::Fine => return div(),
            Health::Restarting(reason) => (
                Spinner::new().icon(icon("spinner")).small().color(colors.warning).into_any_element(),
                format!("Wave's backend ended ({reason}). Starting it again…"),
                None,
            ),
            Health::Restarted(reason) => (
                warning().text_color(colors.warning).into_any_element(),
                format!(
                    "Wave's backend ended ({reason}) and was started again. Shells on this computer are new ones; \
                     connections come back by themselves."
                ),
                Some(button("Dismiss").on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.acknowledge_restart(cx));
                })),
            ),
            Health::Stopped(reason) => (
                warning().text_color(colors.error).into_any_element(),
                format!("Wave's backend keeps ending ({reason}). Nothing works without it."),
                Some(button("Try Again").on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.restart_server(cx));
                })),
            ),
        };
        div().child(
            div()
                .id("backend-notice")
                .test_support()
                .role(Role::Status)
                .aria_label(text.clone())
                .mx(px(6.0))
                .mt(px(6.0))
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .gap_3()
                .rounded_md()
                .text_xs()
                .text_color(colors.text)
                .bg(colors.background.blend(colors.warning.opacity(0.2)))
                .child(sign)
                .child(div().flex_1().min_w_0().child(text))
                .children(action),
        )
    }
}

/// Looks again when the computer gets an address: the network is back. Costs
/// nothing in between, as the system tells.
pub fn watch_network(cx: &mut App) {
    let mut watcher = match if_watch::smol::IfWatcher::new() {
        Ok(watcher) => watcher,
        Err(error) => return tracing::warn!(%error, "nobody tells when the network is back"),
    };
    cx.spawn(async move |cx| {
        while let Some(event) = watcher.next().await {
            match event {
                Ok(if_watch::IfEvent::Up(_)) => cx.update(look_again),
                Ok(if_watch::IfEvent::Down(_)) => {}
                Err(error) => return tracing::warn!(%error, "nobody tells any more when the network is back"),
            }
        }
    })
    .detach();
}
