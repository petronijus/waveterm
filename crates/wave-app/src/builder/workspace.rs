//! The panels around one app.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::CommandPublishAppData;

use super::DRAFT;
use super::code::Code;
use super::data::Data;
use super::files::Files;
use super::output::{AddContext, Output};
use super::parts;
use super::preview::{Preview, PreviewEvent};
use super::project::Project;
use super::question::{Asked, Field, act, ask};
use super::secrets::Secrets;
use crate::aipanel::{AiEvent, AiPanel};
use crate::icons::icon;
use crate::menu::Menu;
use crate::theme::Colors;
use crate::window::AppWindow;
use crate::windows;

/// Of the height, for the app; the rest is the output's.
const APP_SHARE: f32 = 0.8;
/// No panel is smaller, and the output is no larger than half.
const LEAST: f32 = 0.2;

/// Another app is wanted in this window.
pub struct SwitchApp;

/// Stays when the window goes on with another app.
#[derive(Clone)]
pub struct Layout {
    columns: Entity<ResizableState>,
    rows: Entity<ResizableState>,
}

impl Layout {
    pub fn new(cx: &mut App) -> Self {
        Self { columns: cx.new(|_| ResizableState::default()), rows: cx.new(|_| ResizableState::default()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Preview,
    Code,
    Data,
    Files,
    Secrets,
}

pub struct Workspace {
    project: Entity<Project>,
    layout: Layout,
    tab: Tab,
    ai: Entity<AiPanel>,
    preview: Entity<Preview>,
    code: Entity<Code>,
    /// Made when it is first looked at, as are the ones below.
    data: Option<Entity<Data>>,
    files: Option<Entity<Files>>,
    secrets: Option<Entity<Secrets>>,
    output: Entity<Output>,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

impl EventEmitter<SwitchApp> for Workspace {}

impl Focusable for Workspace {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.tab {
            Tab::Preview => self.preview.focus_handle(cx),
            Tab::Code => self.code.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

impl Workspace {
    pub fn new(
        client: Client,
        builder: String,
        app: SharedString,
        layout: Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ai = cx.new(|cx| {
            let mut ai = AiPanel::new(window, cx);
            ai.open_builder(&client, &builder, &app, window, cx);
            ai
        });
        let project = cx.new(|cx| Project::new(client, builder, app, cx));
        let preview = cx.new(|cx| Preview::new(project.clone(), window, cx));
        let code = cx.new(|cx| Code::new(project.clone(), window, cx));
        let output = cx.new(|cx| Output::new(project.clone(), window, cx));
        let events =
            vec![
                cx.observe(&project, |_, _, cx| cx.notify()),
                cx.observe(&ai, |this, ai, cx| {
                    let is_busy = ai.read(cx).is_busy(cx);
                    this.preview.update(cx, |preview, cx| preview.set_ai_busy(is_busy, cx));
                }),
                cx.subscribe_in(&ai, window, |this, _, event, window, cx| match event {
                    // Blocks are for the other windows.
                    AiEvent::Open(meta, placement) => {
                        let (meta, placement) = (meta.clone(), *placement);
                        let open = move |view: &mut AppWindow, window: &mut Window, cx: &mut Context<AppWindow>| {
                            window.activate_window();
                            view.open_block(meta, placement, window, cx);
                        };
                        windows::in_current(open, cx);
                    }
                    AiEvent::FocusBlocks => window.focus(&this.focus_handle(cx), cx),
                    AiEvent::Highlight(_) => {}
                }),
                cx.subscribe_in(&preview, window, |this, _, event, window, cx| match event {
                    PreviewEvent::Problem { text, fix } => this.ai.update(cx, |ai, cx| {
                        if *fix { ai.ask(text, window, cx) } else { ai.add_context(text, window, cx) }
                    }),
                    PreviewEvent::ShowSecrets => this.show(Tab::Secrets, window, cx),
                }),
                cx.subscribe_in(&output, window, |this, _, AddContext(text), window, cx| {
                    this.ai.update(cx, |ai, cx| ai.add_context(text, window, cx));
                }),
            ];
        Self {
            project,
            layout,
            tab: Tab::Preview,
            ai,
            preview,
            code,
            data: None,
            files: None,
            secrets: None,
            output,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    fn show(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        let project = self.project.clone();
        match tab {
            Tab::Preview | Tab::Code => {}
            // Read again each time, as in Wave.
            Tab::Data => self.data = Some(cx.new(|cx| Data::new(project, cx))),
            Tab::Files if self.files.is_none() => {
                let (client, app) = (project.read(cx).client.clone(), project.read(cx).app.clone());
                self.files = Some(cx.new(|cx| Files::new(client, app, cx)));
            }
            Tab::Secrets if self.secrets.is_none() => {
                self.secrets = Some(cx.new(|cx| Secrets::new(project, cx)));
            }
            Tab::Files | Tab::Secrets => {}
        }
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn publish(&self, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.project.read(cx);
        let app = project.app.clone();
        let name = app.strip_prefix(DRAFT).unwrap_or(&app);
        let text = format!("This will publish your app to local/{name}");
        let asked = Asked {
            title: "Publish App",
            text: Rc::new(move |cx| {
                let warning = "This will overwrite any existing app with the same name. Are you sure?";
                let color = Colors::get(cx).warning;
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(text.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(color)
                            .child(icon("triangle-exclamation"))
                            .child(div().flex_1().min_w_0().child(warning)),
                    )
                    .into_any_element()
            }),
            field: Field::None,
            yes: "Publish",
            act: Rc::new(move |_| {
                let data = CommandPublishAppData { app_id: app.to_string() };
                Ok(Some(act(move |client| {
                    let published = client.rpc().publish_app(&data)?.unwrap_or_default().published_app_id;
                    Ok(Some(("App Published Successfully", format!("Your app has been published to {published}"))))
                })))
            }),
            done: Rc::new(|_| {}),
        };
        ask(project.client.clone(), asked, window, cx);
    }

    fn show_menu(&self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let entry = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| act(this, window, cx));
            }
        };
        Menu::new()
            .item("Publish App", entry(|this, window, cx| this.publish(window, cx)))
            .separator()
            .item("Open DevTools", entry(|this, _, cx| this.preview.read(cx).toggle_inspector(cx)))
            .separator()
            .item("Switch App", entry(|_, _, cx| cx.emit(SwitchApp)))
            .show(at, window, cx);
    }

    fn render_tab(&self, tab: Tab, is_active: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let label = match tab {
            Tab::Preview => "Preview",
            Tab::Code => "Code",
            Tab::Data => "Config/Data",
            Tab::Files => "Files",
            Tab::Secrets => "Secrets",
        };
        let is_shown = self.tab == tab;
        let light = (tab == Tab::Preview).then(|| {
            let color = match self.project.read(cx).state() {
                "building" => colors.warning,
                "running" => colors.success,
                "error" => colors.error,
                _ => colors.grey_text,
            };
            div().size_2().rounded_full().bg(color)
        });
        div()
            .id(label)
            .test_support()
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(is_shown)
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_2()
            .border_color(match (is_shown, is_active) {
                (true, true) => colors.accent,
                (true, false) => colors.grey_text,
                _ => transparent_black(),
            })
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(if is_shown { colors.text } else { colors.secondary_text })
            .hover(|tab| tab.text_color(colors.text))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.show(tab, window, cx)))
            .children(light)
            .child(label)
    }

    fn render_error(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let error = self.project.read(cx).error.clone()?;
        let color = Colors::get(cx).error;
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_1()
                .bg(color.opacity(0.1))
                .border_b_1()
                .border_color(color.opacity(0.3))
                .text_sm()
                .text_color(color)
                .child(icon("triangle-exclamation"))
                .child(div().flex_1().min_w_0().truncate().child(error))
                .child(parts::icon_button("close-error", "xmark-large", "Close error").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.project.update(cx, |project, cx| {
                            project.error = None;
                            cx.notify();
                        });
                    },
                ))),
        )
    }

