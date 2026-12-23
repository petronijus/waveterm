//! The connection of one pane: what its header and its notice show, and what
//! its shell needs from it.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable as _, Size as KitSize};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{BlockJobStatusData, ConnStatus};

use super::chooser::Chooser;
use super::status::{
    Look, SESSION_GRACE_MS, Situation, Tone, durability, is_connected, is_local, is_wsh_wanted, look, notice,
};
use super::{ConnectionEvent, ensure, entity, start_shell};
use crate::icons::icon;
use crate::pane::BlockMeta;
use crate::state::{AppState, call};
use crate::theme::Colors;

pub struct PaneConnection {
    pub(super) meta: Entity<BlockMeta>,
    name: String,
    was_up: bool,
    /// The start of `wavesrv` that was asked for the connection.
    starts: u64,
    /// Since when the durable session is gone although its connection is there,
    /// in milliseconds since 1970.
    pub(super) session_lost: Option<i64>,
    /// Of the pane's content, from the last frame.
    pub(super) size: Size<Pixels>,
    pub(super) chooser: Option<Chooser>,
    /// Counts the cards that were closed by a click: each has a state of its
    /// own, and that is the only way to close one.
    pub(super) card: usize,
    /// Draws the notice again when it says something else.
    clock: Option<Task<()>>,
    _events: Vec<Subscription>,
}

