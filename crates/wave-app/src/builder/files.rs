//! The app's own files (`static/`), such as pictures.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::{
    CommandDeleteAppFileData, CommandListAllAppFilesData, CommandRenameAppFileData, CommandWriteAppFileData,
    DirEntryOut,
};
use wave_backend::{Client, RpcError};

use super::parts;
use super::question::{Asked, Field, act, ask};
use crate::icons::icon;
use crate::menu::Menu;
use crate::state::call;
use crate::theme::Colors;

const FOLDER: &str = "static/";
const MAX_SIZE: u64 = 5 * 1024 * 1024;
/// Written by the build.
const READ_ONLY: &[&str] = &["static/tw.css"];
/// So that one sees that something happens.
const BLINK: Duration = Duration::from_millis(100);

pub struct Files {
    client: Client,
    app: SharedString,
    files: Vec<DirEntryOut>,
    is_loading: bool,
    error: Option<SharedString>,
    _loading: Task<()>,
}

impl Files {
    pub fn new(client: Client, app: SharedString, cx: &mut Context<Self>) -> Self {
        let mut this =
            Self { client, app, files: Vec::new(), is_loading: false, error: None, _loading: Task::ready(()) };
        this.load(Duration::ZERO, cx);
        this
    }

    fn load(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let app = CommandListAllAppFilesData { app_id: self.app.to_string() };
        self.is_loading = true;
        self.error = None;
        cx.notify();
        let client = self.client.clone();
        self._loading = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let files = call(&client, move |client| client.rpc().list_all_app_files(&app)).await;
            let _ = this.update(cx, |this, cx| {
                this.is_loading = false;
                match files {
                    Ok(files) => this.files = shown(files.unwrap_or_default().entries),
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        });
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.files.clear();
        self.load(BLINK, cx);
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| this.add(paths, cx));
            }
        })
        .detach();
    }

    fn add(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.is_loading {
            return;
        }
        self.is_loading = true;
        self.error = None;
        cx.notify();
        let app = self.app.to_string();
        let added = call(&self.client, move |client| paths.iter().try_for_each(|path| add(client, &app, path)));
        cx.spawn(async move |this, cx| {
            let added = added.await;
            let _ = this.update(cx, |this, cx| {
                this.load(Duration::ZERO, cx);
                this.error = added.err().map(|error| error.to_string().into());
            });
        })
        .detach();
    }

    fn show_menu(&self, file: &str, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (this, file) = (cx.weak_entity(), SharedString::from(file.to_string()));
        let entry = |act: fn(&Self, SharedString, &mut Window, &mut Context<Self>)| {
            let (this, file) = (this.clone(), file.clone());
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| act(this, file.clone(), window, cx));
            }
        };
        Menu::new()
            .item("Rename File", entry(Self::rename))
            .separator()
            .item("Delete File", entry(Self::delete))
            .show(at, window, cx);
    }

    fn reloader(&self, cx: &Context<Self>) -> Rc<dyn Fn(&mut App)> {
        let this = cx.weak_entity();
        Rc::new(move |cx| {
            let _ = this.update(cx, |this, cx| this.load(Duration::ZERO, cx));
        })
    }

    fn rename(&self, file: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let name = SharedString::from(name_of(&file).to_string());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        let app = self.app.to_string();
        let asked = Asked {
            title: "Rename File",
            text: {
                let name = name.clone();
                Rc::new(move |_| div().text_sm().child(format!("Current name: {name}")).into_any_element())
            },
            field: Field::Name(input),
            yes: "Rename",
            act: Rc::new(move |typed| {
                if typed.contains(['/', '\\']) {
                    return Err("File name cannot contain / or \\");
                }
                if typed == name.as_ref() {
                    return Ok(None);
                }
                let data = CommandRenameAppFileData {
                    app_id: app.clone(),
                    from_file_name: file.to_string(),
                    to_file_name: format!("{FOLDER}{typed}"),
                };
                Ok(Some(act(move |client| client.rpc().rename_app_file(&data).map(|()| None))))
            }),
            done: self.reloader(cx),
        };
        ask(self.client.clone(), asked, window, cx);
    }

    fn delete(&self, file: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.to_string();
        let asked = Asked {
            title: "Delete File",
            text: {
                let question = format!("Are you sure you want to delete {}?", name_of(&file));
                Rc::new(move |cx| {
                    let color = Colors::get(cx).secondary_text;
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(question.clone())
                        .child(div().text_sm().text_color(color).child("This action cannot be undone."))
                        .into_any_element()
                })
            },
            field: Field::None,
            yes: "Delete",
            act: Rc::new(move |_| {
                let data = CommandDeleteAppFileData { app_id: app.clone(), file_name: file.to_string() };
                Ok(Some(act(move |client| client.rpc().delete_app_file(&data).map(|()| None))))
            }),
            done: self.reloader(cx),
        };
        ask(self.client.clone(), asked, window, cx);
    }
}

