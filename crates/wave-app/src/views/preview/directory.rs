//! What is in a directory: a table that is sorted, searched by typing and used
//! from the keyboard, and where files are made, renamed, deleted and dropped.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use wave_backend::rpc::{
    CommandDeleteFileData, CommandFileCopyData, FileBookmark, FileCopyOpts, FileInfo, FileListData,
};
use wave_backend::{Client, Meta, RpcError};

use super::listing::{Column, Order, PARENT, arrange};
use super::{FILE_TIMEOUT, PreviewView, Problem, at, bookmarks};
use crate::files::{self, DragLabel, DraggedFile, base_name, is_local, join, shell_quote, uri};
use crate::icons::icon;
use crate::menu::Menu;
use crate::pane::{FirstClick as _, PaneEvent, Placement};
use crate::state::{AppState, call};
use crate::theme::Colors;

const ROW: Pixels = px(24.0);
const ICON_COLUMN: f32 = 25.0;
/// Of a row, at both ends.
const PADDING: f32 = 6.0;
const PAGE: isize = 20;
/// Copies between computers take as long as they take.
const COPY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(365 * 24 * 60 * 60);

struct Resize {
    column: usize,
    from: Pixels,
    width: f32,
}

/// The small dialog that asks for a name.
struct NameInput {
    title: &'static str,
    /// The one to rename.
    old: Option<FileInfo>,
    input: Entity<InputState>,
    _events: Subscription,
}

/// What has to be copied into the directory, and how.
#[derive(Clone)]
struct Copying {
    sources: Vec<String>,
    overwrite: bool,
    merge: bool,
}

pub struct DirectoryView {
    preview: WeakEntity<PreviewView>,
    client: Client,
    info: FileInfo,
    connection: String,
    entries: Vec<FileInfo>,
    /// Places in `entries`.
    shown: Vec<usize>,
    shows_hidden: bool,
    order: Order,
    search: String,
    is_searching: bool,
    selected: usize,
    widths: [f32; 5],
    resize: Option<Resize>,
    name: Option<NameInput>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    listing: Task<()>,
}

impl Focusable for DirectoryView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.as_ref().map_or_else(|| self.focus.clone(), |name| name.input.focus_handle(cx))
    }
}

impl DirectoryView {
    pub fn new(
        preview: WeakEntity<PreviewView>,
        client: Client,
        info: FileInfo,
        connection: String,
        shows_hidden: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let order = Order::of_setting(&AppState::config(cx).settings.preview_defaultsort);
        let mut this = Self {
            preview,
            client,
            info,
            connection,
            entries: Vec::new(),
            shown: Vec::new(),
            shows_hidden,
            order,
            search: String::new(),
            is_searching: false,
            selected: 0,
            widths: Column::ALL.map(Column::width),
            resize: None,
            name: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            listing: Task::ready(()),
        };
        this.list(cx);
        this
    }

