//! The commands of the text editor: Monaco's, under Monaco's keys. Wave's own
//! keys come first, so that some of them can only be reached through the
//! palette, unless `keybindings.json` gives their key back.

use std::ops::Range;

use gpui_kit::component::input::{EditorState, Enter, Indent, Outdent, Rope, RopeExt as _, TabSize};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::*;
use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind, TextEdit};

use super::editor::TextEditor;
use super::edits::{self, Case, Change, Edit, Selection, Side};
use super::language::{Language, Layout, MAX_SYMBOLS, MAX_TEXT, Spot, to_lsp};
use super::prompt::{Asks, Overlay};
use crate::keys::{self, Takes};

/// The text of a file, not the fields around it.
const CONTEXT: &str = "FileEditor > Input && mode == editor";
const ANY_INPUT: &str = "FileEditor > Input";
pub const KEY_CONTEXT: &str = "FileEditor";
/// More changes than these are written as one, which is quicker.
const MAX_EDITS: usize = 100;
/// As many as Monaco has.
const MAX_CARETS: usize = 10_000;
/// How much of a line a list shows, and how much of it before the name.
const MAX_LINE: usize = 200;
const MAX_BEFORE: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Do {
    Palette,
    Accept,
    Suggest,
    Explain,
    LineComment,
    BlockComment,
    Move(Side),
    Copy(Side),
    Insert(Side),
    DeleteLines,
    JoinLines,
    IndentLines,
    OutdentLines,
    SelectLines,
    CaretsAtLineEnds,
    Sort { is_descending: bool },
    DeleteDuplicates,
    TrimLineEnds,
    ToCase(Case),
    ToSpaces,
    ToTabs,
    AddNext,
    SelectAll,
    ChangeAll,
    Expand,
    Shrink,
    GoToLine,
    GoToBracket,
    SelectToBracket,
    GoToDefinition,
    GoToReferences,
    GoToSymbol,
    GoToProblem { is_forward: bool },
    Rename,
    Format,
    FormatSelection,
    Find,
    Replace,
    FindNext { is_forward: bool },
    Fold,
    Unfold,
    FoldLevel(u8),
    FoldAll,
    UnfoldAll,
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = file_editor, no_json)]
pub struct Run(pub Do);

/// A command with its name and its keys on macOS, Windows and Linux; a chord is
/// written with a space, and `|` stands between two ways.
struct Command(Do, &'static str, [&'static str; 3]);

const SYSTEM: usize = if cfg!(target_os = "macos") {
    0
} else if cfg!(target_os = "windows") {
    1
} else {
    2
};

