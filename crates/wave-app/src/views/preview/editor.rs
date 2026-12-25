//! The text of a file, to read and to change.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{
    Editor, EditorState, InputEvent, Position, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
    Replace, RopeExt as _, Search, TabSize,
};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::commands::{self, Do, Run};
use super::edits::{self, Selection};
use super::find::Find;
use super::language::{self, Language, MAX_TEXT};
use super::minimap::{self, Minimap, Strip};
use super::prompt::Overlay;
use super::{checks, kind};
use crate::pane::BlockMeta;
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

/// Unless the settings have another one.
pub const FONT_SIZE: f64 = 12.0;
const MAX_STICKY: usize = 5;
/// Of GPUI Kit's editor: before the line numbers, and between them and the text.
const EDITOR_PADDING: Pixels = px(6.0);
const FOLDING: Pixels = px(24.0);
/// Enough to know how a text is indented.
const INDENTED_LINES: usize = 10_000;
/// After the last key, before the text is looked at again.
const PAUSE: Duration = Duration::from_millis(300);
/// After the caret came to rest, before what belongs to its place is marked.
const REST: Duration = Duration::from_millis(120);
/// Marked at most.
const MAX_PLACES: usize = 1000;

pub enum EditorEvent {
    Edited,
}

pub struct Options {
    pub path: String,
    pub mime_type: String,
    pub saved: SharedString,
    /// Another text than the saved one, after a look at its preview.
    pub shown: SharedString,
    pub is_read_only: bool,
    pub is_local: bool,
}

/// The settings `editor:…`; a block may have its own.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    has_minimap: bool,
    is_sticky: bool,
    wraps: bool,
    font_size: f32,
}

impl Look {
    fn of(meta: &BlockMeta, cx: &App) -> Self {
        let config = AppState::config(cx);
        let settings = &config.settings;
        let is_on = |key: &str, setting: bool| meta.get(key).unwrap_or(setting);
        let size = meta.get("editor:fontsize").unwrap_or(settings.editor_fontsize);
        Self {
            has_minimap: is_on("editor:minimapenabled", settings.editor_minimapenabled),
            is_sticky: is_on("editor:stickyscrollenabled", settings.editor_stickyscrollenabled),
            wraps: is_on("editor:wordwrap", settings.editor_wordwrap),
            font_size: if size == 0.0 { FONT_SIZE } else { size.clamp(6.0, 64.0) } as f32,
        }
    }
}

pub struct TextEditor {
    pub(super) state: Entity<EditorState>,
    meta: Entity<BlockMeta>,
    path: String,
    pub(super) language: Arc<Language>,
    pub(super) indentation: TabSize,
    saved: SharedString,
    pub(super) is_read_only: bool,
    look: Look,
    minimap: Option<Arc<Minimap>>,
    /// Where the view started when the slider was taken, and where that was.
    slide: Option<(f32, Pixels)>,
    pub(super) mistakes: Vec<checks::Mistake>,
    looking: Task<()>,
    /// Where the marks of the caret's place belong to.
    followed: Option<Vec<Selection>>,
    following: Task<()>,
    brackets: RangeDecorationCollection,
    places: RangeDecorationCollection,
    /// What a command asked about the text.
    pub(super) asking: Task<()>,
    /// The word that was selected at the caret, so that its next one has to be
    /// a whole word as well.
    pub(super) counts_words: Option<String>,
    /// The steps of a growing selection: from and to.
    pub(super) expanded: Vec<(Range<usize>, Range<usize>)>,
    pub(super) overlay: Overlay,
    pub(super) find: Option<Find>,
    _events: [Subscription; 4],
}

impl EventEmitter<EditorEvent> for TextEditor {}

impl Focusable for TextEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

