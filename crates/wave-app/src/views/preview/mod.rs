//! Files and directories: what a block's `file` is, on the computer of its
//! `connection`, in the view that fits it.

mod bookmarks;
mod checks;
mod commands;
mod csv;
mod directory;
mod editor;
mod edits;
mod find;
mod history;
mod image;
mod kind;
pub mod language;
mod listing;
mod media;
pub mod minimap;
mod open;
mod problem;
mod prompt;

use std::rc::Rc;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::{Value, json};
use wave_backend::rpc::{ConnExtData, ConnStatus, FileBookmark, FileData, FileInfo, event};
use wave_backend::{Client, Meta};

pub use self::editor::FONT_SIZE;
pub use self::kind::language;
pub use self::problem::Problem;

use self::csv::CsvView;
use self::directory::DirectoryView;
use self::editor::{EditorEvent, TextEditor};
use self::image::ImageView;
use self::kind::Kind;
use self::media::MediaView;
use self::open::{OpenEvent, OpenFile};
use crate::backend::BlockName;
use crate::files::{self, Emit, base_name, is_local, uri};
use crate::icons::icon;
use crate::markdown::{MarkdownEvent, MarkdownOptions, MarkdownView, Pictures};
use crate::menu::Menu;
use crate::pane::{BlockMeta, Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, Listener, call, listen};
use crate::theme::Colors;

/// Files may be far away and large.
const FILE_TIMEOUT: Duration = Duration::from_secs(60);
const CONTEXT: &str = "Preview";
const FONT_SIZES: std::ops::RangeInclusive<u32> = 6..=18;

gpui_kit::actions!(preview, [GoBack, GoForward, GoUp, OpenPath, ToggleEdit, SaveFile, RevertFile]);

/// Wave's shortcuts for files: Command on macOS, Alt elsewhere.
#[cfg(target_os = "macos")]
const KEYS: [&str; 7] = ["cmd-left", "cmd-right", "cmd-up", "cmd-o", "cmd-e", "cmd-s", "cmd-r"];
#[cfg(not(target_os = "macos"))]
const KEYS: [&str; 7] = ["alt-left", "alt-right", "alt-up", "alt-o", "alt-e", "alt-s", "alt-r"];

pub fn key_bindings() -> Vec<KeyBinding> {
    let [left, right, up, open, edit, save, revert] = KEYS;
    let mut bindings = commands::key_bindings();
    bindings.extend([
        KeyBinding::new(left, GoBack, Some(CONTEXT)),
        KeyBinding::new(right, GoForward, Some(CONTEXT)),
        KeyBinding::new(up, GoUp, Some(CONTEXT)),
        KeyBinding::new(open, OpenPath, Some(CONTEXT)),
        KeyBinding::new(edit, ToggleEdit, Some(CONTEXT)),
        KeyBinding::new(save, SaveFile, Some(CONTEXT)),
        KeyBinding::new("ctrl-s", SaveFile, Some(CONTEXT)),
        KeyBinding::new(revert, RevertFile, Some(CONTEXT)),
    ]);
    bindings
}

/// What the metadata asks for.
#[derive(Clone, PartialEq, Default)]
struct Wanted {
    path: String,
    connection: String,
    edit: bool,
}

impl Wanted {
    fn of(meta: &BlockMeta) -> Self {
        let path = match meta.text("file").trim() {
            "" => "~",
            path => path,
        };
        Self {
            path: path.into(),
            connection: meta.text("connection").into(),
            edit: meta.get("edit").unwrap_or_default(),
        }
    }
}

/// A place in a file that a bookmark leads to.
#[derive(Clone, Default)]
struct Position {
    anchor: String,
    line: i64,
}

enum Content {
    Loading,
    Message(SharedString),
    Directory(Entity<DirectoryView>),
    Markdown(Entity<MarkdownView>),
    Table(Entity<CsvView>),
    Image(Entity<ImageView>),
    Media(Entity<MediaView>),
    Editor(Entity<TextEditor>),
}

/// The text of a file, as far as a view needs it.
#[derive(Clone, Default)]
struct FileText {
    text: SharedString,
    /// Not UTF-8: writing it back would destroy it.
    is_lossy: bool,
}

struct Loaded {
    info: FileInfo,
    text: Option<Result<FileText, String>>,
}

enum LoadError {
    Connection(String),
    File(String),
}