const COMMANDS: &[Command] = &[
    Command(Do::Palette, "", ["f1"; 3]),
    Command(Do::Accept, "", ["tab"; 3]),
    Command(Do::CaretsAtLineEnds, "Add Cursors to Line Ends", ["shift-alt-i"; 3]),
    Command(Do::AddNext, "Add Selection To Next Find Match", ["cmd-d", "ctrl-d", "ctrl-d"]),
    Command(Do::ChangeAll, "Change All Occurrences", ["cmd-f2", "ctrl-f2", "ctrl-f2"]),
    Command(Do::ToSpaces, "Convert Indentation to Spaces", [""; 3]),
    Command(Do::ToTabs, "Convert Indentation to Tabs", [""; 3]),
    Command(Do::Copy(Side::Below), "Copy Line Down", ["shift-alt-down", "shift-alt-down", "ctrl-shift-alt-down"]),
    Command(Do::Copy(Side::Above), "Copy Line Up", ["shift-alt-up", "shift-alt-up", "ctrl-shift-alt-up"]),
    Command(Do::DeleteDuplicates, "Delete Duplicate Lines", [""; 3]),
    Command(Do::DeleteLines, "Delete Line", ["cmd-shift-k", "ctrl-shift-k", "ctrl-shift-k"]),
    Command(Do::SelectLines, "Expand Line Selection", ["cmd-l", "ctrl-l", "ctrl-l"]),
    Command(Do::Expand, "Expand Selection", ["ctrl-shift-cmd-right", "shift-alt-right", "shift-alt-right"]),
    Command(Do::Find, "Find", ["cmd-f", "ctrl-f", "ctrl-f"]),
    Command(Do::FindNext { is_forward: true }, "Find Next", ["f3 | cmd-g", "f3", "f3"]),
    Command(Do::FindNext { is_forward: false }, "Find Previous", ["shift-f3 | cmd-shift-g", "shift-f3", "shift-f3"]),
    Command(Do::Fold, "Fold", ["cmd-alt-[", "ctrl-shift-[", "ctrl-shift-["]),
    Command(Do::FoldAll, "Fold All", ["cmd-k cmd-0", "ctrl-k ctrl-0", "ctrl-k ctrl-0"]),
    Command(Do::FoldLevel(1), "Fold Level 1", ["cmd-k cmd-1", "ctrl-k ctrl-1", "ctrl-k ctrl-1"]),
    Command(Do::FoldLevel(2), "Fold Level 2", ["cmd-k cmd-2", "ctrl-k ctrl-2", "ctrl-k ctrl-2"]),
    Command(Do::FoldLevel(3), "Fold Level 3", ["cmd-k cmd-3", "ctrl-k ctrl-3", "ctrl-k ctrl-3"]),
    Command(Do::FoldLevel(4), "Fold Level 4", ["cmd-k cmd-4", "ctrl-k ctrl-4", "ctrl-k ctrl-4"]),
    Command(Do::FoldLevel(5), "Fold Level 5", ["cmd-k cmd-5", "ctrl-k ctrl-5", "ctrl-k ctrl-5"]),
    Command(Do::FoldLevel(6), "Fold Level 6", ["cmd-k cmd-6", "ctrl-k ctrl-6", "ctrl-k ctrl-6"]),
    Command(Do::FoldLevel(7), "Fold Level 7", ["cmd-k cmd-7", "ctrl-k ctrl-7", "ctrl-k ctrl-7"]),
    // Monaco has Ctrl-Shift-I on Linux, which is Wave's for typing into several
    // terminals.
    Command(Do::Format, "Format Document", ["shift-alt-f"; 3]),
    Command(Do::FormatSelection, "Format Selection", ["cmd-k cmd-f", "ctrl-k ctrl-f", "ctrl-k ctrl-f"]),
    Command(Do::GoToBracket, "Go to Bracket", ["cmd-shift-\\", "ctrl-shift-\\", "ctrl-shift-\\"]),
    Command(Do::GoToDefinition, "Go to Definition", ["f12"; 3]),
    Command(Do::GoToLine, "Go to Line/Column...", ["ctrl-g"; 3]),
    Command(Do::GoToReferences, "Go to References", ["shift-f12"; 3]),
    Command(Do::GoToSymbol, "Go to Symbol...", ["cmd-shift-o", "ctrl-shift-o", "ctrl-shift-o"]),
    Command(Do::GoToProblem { is_forward: true }, "Go to Next Problem", ["f8 | alt-f8"; 3]),
    Command(Do::GoToProblem { is_forward: false }, "Go to Previous Problem", ["shift-f8 | shift-alt-f8"; 3]),
    Command(Do::IndentLines, "Indent Line", ["cmd-]", "ctrl-]", "ctrl-]"]),
    Command(Do::Insert(Side::Above), "Insert Line Above", ["cmd-shift-enter", "ctrl-shift-enter", "ctrl-shift-enter"]),
    Command(Do::Insert(Side::Below), "Insert Line Below", ["cmd-enter", "ctrl-enter", "ctrl-enter"]),
    Command(Do::JoinLines, "Join Lines", ["ctrl-j", "", ""]),
    Command(Do::Move(Side::Below), "Move Line Down", ["alt-down"; 3]),
    Command(Do::Move(Side::Above), "Move Line Up", ["alt-up"; 3]),
    Command(Do::OutdentLines, "Outdent Line", ["cmd-[", "ctrl-[", "ctrl-["]),
    Command(Do::Rename, "Rename Symbol", ["f2"; 3]),
    Command(Do::Replace, "Replace", ["cmd-alt-f", "ctrl-h", "ctrl-h"]),
    Command(Do::SelectAll, "Select All Occurrences of Find Match", ["cmd-shift-l", "ctrl-shift-l", "ctrl-shift-l"]),
    Command(Do::SelectToBracket, "Select to Bracket", [""; 3]),
    Command(Do::Explain, "Show Hover", ["cmd-k cmd-i", "ctrl-k ctrl-i", "ctrl-k ctrl-i"]),
    Command(Do::Shrink, "Shrink Selection", ["ctrl-shift-cmd-left", "shift-alt-left", "shift-alt-left"]),
    Command(Do::Sort { is_descending: false }, "Sort Lines Ascending", [""; 3]),
    Command(Do::Sort { is_descending: true }, "Sort Lines Descending", [""; 3]),
    Command(Do::BlockComment, "Toggle Block Comment", ["shift-alt-a", "shift-alt-a", "ctrl-shift-a"]),
    Command(Do::LineComment, "Toggle Line Comment", ["cmd-/", "ctrl-/", "ctrl-/"]),
    Command(Do::ToCase(Case::Lower), "Transform to Lowercase", [""; 3]),
    Command(Do::ToCase(Case::Title), "Transform to Title Case", [""; 3]),
    Command(Do::ToCase(Case::Upper), "Transform to Uppercase", [""; 3]),
    Command(Do::Suggest, "Trigger Suggest", ["ctrl-space | cmd-i", "ctrl-space", "ctrl-space"]),
    Command(Do::TrimLineEnds, "Trim Trailing Whitespace", ["cmd-k cmd-x", "ctrl-k ctrl-x", "ctrl-k ctrl-x"]),
    Command(Do::Unfold, "Unfold", ["cmd-alt-]", "ctrl-shift-]", "ctrl-shift-]"]),
    Command(Do::UnfoldAll, "Unfold All", ["cmd-k cmd-j", "ctrl-k ctrl-j", "ctrl-k ctrl-j"]),
];