impl TextEditor {
    pub fn new(options: Options, meta: Entity<BlockMeta>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Options { path, mime_type, saved, shown, is_read_only, is_local } = options;
        let name = kind::language(&path, &mime_type);
        let schema = if is_local && name == "json" { checks::schema(&path) } else { None };
        let language = Arc::new(Language::new(name, &path, schema));
        let indentation = indentation(&shown);
        let look = Look::of(meta.read(cx), cx);
        let has_changes = shown != saved;
        let state = cx.new(|cx| {
            // Its own search knows no expressions.
            let state = EditorState::new(window, cx).language(name).searchable(false);
            let mut state = state.soft_wrap(look.wraps).tab_size(indentation);
            language::connect(&mut state, &language);
            state.scroll_beyond_last_line(Some(0)).default_value(if has_changes {
                saved.clone()
            } else {
                shown.clone()
            })
        });
        if has_changes {
            // As an edit, so that undo leads to the file.
            state.update(cx, |state, cx| state.replace_all(shown, window, cx));
        }
        let events = [
            cx.subscribe(&state, |this, _, event, cx| match event {
                InputEvent::Change => {
                    cx.emit(EditorEvent::Edited);
                    this.followed = None;
                    this.look_at_text(true, cx);
                    this.find_again(cx);
                }
                InputEvent::Focus => this.follow_caret(cx),
                InputEvent::Blur => this.rest(cx),
                InputEvent::PressEnter { .. } => {}
            }),
            // It moved, or folded; the minimap follows.
            cx.observe_in(&state, window, |this, state, window, cx| {
                if state.focus_handle(cx).is_focused(window) {
                    this.follow_caret(cx);
                }
                cx.notify();
            }),
            cx.observe_in(&meta, window, |this, _, window, cx| this.follow_look(window, cx)),
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
                if matches!(event, AppEvent::Config) {
                    this.follow_look(window, cx);
                    // The colours may be others.
                    this.look_at_text(false, cx);
                }
            }),
        ];
        let mut marks = || state.update(cx, |state, cx| state.create_range_decorations_collection(Vec::new(), cx));
        let (brackets, places) = (marks(), marks());
        let mut this = Self {
            state,
            meta,
            path,
            language,
            indentation,
            saved,
            is_read_only,
            look,
            minimap: None,
            slide: None,
            mistakes: Vec::new(),
            looking: Task::ready(()),
            followed: None,
            following: Task::ready(()),
            brackets,
            places,
            asking: Task::ready(()),
            counts_words: None,
            expanded: Vec::new(),
            overlay: Overlay::None,
            find: None,
            _events: events,
        };
        this.look_at_text(false, cx);
        this
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.state.read(cx).value()
    }

    pub fn is_unsaved(&self, cx: &App) -> bool {
        let text = self.state.read(cx).text();
        text.len() != self.saved.len() || *text != *self.saved
    }

    /// Of the cursor, from 1.
    pub fn line(&self, cx: &App) -> u32 {
        self.state.read(cx).cursor_position().line + 1
    }

    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.set_cursor_position(Position::new(line.max(1) - 1, 0), window, cx));
    }

    pub fn mark_saved(&mut self, saved: SharedString, cx: &mut Context<Self>) {
        self.saved = saved;
        cx.emit(EditorEvent::Edited);
    }

    /// The file as it is now; what was typed stays.
    pub fn set_saved(&mut self, saved: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let was_unsaved = self.is_unsaved(cx);
        self.saved = saved;
        if !was_unsaved && self.is_unsaved(cx) {
            self.revert(window, cx);
        }
        cx.emit(EditorEvent::Edited);
    }

    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (saved, cursor) = (self.saved.clone(), self.state.read(cx).cursor_position());
        self.state.update(cx, |state, cx| {
            state.replace_all(saved, window, cx);
            state.set_cursor_position(cursor, window, cx);
        });
        cx.emit(EditorEvent::Edited);
    }

    /// Opens the search, or closes what lies over the text.
    pub fn set_search(&mut self, is_searching: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if is_searching {
            self.open_find(false, window, cx);
            return true;
        }
        if self.cancel_overlay(window, cx) {
            return true;
        }
        // What lies at the caret goes first.
        let is_in_text = self.state.focus_handle(cx).is_focused(window);
        let state = self.state.read(cx);
        let has_more = state.completion_menu_state().open || state.selections().len() > 1;
        !(is_in_text && has_more) && self.close_find(window, cx)
    }

    /// Marks the brackets around the caret, and the other places of the name it
    /// is on, once it rests.
    fn follow_caret(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let selections = state.selections();
        if self.followed.as_ref() == Some(&selections) || state.text().len() > MAX_TEXT {
            return;
        }
        let range = selections[0].0.clone();
        let is_one = selections.len() == 1;
        self.followed = Some(selections);
        if self.find.is_some() {
            self.mark_current(cx);
        }
        let language = Arc::clone(&self.language);
        self.following = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let Ok(text) = this.read_with(cx, |this, cx| this.state.read(cx).text().clone()) else { return };
            let (brackets, places) = blocking::unblock({
                let text = text.clone();
                move || {
                    let text = text.to_string();
                    let is_caret = range.is_empty();
                    let brackets = is_caret.then(|| language.matching_brackets(&text, range.start, false)).flatten();
                    let places = match (is_one, is_caret) {
                        (true, true) => language.occurrences(&text, range.start),
                        (true, false) => same_as_selected(&text, &range),
                        _ => Vec::new(),
                    };
                    (brackets, places)
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                if *this.state.read(cx).text() == text {
                    this.mark_places(brackets, places, cx);
                }
            });
        });
    }

    fn mark_places(
        &mut self,
        brackets: Option<(Range<usize>, Range<usize>)>,
        places: Vec<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let colors = Colors::get(cx);
        let frame =
            |range| RangeDecoration::new(range).with_color(colors.grey_text).with_style(RangeDecorationStyle::Frame);
        let fill = |range| {
            RangeDecoration::new(range).with_color(colors.text.opacity(0.12)).with_style(RangeDecorationStyle::Fill)
        };
        self.brackets.set(brackets.map_or(Vec::new(), |(open, close)| vec![frame(open), frame(close)]), cx);
        // One alone is no news.
        let count = if places.len() > 1 { places.len().min(MAX_PLACES) } else { 0 };
        self.places.set(places.into_iter().take(count).map(fill).collect(), cx);
    }

    /// The keyboard went elsewhere: no marks, and no trees that nobody needs.
    fn rest(&mut self, cx: &mut Context<Self>) {
        self.following = Task::ready(());
        self.followed = None;
        self.brackets.clear(cx);
        self.places.clear(cx);
        self.language.forget();
    }

    fn follow_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let look = Look::of(self.meta.read(cx), cx);
        let old = std::mem::replace(&mut self.look, look);
        if old == look {
            return;
        }
        if old.wraps != look.wraps {
            self.state.update(cx, |state, cx| state.set_soft_wrap(look.wraps, window, cx));
        }
        if (look.has_minimap || look.is_sticky) && self.minimap.is_none() {
            self.look_at_text(false, cx);
        }
        cx.notify();
    }

    /// Looks for mistakes and draws the minimap, away from the interface.
    fn look_at_text(&mut self, waits: bool, cx: &mut Context<Self>) {
        let needs_map = self.look.has_minimap || self.look.is_sticky;
        let theme = cx.theme().highlight_theme.clone();
        let language = Arc::clone(&self.language);
        self.looking = cx.spawn(async move |this, cx| {
            if waits {
                cx.background_executor().timer(PAUSE).await;
            }
            let Ok(text) = this.read_with(cx, |this, cx| this.state.read(cx).text().clone()) else { return };
            let (map, mistakes) = blocking::unblock({
                let text = text.clone();
                move || {
                    let map = needs_map.then(|| Arc::new(Minimap::new(&text, language.name, &theme)));
                    let is_small = text.len() <= MAX_TEXT;
                    (map, if is_small { language.check(&text.to_string()) } else { Vec::new() })
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.minimap = map;
                this.state.update(cx, |state, cx| mark(state, &text, &mistakes, cx));
                this.mistakes = mistakes;
                cx.notify();
            });
        });
    }

    /// The parts of the text the view starts at and shows.
    fn view(&self, cx: &App) -> (f32, f32) {
        let state = self.state.read(cx);
        let height = state.content_height_f64().max(1.0);
        let pane = f64::from(f32::from(state.input_bounds().size.height));
        ((-state.scroll_y_f64() / height) as f32, (pane / height) as f32)
    }

    fn scroll_to(&mut self, top: f32, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let y = -f64::from(top) * state.content_height_f64();
            state.set_scroll_y_f64(y, cx);
        });
    }

    fn strip(&self, height: Pixels, cx: &App) -> Strip {
        let (top, view) = self.view(cx);
        Strip::new(self.state.read(cx).text().lines_len(), f32::from(height), top, view)
    }

    fn render_minimap(&self, map: &Arc<Minimap>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let (this, map) = (cx.entity(), Arc::clone(map));
        let draw = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let strip = this.read(cx).strip(bounds.size.height, cx);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    map.paint(bounds, &strip, (colors.text, colors.text.opacity(0.12)), window);
                });
            },
        );
        div()
            .id("minimap")
            .aria_label("Minimap")
            .flex_none()
            .w(minimap::WIDTH)
            .h_full()
            .border_l_1()
            .border_color(colors.border)
            .child(draw.size_full())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let area = this.state.read(cx).input_bounds();
                    let (y, strip) = (f32::from(event.position.y - area.top()), this.strip(area.size.height, cx));
                    let mut top = this.view(cx).0;
                    if !strip.is_on_slider(y) {
                        top = strip.centered(y);
                        this.scroll_to(top, cx);
                    }
                    this.slide = Some((top, event.position.y));
                }),
            )
    }

    fn on_slide(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((top, from)) = self.slide else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.slide = None;
        }
        let strip = self.strip(self.state.read(cx).input_bounds().size.height, cx);
        self.scroll_to(strip.dragged(top, f32::from(event.position.y - from)), cx);
    }

    fn render_sticky(&self, map: &Minimap, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let state = self.state.read(cx);
        let first = state.visible_row_range()?.start;
        // Above the first line nothing is out of sight.
        if state.scroll_y_f64() >= 0.0 {
            return None;
        }
        let rows = sticky_rows(map.blocks(), first);
        if rows.is_empty() {
            return None;
        }
        let colors = Colors::get(cx);
        let (text, height) = (state.text().clone(), state.line_height()?);
        let left = EDITOR_PADDING + state.text_origin_offset().unwrap_or_default();
        let lines = rows.into_iter().map(|row| {
            let start = text.line_start_offset(row);
            let line = text.slice_line(row).to_string();
            let styles = map.styles(start..start + line.len());
            let number = (row + 1).to_string();
            div()
                .id(("sticky", row))
                .h(height)
                .flex()
                .cursor_pointer()
                .hover(|this| this.bg(colors.hover))
                .child(
                    div()
                        .w(left)
                        .flex_none()
                        .pr(FOLDING)
                        .text_right()
                        .text_color(colors.secondary_text.opacity(0.6))
                        .child(number),
                )
                .child(div().flex_1().truncate().child(StyledText::new(line).with_highlights(styles)))
                .on_click(cx.listener(move |this, _, window, cx| this.go_to_line(row as u32 + 1, window, cx)))
        });
        let lines: Vec<_> = lines.collect();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .occlude()
                .bg(colors.panel)
                .border_b_1()
                .border_color(colors.border)
                .shadow_md()
                .children(lines),
        )
    }
}

