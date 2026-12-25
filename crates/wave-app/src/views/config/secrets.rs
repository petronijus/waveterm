//! Wave's secrets: their names, and one at a time to change. A value leaves
//! `wavesrv` only when somebody asks to see it, and is forgotten with its form.

use std::collections::BTreeMap;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;

use super::change;
use super::parts::help;
use crate::icons::icon;
use crate::pane::FirstClick as _;
use crate::state::call;
use crate::theme::Colors;

enum Page {
    List,
    Add { name: Entity<InputState>, value: Entity<TextareaState>, _events: [Subscription; 2] },
    Edit { name: String, value: Entity<TextareaState>, is_shown: bool, _events: Subscription },
}

pub struct SecretsView {
    client: Client,
    names: Option<Vec<String>>,
    page: Page,
    is_busy: bool,
    problem: Option<SharedString>,
    /// Why there can be no secrets here.
    unsafe_storage: Option<SharedString>,
    focus: FocusHandle,
}

impl SecretsView {
    pub fn new(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            client,
            names: None,
            page: Page::List,
            is_busy: false,
            problem: None,
            unsafe_storage: None,
            focus: cx.focus_handle(),
        };
        if cfg!(target_os = "linux") {
            this.check_storage(cx);
        }
        this.refresh(window, cx);
        this
    }

    /// Elsewhere the system always has a keychain.
    fn check_storage(&mut self, cx: &mut Context<Self>) {
        let asked = call(&self.client, |client| client.rpc().get_secrets_linux_storage_backend());
        cx.spawn(async move |this, cx| {
            let problem = match asked.await.as_deref() {
                Ok("basic_text" | "unknown") => {
                    Some("No appropriate secret manager found. Cannot manage secrets securely.".into())
                }
                Ok(_) => None,
                Err(error) => Some(format!("Error checking storage backend: {error}").into()),
            };
            this.update(cx, |this, cx| {
                this.unsafe_storage = problem;
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = call(&self.client, |client| client.rpc().get_secrets_names());
        self.wait_for(asked, "load secrets", window, cx, |this, mut names, _, _| {
            // `wavesrv` keeps the time of its last write among them.
            names.retain(|name| is_name(name));
            names.sort_by_key(|name| name.to_lowercase());
            this.names = Some(names);
        });
    }

    fn wait_for<T: 'static, E: std::fmt::Display + 'static>(
        &mut self,
        answer: impl Future<Output = Result<T, E>> + 'static,
        what: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.is_busy = true;
        self.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match answer {
                    Ok(answer) => then(this, answer, window, cx),
                    Err(error) => this.problem = Some(format!("Failed to {what}: {error}").into()),
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn value(
        placeholder: &'static str,
        rows: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextareaState> {
        cx.new(|cx| TextareaState::new(window, cx).rows(rows).placeholder(placeholder))
    }

    fn list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::List;
        self.problem = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn start_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("MY_SECRET_NAME"));
        let value = Self::value("Enter secret value…", 4, window, cx);
        name.update(cx, |name, cx| name.focus(window, cx));
        let events = [
            cx.subscribe(&name, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&value, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        self.page = Page::Add { name, value, _events: events };
        self.problem = None;
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::Add { name, value, .. } = &self.page else { return };
        let name = name.read(cx).value().trim().to_string();
        let value = value.read(cx).value().to_string();
        let names = self.names.as_deref().unwrap_or_default();
        if let Err(problem) = can_add(&name, names) {
            self.problem = Some(problem.into());
            return cx.notify();
        }
        self.store(name, Some(value), "add secret", window, cx);
    }

    fn open(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let value = Self::value("Enter new secret value…", 6, window, cx);
        value.update(cx, |value, cx| value.focus(window, cx));
        let events = cx.subscribe(&value, |_, _, _: &InputEvent, cx| cx.notify());
        self.page = Page::Edit { name, value, is_shown: false, _events: events };
        self.problem = None;
        cx.notify();
    }

    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Page::Edit { name, .. } = &self.page else { return };
        let (name, wanted) = (name.clone(), vec![name.clone()]);
        let asked = call(&self.client, move |client| client.rpc().get_secrets(&wanted));
        self.wait_for(asked, "load secret", window, cx, move |this, mut secrets, window, cx| {
            let Page::Edit { name: open, value, is_shown, .. } = &mut this.page else { return };
            if *open != name {
                return;
            }
            match secrets.remove(&name) {
                Some(secret) => {
                    *is_shown = true;
                    value.update(cx, |value, cx| value.set_value(secret, window, cx));
                }
                None => this.problem = Some(format!("Secret not found: {name}").into()),
            }
        });
    }

    /// None deletes it.
    fn store(
        &mut self,
        name: String,
        value: Option<String>,
        what: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secrets = BTreeMap::from([(name, value)]);
        let stored = change(cx, move |client| client.rpc().set_secrets(&secrets));
        self.wait_for(stored, what, window, cx, |this, (), window, cx| {
            this.list(window, cx);
            this.refresh(window, cx);
        });
    }

    fn render_list(&self, names: &[String], cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let add = Button::new("add-secret")
            .icon(icon("plus"))
            .label("Add New Secret")
            .small()
            .primary()
            .on_click(cx.listener(|this, _, window, cx| this.start_adding(window, cx)));
        if names.is_empty() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(icon("key").size_8().text_color(colors.grey_text))
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("No Secrets"))
                .child(div().text_sm().text_color(colors.secondary_text).child("Add a secret to get started"))
                .child(add)
                .into_any_element();
        }
        let rows = names.iter().enumerate().map(|(index, name)| {
            let opened = name.clone();
            div()
                .id(("secret", index))
                .role(Role::Button)
                .aria_label(format!("Secret {name}"))
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_2p5()
                .border_b_1()
                .border_color(colors.border)
                .cursor_pointer()
                .hover(|this| this.bg(colors.hover))
                .ignore_first_click()
                .on_click(cx.listener(move |this, _, window, cx| this.open(opened.clone(), window, cx)))
                .child(icon("key").small().text_color(colors.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(name.clone()),
                )
                .child(icon("chevron-right").small().text_color(colors.grey_text))
                .test_support()
        });
        let rows: Vec<_> = rows.collect();
        let commands = ["wsh secret list", "wsh secret get [name]", "wsh secret set [name]=[value]"];
        div()
            .flex()
            .flex_col()
            .children(rows)
            .child(div().flex().justify_center().p_4().child(add))
            .child(
                div()
                    .mx_4()
                    .mb_4()
                    .p_4()
                    .rounded(cx.theme().radius_lg)
                    .bg(colors.button)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(icon("terminal").small().text_color(colors.secondary_text))
                            .child("CLI Access"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(colors.secondary_text)
                            .children(commands.map(|command| div().child(command))),
                    ),
            )
            .into_any_element()
    }

    fn render_add(
        &self,
        name: &Entity<InputState>,
        value: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typed = name.read(cx).value();
        let typed = typed.trim();
        let is_wrong = !typed.is_empty() && !is_name(typed);
        let colors = Colors::get(cx);
        let rule = help("Must start with a letter and contain only letters, numbers, and underscores", cx);
        form()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Add New Secret"))
            .child(
                labelled("Secret Name")
                    .child(Input::new(name).aria_label("Secret Name").disabled(self.is_busy))
                    .child(if is_wrong { rule.text_color(colors.error) } else { rule }),
            )
            .child(
                labelled("Secret Value").child(Textarea::new(value).aria_label("Secret Value").disabled(self.is_busy)),
            )
            .child(
                div().flex().justify_end().gap_2().child(self.cancel(cx)).child(
                    Button::new("store-secret")
                        .label(if self.is_busy { "Adding…" } else { "Add Secret" })
                        .primary()
                        .small()
                        .disabled(self.is_busy || is_wrong || typed.is_empty())
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                ),
            )
            .into_any_element()
    }

    fn render_edit(
        &self,
        name: &str,
        value: &Entity<TextareaState>,
        is_shown: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::get(cx);
        // An untouched field would replace the secret with nothing.
        let has_value = is_shown || !value.read(cx).value().is_empty();
        let (deleted, saved, text) = (name.to_string(), name.to_string(), value.clone());
        form()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon("key").text_color(colors.accent))
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(name.to_string())),
            )
            .child(
                labelled("Secret Value")
                    .child(Textarea::new(value).aria_label("Secret Value").disabled(self.is_busy))
                    .when(!is_shown, |this| {
                        this.child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(help(
                                    "The current secret value is not shown by default for security purposes.",
                                    cx,
                                ))
                                .child(
                                    Button::new("show-secret")
                                        .label(if self.is_busy { "Loading…" } else { "Show Secret" })
                                        .link()
                                        .xsmall()
                                        .disabled(self.is_busy)
                                        .on_click(cx.listener(|this, _, window, cx| this.reveal(window, cx))),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("delete-secret")
                            .icon(icon("trash"))
                            .label("Delete")
                            .danger()
                            .small()
                            .tooltip("Delete this secret")
                            .disabled(self.is_busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.store(deleted.clone(), None, "delete secret", window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(self.cancel(cx))
                    .child(
                        Button::new("store-secret")
                            .label("Save")
                            .primary()
                            .small()
                            .disabled(self.is_busy || !has_value)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let value = text.read(cx).value().to_string();
                                this.store(saved.clone(), Some(value), "save secret", window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn cancel(&self, cx: &mut Context<Self>) -> Button {
        Button::new("cancel-secret")
            .label("Cancel")
            .small()
            .outline()
            .disabled(self.is_busy)
            .on_click(cx.listener(|this, _, window, cx| this.list(window, cx)))
    }
}

impl Focusable for SecretsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.page {
            Page::List => self.focus.clone(),
            Page::Add { name, .. } => name.focus_handle(cx),
            Page::Edit { value, .. } => value.focus_handle(cx),
        }
    }
}

impl Render for SecretsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = div().id("secrets").track_focus(&self.focus).size_full().overflow_y_scroll();
        if let Some(problem) = &self.unsafe_storage {
            let color = Colors::get(cx).warning;
            return base.child(notice("storage-notice", "triangle-exclamation", color, problem.clone(), cx));
        }
        let content = match (&self.page, &self.names) {
            (Page::Add { name, value, .. }, _) => self.render_add(name, value, cx),
            (Page::Edit { name, value, is_shown, .. }, _) => self.render_edit(name, value, *is_shown, cx),
            (Page::List, Some(names)) => self.render_list(names, cx),
            (Page::List, None) if self.problem.is_some() => div().into_any_element(),
            (Page::List, None) => {
                let color = Colors::get(cx).secondary_text;
                div().py_12().flex().justify_center().text_color(color).child("Loading secrets…").into_any_element()
            }
        };
        let error = Colors::get(cx).error;
        let problem =
            self.problem.clone().map(|problem| notice("secret-problem", "circle-exclamation", error, problem, cx));
        let is_form = !matches!(self.page, Page::List);
        base.on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if is_form && event.keystroke.key == "escape" && !this.is_busy {
                this.list(window, cx);
                cx.stop_propagation();
            }
        }))
        .children(problem)
        .child(content)
    }
}

fn form() -> Div {
    div().flex().flex_col().gap_4().p_5()
}

fn labelled(label: &'static str) -> Div {
    div().flex().flex_col().gap_1p5().child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
}

fn notice(id: &'static str, name: &str, color: Hsla, text: SharedString, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Alert)
        .aria_label(text.clone())
        .m_4()
        .p_3()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(color.opacity(0.3))
        .bg(color.opacity(0.1))
        .text_color(color)
        .child(icon(name).small())
        .child(div().min_w_0().child(text))
        .test_support()
}

/// What `wavesrv` takes for a name.
fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name.chars().all(|char| char.is_ascii_alphanumeric() || char == '_')
}

fn can_add(name: &str, names: &[String]) -> Result<(), String> {
    if name.is_empty() {
        return Err("Secret name cannot be empty".into());
    }
    if !is_name(name) {
        return Err(
            "Invalid secret name: must start with a letter and contain only letters, numbers, and underscores".into()
        );
    }
    if names.iter().any(|known| known == name) {
        return Err(format!("Secret “{name}” already exists"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::can_add;

    #[test]
    fn only_new_and_valid_names_are_added() {
        let names = ["OLD".to_string()];
        assert_eq!(can_add("NEW_1", &names), Ok(()));
        for wrong in ["", "1st", "_x", "a-b", "sync:webdavpassword", "á", "OLD"] {
            assert!(can_add(wrong, &names).is_err(), "{wrong}");
        }
    }
}