impl Command {
    fn keys(&self, system: usize) -> impl Iterator<Item = &'static str> {
        self.2[system].split(" | ").filter(|keys| !keys.is_empty())
    }
}

pub fn key_bindings() -> Vec<KeyBinding> {
    let bind = |command: &Command| {
        let run = Run(command.0);
        // These also work from the search.
        let is_search = matches!(command.0, Do::Find | Do::Replace | Do::FindNext { .. });
        let context = if is_search { ANY_INPUT } else { CONTEXT };
        command.keys(SYSTEM).map(move |keys| KeyBinding::new(keys, run.clone(), Some(context))).collect::<Vec<_>>()
    };
    COMMANDS.iter().flat_map(bind).collect()
}

/// The keys of a command as the system writes them, unless Wave takes them.
pub fn keys_of(does: Do, cx: &App) -> Option<String> {
    let bound = keys::bound(cx);
    let command = COMMANDS.iter().find(|command| command.0 == does)?;
    command.keys(SYSTEM).find_map(|keys| {
        let strokes: Vec<_> = keys.split(' ').filter_map(|key| Keystroke::parse(key).ok()).collect();
        let is_free = strokes.iter().all(|stroke| bound.takes(stroke, digit(stroke)) == Takes::Nothing);
        let texts = strokes.iter().map(gpui_kit::component::kbd::Kbd::format);
        is_free.then(|| texts.collect::<Vec<_>>().join(" "))
    })
}

fn digit(stroke: &Keystroke) -> Option<u8> {
    stroke.key.parse().ok().filter(|digit| *digit < 10)
}

impl Do {
    fn edits(self) -> bool {
        matches!(
            self,
            Self::LineComment
                | Self::BlockComment
                | Self::Move(_)
                | Self::Copy(_)
                | Self::Insert(_)
                | Self::DeleteLines
                | Self::JoinLines
                | Self::IndentLines
                | Self::OutdentLines
                | Self::Sort { .. }
                | Self::DeleteDuplicates
                | Self::TrimLineEnds
                | Self::ToCase(_)
                | Self::ToSpaces
                | Self::ToTabs
                | Self::ChangeAll
                | Self::Rename
                | Self::Format
                | Self::FormatSelection
                | Self::Replace
                | Self::Suggest
        )
    }

    /// Whether it can do anything in such a file.
    fn fits(self, language: &Language) -> bool {
        let comments = language.comments();
        match self {
            Self::LineComment => comments.line.is_some() || comments.block.is_some(),
            Self::BlockComment => comments.block.is_some(),
            Self::GoToDefinition | Self::GoToReferences | Self::Rename => language.has_names(),
            Self::Format | Self::FormatSelection => language.can_format(),
            _ => true,
        }
    }
}

impl TextEditor {
    pub(super) fn can(&self, does: Do) -> bool {
        !(self.is_read_only && does.edits()) && does.fits(&self.language)
    }