pub struct PreviewView {
    client: Client,
    block: BlockName,
    meta: Entity<BlockMeta>,
    focus: FocusHandle,
    wanted: Wanted,
    info: Option<FileInfo>,
    text: Option<FileText>,
    /// What was typed and not saved, while the preview of it is shown.
    draft: Option<SharedString>,
    is_unsaved: bool,
    content: Content,
    /// Whether another try may help once the connection is there.
    has_failed: bool,
    problem: Option<Problem>,
    open: Option<(Entity<OpenFile>, Subscription)>,
    position: Option<Position>,
    /// The home directory on the connection's computer.
    home: String,
    shows_hidden: bool,
    is_visible: bool,
    loading: Task<()>,
    saving: Task<()>,
    asking_home: Task<()>,
    _content_events: Option<Subscription>,
    _connection_events: Option<Listener>,
    _events: [Subscription; 2],
}

impl EventEmitter<PaneEvent> for PreviewView {}

impl Focusable for PreviewView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if let Some((open, _)) = &self.open {
            return open.focus_handle(cx);
        }
        match &self.content {
            Content::Directory(view) => view.focus_handle(cx),
            Content::Editor(view) => view.focus_handle(cx),
            Content::Markdown(view) => view.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| PreviewView::new(context, window, cx))))
}

/// On a thread that may wait.
fn read(client: &Client, wanted: &Wanted, block: &BlockName) -> Result<Loaded, LoadError> {
    let Wanted { path, connection, edit } = wanted;
    if !is_local(connection) {
        let request = ConnExtData { conn_name: connection.clone(), log_block_id: block.wait().unwrap_or_default() };
        let ensured = client.rpc().timeout(FILE_TIMEOUT).conn_ensure(&request);
        ensured.map_err(|error| LoadError::Connection(error.to_string()))?;
    }
    let info = client.rpc().timeout(FILE_TIMEOUT).file_info(&at(path, connection));
    let info = info.and_then(|info| info.ok_or_else(|| wave_backend::RpcError::Remote("no such file".into())));
    let info = info.map_err(|error| LoadError::File(error.to_string()))?;
    let needs_text = matches!(Kind::of(&info, *edit), Ok(Kind::Markdown | Kind::Table | Kind::Text));
    let text = needs_text.then(|| if info.not_found { Ok(FileText::default()) } else { read_text(client, wanted) });
    Ok(Loaded { info, text })
}

fn at(path: &str, connection: &str) -> FileData {
    let info = FileInfo { path: uri(path, connection), ..Default::default() };
    FileData { info: Some(info), ..Default::default() }
}

fn read_text(client: &Client, wanted: &Wanted) -> Result<FileText, String> {
    let file = client.rpc().timeout(FILE_TIMEOUT).file_read(&at(&wanted.path, &wanted.connection));
    let file = file.map_err(|error| error.to_string())?.unwrap_or_default();
    let bytes = BASE64_STANDARD.decode(file.data64).map_err(|error| error.to_string())?;
    Ok(match String::from_utf8(bytes) {
        Ok(text) => FileText { text: text.into(), is_lossy: false },
        Err(error) => FileText { text: String::from_utf8_lossy(error.as_bytes()).into_owned().into(), is_lossy: true },
    })
}