/// On a thread that may wait.
fn add(client: &Client, app: &str, path: &Path) -> Result<(), RpcError> {
    let failed = |error: std::io::Error| RpcError::Remote(format!("{}: {error}", path.display()));
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = path.metadata().map_err(failed)?.len();
    if size > MAX_SIZE {
        let limit = parts::format_size(MAX_SIZE);
        return Err(RpcError::Remote(format!("File size exceeds maximum allowed size of {limit}: {name}")));
    }
    let data64 = BASE64_STANDARD.encode(std::fs::read(path).map_err(failed)?);
    client.rpc().write_app_file(&CommandWriteAppFileData {
        app_id: app.into(),
        file_name: format!("{FOLDER}{name}"),
        data64,
    })
}

fn shown(entries: Vec<DirEntryOut>) -> Vec<DirEntryOut> {
    let mut files: Vec<_> = entries.into_iter().filter(|entry| !entry.dir && entry.name.starts_with(FOLDER)).collect();
    files.sort_by_cached_key(|file| (file.name.to_lowercase(), file.name.clone()));
    files
}

fn name_of(file: &str) -> &str {
    file.strip_prefix(FOLDER).unwrap_or(file)
}

impl Files {
    fn render_file(&self, file: &DirEntryOut, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let is_fixed = READ_ONLY.contains(&file.name.as_str());
        let name = SharedString::from(name_of(&file.name).to_string());
        let size = parts::format_size(u64::try_from(file.size).unwrap_or_default());
        let row = div()
            .id(SharedString::from(file.name.clone()))
            .test_support()
            .role(Role::ListItem)
            .aria_label(name.clone())
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .p_2()
            .rounded(cx.theme().radius)
            .bg(colors.panel)
            .border_1()
            .border_color(colors.border)
            .hover(|row| row.bg(colors.hover))
            .child(icon("file").text_color(colors.secondary_text))
            .child(div().flex_1().min_w_0().child(div().truncate().font_weight(FontWeight::MEDIUM).child(name)).child(
                div().flex().gap_2().text_xs().text_color(colors.secondary_text).child(size).when(is_fixed, |row| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_color(colors.warning)
                            .child(icon("lock").xsmall())
                            .child("Generated by framework (read-only)"),
                    )
                }),
            ))
            .child(div().text_xs().text_color(colors.secondary_text).child(file.modified.clone()));
        if is_fixed {
            return row;
        }
        let (of_row, of_button) = (file.name.clone(), file.name.clone());
        row.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.show_menu(&of_row, event.position, window, cx);
            }),
        )
        .child(parts::icon_button("options", "ellipsis-vertical", "File options").on_click(cx.listener(
            move |this, event: &ClickEvent, window, cx| this.show_menu(&of_button, event.position(), window, cx),
        )))
    }
}

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let list = if !self.files.is_empty() {
            div().flex().flex_col().gap_1().children(self.files.iter().map(|file| self.render_file(file, cx)))
        } else {
            let empty = div().py_12().flex().flex_col().items_center().gap_3().text_color(colors.secondary_text);
            if self.is_loading {
                empty.child("Loading files...")
            } else {
                empty
                    .child(icon("file").size(px(36.0)).text_color(colors.secondary_text.opacity(0.5)))
                    .child("No files yet. Drag and drop files here or click \"Add File\" to get started.")
            }
        };
        let accent = colors.accent;
        div()
            .id("files")
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .border_2()
            .border_dashed()
            .border_color(transparent_black())
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(accent.opacity(0.05)).border_color(accent))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add(paths.paths().to_vec(), cx)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_lg().font_weight(FontWeight::SEMIBOLD).child("Static Files"))
                    .child(
                        parts::icon_button("refresh", "arrows-rotate", "Refresh file list")
                            .disabled(self.is_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("add")
                            .primary()
                            .small()
                            .icon(icon("plus"))
                            .label("Add File")
                            .disabled(self.is_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.pick(cx))),
                    ),
            )
            .children(self.error.clone().map(|error| parts::note(error, colors.error, colors.error, cx)))
            .child(parts::note(
                format!(
                    "Drag and drop files here or click \"Add File\". Maximum file size: {}",
                    parts::format_size(MAX_SIZE)
                ),
                colors.link,
                colors.secondary_text,
                cx,
            ))
            .child(div().id("file-list").flex_1().min_h_0().overflow_y_scroll().child(list))
    }
}

#[cfg(test)]
mod tests {
    use wave_backend::rpc::DirEntryOut;

    use super::{name_of, shown};

    #[test]
    fn only_static_files_are_shown_and_in_order() {
        let entry = |name: &str, dir| DirEntryOut { name: name.into(), dir, ..Default::default() };
        let files = shown(vec![
            entry("app.go", false),
            entry("static", true),
            entry("static/b.png", false),
            entry("static/A.png", false),
            entry("static/more", true),
        ]);
        let names: Vec<_> = files.iter().map(|file| name_of(&file.name)).collect();
        assert_eq!(names, ["A.png", "b.png"]);
    }
}
