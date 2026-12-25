//! The app itself, or why there is none to see.

use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use url::Url;

use super::parts;
use super::project::Project;
use crate::theme::Colors;
use crate::webhost::{Page, PageEvent, PageOptions, Site, Store};

/// How long it says that the app starts before the build does.
const START_NOTICE: Duration = Duration::from_secs(2);

pub enum PreviewEvent {
    /// For the AI, which is to do something about it at once or to know it.
    Problem {
        text: String,
        fix: bool,
    },
    ShowSecrets,
}

pub struct Preview {
    project: Entity<Project>,
    /// Of the last app that ran, with its port. It stays while the app is
    /// built again, as the page then goes on where it was.
    page: Option<(i64, Entity<Page>, Subscription)>,
    is_starting: bool,
    /// The AI is answering, so it is not asked for more.
    is_ai_busy: bool,
    focus: FocusHandle,
    _project: Subscription,
}

impl EventEmitter<PreviewEvent> for Preview {}

impl Preview {
    pub fn new(project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let on_project = cx.observe_in(&project, window, |this, _, window, cx| this.follow(window, cx));
        Self {
            project,
            page: None,
            is_starting: false,
            is_ai_busy: false,
            focus: cx.focus_handle(),
            _project: on_project,
        }
    }

    pub fn set_ai_busy(&mut self, is_busy: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.is_ai_busy, is_busy) != is_busy {
            cx.notify();
        }
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let Some(port) = self.project.read(cx).port() else { return };
        if self.page.as_ref().is_some_and(|(shown, ..)| *shown == port) {
            return;
        }
        self.page = None;
        let builder = &self.project.read(cx).builder;
        let Ok(url) = Url::parse(&format!("http://localhost:{port}/?clientid=wave:{builder}")) else { return };
        let options = PageOptions { url: url.to_string(), site: Site::Only(url), store: Store::Own, user_agent: None };
        match Page::open(options, window, cx) {
            Ok(page) => {
                let events = cx.subscribe(&page, |_, _, event, cx| match event {
                    PageEvent::NewWindow(url) | PageEvent::Leaves(url) => cx.open_url(url),
                    _ => {}
                });
                self.page = Some((port, page, events));
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.project.update(cx, |project, cx| project.fail("show the app", &error, cx));
            }
        }
    }

    pub fn toggle_inspector(&self, cx: &App) {
        if let Some((_, page, _)) = &self.page {
            page.read(cx).toggle_inspector(cx);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.is_starting = true;
        self.project.update(cx, |project, cx| project.start(cx));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_NOTICE).await;
            let _ = this.update(cx, |this, cx| {
                this.is_starting = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn problem(&self, cx: &App) -> SharedString {
        let status = self.project.read(cx).status.as_ref();
        let message = status.map(|status| status.error_msg.trim()).filter(|message| !message.is_empty());
        message.unwrap_or("Unknown Error").to_string().into()
    }

    fn tell_ai(&self, fix: bool, cx: &mut Context<Self>) {
        let error = self.problem(cx);
        let output = self.project.read(cx).full_output();
        let context = format!("Build Error:\n```\n{error}\n```\n\nBuild Output:\n```\n{output}\n```");
        let text = if fix { format!("Please help me fix this build error:\n\n{context}") } else { context };
        cx.emit(PreviewEvent::Problem { text, fix });
    }

    fn render_problem(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let problem = self.problem(cx);
        if problem.contains("ERR-SECRET") {
            return parts::state(Some(emoji("🔐")), "Secrets Required", colors.error)
                .child(parts::explanation(
                    "This app requires secrets that must be configured. Please use the Secrets tab to set and bind \
                     the required secrets for your app to run.",
                    cx,
                ))
                .child(parts::quote(problem, cx))
                .child(
                    Button::new("secrets")
                        .primary()
                        .label("Go to Secrets Tab")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::ShowSecrets))),
                )
                .into_any_element();
        }
        parts::state(None, "Build Error", colors.error)
            .child(parts::quote(problem, cx))
            .when(!self.is_ai_busy, |state| {
                state.child(
                    div()
                        .flex()
                        .gap_3()
                        .child(
                            Button::new("add")
                                .label("Add Error to AI Context")
                                .on_click(cx.listener(|this, _, _, cx| this.tell_ai(false, cx))),
                        )
                        .child(
                            Button::new("fix")
                                .primary()
                                .label("Ask AI to Fix")
                                .on_click(cx.listener(|this, _, _, cx| this.tell_ai(true, cx))),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Focusable for Preview {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.page {
            Some((_, page, _)) if self.project.read(cx).port().is_some() => page.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

fn emoji(text: &'static str) -> AnyElement {
    div().text_size(px(48.0)).line_height(relative(1.2)).child(text).into_any_element()
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let project = self.project.read(cx);
        let (is_loading, has_code) = (project.is_loading, !project.code.is_empty());
        let content = match (project.state(), project.port()) {
            (_, Some(_)) => self.page.as_ref().map(|(_, page, _)| page.clone().into_any_element()),
            _ if is_loading => None,
            ("error", _) => Some(self.render_problem(cx)),
            ("building", _) if has_code => Some(
                parts::state(Some(emoji("⚙️")), "App is Building...", colors.text)
                    .child(parts::explanation(
                        "Your WaveApp is being compiled and prepared. This may take a few moments.",
                        cx,
                    ))
                    .into_any_element(),
            ),
            ("stopped", _) if has_code => Some(
                parts::state(None, "App is Not Running", colors.text)
                    .child(parts::explanation(
                        "Your WaveApp is currently not running. Click the button below to start it.",
                        cx,
                    ))
                    .child(match self.is_starting {
                        true => div().text_color(colors.success).child("Starting...").into_any_element(),
                        false => Button::new("start")
                            .primary()
                            .label("Start App")
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx)))
                            .into_any_element(),
                    })
                    .into_any_element(),
            ),
            _ => Some(
                parts::state(Some(emoji("🏗️")), "No App to Preview", colors.text)
                    .child(parts::explanation(
                        "Get started by using the AI chat interface on the left to create your WaveApp. Describe \
                         what you want to build, and the AI will help you generate the code.",
                        cx,
                    ))
                    .child(parts::explanation("Your app will appear here once app.go is created", cx))
                    .into_any_element(),
            ),
        };
        div().track_focus(&self.focus).size_full().bg(cx.theme().background).children(content)
    }
}