impl PreviewView {
    fn new(context: PaneContext, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let PaneContext { client, block, meta, .. } = context;
        let on_meta = cx.observe_in(&meta, window, |this, _, window, cx| this.follow(window, cx));
        let on_config = cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
            if matches!(event, AppEvent::Config) {
                cx.emit(PaneEvent::Changed);
                cx.notify();
            }
        });
        let shows_hidden = AppState::config(cx).settings.preview_showhiddenfiles.unwrap_or(true);
        let mut this = Self {
            client,
            block,
            wanted: Wanted::of(meta.read(cx)),
            meta,
            focus: cx.focus_handle(),
            info: None,
            text: None,
            draft: None,
            is_unsaved: false,
            content: Content::Loading,
            has_failed: false,
            problem: None,
            open: None,
            position: None,
            home: String::new(),
            shows_hidden,
            is_visible: true,
            loading: Task::ready(()),
            saving: Task::ready(()),
            asking_home: Task::ready(()),
            _content_events: None,
            _connection_events: None,
            _events: [on_meta, on_config],
        };
        this.on_connection(window, cx);
        this.load(window, cx);
        this
    }

    /// The metadata changed, here or elsewhere.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::Changed);
        cx.notify();
        let wanted = Wanted::of(self.meta.read(cx));
        if wanted == self.wanted {
            return;
        }
        let old = std::mem::replace(&mut self.wanted, wanted);
        let is_same_file = old.path == self.wanted.path && old.connection == self.wanted.connection;
        if is_same_file && self.info.is_some() {
            // Between the preview and the editor of what is here already.
            if let Content::Editor(editor) = &self.content {
                self.draft = self.is_unsaved.then(|| editor.read(cx).text(cx));
            }
            return self.build(window, cx);
        }
        (self.draft, self.is_unsaved, self.problem) = (None, false, None);
        if old.connection != self.wanted.connection {
            self.on_connection(window, cx);
        }
        self.load(window, cx);
    }

    /// Asks for the home directory of another computer, and hears when it is
    /// there again.
    fn on_connection(&mut self, window: &Window, cx: &mut Context<Self>) {
        let connection = self.wanted.connection.clone();
        self._connection_events = (!is_local(&connection)).then(|| {
            let handle = window.window_handle();
            let scope = format!("connection:{connection}");
            listen(cx, &self.client, event::CONNCHANGE, Some(&scope), move |this, event, cx| {
                let status: ConnStatus = serde_json::from_value(event.data.clone()).unwrap_or_default();
                if status.connected && this.has_failed {
                    this.has_failed = false;
                    let this = cx.entity();
                    cx.defer(move |cx| {
                        let _ = handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.load(window, cx)));
                    });
                }
            })
        });
        self.home.clear();
        self.ask_home(cx);
    }

    fn ask_home(&mut self, cx: &mut Context<Self>) {
        let connection = self.wanted.connection.clone();
        let home = call(&self.client, move |client| bookmarks::home(client, &connection));
        self.asking_home = cx.spawn(async move |this, cx| {
            let Ok(home) = home.await else { return };
            let _ = this.update(cx, |this, cx| {
                this.home = home;
                cx.emit(PaneEvent::Changed);
            });
        });
    }

    /// Also the refresh: what is shown stays until the answer is here.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (wanted, block) = (self.wanted.clone(), self.block.clone());
        let client = self.client.clone();
        let loaded = blocking::unblock(move || read(&client, &wanted, &block));
        self.loading = cx.spawn_in(window, async move |this, cx| {
            let loaded = loaded.await;
            let _ = this.update_in(cx, |this, window, cx| this.on_loaded(loaded, window, cx));
        });
    }

    fn on_loaded(&mut self, loaded: Result<Loaded, LoadError>, window: &mut Window, cx: &mut Context<Self>) {
        self.has_failed = loaded.is_err();
        match loaded {
            Ok(Loaded { info, text }) => {
                if self.home.is_empty() {
                    self.ask_home(cx);
                }
                self.info = Some(info);
                self.text = match text.transpose() {
                    Ok(text) => text,
                    Err(error) => {
                        self.problem = Some(Problem::error("File Read Failed", error));
                        None
                    }
                };
                self.build(window, cx);
            }
            Err(error) => {
                let (message, text) = match error {
                    LoadError::Connection(error) => (format!("Connection Error: {error}"), None),
                    LoadError::File(error) => (format!("Load Error: {error}"), Some(error)),
                };
                self.info = None;
                self.problem = text.map(|text| Problem::error("File Read Failed", text));
                self.show(Content::Message(message.into()), None, window, cx);
            }
        }
    }

    /// Shows the file that is here, in the view that is there if it can.
    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.info.clone() else { return };
        let kind = match Kind::of(&info, self.wanted.edit) {
            Ok(kind) => kind,
            Err(message) => return self.show(Content::Message(message.into()), None, window, cx),
        };
        let connection = self.wanted.connection.clone();
        let address = uri(&info.path, &connection);
        let saved = self.text.clone().unwrap_or_default();
        let shown = self.draft.clone().unwrap_or_else(|| saved.text.clone());
        let preview = cx.weak_entity();
        let is_read = self.text.is_some();
        match (kind, &self.content) {
            (Kind::Markdown | Kind::Table | Kind::Text, _) if !is_read => {
                self.show(Content::Message("The file could not be read.".into()), None, window, cx);
            }
            (Kind::Directory, Content::Directory(view)) => {
                view.update(cx, |view, cx| view.set_directory(info, connection, cx));
                self.place(window, cx);
            }
            (Kind::Directory, _) => {
                let shows_hidden = self.shows_hidden;
                let client = self.client.clone();
                let view = cx.new(|cx| DirectoryView::new(preview, client, info, connection, shows_hidden, window, cx));
                self.show(Content::Directory(view), None, window, cx);
            }
            (Kind::Markdown, Content::Markdown(view)) if view.read(cx).base() == info.dir => {
                view.update(cx, |view, cx| view.set_text(shown, cx));
                self.place(window, cx);
            }
            (Kind::Markdown, _) => {
                let pictures = Pictures { client: self.client.clone(), directory: info.dir.clone(), connection };
                let meta = Some(self.meta.clone());
                let options = MarkdownOptions { pictures: Some(pictures), scrolls: true, meta, ..Default::default() };
                let view = cx.new(|cx| MarkdownView::new(shown, options, cx));
                let events = cx.subscribe_in(&view, window, |this, _, MarkdownEvent::Link(url), window, cx| {
                    this.open_link(url, window, cx);
                });
                self.show(Content::Markdown(view), Some(events), window, cx);
            }
            (Kind::Table, _) => {
                let view = cx.new(|cx| CsvView::new(&shown, window, cx));
                self.show(Content::Table(view), None, window, cx);
            }
            (Kind::Image, _) if !crate::picture::is_known(&info.mime_type) => {
                self.show_media(address, &info, kind, window, cx)
            }
            (Kind::Image, Content::Image(view)) if view.read(cx).address() == address => {
                view.update(cx, |view, cx| view.load(cx));
            }
            (Kind::Image, _) => {
                let view = cx.new(|cx| ImageView::new(self.client.clone(), address, cx));
                self.show(Content::Image(view), None, window, cx);
            }
            (Kind::Pdf | Kind::Video | Kind::Audio, _) => {
                self.show_media(address, &info, kind, window, cx);
            }
            (Kind::Text, Content::Editor(editor)) if editor.read(cx).path() == info.path => {
                // A refresh leaves what was typed alone.
                editor.update(cx, |editor, cx| editor.set_saved(saved.text, window, cx));
                self.place(window, cx);
            }
            (Kind::Text, _) => {
                let is_read_only = info.read_only || saved.is_lossy;
                let options = editor::Options {
                    path: info.path.clone(),
                    mime_type: info.mime_type.clone(),
                    saved: saved.text,
                    shown,
                    is_read_only,
                    is_local: is_local(&connection),
                };
                let meta = self.meta.clone();
                let view = cx.new(|cx| TextEditor::new(options, meta, window, cx));
                let events = cx.subscribe(&view, |this, view, event, cx| match event {
                    EditorEvent::Edited => {
                        let is_unsaved = view.read(cx).is_unsaved(cx);
                        if this.is_unsaved != is_unsaved {
                            this.is_unsaved = is_unsaved;
                            cx.emit(PaneEvent::Changed);
                            cx.notify();
                        }
                    }
                });
                self.draft = None;
                self.show(Content::Editor(view), Some(events), window, cx);
            }
        }
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    fn show_media(
        &mut self,
        address: String,
        info: &FileInfo,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match MediaView::open(&self.client, address, info, kind, window, cx) {
            Ok(view) => {
                let events = cx.subscribe(&view, |_, _, _: &media::Focused, cx| cx.emit(PaneEvent::Focused));
                self.show(Content::Media(view), Some(events), window, cx);
            }
            Err(error) => self.show(Content::Message(format!("{error:#}").into()), None, window, cx),
        }
    }

    /// Puts another view into the pane; the keyboard follows if it was here.
    fn show(&mut self, content: Content, events: Option<Subscription>, window: &mut Window, cx: &mut Context<Self>) {
        let had_keyboard = self.focus.contains_focused(window, cx);
        self.content = content;
        self._content_events = events;
        self.show_page(cx);
        if had_keyboard && self.open.is_none() {
            window.focus(&self.focus_handle(cx), cx);
        }
        self.place(window, cx);
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    /// Goes to where a bookmark leads, once its file is there.
    fn place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.position.take() else { return };
        match &self.content {
            Content::Markdown(view) if !position.anchor.is_empty() => {
                view.update(cx, |view, cx| view.go_to(&position.anchor, cx));
            }
            Content::Editor(view) if position.line > 0 => {
                view.update(cx, |view, cx| view.go_to_line(position.line as u32, window, cx));
            }
            _ => {}
        }
    }

    pub fn show_problem(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.problem = Some(problem);
        self.show_page(cx);
        cx.notify();
    }

    fn close_problem(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        self.show_page(cx);
        cx.notify();
    }

    /// A web page lies over everything the app draws, so it goes away while
    /// something is open above it.
    fn show_page(&self, cx: &mut Context<Self>) {
        if let Content::Media(view) = &self.content {
            let is_visible = self.is_visible && self.open.is_none() && self.problem.is_none();
            view.update(cx, |view, cx| view.set_visible(is_visible, cx));
        }
    }

    fn emit(cx: &Context<Self>) -> Emit {
        let this = cx.weak_entity();
        Rc::new(move |event, _, cx| {
            let _ = this.update(cx, |_, cx| cx.emit(event));
        })
    }

    /// The path as `wavesrv` knows it.
    fn path(&self) -> &str {
        self.info.as_ref().map_or(&self.wanted.path, |info| &info.path)
    }

    /// Changes what is shown, after asking about what was typed and not saved.
    fn change(&mut self, changes: Meta, cx: &mut Context<Self>) {
        let is_other =
            |key: &str, now: &str| changes.get(key).is_some_and(|value| value.as_str().unwrap_or_default() != now);
        let leaves = is_other("file", &self.wanted.path) || is_other("connection", &self.wanted.connection);
        if !(self.is_unsaved && leaves) {
            return self.meta.update(cx, |meta, cx| meta.set(changes, cx));
        }
        let (this, meta) = (cx.weak_entity(), self.meta.clone());
        let name = base_name(self.path());
        let question = Problem::question("Unsaved Changes", format!("What you changed in {name} is not saved."));
        let question = question.choice("Discard Changes", move |_, cx| {
            let _ = this.update(cx, |this, _| (this.is_unsaved, this.draft) = (false, None));
            meta.update(cx, |meta, cx| meta.set(changes.clone(), cx));
        });
        self.show_problem(question, cx);
    }

    pub fn go(&mut self, path: &str, cx: &mut Context<Self>) {
        let changes = history::go(self.meta.read(cx).all(), &self.wanted.path, path);
        self.change(changes, cx);
    }

    fn step(&mut self, step: fn(&Meta, &str) -> Option<Meta>, cx: &mut Context<Self>) {
        let Some(mut changes) = step(self.meta.read(cx).all(), &self.wanted.path) else { return };
        changes.insert("edit".into(), false.into());
        self.change(changes, cx);
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.info.as_ref().map(|info| info.dir.clone()) else { return };
        if !parent.is_empty() && parent != self.path() {
            self.go(&parent, cx);
        }
    }

    fn set_edit(&mut self, edit: bool, cx: &mut Context<Self>) {
        self.meta.update(cx, |meta, cx| meta.set(Meta::from_iter([("edit".to_string(), edit.into())]), cx));
    }

    fn has_preview(&self) -> bool {
        self.info.as_ref().is_some_and(Kind::has_preview)
    }

    fn toggle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_some() {
            return self.close_open(window, cx);
        }
        let (client, connection) = (self.client.clone(), self.wanted.connection.clone());
        // Wave looks for names in the shown path, even when that is a file.
        let directory = match &self.info {
            Some(info) if !info.is_dir => info.dir.clone(),
            _ => self.path().to_string(),
        };
        let open = cx.new(|cx| OpenFile::new(client, connection, directory, window, cx));
        let events = cx.subscribe_in(&open, window, |this, _, event, window, cx| {
            this.close_open(window, cx);
            if let OpenEvent::Open(path) = event {
                this.go(path, cx);
            }
        });
        window.focus(&open.focus_handle(cx), cx);
        self.open = Some((open, events));
        self.show_page(cx);
        cx.notify();
    }

    fn close_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            window.focus(&self.focus_handle(cx), cx);
            self.show_page(cx);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (Content::Editor(editor), Some(info)) = (&self.content, &self.info) else { return };
        if !self.is_unsaved || info.read_only {
            return;
        }
        let text = editor.read(cx).text(cx);
        let (path, connection) = (info.path.clone(), self.wanted.connection.clone());
        let (data, is_new) = (text.clone(), info.not_found);
        let written = call(&self.client, move |client| {
            let file = FileData { data64: BASE64_STANDARD.encode(data.as_bytes()), ..at(&path, &connection) };
            client.rpc().timeout(FILE_TIMEOUT).file_write(&file)?;
            let info = is_new.then(|| client.rpc().timeout(FILE_TIMEOUT).file_info(&at(&path, &connection)));
            Ok(info.and_then(Result::ok).flatten())
        });
        let editor = editor.downgrade();
        self.saving = cx.spawn(async move |this, cx| {
            let written = written.await;
            let _ = this.update(cx, |this, cx| match written {
                Ok(info) => {
                    // Another file may be here by now.
                    let Content::Editor(current) = &this.content else { return };
                    if current.downgrade() != editor {
                        return;
                    }
                    this.info = info.or_else(|| this.info.take());
                    this.text = Some(FileText { text: text.clone(), is_lossy: false });
                    let _ = editor.update(cx, |editor, cx| editor.mark_saved(text, cx));
                    cx.emit(PaneEvent::Changed);
                }
                Err(error) => this.show_problem(Problem::error("Save Failed", error), cx),
            });
        });
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Editor(editor) = &self.content {
            editor.update(cx, |editor, cx| editor.revert(window, cx));
        }
    }

    fn open_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let is_web = url.contains("://") || url.starts_with("mailto:") || url.starts_with("tel:");
        if is_web {
            return files::open_link(url, &AppState::config(cx), &Self::emit(cx), window, cx);
        }
        let Some(info) = &self.info else { return };
        let path = url.split(['#', '?']).next().unwrap_or_default();
        if !path.is_empty() {
            let path = files::resolve(&info.dir, path);
            self.go(&path, cx);
        }
    }

    fn open_bookmark(&mut self, bookmark: &FileBookmark, window: &mut Window, cx: &mut Context<Self>) {
        self.position = (bookmark.bookmark_type == bookmarks::POSITION)
            .then(|| Position { anchor: bookmark.anchor.clone(), line: bookmark.line });
        let is_here = [self.path(), &self.wanted.path].contains(&bookmark.path.as_str());
        if bookmark.connection != self.wanted.connection {
            let meta = [("connection", json!(bookmark.connection)), ("file", json!(bookmark.path))];
            self.change(meta.into_iter().map(|(key, value)| (key.to_string(), value)).collect(), cx);
        } else if is_here {
            self.place(window, cx);
        } else {
            self.go(&bookmark.path, cx);
        }
    }

    fn add_bookmark(&mut self, cx: &mut Context<Self>) {
        let path = self.path().to_string();
        let name = base_name(&path).to_string();
        let (mut label, mut position) = (name.clone(), Position::default());
        let kind = match &self.content {
            Content::Directory(_) => bookmarks::FOLDER,
            Content::Markdown(view) => match view.read(cx).current_anchor(cx) {
                Some(anchor) => {
                    label = format!("{name} · §{}", anchor.trim_start_matches('#'));
                    position.anchor = anchor;
                    bookmarks::POSITION
                }
                None => bookmarks::FILE,
            },
            Content::Editor(view) => {
                position.line = i64::from(view.read(cx).line(cx));
                label = format!("{name} : L{}", position.line);
                bookmarks::POSITION
            }
            _ => bookmarks::FILE,
        };
        let bookmark = FileBookmark {
            bookmark_type: kind.into(),
            label,
            path,
            connection: self.wanted.connection.clone(),
            anchor: position.anchor,
            line: position.line,
            ..Default::default()
        };
        bookmarks::add(bookmark, cx);
    }

    fn bookmark_menu(&self, cx: &mut Context<Self>) -> Menu {
        let entries = bookmarks::sorted(&AppState::config(cx));
        let mut menu = Menu::new();
        for (_, bookmark) in &entries {
            let (this, bookmark) = (cx.weak_entity(), bookmark.clone());
            menu = menu.item(bookmarks::label(&bookmark).to_string(), move |window, cx| {
                let _ = this.update(cx, |this, cx| this.open_bookmark(&bookmark, window, cx));
            });
        }
        let this = cx.weak_entity();
        menu.separator()
            .item("Add Current Location", move |_, cx| {
                let _ = this.update(cx, |this, cx| this.add_bookmark(cx));
            })
            .item("Edit Bookmarks…", bookmarks::edit)
    }

    fn set_shows_hidden(&mut self, shows_hidden: bool, cx: &mut Context<Self>) {
        self.shows_hidden = shows_hidden;
        if let Content::Directory(view) = &self.content {
            view.update(cx, |view, cx| view.set_shows_hidden(shows_hidden, cx));
        }
        cx.emit(PaneEvent::Changed);
    }

    /// The settings of all directories.
    fn default_menu(&self, cx: &mut Context<Self>) -> Menu {
        let store = |key: &'static str, value: Value| {
            move |cx: &mut App| {
                let change = Meta::from_iter([(key.to_string(), value.clone())]);
                AppState::backend(cx, |backend| {
                    backend.run("store a setting", move |client| client.rpc().set_config(&change));
                });
            }
        };
        let is_by_time = AppState::config(cx).settings.preview_defaultsort == "modtime";
        let sort = |value: &'static str| {
            let store = store("preview:defaultsort", value.into());
            move |_: &mut Window, cx: &mut App| store(cx)
        };
        let show = |shows_hidden: bool| {
            let (this, store) = (cx.weak_entity(), store("preview:showhiddenfiles", shows_hidden.into()));
            move |_: &mut Window, cx: &mut App| {
                store(cx);
                let _ = this.update(cx, |this, cx| this.set_shows_hidden(shows_hidden, cx));
            }
        };
        let order = Menu::new().checked("Name", !is_by_time, sort("name")).checked(
            "Last Modified",
            is_by_time,
            sort("modtime"),
        );
        let hidden =
            Menu::new().checked("On", self.shows_hidden, show(true)).checked("Off", !self.shows_hidden, show(false));
        Menu::new().submenu("Directory Sort Order", order).submenu("Show Hidden Files", hidden)
    }

    fn header_path(&self) -> SharedString {
        let Some(info) = &self.info else { return self.wanted.path.clone().into() };
        match info.path.as_str() {
            "~" => format!("~ ({})", files::join(&info.dir, &info.name)).into(),
            "/" => "/".into(),
            path => path.trim_end_matches('/').to_string().into(),
        }
    }

    fn set_text_setting(&self, key: &'static str, value: Value, cx: &mut App) {
        self.meta.update(cx, |meta, cx| meta.set(Meta::from_iter([(key.to_string(), value)]), cx));
    }

    fn editor_menu(&self, cx: &mut Context<Self>) -> Menu {
        let meta = self.meta.read(cx);
        let own_size: Option<f64> = meta.get("editor:fontsize");
        let settings = &AppState::config(cx).settings;
        let wraps = meta.get("editor:wordwrap").unwrap_or(settings.editor_wordwrap);
        let set = |key: &'static str, value: Value| {
            let this = cx.weak_entity();
            move |_: &mut Window, cx: &mut App| {
                let value = value.clone();
                let _ = this.update(cx, |this, cx| this.set_text_setting(key, value, cx));
            }
        };
        let usual = if settings.editor_fontsize == 0.0 { editor::FONT_SIZE } else { settings.editor_fontsize };
        let label = format!("Default ({usual}px)");
        let sizes = Menu::new().checked(label, own_size.is_none(), set("editor:fontsize", Value::Null));
        let sizes = FONT_SIZES.fold(sizes, |menu, size| {
            let is_it = own_size == Some(f64::from(size));
            menu.checked(format!("{size}px"), is_it, set("editor:fontsize", size.into()))
        });
        let mut menu = Menu::new().submenu("Editor Font Size", sizes);
        if self.is_unsaved {
            let (save, revert) = (cx.weak_entity(), cx.weak_entity());
            menu = menu
                .separator()
                .item("Save File", move |_, cx| {
                    let _ = save.update(cx, |this, cx| this.save(cx));
                })
                .item("Revert File", move |window, cx| {
                    let _ = revert.update(cx, |this, cx| this.revert(window, cx));
                });
        }
        menu.separator().checked("Word Wrap", wraps, set("editor:wordwrap", (!wraps).into()))
    }

    fn text_button(
        id: &'static str,
        label: &'static str,
        fill: Hsla,
        text: Hsla,
    ) -> impl StatefulInteractiveElement + Styled + IntoElement {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .test_support()
            .flex_none()
            .px(px(10.0))
            .rounded(px(4.0))
            .bg(fill)
            .text_color(text)
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .child(label)
    }

    fn icon_button(id: &'static str, name: &str, label: &'static str) -> Button {
        Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(label).accessibility_label(label)
    }
}