impl PaneConnection {
    pub fn new(meta: Entity<BlockMeta>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let connections = entity(cx);
        let events = vec![
            cx.observe(&meta, |this, _, cx| this.follow(cx)),
            cx.observe(&connections, |this, _, cx| this.on_change(cx)),
            cx.observe(&AppState::entity(cx), |_, _, cx| cx.notify()),
            cx.on_release(|this, cx| {
                let block = this.meta.read(cx).block().get();
                entity(cx).update(cx, |connections, _| {
                    connections.panes.retain(|(_, pane)| pane.upgrade().is_some());
                    if let Some(block) = block {
                        connections.sessions.remove(&block);
                    }
                });
            }),
        ];
        let window_id = window.window_handle().window_id();
        // Not now, in the middle of drawing.
        cx.defer_in(window, move |this, _, cx| {
            let pane = cx.weak_entity();
            entity(cx).update(cx, |connections, cx| {
                connections.panes.push((window_id, pane));
                cx.emit(ConnectionEvent::LookAgain);
                cx.notify();
            });
            this.ensure(cx);
            this.load_session(cx);
        });
        let name = meta.read(cx).text("connection").to_string();
        Self {
            was_up: is_connected(&connections.read(cx).status(&name)),
            starts: connections.read(cx).starts,
            meta,
            name,
            session_lost: None,
            size: Size::default(),
            chooser: None,
            card: 0,
            clock: None,
            _events: events,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_of(&self, meta: &Entity<BlockMeta>) -> bool {
        self.meta == *meta
    }

    pub(super) fn is_terminal(&self, cx: &App) -> bool {
        self.meta.read(cx).text("view") == "term"
    }

    pub(super) fn status(&self, cx: &App) -> ConnStatus {
        entity(cx).read(cx).status(&self.name)
    }

    pub(super) fn session(&self, cx: &App) -> Option<BlockJobStatusData> {
        let block = self.meta.read(cx).block().get()?;
        let session = entity(cx).read(cx).sessions.get(&block).cloned();
        session.filter(|session| !session.job_id.is_empty() && !session.status.is_empty())
    }

    pub(super) fn is_durable(&self, session: Option<&BlockJobStatusData>, cx: &App) -> Option<bool> {
        durability(self.meta.read(cx).all(), session, &AppState::config(cx), &self.status(cx))
    }

    fn ensure(&self, cx: &App) {
        if !is_local(&self.name) {
            ensure(self.name.clone(), self.meta.read(cx).block().clone(), cx);
        }
    }

    /// The block may be on another computer now.
    fn follow(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let name = self.meta.read(cx).text("connection");
        if self.name == name {
            return;
        }
        self.name = name.to_string();
        self.was_up = is_connected(&self.status(cx));
        self.session_lost = None;
        self.ensure(cx);
        if self.is_terminal(cx) {
            // Ends the shell on the old computer, and starts one here if it can.
            start_shell(&self.meta, false, cx);
        }
        entity(cx).update(cx, |_, cx| cx.emit(ConnectionEvent::LookAgain));
    }

    fn on_change(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let starts = entity(cx).read(cx).starts;
        if std::mem::replace(&mut self.starts, starts) != starts {
            self.ensure(cx);
            self.load_session(cx);
        }
        let is_up = is_connected(&self.status(cx));
        if !std::mem::replace(&mut self.was_up, is_up) && is_up && self.is_terminal(cx) {
            start_shell(&self.meta, false, cx);
        }
        let is_lost = is_up && self.session(cx).is_some_and(|session| session.status == "disconnected");
        self.session_lost = if is_lost { self.session_lost.or_else(|| Some(now())) } else { None };
    }

    fn load_session(&self, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx).filter(|_| self.is_terminal(cx)) else { return };
        let block = self.meta.read(cx).block().clone();
        let session = call(&client, move |client| match block.wait() {
            Ok(block) => client.rpc().block_job_status(&block),
            Err(_) => Ok(None),
        });
        cx.spawn(async move |_, cx| {
            if let Ok(Some(session)) = session.await {
                cx.update(|cx| entity(cx).update(cx, |connections, cx| connections.on_session(session, cx)));
            }
        })
        .detach();
    }

    pub fn button(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let status = self.status(cx);
        let local_name = entity(cx).read(cx).local_name(cx);
        let is_here = is_local(&self.name);
        let look = look(&self.name, &status, &local_name);
        let label: Option<SharedString> = match (is_here, self.is_terminal(cx)) {
            (false, _) => Some(self.name.clone().into()),
            (true, true) if self.name == super::status::GIT_BASH => Some("Git Bash".into()),
            (true, true) => Some(local_name),
            // Every other view is here unless it says otherwise.
            (true, false) => None,
        };
        let has_no_wsh = !is_here && is_connected(&status) && !status.wsh_enabled;
        let title: SharedString = look.title.clone().into();
        let button = div()
            .id("connection")
            .test_support()
            .role(Role::Button)
            .aria_label(title.clone())
            .flex()
            .items_center()
            .gap_1()
            .min_w_0()
            .px_1()
            .rounded_sm()
            .cursor_pointer()
            .text_color(if is_here { colors.secondary_text } else { colors.text })
            .hover(|style| style.bg(colors.hover).text_color(colors.text))
            // It would cover the dialog that is open below.
            .when(self.chooser.is_none(), |button| {
                button.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            })
            .child(sign(&look, colors))
            .children(label.map(|label| div().truncate().child(label)))
            .on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)));
        let no_wsh = "wsh is not installed for this connection";
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .min_w_0()
            .child(button)
            .when(has_no_wsh, |row| {
                row.child(
                    div()
                        .id("no-wsh")
                        .test_support()
                        .role(Role::Image)
                        .aria_label(no_wsh)
                        .tooltip(move |window, cx| Tooltip::new(no_wsh).build(window, cx))
                        .child(icon("link-slash").size_3().text_color(colors.secondary_text)),
                )
            })
            .children(self.session_card(&status, cx))
            .children(self.forwarding_card(&status, cx))
            .into_any_element()
    }

    /// Covers the pane's content, but takes only what hits something in it.
    pub fn overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let measured = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| {
                measured.update(cx, |this, cx| {
                    if this.size != bounds.size {
                        this.size = bounds.size;
                        cx.notify();
                    }
                });
            },
            |_, (), _, _| {},
        );
        let notice = self.notice(cx).map(|notice| self.render_notice(&notice, cx));
        div()
            .absolute()
            .inset_0()
            .child(measure.absolute().size_full())
            .children(notice)
            .children(self.render_chooser(window, cx))
            .into_any_element()
    }

    fn notice(&mut self, cx: &mut Context<Self>) -> Option<super::status::Notice> {
        self.clock = None;
        if is_local(&self.name) || entity(cx).read(cx).prompt_of(&self.name).is_some() {
            return None;
        }
        let now = now();
        let session = self.session(cx);
        let is_durable = self.is_durable(session.as_ref(), cx) == Some(true);
        let situation = Situation {
            now,
            width: self.size.width.as_f32(),
            is_choosing: self.chooser.is_some(),
            is_wsh_wanted: is_wsh_wanted(&AppState::config(cx), &self.name),
            session: session.as_ref().filter(|_| is_durable),
            session_lost: self.session_lost,
        };
        let notice = notice(&self.name, &self.status(cx), &situation)?;
        let grace = self.session_lost.map(|since| since + SESSION_GRACE_MS - now).filter(|left| *left > 0);
        let next = if notice.ticks { Some(1000) } else { grace };
        if let Some(milliseconds) = next {
            self.clock = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(milliseconds.unsigned_abs())).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
        Some(notice)
    }
}

pub(super) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

pub(super) fn paint(tone: Tone, colors: Colors) -> Hsla {
    match tone {
        Tone::Secondary => colors.secondary_text,
        Tone::Grey => colors.grey_text,
        Tone::Warning => colors.warning,
        Tone::Error => colors.error,
        Tone::Connection(color) => rgb(color).into(),
    }
}

/// The icon of a connection, crossed out when it is down.
fn sign(look: &Look, colors: Colors) -> AnyElement {
    let color = paint(look.tone, colors);
    if look.spins {
        return Spinner::new().icon(icon(look.icon)).with_size(KitSize::Size(px(12.0))).color(color).into_any_element();
    }
    let slash = || icon("slash").absolute().inset_0().size_3p5();
    div()
        .relative()
        .flex_none()
        .size_3p5()
        .child(icon(look.icon).size_3p5().text_color(color))
        .when(look.is_crossed, |sign| sign.child(slash().text_color(color)))
        .into_any_element()
}
