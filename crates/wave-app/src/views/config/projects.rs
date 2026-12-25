//! The folders people bookmarked as projects, above the hosts they connect to.

use std::collections::BTreeMap;
use std::path::Path;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::Meta;
use wave_backend::rpc::{ProjectConfigRequest, ProjectConfigType};

use super::parts::{heading, help, icon_button};
use super::{pick_folder, submit};
use crate::icons::icon;
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

/// A project is to be opened in a block of its own.
pub struct OpenProject(pub Meta);

pub struct ProjectsView {
    _config: Subscription,
}

impl EventEmitter<OpenProject> for ProjectsView {}

impl ProjectsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let config = cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
            if matches!(event, AppEvent::Config) {
                cx.notify();
            }
        });
        Self { _config: config }
    }

    fn add(window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Some(folder) = picked.await {
                cx.update(|window, cx| {
                    if let Some(request) = bookmark(&folder, &AppState::config(cx).projects) {
                        submit(window, cx, move |client| client.rpc().set_projects_config(&request));
                    }
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn render_projects(cx: &mut Context<Self>) -> impl IntoElement {
        let config = AppState::config(cx);
        let mut projects: Vec<_> = config.projects.iter().collect();
        projects.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
        let colors = Colors::get(cx);
        let is_empty = projects.is_empty();
        let rows = projects.into_iter().enumerate().map(|(index, (name, project))| {
            let place = match project.connection.as_str() {
                "" => project.path.clone(),
                connection => format!("{connection}: {}", project.path),
            };
            let open = opened(project);
            let removed = name.clone();
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().child(name.clone()))
                        .child(div().text_xs().text_color(colors.secondary_text).truncate().child(place)),
                )
                .child(
                    icon_button(("open-project", index), "folder-open", format!("Open project {name}"))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenProject(open.clone())))),
                )
                .child(icon_button(("delete-project", index), "trash", format!("Delete project {name}")).on_click(
                    move |_, window, cx| {
                        let removed = removed.clone();
                        submit(window, cx, move |client| client.remove_project(&removed));
                    },
                ))
        });
        let rows: Vec<_> = rows.collect();
        panel("projects")
            .child(
                div().flex().items_center().justify_between().child(heading("Projects")).child(
                    Button::new("add-project")
                        .icon(icon("plus"))
                        .label("Add")
                        .small()
                        .primary()
                        .on_click(cx.listener(|_, _, window, cx| Self::add(window, cx))),
                ),
            )
            .when(is_empty, |this| {
                this.child(help("No projects yet. Click Add or use the star in a Files block.", cx).text_sm().italic())
            })
            .children(rows)
    }

    fn render_connections(cx: &App) -> impl IntoElement {
        let config = AppState::config(cx);
        let color = Colors::get(cx).secondary_text;
        let rows = config.connections.keys().map(|name| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(icon("arrow-right-arrow-left").xsmall().text_color(color))
                .child(div().min_w_0().truncate().child(name.clone()))
        });
        let rows: Vec<_> = rows.collect();
        panel("connections")
            .child(heading("Connections"))
            .child(help("SSH hosts and WSL distros. Edit details in the JSON →", cx))
            .when(rows.is_empty(), |this| this.child(help("No saved connections.", cx).text_sm().italic()))
            .children(rows)
    }
}

impl Render for ProjectsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = Colors::get(cx).border;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().border_b_1().border_color(border).child(Self::render_projects(cx)))
            .child(div().flex_1().min_h_0().child(Self::render_connections(cx)))
    }
}

fn panel(id: &'static str) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll().p_3().flex().flex_col().gap_2()
}

/// The block that shows a project.
fn opened(project: &ProjectConfigType) -> Meta {
    let mut meta = Meta::from_iter([("view".into(), "preview".into()), ("file".into(), project.path.clone().into())]);
    if !project.connection.is_empty() {
        meta.insert("connection".into(), project.connection.clone().into());
    }
    meta
}

/// A new project for a folder of this computer; none when it is one already.
fn bookmark(folder: &str, projects: &BTreeMap<String, ProjectConfigType>) -> Option<ProjectConfigRequest> {
    let home = std::env::home_dir().unwrap_or_default();
    let path = in_home(folder, &home);
    let is_local = |project: &ProjectConfigType| matches!(project.connection.as_str(), "" | "local");
    if projects.values().any(|project| is_local(project) && in_home(&project.path, &home) == path) {
        return None;
    }
    let base = match path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next() {
        None | Some("" | "~") => "home",
        Some(name) => name,
    };
    let names = std::iter::once(base.to_string()).chain((2..).map(|number| format!("{base} ({number})")));
    let name = names.into_iter().find(|name| !projects.contains_key(name))?;
    let last = projects.values().map(|project| project.display_order).fold(0.0, f64::max);
    let meta_map_type =
        Meta::from_iter([("path".into(), Value::from(path)), ("display:order".into(), json!(last + 1.0))]);
    Some(ProjectConfigRequest { name, meta_map_type })
}

/// With `~` and forward slashes, as `wavesrv` writes such paths.
fn in_home(path: &str, home: &Path) -> String {
    let slashes = |path: &str| path.replace('\\', "/").trim_end_matches('/').to_string();
    let (plain, home) = (slashes(path), slashes(&home.to_string_lossy()));
    if plain.starts_with('~') || home.is_empty() {
        return if plain.is_empty() { path.into() } else { plain };
    }
    match plain.strip_prefix(&home) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ if plain.is_empty() => "/".into(),
        _ => plain,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use serde_json::json;
    use wave_backend::rpc::ProjectConfigType;

    use super::{bookmark, in_home};

    #[test]
    fn paths_in_the_home_directory_are_short() {
        let home = Path::new("/home/me");
        for (path, short) in [
            ("/home/me", "~"),
            ("/home/me/code/", "~/code"),
            ("/home/merry", "/home/merry"),
            ("~/code", "~/code"),
            ("/", "/"),
        ] {
            assert_eq!(in_home(path, home), short, "{path}");
        }
        assert_eq!(in_home(r"C:\Users\me\code", Path::new(r"C:\Users\me")), "~/code");
    }

    #[test]
    fn a_folder_is_one_project_with_a_name_of_its_own() {
        let project = |path: &str, connection: &str, display_order| ProjectConfigType {
            path: path.into(),
            connection: connection.into(),
            display_order,
            ..Default::default()
        };
        let projects = BTreeMap::from([
            ("code".to_string(), project("/srv/code", "", 4.0)),
            ("far".to_string(), project("/opt/code", "me@host", 1.0)),
        ]);
        assert_eq!(bookmark("/srv/code/", &projects), None);
        let made = bookmark("/opt/code", &projects).unwrap();
        assert_eq!((made.name.as_str(), &made.meta_map_type["path"]), ("code (2)", &json!("/opt/code")));
        assert_eq!(made.meta_map_type["display:order"], json!(5.0));
    }
}