    /// What the palette offers.
    pub(super) fn commands(&self) -> impl Iterator<Item = (Do, &'static str)> {
        COMMANDS
            .iter()
            .filter(|command| !command.1.is_empty() && self.can(command.0))
            .map(|command| (command.0, command.1))
    }

    pub(super) fn context_menu(&self, menu: NativeMenu, cx: &App) -> NativeMenu {
        use gpui_kit::component::input::{Copy, Cut, Paste};
        let run = |does| -> Box<dyn Action> { Box::new(Run(does)) };
        let is_selected = !self.state.read(cx).selected_range().is_empty();
        let mut menu = menu;
        if self.language.has_names() {
            menu = menu
                .menu("Go to Definition", run(Do::GoToDefinition))
                .menu("Go to References", run(Do::GoToReferences));
            menu = menu.menu("Go to Symbol...", run(Do::GoToSymbol)).separator();
            menu = menu.menu_with_disabled("Rename Symbol", !self.can(Do::Rename), run(Do::Rename));
        }
        menu = menu.menu_with_disabled("Change All Occurrences", !self.can(Do::ChangeAll), run(Do::ChangeAll));
        if self.language.can_format() {
            menu = menu.menu_with_disabled("Format Document", !self.can(Do::Format), run(Do::Format));
            if is_selected {
                menu = menu.menu_with_disabled("Format Selection", !self.can(Do::Format), run(Do::FormatSelection));
            }
        }
        // Without a selection it is the line, as in Monaco.
        menu.separator()
            .menu_with_disabled("Cut", self.is_read_only, Box::new(Cut))
            .menu("Copy", Box::new(Copy))
            .menu_with_disabled("Paste", self.is_read_only, Box::new(Paste))
            .separator()
            .menu("Command Palette", run(Do::Palette))
    }

    pub(super) fn run(&mut self, does: Do, window: &mut Window, cx: &mut Context<Self>) {
        // The palette is where it may come from.
        if does != Do::Accept {
            self.close_overlay(window, cx);
        }
        if !self.can(does) {
            return;
        }
        let comments = self.language.comments();
        match does {
            Do::Palette => self.open_palette(window, cx),
            Do::Accept => self.accept(window, cx),
            Do::Suggest => self.state.update(cx, |state, cx| state.show_completions(window, cx)),
            Do::Explain => self.state.update(cx, |state, cx| state.show_hover(window, cx)),
            Do::LineComment => self.edit(window, cx, |text, selections| match (comments.line, comments.block) {
                (Some(line), _) => Some(edits::toggle_line_comment(text, selections, line)),
                (None, block) => Some(edits::toggle_lines_as_block(text, selections, block?)),
            }),
            Do::BlockComment => self.edit(window, cx, |text, selections| {
                Some(edits::toggle_block_comment(text, selections, comments.block?))
            }),
            Do::Move(side) => self.edit(window, cx, |text, selections| edits::move_lines(text, selections, side)),
            Do::Copy(side) => self.edit(window, cx, |text, selections| Some(edits::copy_lines(text, selections, side))),
            Do::Insert(side) => {
                let level = self.level();
                self.edit(window, cx, |text, selections| Some(edits::insert_lines(text, selections, side, &level)));
            }
            Do::DeleteLines => self.edit(window, cx, |text, selections| Some(edits::delete_lines(text, selections))),
            Do::JoinLines => self.edit(window, cx, |text, selections| Some(edits::join_lines(text, selections))),
            Do::IndentLines => window.dispatch_action(Box::new(Indent), cx),
            Do::OutdentLines => window.dispatch_action(Box::new(Outdent), cx),
            Do::Sort { is_descending } => {
                self.edit(window, cx, |text, selections| edits::sort_lines(text, selections, is_descending));
            }
            Do::DeleteDuplicates => self.edit(window, cx, edits::delete_duplicate_lines),
            Do::TrimLineEnds => self.edit(window, cx, |text, selections| Some(edits::trim_line_ends(text, selections))),
            Do::ToCase(case) => {
                self.edit(window, cx, |text, selections| Some(edits::change_case(text, selections, case)))
            }
            Do::ToSpaces => self.convert_indentation(false, window, cx),
            Do::ToTabs => self.convert_indentation(true, window, cx),
            Do::SelectLines => self.select(cx, edits::select_lines),
            Do::CaretsAtLineEnds => self.select(cx, edits::carets_at_line_ends),
            Do::AddNext => self.add_next(cx),
            Do::SelectAll => self.select_all_like_it(cx),
            Do::ChangeAll => self.change_all(window, cx),
            Do::Expand => self.expand(window, cx),
            Do::Shrink => self.shrink(cx),
            Do::GoToLine => self.open_prompt(Asks::Line, window, cx),
            Do::GoToBracket => self.go_to_bracket(false, window, cx),
            Do::SelectToBracket => self.go_to_bracket(true, window, cx),
            Do::GoToDefinition => self.go_to_definition(window, cx),
            Do::GoToReferences => self.list_references(window, cx),
            Do::GoToSymbol => self.list_symbols(window, cx),
            Do::GoToProblem { is_forward } => self.go_to_problem(is_forward, cx),
            Do::Rename => self.ask_for_name(window, cx),
            Do::Format => self.format(None, window, cx),
            Do::FormatSelection => {
                let range = self.state.read(cx).selected_range();
                self.format(Some(range), window, cx);
            }
            Do::Find => self.open_find(false, window, cx),
            Do::Replace => self.open_find(true, window, cx),
            Do::FindNext { is_forward } => self.find_next(is_forward, window, cx),
            Do::Fold => self.fold(true, cx),
            Do::Unfold => self.fold(false, cx),
            Do::FoldLevel(level) => self.state.update(cx, |state, cx| state.fold_at_level(level.into(), cx)),
            Do::FoldAll => self.state.update(cx, |state, cx| state.fold_all(cx)),
            Do::UnfoldAll => self.state.update(cx, |state, cx| state.unfold_all(cx)),
        }
    }

