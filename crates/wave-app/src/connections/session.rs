//! Two small signs beside the connection's button, each with a card: whether
//! the shell outlives its connection, and the ports that are forwarded.

use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{BlockJobStatusData, ConnStatus};

use super::pane::PaneConnection;
use super::restart_shell;
use crate::icons::icon;
use crate::theme::Colors;

const DOCUMENTATION: &str = "https://docs.waveterm.dev/durable-sessions";
const DELAY: Duration = Duration::from_millis(300);
const ATTACHED: u32 = 0x0ea5e9;
const DETACHED: u32 = 0x7dd3fc;
const FORWARDING: u32 = 0x10b981;
const FORWARDING_FAILED: u32 = 0xeab308;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restart {
    /// As it is configured.
    Same(&'static str),
    Durable,
    Standard,
}

#[derive(Debug, PartialEq)]
struct Card {
    /// None is a muted one.
    color: Option<u32>,
    title: &'static str,
    text: &'static str,
    error: String,
    restarts: Vec<Restart>,
}

/// What there is to say about a shell on another computer.
fn card(is_durable: bool, session: Option<&BlockJobStatusData>, is_connected: bool) -> Card {
    let say = |color, title, text| Card { color, title, text, error: String::new(), restarts: Vec::new() };
    if !is_durable {
        let text = "Standard SSH sessions end when the connection drops. Durable sessions keep your shell state, running \
                    programs, and history alive through network changes, computer sleep, and Wave restarts.";
        return Card { restarts: vec![Restart::Durable], ..say(None, "Standard SSH Session", text) };
    }
    let state = session.map(|session| (session.status.as_str(), session.done_reason.as_str()));
    let again = || vec![Restart::Same("Restart Session")];
    match state {
        Some(("connected", _)) => say(
            Some(ATTACHED),
            "Durable Session (Attached)",
            "Your shell state, running programs, and history are protected. This session will survive network \
             disconnects.",
        ),
        Some(("disconnected", _)) => say(
            Some(DETACHED),
            "Durable Session (Detached)",
            "Connection lost, but your session is still running on the remote server. Wave will automatically reconnect \
             when the connection is restored.",
        ),
        Some(("init", _)) => say(Some(DETACHED), "Durable Session (Starting)", "The durable session is starting."),
        Some((_, "startuperror")) => Card {
            error: session.map(|session| session.startup_error.clone()).unwrap_or_default(),
            restarts: vec![Restart::Same("Restart Session"), Restart::Standard],
            ..say(None, "Durable Session (Failed to Start)", "The durable session failed to start.")
        },
        Some((_, "terminated")) => Card {
            restarts: again(),
            ..say(
                None,
                "Durable Session (Ended, Exited)",
                "The shell was terminated and is no longer running. This block is still configured for durable sessions.",
            )
        },
        Some((_, "gone")) => Card {
            restarts: again(),
            ..say(
                None,
                "Durable Session (Ended, Lost)",
                "The session was lost or not found on the remote server. This may have occurred due to a system reboot or \
                 the session being manually terminated.",
            )
        },
        Some(_) => Card {
            restarts: again(),
            ..say(
                None,
                "Durable Session (Ended)",
                "The durable session has ended. This block is still configured for durable sessions.",
            )
        },
        None if is_connected => Card {
            restarts: vec![Restart::Same("Start Session")],
            ..say(
                None,
                "Durable Session (Awaiting Start)",
                "Configured for a durable session, but session hasn't started yet. Click below to start it manually.",
            )
        },
        None => say(
            None,
            "Durable Session (Awaiting Connection)",
            "Configured for a durable session. The session will start when the connection is established.",
        ),
    }
}

fn is_failed(rule: &str) -> bool {
    rule.contains("[ERROR:")
}

impl PaneConnection {
    pub(super) fn session_card(&self, status: &ConnStatus, cx: &mut Context<Self>) -> Option<HoverCard> {
        let session = self.session(cx);
        let is_durable = self.is_durable(session.as_ref(), cx)?;
        let colors = Colors::get(cx);
        let card = card(is_durable, session.as_ref(), status.connected);
        let color = card.color.map_or(colors.grey_text, |color| rgb(color).into());
        let shield = if is_durable { "shield" } else { "shield-off" };
        let this = cx.weak_entity();
        let trigger = div()
            .id("durable-session")
            .test_support()
            .role(Role::Image)
            .aria_label(card.title)
            .child(icon(shield).size_3p5().text_color(color));
        let content = move |_: &mut _, _: &mut Window, _: &mut Context<_>| {
            let restart = |restart: &Restart| {
                let (label, sign, durable) = match *restart {
                    Restart::Same(label) => (label, "shield", None),
                    Restart::Durable => ("Restart as Durable", "shield", Some(true)),
                    Restart::Standard => ("Restart as Standard", "shield-off", Some(false)),
                };
                let this = this.clone();
                Button::new(label).small().w_full().icon(icon(sign)).label(label).on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.card += 1;
                        restart_shell(&this.meta, durable, cx);
                        cx.notify();
                    });
                })
            };
            column(280.0)
                .child(heading(icon(shield).text_color(color), card.title))
                .child(div().text_color(colors.secondary_text).child(card.text))
                .when(!card.error.is_empty(), |column| {
                    let error = div().id("startup-error").max_h(px(56.0)).overflow_y_scroll().text_color(colors.error);
                    column.child(error.child(card.error.clone()))
                })
                .children(card.restarts.iter().map(restart))
                .child(
                    div()
                        .id("learn-more")
                        .test_support()
                        .role(Role::Link)
                        .aria_label("Learn More")
                        .text_color(colors.grey_text)
                        .cursor_pointer()
                        .hover(|style| style.underline())
                        .child("Learn More")
                        .on_click(|_, _, cx| cx.open_url(DOCUMENTATION)),
                )
        };
        Some(self.hover_card("session-card").trigger(trigger).content(content))
    }

    pub(super) fn forwarding_card(&self, status: &ConnStatus, cx: &App) -> Option<HoverCard> {
        let rules = status.forwarding_rules.clone();
        if rules.is_empty() {
            return None;
        }
        let colors = Colors::get(cx);
        let mono = cx.theme().mono_font_family.clone();
        let is_any_failed = rules.iter().any(|rule| is_failed(rule));
        let (sign, color) = match is_any_failed {
            true => ("plug-circle-exclamation", rgb(FORWARDING_FAILED)),
            false => ("plug", rgb(FORWARDING)),
        };
        let trigger = div()
            .id("port-forwarding")
            .test_support()
            .role(Role::Image)
            .aria_label(format!("Port Forwarding: {}", rules.join(", ")))
            .flex()
            .items_center()
            .gap_0p5()
            .text_size(px(10.0))
            .text_color(color)
            .child(icon(sign).size_3p5())
            .child(rules.len().to_string());
        let content = move |_: &mut _, _: &mut Window, _: &mut Context<_>| {
            let rule = |rule: &String| {
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(colors.background)
                    .font_family(mono.clone())
                    .text_color(if is_failed(rule) { rgb(FORWARDING_FAILED).into() } else { colors.secondary_text })
                    .child(rule.clone())
            };
            column(320.0)
                .child(heading(icon("plug").text_color(rgb(FORWARDING)), "Port Forwarding"))
                .children(rules.iter().map(rule))
        };
        Some(self.hover_card("forwarding-card").trigger(trigger).content(content))
    }

    fn hover_card(&self, name: &'static str) -> HoverCard {
        HoverCard::new((name, self.card)).open_delay(DELAY).close_delay(DELAY).anchor(Anchor::TopLeft)
    }
}