    /// Another directory, or the same one again.
    pub fn set_directory(&mut self, info: FileInfo, connection: String, cx: &mut Context<Self>) {
        if (&info.path, &connection) != (&self.info.path, &self.connection) {
            (self.entries, self.shown, self.selected) = (Vec::new(), Vec::new(), 0);
            (self.search, self.is_searching, self.name) = (String::new(), false, None);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        (self.info, self.connection) = (info, connection);
        self.list(cx);
        cx.notify();
    }

    pub fn set_shows_hidden(&mut self, shows_hidden: bool, cx: &mut Context<Self>) {
        self.shows_hidden = shows_hidden;
        self.arrange(cx);
    }

    /// Opens or ends the search; whether there was something to do.
    pub fn set_search(&mut self, is_searching: bool, cx: &mut Context<Self>) -> bool {
        let had_search = self.is_searching || !self.search.is_empty();
        if !is_searching && self.name.take().is_some() {
            cx.notify();
            return true;
        }
        self.is_searching = is_searching;
        if !is_searching {
            self.search.clear();
        }
        self.arrange(cx);
        is_searching || had_search
    }

    fn list(&mut self, cx: &mut Context<Self>) {
        let request = FileListData { path: uri(&self.info.path, &self.connection), opts: None };
        let listed = call(&self.client, move |client| {
            let mut entries = Vec::new();
            for part in client.rpc().timeout(FILE_TIMEOUT).file_list_stream(&request)? {
                entries.extend(part?.file_info.into_iter().flatten().filter(|entry| !entry.name.is_empty()));
            }
            Ok(entries)
        });
        self.listing = cx.spawn(async move |this, cx| {
            let listed = listed.await;
            let _ = this.update(cx, |this, cx| this.on_listed(listed, cx));
        });
    }

    fn on_listed(&mut self, listed: Result<Vec<FileInfo>, RpcError>, cx: &mut Context<Self>) {
        let mut entries = listed.unwrap_or_else(|error| {
            self.report(Problem::error("Cannot Read Directory", error), cx);
            Vec::new()
        });
        if !self.info.dir.is_empty() && self.info.dir != self.info.path {
            entries.push(FileInfo {
                name: PARENT.into(),
                path: self.info.dir.clone(),
                is_dir: true,
                mod_time: Timestamp::now().as_millisecond(),
                size: -1,
                mime_type: "directory".into(),
                ..Default::default()
            });
        }
        let selected = self.selected().map(|entry| entry.path.clone());
        self.entries = entries;
        self.arrange(cx);
        if let Some(at) = selected.and_then(|path| self.shown.iter().position(|at| self.entries[*at].path == path)) {
            self.selected = at;
        }
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        self.shown = arrange(&self.entries, &self.search, self.shows_hidden, self.order);
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
        cx.notify();
    }

    fn selected(&self) -> Option<&FileInfo> {
        self.shown.get(self.selected).map(|at| &self.entries[*at])
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        self.selected = at.min(self.shown.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn report(&self, problem: Problem, cx: &mut Context<Self>) {
        let _ = self.preview.update(cx, |preview, cx| preview.show_problem(problem, cx));
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected().cloned() else { return };
        let in_new_block = AppState::config(cx).settings.preview_openfileinnewblock && !entry.is_dir;
        self.set_search(false, cx);
        let connection = self.connection.clone();
        let _ = self.preview.update(cx, |preview, cx| {
            if !in_new_block {
                return preview.go(&entry.path, cx);
            }
            let meta = [("view", "preview".to_string()), ("file", entry.path), ("connection", connection)];
            let meta: Meta = meta.into_iter().map(|(key, value)| (key.to_string(), value.into())).collect();
            cx.emit(PaneEvent::Open(meta, Placement::Auto));
        });
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.platform {
            return;
        }
        let is_plain = !modifiers.alt && !modifiers.shift;
        let last = self.shown.len().saturating_sub(1);
        let has_quick_look = cfg!(target_os = "macos") && is_local(&self.connection);
        match keystroke.key.as_str() {
            "up" if is_plain => self.select(self.selected.saturating_sub(1), cx),
            "down" if is_plain => self.select(self.selected + 1, cx),
            "pageup" if is_plain => self.select(self.selected.saturating_add_signed(-PAGE), cx),
            "pagedown" if is_plain => self.select(self.selected.saturating_add_signed(PAGE), cx),
            "home" if is_plain => self.select(0, cx),
            "end" if is_plain => self.select(last, cx),
            "enter" if is_plain => self.open_selected(cx),
            "escape" => {
                if !self.set_search(false, cx) {
                    return;
                }
            }
            "backspace" => {
                self.search.pop();
                self.arrange(cx);
            }
            "space" if is_plain && self.search.is_empty() && has_quick_look => {
                if let Some(entry) = self.selected() {
                    files::quick_look(&entry.path);
                }
            }
            _ => {
                let Some(typed) = keystroke.key_char.as_ref().filter(|typed| !typed.chars().any(char::is_control))
                else {
                    return;
                };
                self.search.push_str(&typed.to_lowercase());
                self.arrange(cx);
            }
        }
        cx.stop_propagation();
    }

    /// Asks `wavesrv` to change something, and shows the directory after it.
    fn work(
        &self,
        title: &'static str,
        ask: impl FnOnce(&Client) -> Result<(), RpcError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let done = call(&self.client, ask);
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = done {
                    this.report(Problem::error(title, error), cx);
                }
                this.list(cx);
            });
        })
        .detach();
    }

    fn ask_name(&mut self, title: &'static str, old: Option<FileInfo>, window: &mut Window, cx: &mut Context<Self>) {
        let name = old.as_ref().map(|old| old.name.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_name(window, cx);
            }
        });
        window.focus(&input.focus_handle(cx), cx);
        self.name = Some(NameInput { title, old, input, _events: events });
        cx.notify();
    }

    fn close_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.name = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(NameInput { title, old, input, .. }) = &self.name else { return };
        let (title, old, name) = (*title, old.clone(), input.read(cx).value().trim().to_string());
        self.close_name(window, cx);
        if name.is_empty() || old.as_ref().is_some_and(|old| old.name == name) {
            return;
        }
        let (path, connection) = (join(&self.info.path, &name), self.connection.clone());
        match old {
            Some(old) => {
                let slash = if old.is_dir { "/" } else { "" };
                let request = CommandFileCopyData {
                    src_uri: format!("{}{slash}", uri(&old.path, &connection)),
                    dest_uri: uri(&path, &connection),
                    opts: None,
                };
                self.work("Rename Failed", move |client| client.rpc().file_move(&request), cx);
            }
            None if title == NEW_FOLDER => {
                self.work("New Folder Failed", move |client| client.rpc().file_mkdir(&at(&path, &connection)), cx);
            }
            None => self.work("New File Failed", move |client| client.rpc().file_create(&at(&path, &connection)), cx),
        }
    }

    fn ask_delete(&mut self, entry: &FileInfo, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let (path, name, is_dir) = (uri(&entry.path, &self.connection), &entry.name, entry.is_dir);
        let (title, text, choice) = if is_dir {
            let text = format!("Deleting the directory “{name}” deletes everything in it too. Proceed?");
            ("Confirm Delete Directory", text, "Delete Recursively")
        } else {
            ("Confirm Delete File", format!("“{name}” will be deleted. Proceed?"), "Delete")
        };
        let question = Problem::question(title, text).choice(choice, move |_, cx| {
            let request = CommandDeleteFileData { path: path.clone(), recursive: is_dir };
            let _ = this.update(cx, |this, cx| {
                let ask = move |client: &Client| client.rpc().timeout(FILE_TIMEOUT).file_delete(&request);
                this.work("Delete Failed", ask, cx);
            });
        });
        self.report(question, cx);
    }

    /// Copies one after another, and asks when something is in the way.
    fn copy(&mut self, copying: Copying, cx: &mut Context<Self>) {
        let target = uri(&self.info.path, &self.connection);
        let mut left = copying.clone();
        let copied = blocking::unblock({
            let client = self.client.clone();
            move || {
                while let Some(source) = left.sources.first() {
                    let options = FileCopyOpts {
                        overwrite: left.overwrite,
                        merge: left.merge,
                        timeout: COPY_TIMEOUT.as_millis() as i64,
                        ..Default::default()
                    };
                    let request =
                        CommandFileCopyData { src_uri: source.clone(), dest_uri: target.clone(), opts: Some(options) };
                    if let Err(error) = client.rpc().timeout(COPY_TIMEOUT).file_copy(&request) {
                        return Err((left, error.to_string()));
                    }
                    left.sources.remove(0);
                    // The answer was for the one that was in the way.
                    (left.overwrite, left.merge) = (false, false);
                }
                Ok(())
            }
        });
        cx.spawn(async move |this, cx| {
            let copied = copied.await;
            let _ = this.update(cx, |this, cx| {
                if let Err((left, error)) = copied {
                    let problem = this.copy_problem(left, &error, cx);
                    this.report(problem, cx);
                }
                this.list(cx);
            });
        })
        .detach();
    }

    fn copy_problem(&self, left: Copying, error: &str, cx: &Context<Self>) -> Problem {
        const IN_THE_WAY: [&str; 2] = [
            "set overwrite flag to delete the existing file",
            "set overwrite flag to delete the existing contents or set merge flag to merge the contents",
        ];
        if !IN_THE_WAY.iter().any(|text| error.contains(text)) {
            return Problem::error("Copy Failed", error);
        }
        let retry = |overwrite: bool| {
            let (this, copying) = (cx.weak_entity(), Copying { overwrite, merge: !overwrite, ..left.clone() });
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.copy(copying.clone(), cx));
            }
        };
        let text = "This copy operation will overwrite an existing file. Would you like to continue?";
        Problem::question("Confirm Overwrite File(s)", text)
            .choice("Delete Then Copy", retry(true))
            .choice("Sync", retry(false))
    }

    fn drop_files(&mut self, sources: Vec<String>, cx: &mut Context<Self>) {
        self.copy(Copying { sources, overwrite: false, merge: false }, cx);
    }

    fn new_menu(cx: &Context<Self>) -> Menu {
        let new = |title: &'static str| {
            let this = cx.weak_entity();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.ask_name(title, None, window, cx));
            }
        };
        Menu::new().item(NEW_FILE, new(NEW_FILE)).item(NEW_FOLDER, new(NEW_FOLDER))
    }

    fn show_menu(&mut self, entry: Option<&FileInfo>, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let emit = self.preview.update(cx, |_, cx| PreviewView::emit(cx));
        let Ok(emit) = emit else { return };
        let menu = Self::new_menu(cx);
        let Some(entry) = entry else {
            let open = files::open_menu(&self.info, &self.connection, &self.client, &emit);
            return menu.separator().section(open).show(at, window, cx);
        };
        let (rename, delete) = (cx.weak_entity(), cx.weak_entity());
        let (renamed, deleted) = (entry.clone(), entry.clone());
        let copy = |text: String| {
            move |_: &mut Window, cx: &mut App| cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
        };
        let name = base_name(&entry.path);
        let bookmark = FileBookmark {
            bookmark_type: if entry.is_dir { bookmarks::FOLDER } else { bookmarks::FILE }.into(),
            label: name.into(),
            path: entry.path.clone(),
            connection: self.connection.clone(),
            ..Default::default()
        };
        // The way up is listed without the directory it is in.
        let opened = FileInfo {
            dir: if entry.dir.is_empty() { self.info.path.clone() } else { entry.dir.clone() },
            ..entry.clone()
        };
        let defaults = self.preview.update(cx, |preview, cx| preview.default_menu(cx)).unwrap_or_default();
        menu.item("Rename", move |window, cx| {
            let _ = rename.update(cx, |this, cx| this.ask_name("Rename", Some(renamed.clone()), window, cx));
        })
        .separator()
        .item("Copy File Name", copy(name.into()))
        .item("Copy Full File Name", copy(entry.path.clone()))
        .item("Copy File Name (Shell Quoted)", copy(shell_quote(name)))
        .item("Copy Full File Name (Shell Quoted)", copy(shell_quote(&entry.path)))
        .separator()
        .item("Add to Bookmarks", move |_, cx| bookmarks::add(bookmark.clone(), cx))
        .separator()
        .section(files::open_menu(&opened, &self.connection, &self.client, &emit))
        .separator()
        .submenu("Default Settings", defaults)
        .separator()
        .item("Delete", move |_, cx| {
            let _ = delete.update(cx, |this, cx| this.ask_delete(&deleted, cx));
        })
        .show(at, window, cx);
    }

    fn render_head(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let cells = Column::ALL.into_iter().enumerate().map(|(at, column)| {
            let is_sorted = self.order.column == column;
            let direction = if self.order.is_descending { "chevron-down" } else { "chevron-up" };
            let width = self.widths[at];
            div()
                .w(px(width))
                .flex_none()
                .flex()
                .child(
                    div()
                        .id(("column", at))
                        .role(Role::ColumnHeader)
                        .aria_label(column.label())
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .py_0p5()
                        .cursor_pointer()
                        .child(div().truncate().child(column.label()))
                        .when(is_sorted, |this| this.child(icon(direction).size_3().flex_none()))
                        .ignore_first_click()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.order = this.order.clicked(column);
                            this.arrange(cx);
                        })),
                )
                .child(
                    div()
                        .id(("column-edge", at))
                        .w(px(12.0))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .py_0p5()
                        .cursor_col_resize()
                        .child(div().w_px().h_full().bg(colors.border))
                        .ignore_first_click()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                this.resize = Some(Resize { column: at, from: event.position.x, width });
                                cx.stop_propagation();
                            }),
                        ),
                )
        });
        div()
            .flex_none()
            .flex()
            .px(px(PADDING + 5.0))
            .py_1()
            .text_xs()
            .border_b_1()
            .border_color(colors.border)
            .child(div().w(px(ICON_COLUMN)).flex_none())
            .children(cells)
    }

    fn render_row(&self, at: usize, now: Timestamp, zone: &TimeZone, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let entry = &self.entries[self.shown[at]];
        let is_selected = at == self.selected;
        let quiet = if is_selected { colors.text } else { colors.secondary_text };
        let (icon_name, icon_color) = files::look(&entry.mime_type, &AppState::config(cx), cx);
        let mono = cx.theme().mono_font_family.clone();
        let cells = Column::ALL.into_iter().enumerate().map(|(column_at, column)| {
            let cell = div().w(px(self.widths[column_at])).flex_none().px_1().overflow_hidden();
            let small = |cell: Div, text: String| {
                cell.child(div().truncate().font_family(mono.clone()).text_size(px(11.0)).text_color(quiet).child(text))
            };
            match column {
                Column::Name => cell.child(div().truncate().font_weight(FontWeight::MEDIUM).child(entry.name.clone())),
                Column::Mode => small(cell, entry.mode_str.clone()),
                Column::Modified => small(cell, files::time_text(entry.mod_time, now, zone)),
                Column::Size => small(cell.text_right(), files::size_text(entry.size)),
                Column::Type => {
                    let text = files::clean_mime_type(&entry.mime_type).to_string();
                    cell.child(div().truncate().text_color(quiet).child(text))
                }
            }
        });
        let dragged = DraggedFile {
            uri: uri(&entry.path, &self.connection),
            name: entry.name.clone(),
            path: entry.path.clone(),
            parent: self.info.path.clone(),
            connection: self.connection.clone(),
            is_dir: entry.is_dir,
            mime_type: entry.mime_type.clone(),
        };
        let shown = entry.clone();
        let row = div()
            .id(("entry", at))
            .role(Role::Row)
            .aria_label(entry.name.clone())
            .test_support()
            .aria_selected(is_selected)
            .h(ROW)
            .w_full()
            .px(px(PADDING))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .text_xs()
            .map(|row| match (is_selected, at % 2) {
                (true, _) => row.bg(colors.accent.opacity(0.5)),
                (false, 0) => row.bg(colors.text.opacity(0.06)).hover(|row| row.bg(colors.highlight)),
                _ => row.hover(|row| row.bg(colors.highlight)),
            })
            .child(
                div().w(px(ICON_COLUMN)).flex_none().px_1().child(icon(&icon_name).size_3p5().text_color(icon_color)),
            )
            .children(cells)
            .ignore_first_click()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.selected = at;
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.selected = at;
                    this.open_selected(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.selected = at;
                    cx.notify();
                    this.show_menu(Some(&shown), event.position, window, cx);
                }),
            )
            .on_drag(dragged, |file, _, _, cx| cx.new(|_| DragLabel::new(file)));
        div().w_full().px(px(5.0)).child(row).into_any_element()
    }

    fn render_name(&self, name: &NameInput, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        div().absolute().inset_0().flex().items_center().justify_center().child(
            div()
                .id("entry-name")
                .role(Role::Dialog)
                .aria_label(name.title)
                .test_support()
                .occlude()
                .w(px(260.0))
                .max_w(relative(0.9))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(10.0))
                .rounded(px(4.0))
                .bg(colors.modal)
                .border_1()
                .border_color(colors.border)
                .shadow_lg()
                .text_sm()
                .child(name.title)
                .child(Input::new(&name.input).small().aria_label("Name"))
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(
                            Button::new("entry-name-save")
                                .primary()
                                .small()
                                .label("Save")
                                .on_click(cx.listener(|this, _, window, cx| this.save_name(window, cx))),
                        )
                        .child(
                            Button::new("entry-name-cancel")
                                .outline()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| this.close_name(window, cx))),
                        ),
                )
                .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close_name(window, cx))),
        )
    }

    fn render_search(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.is_searching && self.search.is_empty() {
            return None;
        }
        let text = match self.search.as_str() {
            "" => "Type to search (Esc to cancel)".to_string(),
            search => format!("Searching for “{search}”"),
        };
        let close = div()
            .id("directory-search-close")
            .role(Role::Button)
            .aria_label("End Search")
            .test_support()
            .cursor_pointer()
            .child(icon("xmark").size_3p5())
            .ignore_first_click()
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_search(false, cx);
            }));
        Some(
            div()
                .id("directory-search")
                .aria_label(text.clone())
                .flex_none()
                .flex()
                .items_center()
                .mx(px(5.0))
                .my_0p5()
                .px_2()
                .py_1()
                .rounded(px(3.0))
                .bg(Colors::get(cx).warning)
                .text_color(black())
                .text_xs()
                .child(div().flex_1().child(text))
                .child(close),
        )
    }
}