    /// What one level of the text is written with.
    fn level(&self) -> String {
        if self.indentation.hard_tabs { "\t".into() } else { " ".repeat(self.indentation.tab_size) }
    }

    fn edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&Rope, &[Selection]) -> Option<Change>,
    ) {
        let state = self.state.read(cx);
        if let Some(change) = change(state.text(), &state.selections()) {
            self.apply(change, window, cx);
        }
    }

    /// One step for undo, with the selections it leaves.
    pub(super) fn apply(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let Change { edits, selections } = change;
        self.state.update(cx, |state, cx| {
            if !edits.is_empty() {
                let text = state.text().clone();
                let edits = if edits.len() > MAX_EDITS { vec![joined(&text, &edits)] } else { edits };
                // From the last one on, as each one moves what is behind it.
                let to_lsp =
                    |(range, new): (Range<usize>, String)| TextEdit { range: to_lsp(&text, &range), new_text: new };
                let edits: Vec<_> = edits.into_iter().rev().map(to_lsp).collect();
                state.begin_undo_group();
                state.apply_lsp_edits(&edits, window, cx);
                state.set_selections(selections, cx);
                state.end_undo_group();
            } else {
                state.set_selections(selections, cx);
            }
            cx.notify();
        });
    }

    fn select(&mut self, cx: &mut Context<Self>, select: impl FnOnce(&Rope, &[Selection]) -> Vec<Selection>) {
        self.state.update(cx, |state, cx| {
            let selections = select(state.text(), &state.selections());
            state.set_selections(selections, cx);
        });
    }

    /// Selects a place and brings it into view, also out of a fold.
    pub(super) fn go_to(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| reveal(state, range, cx));
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_taken = self.state.update(cx, |state, cx| {
            let enter = Box::new(Enter { secondary: false, shift: false });
            state.completion_menu_state().open && state.route_overlay_action(enter, window, cx)
        });
        if !is_taken {
            cx.propagate();
        }
    }

    fn convert_indentation(&mut self, to_tabs: bool, window: &mut Window, cx: &mut Context<Self>) {
        let width = self.indentation.tab_size;
        self.edit(window, cx, |text, selections| Some(edits::convert_indentation(text, selections, to_tabs, width)));
        self.indentation = TabSize { tab_size: width, hard_tabs: to_tabs };
        let indentation = self.indentation;
        self.state.update(cx, |state, cx| state.set_tab_size(indentation, cx));
    }

    /// Asks what the language knows, on a thread that may wait. The answer is
    /// for this text and this selection only.
    fn ask<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        question: impl FnOnce(&Language, &str) -> T + Send + 'static,
        answer: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let state = self.state.read(cx);
        let (text, selections) = (state.text().clone(), state.selections());
        if text.len() > MAX_TEXT {
            return self.say("The file is too large for this.", cx);
        }
        let language = self.language.clone();
        let asked = blocking::unblock({
            let text = text.clone();
            move || question(&language, &text.to_string())
        });
        self.asking = cx.spawn_in(window, async move |this, cx| {
            let found = asked.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let state = this.state.read(cx);
                if state.selections() == selections && *state.text() == text {
                    answer(this, found, window, cx);
                }
            });
        });
    }

    /// A few words at the caret, where Monaco has them too.
    pub(super) fn say(&mut self, words: &str, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let caret = state.cursor();
            let range = edits::word_at(state.text(), caret).unwrap_or(caret..caret);
            state.present_hover(range, message(words), cx);
        });
    }

    fn word(&self, cx: &App) -> Option<String> {
        let state = self.state.read(cx);
        edits::word_at(state.text(), state.cursor()).map(|range| state.text().slice(range).to_string())
    }

    /// First the word at the caret, then the next place that has it as well.
    fn add_next(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (text, mut selections) = (state.text(), state.selections());
        let range = selections[0].0.clone();
        if range.is_empty() {
            let Some(word) = edits::word_at(text, range.start) else { return };
            self.counts_words = Some(text.slice(word.clone()).to_string());
            return self.select(cx, |_, _| vec![(word, false)]);
        }
        let wanted = text.slice(range).to_string();
        let is_whole = self.counts_words.as_ref() == Some(&wanted);
        let places = edits::occurrences(&text.to_string(), &wanted, is_whole);
        let Some(next) = edits::next_occurrence(&places, &selections) else { return };
        // The newest one is the active one, which comes into view.
        selections.insert(0, (next, false));
        self.select(cx, |_, _| selections);
    }

    fn select_all_like_it(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (text, range) = (state.text(), state.selected_range());
        let is_word = range.is_empty();
        let range = if is_word { edits::word_at(text, range.start) } else { Some(range) };
        let Some(range) = range else { return };
        let places = edits::occurrences(&text.to_string(), &text.slice(range.clone()).to_string(), is_word);
        self.select_places(places, &range, cx);
    }

    /// `range` stays the active one.
    fn select_places(&mut self, mut places: Vec<Range<usize>>, range: &Range<usize>, cx: &mut Context<Self>) {
        let Some(active) = places.iter().position(|place| place.start <= range.start && place.end >= range.start)
        else {
            return;
        };
        places.swap(0, active);
        let is_cut = places.len() > MAX_CARETS;
        places.truncate(MAX_CARETS);
        self.select(cx, |_, _| places.into_iter().map(|place| (place, false)).collect());
        if is_cut {
            self.say(&format!("Only {MAX_CARETS} places are selected, there are more."), cx);
        }
    }

    fn change_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.state.read(cx).selected_range();
        if !range.is_empty() {
            return self.select_all_like_it(cx);
        }
        let caret = range.start;
        let question = move |language: &Language, text: &str| language.occurrences(text, caret);
        self.ask(window, cx, question, move |this, places, _, cx| this.select_places(places, &range, cx));
    }

    fn expand(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.state.read(cx).selected_range();
        let question = {
            let range = range.clone();
            move |language: &Language, text: &str| language.larger(text, &range)
        };
        self.ask(window, cx, question, move |this, larger, _, cx| {
            let Some(larger) = larger else { return };
            // Others are from another way.
            if this.expanded.last().is_none_or(|(_, last)| *last != range) {
                this.expanded.clear();
            }
            this.expanded.push((range, larger.clone()));
            this.select(cx, |_, _| vec![(larger, false)]);
        });
    }

    fn shrink(&mut self, cx: &mut Context<Self>) {
        let range = self.state.read(cx).selected_range();
        match self.expanded.pop() {
            Some((smaller, larger)) if larger == range => self.select(cx, |_, _| vec![(smaller, false)]),
            _ => self.expanded.clear(),
        }
    }

    fn go_to_bracket(&mut self, selects: bool, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.state.read(cx).cursor();
        let question = move |language: &Language, text: &str| language.matching_brackets(text, caret, true);
        self.ask(window, cx, question, move |this, found, _, cx| {
            let Some((open, close)) = found else { return };
            let is_at = |bracket: &Range<usize>| (bracket.start..=bracket.end).contains(&caret);
            match (selects, is_at(&open)) {
                (true, _) => this.go_to(open.start..close.end, cx),
                (false, true) => this.go_to(close.start..close.start, cx),
                (false, false) => this.go_to(open.start..open.start, cx),
            }
        });
    }

    fn go_to_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (caret, word) = (self.state.read(cx).cursor(), self.word(cx));
        let question = move |language: &Language, text: &str| language.definition(text, caret);
        self.ask(window, cx, question, move |this, found, _, cx| match (found, word) {
            (Some((_, place)), _) => this.go_to(place.start..place.start, cx),
            (None, Some(word)) => this.say(&format!("No definition found for “{word}”"), cx),
            (None, None) => this.say("No definition found", cx),
        });
    }

    fn list_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (caret, word) = (self.state.read(cx).cursor(), self.word(cx));
        let question = move |language: &Language, text: &str| {
            let spot = |range: Range<usize>| {
                let line = text[..range.start].rfind('\n').map_or(0, |end| end + 1);
                let end = text[line..].find('\n').map_or(text.len(), |length| line + length);
                // A file that was made smaller has everything in one line.
                let from = text.ceil_char_boundary(line.max(range.start.saturating_sub(MAX_BEFORE)));
                let to = text.floor_char_boundary(end.min(from + MAX_LINE));
                Spot { name: text[from..to].trim().to_string(), detail: "", depth: 0, range }
            };
            language.occurrences(text, caret).into_iter().take(MAX_SYMBOLS).map(spot).collect::<Vec<_>>()
        };
        self.ask(window, cx, question, move |this, spots, window, cx| match word {
            Some(word) if spots.len() > 1 => {
                this.open_places(format!("{} places of “{word}”", spots.len()), "References", spots, window, cx);
            }
            Some(word) => this.say(&format!("No other references of “{word}”"), cx),
            None => this.say("No references found", cx),
        });
    }

    fn list_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(window, cx, Language::outline, |this, symbols, window, cx| {
            if symbols.is_empty() {
                return this.say("The file has no symbols that are known here.", cx);
            }
            let hint = match symbols.len() {
                MAX_SYMBOLS => format!("The first {MAX_SYMBOLS} symbols"),
                _ => "Type the name of a symbol".into(),
            };
            this.open_places(hint, "Symbols", symbols, window, cx);
        });
    }

    fn go_to_problem(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        let caret = self.state.read(cx).cursor();
        let mut starts: Vec<_> = self.mistakes.iter().map(|mistake| mistake.range.start).collect();
        starts.sort_unstable();
        let next = if is_forward {
            starts.iter().find(|start| **start > caret).or(starts.first())
        } else {
            starts.iter().rev().find(|start| **start < caret).or(starts.last())
        };
        let Some(mistake) = next.and_then(|next| self.mistakes.iter().find(|mistake| mistake.range.start == *next))
        else {
            return self.say("No problems in the file", cx);
        };
        let (range, words) = (mistake.range.clone(), mistake.text.clone());
        self.go_to(range.start..range.start, cx);
        self.state.update(cx, |state, cx| state.present_hover(range, message(&words), cx));
    }

    fn ask_for_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let caret = self.state.read(cx).cursor();
        let question = move |language: &Language, text: &str| language.name_at(text, caret);
        self.ask(window, cx, question, |this, place, window, cx| match place {
            Ok(place) => this.open_prompt(Asks::Name(place), window, cx),
            Err(problem) => this.say(&problem, cx),
        });
    }

    /// Answers the question for a name.
    pub(super) fn rename(&mut self, place: &Range<usize>, new: String, window: &mut Window, cx: &mut Context<Self>) {
        let at = place.start;
        let question = move |language: &Language, text: &str| {
            let mut edits = language.rename(text, at, &new)?;
            edits.sort_by_key(|(range, _)| range.start);
            Ok::<_, String>(edits)
        };
        self.ask(window, cx, question, |this, edits, window, cx| match edits {
            Ok(edits) => {
                this.close_overlay(window, cx);
                this.apply_around_caret(edits, window, cx);
            }
            Err(problem) => this.refuse(problem, cx),
        });
    }

    fn apply_around_caret(&mut self, edits: Vec<Edit>, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let caret = edits::carried(&state.text().to_string(), &edits, state.cursor());
        self.apply(Change { edits, selections: vec![(caret..caret, false)] }, window, cx);
    }

    fn format(&mut self, range: Option<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        let layout = Layout { width: self.indentation.tab_size, has_tabs: self.indentation.hard_tabs };
        let question = move |language: &Language, text: &str| {
            let formatted = language.format(text, range, layout)?;
            Ok::<_, String>(edits::differences(text, &formatted))
        };
        self.ask(window, cx, question, |this, edits, window, cx| match edits {
            Ok(edits) if edits.is_empty() => {}
            Ok(edits) => this.apply_around_caret(edits, window, cx),
            Err(problem) => this.say(&format!("Cannot be formatted: {problem}"), cx),
        });
    }

    /// The innermost block the caret is in that is not folded yet, or the one
    /// that is folded there.
    fn fold(&mut self, folds: bool, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let row = state.cursor_position().line as usize;
            let folded: Vec<usize> = state.display_map().folded_ranges().iter().map(|fold| fold.start_line).collect();
            let around = |fold: &&gpui_kit::component::input::FoldRange| {
                fold.start_line <= row && fold.end_line >= row && folds != folded.contains(&fold.start_line)
            };
            let found = state.fold_candidates().iter().filter(around).map(|fold| fold.start_line).max();
            if let Some(line) = found {
                state.set_folded(line, folds, cx);
                if folds {
                    // It would stand in what cannot be seen.
                    let start = state.text().line_start_offset(line);
                    let end = start + state.text().slice_line(line).to_string().trim_end().len();
                    if state.cursor() > end {
                        state.set_selected_range(end..end, cx);
                    }
                }
            }
        });
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_open = !matches!(std::mem::take(&mut self.overlay), Overlay::None);
        if was_open {
            window.focus(&self.state.focus_handle(cx), cx);
            cx.notify();
        }
        was_open
    }
}

