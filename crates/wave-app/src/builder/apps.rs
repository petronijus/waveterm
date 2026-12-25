//! Which app the window builds: one that is there, or a new one.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{AppInfo, CommandMakeDraftFromLocalData};

use super::{DRAFT, parts};
use crate::icons::icon;
use crate::state::call;
use crate::theme::Colors;

const MAX_NAME: usize = 50;

pub struct Chosen(pub SharedString);

pub struct Apps {
    client: Client,
    name: Entity<InputState>,
    /// None while they are read.
    apps: Option<Vec<AppInfo>>,
    error: Option<SharedString>,
    _typed: Subscription,
}

impl EventEmitter<Chosen> for Apps {}

impl Focusable for Apps {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl Apps {
    pub fn new(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("my-app"));
        let typed = cx.subscribe(&name, |this, _, event, cx| match event {
            InputEvent::PressEnter { .. } => this.create(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        let apps = call(&client, |client| client.rpc().list_all_editable_apps());
        cx.spawn(async move |this, cx| {
            let apps = apps.await;
            let _ = this.update(cx, |this, cx| {
                this.apps = Some(apps.unwrap_or_else(|error| {
                    this.error = Some(format!("Failed to load apps: {error}").into());
                    Vec::new()
                }));
                let newest_first = |app: &AppInfo| std::cmp::Reverse(app.mod_time);
                this.apps.iter_mut().for_each(|apps| apps.sort_by_key(newest_first));
                cx.notify();
            });
        })
        .detach();
        Self { client, name, apps: None, error: None, _typed: typed }
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value();
        if let Ok(name) = check(&name) {
            cx.emit(Chosen(format!("{DRAFT}{name}").into()));
        }
    }

    /// A finished app is not changed itself, but a draft made from it.
    fn choose(&mut self, app: &str, cx: &mut Context<Self>) {
        if !app.starts_with("local/") {
            return cx.emit(Chosen(app.to_string().into()));
        }
        let data = CommandMakeDraftFromLocalData { local_app_id: app.into() };
        let draft = call(&self.client, move |client| client.rpc().make_draft_from_local(&data));
        let app = app.to_string();
        cx.spawn(async move |this, cx| {
            let draft = draft.await;
            let _ = this.update(cx, |this, cx| match draft {
                Ok(draft) => cx.emit(Chosen(draft.unwrap_or_default().draft_app_id.into())),
                Err(error) => {
                    this.error = Some(format!("Failed to create draft from {app}: {error}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// The name of a new app, or what is wrong with it; nothing is said about one
/// that is empty.
fn check(name: &str) -> Result<&str, Option<String>> {
    let name = name.trim();
    if name.is_empty() {
        return Err(None);
    }
    if name.chars().count() > MAX_NAME {
        return Err(Some(format!("Name must be {MAX_NAME} characters or less")));
    }
    let is_allowed = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_');
    if !name.chars().all(is_allowed) {
        return Err(Some("Only letters, numbers, hyphens, and underscores allowed".into()));
    }
    Ok(name)
}

fn display_name(app: &str) -> String {
    match app.split_once('/') {
        Some(("draft", name)) => format!("{name} (draft)"),
        Some((_, name)) if !name.contains('/') => name.into(),
        _ => app.into(),
    }
}

impl Render for Apps {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let page = div().size_full().flex().items_center().justify_center().p_4();
        let Some(apps) = &self.apps else {
            return page.text_color(colors.secondary_text).child("Loading apps...");
        };
        let heading =
            |text: &'static str| div().font_weight(FontWeight::MEDIUM).text_color(colors.secondary_text).child(text);
        let rows = apps.iter().map(|app| {
            let name: SharedString = display_name(&app.app_id).into();
            let id = app.app_id.clone();
            div()
                .id(SharedString::from(app.app_id.clone()))
                .test_support()
                .role(Role::Button)
                .aria_label(name.clone())
                .flex_none()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_1p5()
                .rounded(cx.theme().radius)
                .bg(colors.panel)
                .border_1()
                .border_color(colors.border)
                .hover(|row| row.bg(colors.hover))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.choose(&id, cx)))
                .child(icon("cube"))
                .child(
                    div().min_w_0().child(div().truncate().child(name)).child(
                        div()
                            .text_xs()
                            .text_color(colors.secondary_text)
                            .child(format!("Last updated: {}", parts::ago(app.mod_time))),
                    ),
                )
        });
        let line = || div().flex_1().border_t_1().border_color(colors.border);
        let existing = (!apps.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(heading("Existing WaveApps"))
                .child(div().id("apps").max_h(px(260.0)).overflow_y_scroll().flex().flex_col().gap_2().children(rows))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .text_sm()
                        .text_color(colors.secondary_text)
                        .child(line())
                        .child("or")
                        .child(line()),
                )
        });
        let checked = check(&self.name.read(cx).value()).map(|_| ());
        let problem = checked.clone().err().flatten();
        page.child(
            div()
                .w(px(600.0))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_3()
                .p_5()
                .rounded(cx.theme().radius_lg)
                .bg(colors.modal)
                .border_1()
                .border_color(colors.border)
                .child(div().text_2xl().child("Select a WaveApp to Edit"))
                .children(self.error.clone().map(|error| parts::note(error, colors.warning, colors.text, cx)))
                .children(existing)
                .child(heading("Create New WaveApp"))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.name).aria_label("Name of the new app")))
                        .child(
                            Button::new("create")
                                .primary()
                                .label("Create")
                                .disabled(checked.is_err())
                                .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                        ),
                )
                // Always there, so that nothing moves while one types.
                .child(div().h_4().text_xs().text_color(colors.error).children(problem)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{check, display_name};

    #[test]
    fn names_are_what_wavesrv_takes_for_a_directory() {
        assert_eq!(check(" my-App_2 "), Ok("my-App_2"));
        assert_eq!(check("  "), Err(None));
        assert!(matches!(check("a/b"), Err(Some(_))));
        assert!(matches!(check("é"), Err(Some(_))));
        assert_eq!(check(&"a".repeat(50)).map(str::len), Ok(50));
        assert!(matches!(check(&"a".repeat(51)), Err(Some(_))));
    }

    #[test]
    fn drafts_are_marked() {
        assert_eq!(display_name("draft/chart"), "chart (draft)");
        assert_eq!(display_name("local/chart"), "chart");
        assert_eq!(display_name("chart"), "chart");
    }
}