    fn render_app(&self, is_active: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut tabs = vec![Tab::Preview, Tab::Code, Tab::Data, Tab::Files];
        if self.project.read(cx).has_secrets {
            tabs.push(Tab::Secrets);
        }
        let tabs: Vec<_> = tabs.into_iter().map(|tab| self.render_tab(tab, is_active, cx)).collect();
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .pr_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().id("tabs").flex_1().min_w_0().flex().overflow_x_scroll().children(tabs))
            .child(
                Button::new("publish")
                    .primary()
                    .small()
                    .label("Publish App")
                    .on_click(cx.listener(|this, _, window, cx| this.publish(window, cx))),
            )
            .child(parts::icon_button("more", "ellipsis-vertical", "More options").on_click(
                cx.listener(|this, event: &ClickEvent, window, cx| this.show_menu(event.position(), window, cx)),
            ));
        let content = match self.tab {
            Tab::Preview => Some(self.preview.clone().into_any_element()),
            Tab::Code => Some(self.code.clone().into_any_element()),
            Tab::Data => self.data.clone().map(IntoElement::into_any_element),
            Tab::Files => self.files.clone().map(IntoElement::into_any_element),
            Tab::Secrets => self.secrets.clone().map(IntoElement::into_any_element),
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(bar)
            .children(self.render_error(cx))
            .child(div().flex_1().min_h_0().children(content))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_active = !self.ai.read(cx).has_focus(window, cx);
        let whole = window.viewport_size();
        let (width, height) = (whole.width, whole.height);
        let border = if is_active { cx.theme().colors.primary } else { transparent_black() };
        let rows = v_resizable("builder-rows")
            .with_state(&self.layout.rows)
            .child(
                resizable_panel()
                    .size(height * APP_SHARE)
                    .size_range(height * LEAST..Pixels::MAX)
                    .child(self.render_app(is_active, cx)),
            )
            .child(
                resizable_panel()
                    .size(height * (1.0 - APP_SHARE))
                    .size_range(height * LEAST..height * 0.5)
                    .child(self.output.clone()),
            );
        h_resizable("builder-columns")
            .with_state(&self.layout.columns)
            .child(resizable_panel().size(width * 0.5).size_range(width * LEAST..Pixels::MAX).child(self.ai.clone()))
            .child(
                resizable_panel()
                    .size(width * 0.5)
                    .size_range(width * LEAST..Pixels::MAX)
                    .child(div().size_full().border_2().border_color(border).child(rows)),
            )
    }
}