/// Selects a place and shows it, in the middle of the view if it was out of
/// sight. The keyboard stays where it is.
pub(super) fn reveal(state: &mut EditorState, range: Range<usize>, cx: &mut Context<EditorState>) {
    let place = state.text().offset_to_position(range.start);
    let row = place.line as usize;
    let was_seen = state.visible_row_range().is_some_and(|rows| rows.contains(&row));
    state.unfold_at(place, cx);
    state.set_selected_range(range, cx);
    let Some(height) = state.line_height().filter(|_| !was_seen) else { return };
    let top = state.display_map().buffer_line_to_display_row(row) as f64 * f64::from(f32::from(height));
    let view = f64::from(f32::from(state.input_bounds().size.height));
    let lowest = (view - state.content_height_f64()).min(0.0);
    state.set_scroll_y_f64((view / 2.0 - top).clamp(lowest, 0.0), cx);
}

fn message(words: &str) -> Hover {
    // A mistake may have signs in it that mean something in Markdown.
    let is_mark = |c: char| c.is_ascii_punctuation() && !".,:;'\"()/".contains(c);
    let escaped = words.chars().flat_map(|c| is_mark(c).then_some('\\').into_iter().chain([c])).collect();
    let contents = HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: escaped });
    Hover { contents, range: None }
}