impl PaneView for PreviewView {
    /// The path is part of [`Self::header`], where it can be clicked.
    fn title(&self, _: &App) -> SharedString {
        SharedString::default()
    }

    fn icon(&self, cx: &App) -> SharedString {
        match self.meta.read(cx).text("icon") {
            "" => self.info.as_ref().map_or("file", |info| kind::icon(&info.mime_type)).into(),
            own => own.to_string().into(),
        }
    }

    fn header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let path = self.header_path();
        let mut header = div().flex_1().min_w_0().flex().items_center().gap_2();
        let Some(info) = &self.info else {
            return Some(header.child(div().truncate().child(path)).into_any_element());
        };
        if !(info.is_dir && info.path == "/") {
            let up = Self::icon_button("preview-up", "chevron-left", "Parent Folder");
            header = header.child(up.on_click(cx.listener(|this, _, _, cx| this.go_up(cx))));
        }
        header = header.child(
            div()
                .id("preview-path")
                .role(Role::Button)
                .aria_label(path.clone())
                .test_support()
                .min_w_0()
                .truncate()
                .cursor_pointer()
                .hover(|this| this.text_color(colors.text))
                .child(path)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_open(window, cx))),
        );
        let is_editor = matches!(self.content, Content::Editor(_));
        let is_lossy = self.text.as_ref().is_some_and(|text| text.is_lossy);
        if is_editor {
            let dark = hsla(0.0, 0.0, 0.08, 1.0);
            header = header.child(if info.read_only || is_lossy {
                Self::text_button("preview-read-only", "Read Only", colors.warning, dark)
            } else {
                let (fill, text) = if self.is_unsaved { (colors.success, dark) } else { (colors.hover, colors.text) };
                Self::text_button("preview-save", "Save", fill, text)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
            });
        }
        if self.has_preview() {
            let label = if is_editor { "Preview" } else { "Edit" };
            let toggle = Self::text_button("preview-edit", label, colors.hover, colors.text).cursor_pointer();
            header = header.child(toggle.on_click(cx.listener(move |this, _, _, cx| this.set_edit(!is_editor, cx))));
        }
        Some(header.into_any_element())
    }

    fn actions(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(info) = &self.info else { return Vec::new() };
        let button = Self::icon_button("preview-bookmarks", "bookmark", "Bookmarks");
        let mut buttons = vec![button.on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
            this.bookmark_menu(cx).show(event.position(), window, cx);
        }))];
        let refresh = Self::icon_button("preview-refresh", "arrows-rotate", "Refresh")
            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx)));
        match &self.content {
            Content::Directory(_) => {
                let config = AppState::config(cx);
                let connection = &self.wanted.connection;
                let is_project = bookmarks::project(&config, &info.path, connection, &self.home).is_some();
                let label = if is_project { "Remove project bookmark" } else { "Bookmark folder as project" };
                let star = Self::icon_button("preview-project", "star", label)
                    .when(is_project, |this| this.text_color(Colors::get(cx).warning));
                buttons.push(star.on_click(cx.listener(|this, _, _, cx| {
                    bookmarks::toggle_project(this.path(), &this.wanted.connection, &this.home, cx);
                })));
                let (name, label) =
                    if self.shows_hidden { ("eye", "Hide Hidden Files") } else { ("eye-slash", "Show Hidden Files") };
                buttons.push(
                    Self::icon_button("preview-hidden", name, label)
                        .on_click(cx.listener(|this, _, _, cx| this.set_shows_hidden(!this.shows_hidden, cx))),
                );
                buttons.push(refresh);
            }
            Content::Markdown(_) => {
                let contents = Self::icon_button("preview-contents", "book", "Table of Contents");
                buttons.push(contents.on_click(cx.listener(|this, _, _, cx| {
                    if let Content::Markdown(view) = &this.content {
                        view.update(cx, |view, cx| view.toggle_contents(cx));
                    }
                })));
                buttons.push(refresh);
            }
            Content::Editor(_) => {}
            _ => buttons.push(refresh),
        }
        buttons.into_iter().map(IntoElement::into_any_element).collect()
    }

    fn menu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Menu {
        let Some(info) = &self.info else { return Menu::new() };
        let connection = &self.wanted.connection;
        let path = if is_local(connection) { info.path.clone() } else { uri(&info.path, connection) };
        let name = info.name.clone();
        let menu = Menu::new()
            .item("Copy Full Path", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())))
            .item("Copy File Name", move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(name.clone())))
            .separator()
            .section(files::open_menu(info, connection, &self.client, &Self::emit(cx)))
            .separator();
        match &self.content {
            Content::Editor(_) => menu.section(self.editor_menu(cx)),
            Content::Directory(_) => {
                menu.entry("Default Settings", false, true, |_, _| {}).section(self.default_menu(cx))
            }
            _ => menu,
        }
    }

    fn has_connection(&self, _: &App) -> bool {
        true
    }

    fn is_audible(&self, cx: &App) -> bool {
        matches!(&self.content, Content::Media(view) if view.read(cx).is_playing())
    }

    fn has_unsaved(&self, _: &App) -> bool {
        self.is_unsaved
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match (command, &self.content) {
            (PaneCommand::Escape, _) if self.open.is_some() => self.close_open(window, cx),
            (PaneCommand::Escape, _) if self.problem.is_some() => self.close_problem(cx),
            (command, Content::Directory(view)) => {
                let view = view.clone();
                return view.update(cx, |view, cx| view.set_search(command == PaneCommand::Search, cx));
            }
            (command, Content::Editor(view)) => {
                let view = view.clone();
                return view.update(cx, |view, cx| view.set_search(command == PaneCommand::Search, window, cx));
            }
            _ => return false,
        }
        true
    }

    fn set_visible(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.is_visible = visible;
        self.show_page(cx);
    }

    fn release_keyboard(&mut self, cx: &mut Context<Self>) {
        if let Content::Media(view) = &self.content {
            view.read(cx).release_keyboard(cx);
        }
    }
}

