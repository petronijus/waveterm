//! Which secrets of Wave's store the app gets. Their values stay in the
//! store: here are only the names, and a new value on its way there.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::SecretMeta;

use super::parts;
use super::project::Project;
use super::question::{Asked, Field, act, ask};
use crate::icons::icon;
use crate::state::call;
use crate::theme::Colors;

pub struct Secrets {
    project: Entity<Project>,
    /// In Wave's store.
    known: Vec<String>,
    _project: Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    None,
    /// To a secret that is not there.
    Invalid,
    Valid,
}

impl Secrets {
    pub fn new(project: Entity<Project>, cx: &mut Context<Self>) -> Self {
        let on_project = cx.observe(&project, |_, _, cx| cx.notify());
        let this = Self { project, known: Vec::new(), _project: on_project };
        this.read_names(cx);
        this
    }

    fn read_names(&self, cx: &mut Context<Self>) {
        let client = self.project.read(cx).client.clone();
        let names = call(&client, |client| client.rpc().get_secrets_names());
        cx.spawn(async move |this, cx| {
            let names = names.await;
            let _ = this.update(cx, |this, cx| {
                match names {
                    Ok(names) => this.known = names,
                    Err(error) => tracing::warn!(%error, "the names of the secrets"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set(&self, name: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("Paste secret value here..."));
        let (this, project) = (cx.weak_entity(), self.project.clone());
        let asked = Asked {
            title: "Set and Map Secret",
            text: {
                let name = name.clone();
                Rc::new(move |cx| {
                    let color = Colors::get(cx).secondary_text;
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_sm()
                        .child(format!("Secret Name: {name}"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(color)
                                .child("Secrets are stored securely in Wave's secret store"),
                        )
                        .into_any_element()
                })
            },
            field: Field::Text(input),
            yes: "Set and Map",
            act: {
                let name = name.to_string();
                Rc::new(move |value| {
                    let secret = BTreeMap::from([(name.clone(), Some(value))]);
                    Ok(Some(act(move |client| client.rpc().set_secrets(&secret).map(|()| None))))
                })
            },
            done: Rc::new(move |cx| {
                project.update(cx, |project, cx| project.bind_secret(&name, cx));
                let _ = this.update(cx, |this, cx| this.read_names(cx));
            }),
        };
        let client = self.project.read(cx).client.clone();
        ask(client, asked, window, cx);
    }

    fn render_secret(
        &self,
        name: &str,
        secret: &SecretMeta,
        bound: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let binding = binding(bound, &self.known);
        let (sign, color, meaning) = match binding {
            Binding::None => ("triangle-exclamation", colors.warning, "Secret is Not Mapped"),
            Binding::Invalid => ("triangle-exclamation", colors.error, "Secret Binding is Invalid"),
            Binding::Valid => ("check", colors.success, "Secret Has a Valid Mapping"),
        };
        let (tag, tint) = if secret.optional { ("Optional", colors.link) } else { ("Required", colors.error) };
        let is_known = self.known.iter().any(|known| known == name);
        let id = SharedString::from(name.to_string());
        let button = (binding == Binding::None).then(|| {
            let label = if is_known { "Map Default" } else { "Set and Map Default" };
            let id = id.clone();
            Button::new("map").primary().small().label(label).on_click(cx.listener(move |this, _, window, cx| {
                if is_known {
                    this.project.update(cx, |project, cx| project.bind_secret(&id, cx));
                } else {
                    this.set(id.clone(), window, cx);
                }
            }))
        });
        div()
            .id(id.clone())
            .test_support()
            .role(Role::ListItem)
            .aria_label(format!("{name}: {meaning}"))
            .flex()
            .items_center()
            .gap_4()
            .py_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .id("state")
                    .tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
                    .child(icon(sign).text_color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::MEDIUM).child(id))
                    .child(
                        div().px_2().py_0p5().rounded_sm().bg(tint.opacity(0.2)).text_xs().text_color(tint).child(tag),
                    )
                    .children((!secret.desc.is_empty()).then(|| {
                        div().text_sm().text_color(colors.secondary_text).child(format!("— {}", secret.desc))
                    })),
            )
            .children(button)
    }
}

fn binding(bound: &str, known: &[String]) -> Binding {
    match bound.trim() {
        "" => Binding::None,
        _ if known.iter().any(|known| known == bound) => Binding::Valid,
        _ => Binding::Invalid,
    }
}

/// What the app needs comes first.
fn in_order(secrets: &BTreeMap<String, SecretMeta>) -> Vec<(&String, &SecretMeta)> {
    let mut secrets: Vec<_> = secrets.iter().collect();
    secrets.sort_by_key(|(name, secret)| (secret.optional, name.to_lowercase()));
    secrets
}

impl Render for Secrets {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let status = self.project.read(cx).status.clone().unwrap_or_default();
        let Some(manifest) = &status.manifest else {
            return div()
                .id("secrets")
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_center()
                .text_color(colors.secondary_text)
                .child("App manifest not available. Secrets will be shown once the app builds successfully.");
        };
        let secrets = in_order(&manifest.secrets);
        let bound = |name: &str| status.secret_bindings.get(name).map_or("", String::as_str);
        let is_missing = secrets.iter().any(|(name, secret)| !secret.optional && bound(name).trim().is_empty());
        let rows: Vec<_> =
            secrets.iter().map(|(name, secret)| self.render_secret(name, secret, bound(name), cx)).collect();
        div()
            .id("secrets")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Secret Bindings"))
            .child(parts::note(
                "Map app secrets to Wave secret store names. Required secrets must be bound before the app can run \
                 successfully. Changes are saved automatically.",
                colors.link,
                colors.secondary_text,
                cx,
            ))
            .when(is_missing, |page| {
                let text = "Some required secrets are not bound yet.";
                page.child(parts::note(text, colors.warning, colors.warning, cx))
            })
            .map(|page| match rows.is_empty() {
                true => page.child(
                    div()
                        .py_8()
                        .text_center()
                        .text_color(colors.secondary_text)
                        .child("No secrets defined in this app manifest."),
                ),
                false => page.child(div().flex().flex_col().children(rows)),
            })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wave_backend::rpc::SecretMeta;

    use super::{Binding, binding, in_order};

    #[test]
    fn a_binding_is_valid_when_the_store_has_it() {
        let known = ["TOKEN".to_string()];
        assert_eq!(binding(" ", &known), Binding::None);
        assert_eq!(binding("TOKEN", &known), Binding::Valid);
        assert_eq!(binding("OTHER", &known), Binding::Invalid);
    }

    #[test]
    fn required_secrets_come_first() {
        let secret = |optional| SecretMeta { optional, ..Default::default() };
        let secrets = BTreeMap::from([
            ("a".to_string(), secret(true)),
            ("c".to_string(), secret(false)),
            ("B".to_string(), secret(false)),
        ]);
        let names: Vec<_> = in_order(&secrets).into_iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["B", "c", "a"]);
    }
}
