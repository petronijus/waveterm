//! Draws the notice over a pane whose connection is not well, and does what
//! its buttons say.

use gpui_kit::component::button::{Button as KitButton, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, Size as KitSize};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;
use wave_backend::rpc::ConnConfigRequest;

use super::pane::{PaneConnection, now, paint};
use super::status::{Act, Button, NARROW, Notice, SESSION_GRACE_MS};
use super::{ask, connect, restart_shell};
use crate::icons::icon;
use crate::state::{AppState, call};
use crate::theme::Colors;

/// Below this only the icon and the buttons fit.
const TINY: f32 = 200.0;
const SESSION_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

impl PaneConnection {
    pub(super) fn render_notice(&self, notice: &Notice, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let width = self.size.width.as_f32();
        let color = paint(notice.tone, colors);
        let sign = match notice.spins {
            true => Spinner::new()
                .icon(icon(notice.icon))
                .with_size(KitSize::Size(px(16.0)))
                .color(color)
                .into_any_element(),
            false => icon(notice.icon).size_4().text_color(color).into_any_element(),
        };
        let detail = |text: &String| {
            div()
                .text_size(px(10.0))
                .font_weight(FontWeight::NORMAL)
                .text_color(colors.secondary_text)
                .child(text.clone())
        };
        let errors = (!notice.errors.is_empty()).then(|| {
            let text = notice.errors.join("\n");
            div()
                .id("connection-error")
                .mt_1()
                .p_1p5()
                .max_h(px(80.0))
                .overflow_y_scroll()
                .rounded_sm()
                .bg(colors.background.opacity(0.4))
                .flex()
                .gap_1()
                .font_weight(FontWeight::NORMAL)
                .text_size(px(10.0))
                .child(div().flex_1().min_w_0().child(text.clone()))
                .child(Clipboard::new("copy-connection-error").value(text).tooltip("Copy"))
        });
        let texts = div()
            .flex_1()
            .min_w_0()
            .text_size(px(11.0))
            .line_height(px(16.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.text)
            .child(notice.title.clone())
            .children(notice.details.iter().map(detail))
            .children(errors);
        let label = std::iter::once(&notice.title).chain(&notice.details).cloned().collect::<Vec<_>>().join(". ");
        // What is below must not shine through the text.
        let surface = colors.background.blend(Hsla::from(rgb(0xe6ba1e)).opacity(0.2));
        div()
            .id("connection-notice")
            .test_support()
            .role(Role::Status)
            .aria_label(label)
            .absolute()
            .top(px(6.0))
            .left(px(6.0))
            .right(px(6.0))
            .occlude()
            .flex()
            .items_center()
            .gap_3()
            .py(px(10.0))
            .pl_3()
            .pr_2()
            .rounded_md()
            .shadow_lg()
            .bg(surface)
            .child(div().flex_none().child(sign))
            .map(|row| if width >= TINY { row.child(texts) } else { row.child(div().flex_1()) })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_1p5()
                    .children(notice.buttons.iter().map(|button| self.render_button(button, width < NARROW, cx))),
            )
            .into_any_element()
    }

    fn render_button(&self, button: &Button, is_narrow: bool, cx: &mut Context<Self>) -> KitButton {
        let act = button.act;
        KitButton::new(button.label)
            .xsmall()
            .map(|kit| if button.is_primary { kit.primary() } else { kit.outline() })
            .map(|kit| match is_narrow || act == Act::DismissWsh {
                true => kit.icon(icon(button.icon)).tooltip(button.label),
                false => kit.label(button.label),
            })
            .accessibility_label(button.label)
            .on_click(cx.listener(move |this, _, _, cx| this.act(act, cx)))
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        let name = self.name().to_string();
        let block = self.meta.read(cx).block().clone();
        match act {
            Act::Connect => connect(name, block, false, cx),
            Act::ForceConnect => connect(name, block, true, cx),
            Act::Disconnect => ask("disconnect", cx, move |client| client.rpc().conn_disconnect(&name)),
            Act::StopRetrying => ask("stop retrying", cx, move |client| client.rpc().conn_stop_auto_retry(&name)),
            Act::DismissWsh => ask("dismiss the error", cx, move |client| client.rpc().dismiss_wsh_fail(&name)),
            Act::DisableWsh => ask("disable wsh", cx, move |client| {
                let changes = json!({ "conn:wshenabled": false }).as_object().expect("one here").clone();
                client.rpc().set_connections_config(&ConnConfigRequest { host: name, meta_map_type: changes })
            }),
            Act::StartSession => restart_shell(&self.meta, None, cx),
            Act::RetrySession => self.retry_session(cx),
        }
    }

    fn retry_session(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(client)) = (self.session(cx), AppState::client(cx)) else {
            return restart_shell(&self.meta, None, cx);
        };
        // A new period of grace.
        self.session_lost = Some(now());
        cx.notify();
        let done = call(&client, move |client| {
            client.rpc().timeout(SESSION_LIMIT).job_controller_reconnect_job(&session.job_id)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = done.await {
                tracing::info!(%error, "the session does not come back");
                let _ = this.update(cx, |this, cx| {
                    this.session_lost = this.session_lost.map(|_| now() - SESSION_GRACE_MS);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