fn mark(
    state: &mut EditorState,
    text: &gpui_kit::component::input::Rope,
    mistakes: &[checks::Mistake],
    cx: &mut Context<EditorState>,
) {
    use gpui_kit::component::highlighter::{Diagnostic, DiagnosticSeverity};
    let Some(marks) = state.diagnostics_mut() else { return };
    marks.reset(text);
    for mistake in mistakes {
        let at = |offset: usize| text.offset_to_position(offset.min(text.len()));
        let Range { start, end } = mistake.range.clone();
        let severity = if mistake.is_warning { DiagnosticSeverity::Warning } else { DiagnosticSeverity::Error };
        marks.push(Diagnostic::new(at(start)..at(end), mistake.text.clone()).with_severity(severity));
    }
    cx.notify();
}

/// The other places of a selected text, unless it is only space or many lines.
fn same_as_selected(text: &str, range: &Range<usize>) -> Vec<Range<usize>> {
    let selected = &text[range.clone()];
    if selected.trim().is_empty() || selected.contains('\n') {
        return Vec::new();
    }
    edits::occurrences(text, selected, false)
}

/// What a level of a text is written with; as Monaco, four spaces when it does
/// not tell.
fn indentation(text: &str) -> TabSize {
    let (mut tabs, mut spaces, mut steps, mut before) = (0, 0, [0; 9], 0);
    for line in text.lines().take(INDENTED_LINES).filter(|line| !line.trim().is_empty()) {
        if line.starts_with('\t') {
            tabs += 1;
            continue;
        }
        let own = line.len() - line.trim_start_matches(' ').len();
        // One space is the star of a comment.
        spaces += usize::from(own > 1);
        if let step @ 2..=8 = own.abs_diff(before) {
            steps[step] += 1;
        }
        before = own;
    }
    let hard_tabs = tabs > spaces;
    // Of equals the smaller.
    let step = (2..=8).rev().max_by_key(|step| steps[*step]).filter(|step| steps[*step] > 0);
    TabSize { tab_size: step.filter(|_| !hard_tabs).unwrap_or(4), hard_tabs }
}

