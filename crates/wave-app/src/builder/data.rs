//! What the running app has as its configuration and its data.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;

use super::parts;
use super::project::Project;
use crate::icons::icon;
use crate::theme::Colors;

/// So that one sees that something happens.
const BLINK: Duration = Duration::from_millis(200);
const LIMIT: Duration = Duration::from_secs(10);

enum State {
    Loading,
    Failed(SharedString),
    Loaded { config: SharedString, data: SharedString },
}

pub struct Data {
    project: Entity<Project>,
    /// Of the app that it is about.
    port: Option<i64>,
    state: State,
    _loading: Task<()>,
    _project: Subscription,
}

impl Data {
    pub fn new(project: Entity<Project>, cx: &mut Context<Self>) -> Self {
        let on_project = cx.observe(&project, |this, project, cx| {
            if project.read(cx).port() != this.port {
                this.load(Duration::ZERO, cx);
            }
        });
        let mut this =
            Self { project, port: None, state: State::Loading, _loading: Task::ready(()), _project: on_project };
        this.load(Duration::ZERO, cx);
        this
    }

    fn load(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.port = self.project.read(cx).port();
        self.state = State::Loading;
        cx.notify();
        let Some(port) = self.port else {
            self._loading = Task::ready(());
            return;
        };
        self._loading = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let loaded = blocking::unblock(move || Ok::<_, String>((ask(port, "config")?, ask(port, "data")?))).await;
            let _ = this.update(cx, |this, cx| {
                this.state = match loaded {
                    Ok((config, data)) => State::Loaded { config: config.into(), data: data.into() },
                    Err(error) => State::Failed(error.into()),
                };
                cx.notify();
            });
        });
    }
}

/// The app answers on this computer only.
fn ask(port: i64, what: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(LIMIT)).build().into();
    let failed = |error: ureq::Error| format!("Failed to fetch {what}: {error}");
    let mut answer = agent.get(format!("http://localhost:{port}/api/{what}")).call().map_err(failed)?;
    let text = answer.body_mut().read_to_string().map_err(failed)?;
    let value: Value = serde_json::from_str(&text).map_err(|error| format!("Failed to read {what}: {error}"))?;
    Ok(format!("{value:#}"))
}

impl Render for Data {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        if self.port.is_none() {
            let sign = parts::sign("triangle-exclamation", colors.warning);
            return parts::state(Some(sign), "App Not Running", colors.text).child(parts::explanation(
                "The tsunami app must be running to view config and data. Please start the app from the Preview \
                 tab first.",
                cx,
            ));
        }
        let (config, data) = match &self.state {
            State::Loading => return parts::state(None, "Loading data...", colors.secondary_text),
            State::Failed(error) => {
                let sign = parts::sign("circle-xmark", colors.error);
                let state = parts::state(Some(sign), "Error Loading Data", colors.error);
                return state.child(parts::quote(error.clone(), cx));
            }
            State::Loaded { config, data } => (config.clone(), data.clone()),
        };
        let part = |name: &'static str, sign: &str, copy: &'static str, text: SharedString| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(icon(sign))
                        .child(div().flex_1().child(name))
                        .child(Clipboard::new(copy).tooltip(copy).accessibility_label(copy).value(text.clone())),
                )
                .child(
                    div()
                        .id(name)
                        .overflow_x_scroll()
                        .p_4()
                        .rounded(cx.theme().radius_lg)
                        .bg(colors.panel)
                        .border_1()
                        .border_color(colors.border)
                        .text_xs()
                        .whitespace_nowrap()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(base::SelectableText::new(SharedString::from(format!("{name}-text")), text)),
                )
        };
        div()
            .id("config-data")
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().flex_1().text_lg().font_weight(FontWeight::SEMIBOLD).child("Config & Data"))
                    .child(
                        Button::new("refresh")
                            .primary()
                            .small()
                            .icon(icon("arrows-rotate"))
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.load(BLINK, cx))),
                    ),
            )
            .child(
                div()
                    .id("values")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(part("Config", "gear", "Copy Config", config))
                    .child(part("Data", "database", "Copy Data", data)),
            )
    }
}
