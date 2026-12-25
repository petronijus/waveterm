//! Wave's bookmarks: places in files and directories (`filebookmarks.json`),
//! and directories that are projects (`projects.json`).

use std::collections::BTreeMap;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{
    FileBookmark, FileBookmarkSetRequest, FullConfigType, ProjectConfigRequest, ProjectConfigType,
};
use wave_backend::{Client, Meta, RpcError};

use crate::files::is_local;
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

pub const FOLDER: &str = "folder";
pub const FILE: &str = "file";
/// A heading or line of a file.
pub const POSITION: &str = "docpos";

/// With their keys, in the user's order.
pub fn sorted(config: &FullConfigType) -> Vec<(String, FileBookmark)> {
    let mut entries: Vec<_> = config.file_bookmarks.iter().map(|(key, entry)| (key.clone(), entry.clone())).collect();
    entries.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
    entries
}

pub fn label(bookmark: &FileBookmark) -> &str {
    if bookmark.label.is_empty() { &bookmark.path } else { &bookmark.label }
}

fn store(key: String, bookmark: FileBookmark, cx: &App) {
    let request = FileBookmarkSetRequest { key, bookmark };
    AppState::backend(cx, |backend| {
        backend.run("store a bookmark", move |client| client.rpc().set_file_bookmark(&request));
    });
}

/// At the end of the list.
pub fn add(bookmark: FileBookmark, cx: &App) {
    let last = sorted(&AppState::config(cx)).last().map_or(0.0, |(_, last)| last.display_order.max(0.0));
    store(uuid::Uuid::new_v4().to_string(), FileBookmark { display_order: last + 1.0, ..bookmark }, cx);
}

/// The dialog that renames, orders and deletes them.
pub fn edit(window: &mut Window, cx: &mut App) {
    let editor = cx.new(|cx| BookmarkEditor::new(window, cx));
    window.open_dialog(cx, move |dialog, _, _| dialog.title("Edit Bookmarks").w(px(560.0)).child(editor.clone()));
}

struct Row {
    key: String,
    label: Entity<InputState>,
    _events: Subscription,
}

struct BookmarkEditor {
    rows: Vec<Row>,
    _config: Subscription,
}

impl BookmarkEditor {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let config = cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
            if matches!(event, AppEvent::Config) {
                this.follow(window, cx);
            }
        });
        let mut this = Self { rows: Vec::new(), _config: config };
        this.follow(window, cx);
        this
    }

    /// The rows for the bookmarks there are now, with the inputs of those that
    /// were there before.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut old: BTreeMap<String, Row> = self.rows.drain(..).map(|row| (row.key.clone(), row)).collect();
        for (key, bookmark) in sorted(&AppState::config(cx)) {
            let row = old.remove(&key).unwrap_or_else(|| {
                let label = cx.new(|cx| InputState::new(window, cx).default_value(bookmark.label.clone()));
                let name = key.clone();
                let events = cx.subscribe(&label, move |_, label, event, cx| {
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        rename(&name, &label.read(cx).value(), cx);
                    }
                });
                Row { key, label, _events: events }
            });
            self.rows.push(row);
        }
        cx.notify();
    }
}

fn rename(key: &str, label: &str, cx: &App) {
    let config = AppState::config(cx);
    if let Some(bookmark) = config.file_bookmarks.get(key).filter(|bookmark| bookmark.label != label) {
        store(key.into(), FileBookmark { label: label.into(), ..bookmark.clone() }, cx);
    }
}

fn delete(key: String, cx: &App) {
    AppState::backend(cx, |backend| {
        backend.run("delete a bookmark", move |client| client.rpc().delete_file_bookmark(&key));
    });
}

/// One place up or down.
fn shift(at: usize, down: bool, cx: &App) {
    let mut entries = sorted(&AppState::config(cx));
    let Some(other) = (if down { Some(at + 1) } else { at.checked_sub(1) }) else { return };
    if other >= entries.len() {
        return;
    }
    entries.swap(at, other);
    for (at, (key, bookmark)) in entries.into_iter().enumerate() {
        let order = (at + 1) as f64;
        if bookmark.display_order != order {
            store(key, FileBookmark { display_order: order, ..bookmark }, cx);
        }
    }
}

impl Render for BookmarkEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let config = AppState::config(cx);
        let last = self.rows.len().saturating_sub(1);
        let rows = self.rows.iter().enumerate().map(|(at, row)| {
            let path = config.file_bookmarks.get(&row.key).map(|bookmark| bookmark.path.clone()).unwrap_or_default();
            let button = |name: &'static str, icon: &str, title: &'static str| {
                let icon = crate::icons::icon(icon);
                Button::new((name, at)).ghost().xsmall().icon(icon).tooltip(title).accessibility_label(title)
            };
            let key = row.key.clone();
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(Input::new(&row.label).small().aria_label("Bookmark name")))
                .child(div().w(px(160.0)).truncate().text_xs().text_color(colors.secondary_text).child(path))
                .child(
                    div()
                        .flex()
                        .child(
                            button("bookmark-up", "arrow-up", "Move up")
                                .disabled(at == 0)
                                .on_click(move |_, _, cx| shift(at, false, cx)),
                        )
                        .child(
                            button("bookmark-down", "arrow-down", "Move down")
                                .disabled(at == last)
                                .on_click(move |_, _, cx| shift(at, true, cx)),
                        )
                        .child(
                            button("bookmark-delete", "xmark", "Delete")
                                .on_click(move |_, _, cx| delete(key.clone(), cx)),
                        ),
                )
        });
        let is_empty = self.rows.is_empty();
        div()
            .id("bookmark-rows")
            .max_h(px(420.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(rows)
            .when(is_empty, |this| this.text_color(colors.secondary_text).child("No bookmarks yet."))
    }
}