impl Render for PreviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let message = |text: SharedString| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_sm()
                .text_center()
                .text_color(colors.secondary_text)
                .child(text)
                .into_any_element()
        };
        let content = match &self.content {
            Content::Loading => message("Loading…".into()),
            Content::Message(text) => message(text.clone()),
            Content::Directory(view) => view.clone().into_any_element(),
            Content::Markdown(view) => view.clone().into_any_element(),
            Content::Table(view) => view.clone().into_any_element(),
            Content::Image(view) => view.clone().into_any_element(),
            Content::Media(view) => view.clone().into_any_element(),
            Content::Editor(view) => view.clone().into_any_element(),
        };
        let this = cx.weak_entity();
        let problem = self.problem.as_ref().map(|problem| {
            let close = move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.close_problem(cx));
            };
            problem.render(close, cx)
        });
        let open = self
            .open
            .as_ref()
            .map(|(open, _)| div().absolute().top_0().left_0().right_0().flex().justify_center().child(open.clone()));
        div()
            .id("preview")
            .relative()
            .size_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.step(history::back, cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.step(history::forward, cx)))
            .on_action(cx.listener(|this, _: &GoUp, _, cx| this.go_up(cx)))
            .on_action(cx.listener(|this, _: &OpenPath, window, cx| this.toggle_open(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleEdit, _, cx| {
                if this.has_preview() {
                    this.set_edit(!this.wanted.edit, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SaveFile, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &RevertFile, window, cx| this.revert(window, cx)))
            .child(content)
            .children(problem)
            .children(open)
    }
}