fn column(width: f32) -> Div {
    div().max_w(px(width)).flex().flex_col().gap_2().text_xs()
}

fn heading(sign: gpui_kit::component::Icon, title: &'static str) -> Div {
    div().flex().items_center().gap_2().text_sm().font_weight(FontWeight::SEMIBOLD).child(sign.size_4()).child(title)
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::BlockJobStatusData;

    use super::{DETACHED, Restart, card, is_failed};

    #[test]
    fn the_card_offers_what_helps() {
        let session = |status: &str, reason: &str| BlockJobStatusData {
            job_id: "job".into(),
            status: status.into(),
            done_reason: reason.into(),
            startup_error: "no such shell".into(),
            ..Default::default()
        };
        let shown = |session: &BlockJobStatusData| card(true, Some(session), true);
        assert_eq!(card(false, None, true).restarts, [Restart::Durable]);
        assert_eq!(card(true, None, false).title, "Durable Session (Awaiting Connection)");
        assert_eq!(card(true, None, true).restarts, [Restart::Same("Start Session")]);
        assert_eq!(shown(&session("connected", "")).restarts, []);
        assert_eq!(shown(&session("disconnected", "")).color, Some(DETACHED));
        assert_eq!(shown(&session("done", "gone")).title, "Durable Session (Ended, Lost)");
        let failed = shown(&session("done", "startuperror"));
        assert_eq!(failed.error, "no such shell");
        assert_eq!(failed.restarts, [Restart::Same("Restart Session"), Restart::Standard]);
        assert!(is_failed("L 8080 [ERROR: in use]") && !is_failed("L 8080 -> 80"));
    }
}