/// `~/…` for a path in the home directory, with `/` as `wavesrv` writes it.
pub fn tildify(path: &str, home: &str) -> String {
    let normal = |path: &str| path.replace('\\', "/").trim_end_matches('/').to_string();
    let (inside, home) = (normal(path), normal(home));
    if home.is_empty() || path.starts_with('~') {
        return path.into();
    }
    match inside.strip_prefix(&home) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
        _ => path.into(),
    }
}

/// The name of the project a directory is, if it is one.
pub fn project(config: &FullConfigType, path: &str, connection: &str, home: &str) -> Option<String> {
    let normal = |path: &str| tildify(path, home).replace('\\', "/").trim_end_matches('/').to_string();
    let computer = |name: &str| if name.is_empty() { "local".to_string() } else { name.to_string() };
    let is_it = |project: &ProjectConfigType| {
        !project.path.is_empty()
            && computer(&project.connection) == computer(connection)
            && normal(&project.path) == normal(path)
    };
    config.projects.iter().find(|(_, project)| is_it(project)).map(|(name, _)| name.clone())
}

/// The home directory on the computer of a connection; asks it, so not for the
/// interface's thread.
pub fn home(client: &Client, connection: &str) -> Result<String, RpcError> {
    if is_local(connection) {
        return Ok(std::env::home_dir().map(|home| home.to_string_lossy().into_owned()).unwrap_or_default());
    }
    Ok(client.rpc().route(&format!("conn:{connection}")).remote_get_info()?.home_dir)
}

/// Makes a directory a project, or no longer one.
pub fn toggle_project(path: &str, connection: &str, home: &str, cx: &App) {
    let config = AppState::config(cx);
    if let Some(name) = project(&config, path, connection, home) {
        AppState::backend(cx, |backend| {
            backend.run("forget a project", move |client| client.remove_project(&name));
        });
        return;
    }
    let last = config.projects.values().map(|project| project.display_order).fold(0.0, f64::max);
    let mut meta = Meta::from_iter([
        ("path".to_string(), tildify(path, home).into()),
        ("display:order".to_string(), (last + 1.0).into()),
    ]);
    if !is_local(connection) {
        meta.insert("connection".into(), connection.into());
    }
    let request = ProjectConfigRequest { name: project_name(path, &config), meta_map_type: meta };
    AppState::backend(cx, |backend| {
        backend.run("store a project", move |client| client.rpc().set_projects_config(&request));
    });
}

fn project_name(path: &str, config: &FullConfigType) -> String {
    let name = if matches!(path, "" | "~") { "home" } else { crate::files::base_name(path) };
    let numbered = (2..).map(|number| format!("{name} ({number})"));
    std::iter::once(name.to_string())
        .chain(numbered)
        .find(|name| !config.projects.contains_key(name))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::{FileBookmark, FullConfigType, ProjectConfigType};

    use super::{project, project_name, sorted, tildify};

    #[test]
    fn paths_in_the_home_directory_are_short() {
        assert_eq!(tildify("/home/me/x", "/home/me"), "~/x");
        assert_eq!(tildify("/home/me/", "/home/me"), "~");
        assert_eq!(tildify("/home/meg", "/home/me"), "/home/meg");
        assert_eq!(tildify(r"C:\Users\me\x", r"C:\Users\me"), "~/x");
        assert_eq!(tildify("~/x", "/home/me"), "~/x");
        assert_eq!(tildify("/x", ""), "/x");
    }

    #[test]
    fn a_project_is_found_however_its_path_is_written() {
        let mut config = FullConfigType::default();
        let entry = ProjectConfigType { path: "/home/me/x/".into(), ..Default::default() };
        config.projects.insert("x".into(), entry);
        assert_eq!(project(&config, "~/x", "", "/home/me").as_deref(), Some("x"));
        assert_eq!(project(&config, "~/x", "me@host", "/home/me"), None);
        assert_eq!(project(&config, "~/y", "", "/home/me"), None);
        assert_eq!(project_name("~/other/x", &config), "x (2)");
        assert_eq!(project_name("~", &config), "home");
    }

    #[test]
    fn bookmarks_have_the_users_order() {
        let mut config = FullConfigType::default();
        for (key, order) in [("a", 3.0), ("b", 1.0), ("c", 2.0)] {
            let bookmark = FileBookmark { display_order: order, ..Default::default() };
            config.file_bookmarks.insert(key.into(), bookmark);
        }
        assert_eq!(sorted(&config).into_iter().map(|(key, _)| key).collect::<String>(), "bca");
    }
}