/// One change that does what many do.
fn joined(text: &Rope, edits: &[Edit]) -> Edit {
    let (start, end) = (edits[0].0.start, edits[edits.len() - 1].0.end);
    let mut new = String::new();
    let mut at = start;
    for (range, insert) in edits {
        new.push_str(&text.slice(at..range.start).to_string());
        new.push_str(insert);
        at = range.end;
    }
    (start..end, new)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::{KeyBindingContextPredicate, Keystroke};

    use super::{ANY_INPUT, COMMANDS, CONTEXT, Rope, edits, joined};

    #[test]
    fn every_key_can_be_read_and_has_one_command() {
        for system in 0..3 {
            let mut seen = HashSet::new();
            for command in COMMANDS {
                for keys in command.keys(system) {
                    assert!(keys.split(' ').all(|key| Keystroke::parse(key).is_ok()), "{keys}");
                    assert!(seen.insert(keys), "{keys} is there twice");
                }
            }
        }
        assert!([CONTEXT, ANY_INPUT].iter().all(|context| KeyBindingContextPredicate::parse(context).is_ok()));
    }

    #[test]
    fn many_changes_become_one() {
        let text = Rope::from("a b c d");
        let edits = [(2..3, "x".into()), (4..4, "y ".into()), (6..7, String::new())];
        let whole = joined(&text, &edits);
        assert_eq!(whole, (2..7, "x y c ".into()));
        assert_eq!(edits::applied(&text, &[whole]), edits::applied(&text, &edits));
    }
}