/// The first lines of the blocks that go on below what covers the top of the
/// view: `first` is the line there without them.
fn sticky_rows(blocks: &[Range<usize>], first: usize) -> Vec<usize> {
    let mut rows: Vec<usize> = Vec::new();
    while rows.len() < MAX_STICKY {
        let covered = first + rows.len();
        let is_next = |block: &&Range<usize>| {
            block.start <= covered && block.end > covered && rows.last().is_none_or(|last| block.start > *last)
        };
        let Some(next) = blocks.iter().filter(is_next).map(|block| block.start).min() else { break };
        // It can be seen where it is.
        if next >= covered {
            break;
        }
        rows.push(next);
    }
    rows
}

impl Render for TextEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let map = self.minimap.clone();
        let sticky = map.as_deref().filter(|_| self.look.is_sticky).and_then(|map| self.render_sticky(map, cx));
        let editor = Editor::new(&self.state)
            .appearance(false)
            .bordered(false)
            .readonly(self.is_read_only)
            .h(relative(1.0))
            .aria_label("File")
            .context_menu({
                let this = cx.weak_entity();
                move |menu, _, cx| match this.upgrade() {
                    Some(this) => this.read(cx).context_menu(menu, cx),
                    None => menu,
                }
            })
            .font_family(mono.clone())
            .text_size(px(self.look.font_size));
        let (find, overlay) = (self.render_find(cx), self.render_overlay(cx));
        let minimap = map.filter(|_| self.look.has_minimap).map(|map| self.render_minimap(&map, cx));
        div()
            .id("editor")
            .key_context(commands::KEY_CONTEXT)
            .on_action(cx.listener(|this, Run(does): &Run, window, cx| this.run(*does, window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.run(Do::Find, window, cx)))
            .on_action(cx.listener(|this, _: &Replace, window, cx| this.run(Do::Replace, window, cx)))
            .test_support()
            .size_full()
            .flex()
            .font_family(mono)
            .text_size(px(self.look.font_size))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(editor)
                    .children(sticky)
                    .children(find)
                    .children(overlay),
            )
            .children(minimap)
            .on_mouse_move(cx.listener(|this, event, _, cx| this.on_slide(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.slide = None))
    }
}

#[cfg(test)]
mod tests {
    use super::{indentation, sticky_rows};

    #[test]
    fn the_indentation_is_the_text_s_own() {
        let found = |text: &str| (indentation(text).tab_size, indentation(text).hard_tabs);
        assert_eq!(found("a:\n  b:\n    c\n  d\n"), (2, false));
        assert_eq!(found("a {\n    b {\n        c\n    }\n}\n"), (4, false));
        assert_eq!(found("/*\n * a\n */\na {\n\tb\n\t\tc\n}\n"), (4, true));
        assert_eq!(found("a {\n\tb\n\n\tc\n}\n"), (4, true));
        assert_eq!(found("plain"), (4, false));
    }

    #[test]
    fn blocks_that_go_on_stay_in_sight() {
        // mod { fn { … } fn { … } }
        let blocks = [0..40, 5..20, 22..39];
        assert_eq!(sticky_rows(&blocks, 10), [0, 5]);
        assert_eq!(sticky_rows(&blocks, 3), [0]);
        assert!(sticky_rows(&blocks, 0).is_empty());
        assert_eq!(sticky_rows(&blocks, 19), [0]);
        assert!(sticky_rows(&blocks, 50).is_empty());
    }
}