const NEW_FILE: &str = "New File";
const NEW_FOLDER: &str = "New Folder";

impl Render for DirectoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let width = ICON_COLUMN + 2.0 * (PADDING + 5.0) + self.widths.iter().sum::<f32>();
        let rows = cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
            let (now, zone) = (Timestamp::now(), TimeZone::system());
            range.map(|at| this.render_row(at, now, &zone, cx)).collect()
        });
        let list = uniform_list("entries", self.shown.len(), rows).track_scroll(&self.scroll).size_full().pb(px(5.0));
        let table = div()
            .min_w(px(width))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_head(cx))
            .children(self.render_search(cx))
            .child(
                div()
                    .id("directory-rows")
                    .role(Role::Table)
                    .aria_label("Files")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .child(list),
            );
        let (parent, connection) = (self.info.path.clone(), self.connection.clone());
        let name = self.name.as_ref().map(|name| self.render_name(name, cx).into_any_element());
        div()
            .id("directory")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(Resize { column, from, width }) = &this.resize else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    return this.resize = None;
                }
                let wanted = width + f32::from(event.position.x - *from);
                this.widths[*column] = wanted.max(Column::ALL[*column].min_width());
                cx.notify();
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.resize = None))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.show_menu(None, event.position, window, cx);
                }),
            )
            .can_drop(move |dragged, _, _| match dragged.downcast_ref::<DraggedFile>() {
                Some(file) => file.parent != parent || file.connection != connection,
                None => dragged.is::<ExternalPaths>(),
            })
            .drag_over::<DraggedFile>(move |style, _, _, _| style.bg(colors.highlight))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(colors.highlight))
            .on_drop(cx.listener(|this, file: &DraggedFile, _, cx| this.drop_files(vec![file.uri.clone()], cx)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| {
                let sources = dropped.paths().iter().map(|path| uri(&path.to_string_lossy(), "")).collect();
                this.drop_files(sources, cx);
            }))
            .child(div().id("directory-wide").size_full().overflow_x_scroll().restrict_scroll_to_axis().child(table))
            .vertical_scrollbar(&self.scroll)
            .children(name)
    }
}
