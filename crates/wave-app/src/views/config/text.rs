//! One file of the configuration as text: read, checked while it is typed,
//! saved. It follows the file on disk, which the controls beside it, `wsh` and
//! other programs change too, except while somebody edits it here.

use std::ops::Range;
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, Position, Rope, RopeExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;
use wave_backend::Client;
use wave_backend::rpc::{FileData, FileInfo};

use super::change;
use super::files::ConfigFile;
use super::json::Document;
use crate::backend;
use crate::state::{AppEvent, AppState, call};
use crate::views::preview::language::{self, Language};

pub struct TextFile {
    file: &'static ConfigFile,
    client: Client,
    editor: Entity<EditorState>,
    /// What the file has, as far as this view knows.
    on_disk: String,
    /// What the editor was given for it.
    shown: SharedString,
    is_loading: bool,
    is_saving: bool,
    /// Somebody else changed the file while it is edited here.
    is_outdated: bool,
    problem: Option<SharedString>,
    _loading: Task<()>,
    _events: [Subscription; 2],
}

impl TextFile {
    pub fn new(file: &'static ConfigFile, client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx).language("json").folding(true);
            if let Some(schema) = file.schema {
                language::connect(&mut editor, &Arc::new(Language::of_config(file.path, schema)));
            }
            editor
        });
        let events = [
            cx.subscribe(&editor, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.problem = None;
                    this.check(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
                if matches!(event, AppEvent::Config) {
                    this.load(window, cx);
                }
            }),
        ];
        let mut this = Self {
            file,
            client,
            editor,
            on_disk: String::new(),
            shown: SharedString::default(),
            is_loading: true,
            is_saving: false,
            is_outdated: false,
            problem: None,
            _loading: Task::ready(()),
            _events: events,
        };
        this.load(window, cx);
        this
    }

    pub fn file(&self) -> &'static ConfigFile {
        self.file
    }

    pub fn is_saving(&self) -> bool {
        self.is_saving
    }

    pub fn is_edited(&self, cx: &App) -> bool {
        !self.is_loading && self.editor.read(cx).value() != self.shown
    }

    pub fn problem(&self) -> Option<SharedString> {
        self.problem.clone()
    }

    pub fn dismiss_problem(&mut self, cx: &mut Context<Self>) {
        self.problem = None;
        cx.notify();
    }

    /// Edited here, and changed by somebody else since.
    pub fn is_outdated(&self, cx: &App) -> bool {
        self.is_outdated && self.is_edited(cx)
    }

    /// Back to what the file has.
    pub fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.is_outdated = false;
        let text = self.shown.clone();
        self.editor.update(cx, |editor, cx| editor.set_value(text, window, cx));
        self.load(window, cx);
        cx.notify();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = match self.address() {
            Ok(info) => FileData { info: Some(info), ..Default::default() },
            Err(problem) => {
                self.is_loading = false;
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        let read = call(&self.client, move |client| client.rpc().file_read(&data));
        self._loading = cx.spawn_in(window, async move |this, cx| {
            let text = read.await.map_err(|error| error.to_string()).and_then(|data| {
                let bytes =
                    BASE64_STANDARD.decode(data.unwrap_or_default().data64).map_err(|error| error.to_string())?;
                String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".to_string())
            });
            let _ = this.update_in(cx, |this, window, cx| this.loaded(text, window, cx));
        });
    }

    fn loaded(&mut self, text: Result<String, String>, window: &mut Window, cx: &mut Context<Self>) {
        let was_loading = std::mem::take(&mut self.is_loading);
        cx.notify();
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.problem = Some(format!("Failed to load {}: {error}", self.file.name).into());
                return;
            }
        };
        if !was_loading && text == self.on_disk {
            return;
        }
        if !was_loading && self.is_edited(cx) {
            self.is_outdated = true;
            return;
        }
        self.show(text, window, cx);
    }

    fn show(&mut self, on_disk: String, window: &mut Window, cx: &mut Context<Self>) {
        self.shown = match (on_disk.trim().is_empty(), self.file.is_array) {
            (true, true) => "[\n\n]".into(),
            (true, false) => "{\n\n}".into(),
            (false, _) => on_disk.clone().into(),
        };
        self.on_disk = on_disk;
        self.is_outdated = false;
        let text = self.shown.clone();
        self.editor.update(cx, |editor, cx| {
            if editor.value() != text {
                let caret = editor.cursor_position();
                editor.set_value(text, window, cx);
                editor.set_cursor_position(caret, window, cx);
            }
        });
        self.check(cx);
    }

    /// Marks what is wrong in the editor.
    fn check(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value();
        let document = Document::parse(&text);
        let problems = match self.file.schema {
            Some(schema) => schema.check(&document),
            None => document.syntax_error().cloned().into_iter().collect(),
        };
        self.editor.update(cx, |editor, cx| {
            let rope = editor.text().clone();
            let Some(diagnostics) = editor.diagnostics_mut() else { return };
            diagnostics.reset(&rope);
            diagnostics.extend(problems.into_iter().map(|problem| {
                let severity = if problem.is_syntax { DiagnosticSeverity::Error } else { DiagnosticSeverity::Warning };
                Diagnostic::new(positions(&rope, &problem.range), problem.message).with_severity(severity)
            }));
            cx.notify();
        });
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_saving || !self.is_edited(cx) {
            return;
        }
        let typed = self.editor.read(cx).value();
        let written = match ready_to_save(self.file, &typed).and_then(|text| Ok((self.address()?, text))) {
            Ok((info, text)) => {
                let data = FileData { info: Some(info), data64: BASE64_STANDARD.encode(&text), ..Default::default() };
                self.is_saving = true;
                self.problem = None;
                (change(cx, move |client| client.rpc().file_write(&data)), text)
            }
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (written, text) = written;
            let written = written.await;
            this.update_in(cx, |this, window, cx| {
                this.is_saving = false;
                match written {
                    // Typed on in the meantime: that stays, and is unsaved.
                    Ok(()) if this.editor.read(cx).value() != typed => {
                        this.shown = text.clone().into();
                        this.on_disk = text;
                    }
                    Ok(()) => this.show(text, window, cx),
                    Err(error) => this.problem = Some(format!("Failed to save {}: {error}", this.file.name).into()),
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn address(&self) -> Result<FileInfo, String> {
        let directory = backend::config_directory().map_err(|error| format!("{error:#}"))?;
        let path = directory.join(self.file.path).to_string_lossy().into_owned();
        Ok(FileInfo { path, ..Default::default() })
    }
}

impl Focusable for TextFile {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Render for TextFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.is_loading {
            let text = crate::theme::Colors::get(cx).secondary_text;
            return div().size_full().flex().items_center().justify_center().text_color(text).child("Loading…");
        }
        let label = format!("{} as JSON", self.file.path);
        div()
            .size_full()
            .min_h_0()
            .child(Editor::new(&self.editor).appearance(false).bordered(false).aria_label(label).size_full())
    }
}

/// The text as it goes into the file, or why it cannot.
fn ready_to_save(file: &ConfigFile, text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    let document = Document::parse(text);
    if let Some(problem) = document.syntax_error() {
        let (line, column) = document.line_and_column(problem.range.start);
        return Err(format!("Invalid JSON: {} (line {line}, column {column})", problem.message));
    }
    let value: Value = serde_json::from_str(text).map_err(|error| format!("Invalid JSON: {error}"))?;
    match (file.is_array, value.is_array(), value.is_object()) {
        (true, true, _) | (false, _, true) => {}
        (true, ..) => return Err("JSON must be an array, not an object, primitive, or null".into()),
        (false, ..) => return Err("JSON must be an object, not an array, primitive, or null".into()),
    }
    (file.check)(&value)?;
    Ok(document.formatted())
}

fn positions(text: &Rope, range: &Range<usize>) -> Range<Position> {
    text.offset_to_position(range.start)..text.offset_to_position(range.end)
}

#[cfg(test)]
mod tests {
    use super::super::files::named;
    use super::ready_to_save;

    #[test]
    fn only_what_wave_can_read_is_saved() {
        let save = |path, text| ready_to_save(named(path), text);
        assert_eq!(save("settings.json", " \n"), Ok(String::new()));
        assert_eq!(save("settings.json", r#"{"a":1}"#), Ok("{\n  \"a\": 1\n}".into()));
        assert!(save("settings.json", "{\n  \"a\": 1,\n}").unwrap_err().contains("line 2, column 9"));
        assert!(save("settings.json", "[]").unwrap_err().contains("must be an object"));
        assert!(save("keybindings.json", "{}").unwrap_err().contains("must be an array"));
        assert!(save("waveai.json", r#"{"a b": {}}"#).unwrap_err().contains("Invalid key"));
    }
}
