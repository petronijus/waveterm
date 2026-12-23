//! Search and replace in the text, with regular expressions. GPUI Kit's own
//! search knows none, so that this one stands on the text and its marks.

use std::ops::Range;
use std::time::Duration;

use fancy_regex::{Captures, Regex, RegexBuilder};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Input, InputEvent, InputState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::editor::TextEditor;
use super::edits::{self, Change, Edit};
use crate::icons::icon;
use crate::theme::Colors;

/// As many as Monaco counts.
const MAX_MATCHES: usize = 19_999;
/// After a change of the text, before it is searched again.
const PAUSE: Duration = Duration::from_millis(200);
const WIDTH: Pixels = px(460.0);

#[derive(Debug, Clone, Default, PartialEq)]
struct Query {
    text: String,
    is_case_sensitive: bool,
    is_whole_word: bool,
    is_regex: bool,
}

impl Query {
    fn compile(&self) -> Result<Regex, String> {
        let pattern = if self.is_regex { self.text.clone() } else { fancy_regex::escape(&self.text).into_owned() };
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.is_case_sensitive)
            .multi_line(true)
            .crlf(true)
            .build()
            .map_err(|error| error.to_string())
    }

    fn find(&self, text: &str, within: &Range<usize>) -> Result<Vec<Range<usize>>, String> {
        if self.text.is_empty() {
            return Ok(Vec::new());
        }
        let regex = self.compile()?;
        let (mut found, mut from, mut last) = (Vec::new(), within.start, None);
        while found.len() < MAX_MATCHES {
            let next = regex.find_from_pos(text, from).map_err(|error| error.to_string())?;
            let Some(next) = next.map(|next| next.range()).filter(|next| next.end <= within.end) else { break };
            // Nothing, right behind something, is no match of its own.
            let is_new = !next.is_empty() || last != Some(next.start);
            let step = if next.is_empty() { text[next.end..].chars().next().map(char::len_utf8) } else { Some(0) };
            last = Some(next.end);
            let after = step.map(|step| next.end + step);
            if is_new && self.accepts(text, &next) {
                found.push(next);
            }
            match after {
                Some(after) => from = after,
                None => break,
            }
        }
        Ok(found)
    }

    fn accepts(&self, text: &str, range: &Range<usize>) -> bool {
        if !self.is_whole_word {
            return true;
        }
        let goes_on = |inside: Option<char>, outside: Option<char>| {
            inside.is_some_and(edits::is_word) && outside.is_some_and(edits::is_word)
        };
        let found = &text[range.clone()];
        !goes_on(found.chars().next(), text[..range.start].chars().next_back())
            && !goes_on(found.chars().next_back(), text[range.end..].chars().next())
    }

    /// The changes that put `replacement` in the place of each match.
    fn replace(&self, text: &str, places: &[Range<usize>], replacement: &Replacement) -> Result<Vec<Edit>, String> {
        let regex = self.compile()?;
        let edit = |place: &Range<usize>| {
            let new = if self.is_regex {
                let captures = regex.captures_from_pos(text, place.start).map_err(|error| error.to_string())?;
                captures.map(|captures| expand(&replacement.text, &captures)).unwrap_or_default()
            } else {
                replacement.text.clone()
            };
            let new = if replacement.keeps_case { like(&text[place.clone()], &new) } else { new };
            Ok((place.clone(), new))
        };
        places.iter().map(edit).collect()
    }
}

struct Replacement {
    text: String,
    keeps_case: bool,
}

/// `$1`, `$&` and `$0`, `$$`, `\n`, `\t`, `\\`, and the case of the next group with
/// `\u`, `\U`, `\l` and `\L`, as Monaco has them.
fn expand(template: &str, captures: &Captures<str>) -> String {
    let mut out = String::new();
    let mut case: Vec<char> = Vec::new();
    let mut rest = template;
    while let Some(c) = rest.chars().next() {
        let next = rest[c.len_utf8()..].chars().next();
        let mut length = c.len_utf8() + next.map_or(0, char::len_utf8);
        match (c, next) {
            ('\\', Some('n')) => out.push('\n'),
            ('\\', Some('t')) => out.push('\t'),
            ('\\', Some('\\')) => out.push('\\'),
            ('\\', Some(next @ ('u' | 'U' | 'l' | 'L'))) => case.push(next),
            ('$', Some('$')) => out.push('$'),
            ('$', Some('&')) => out.push_str(&in_case(group(captures, 0), &std::mem::take(&mut case))),
            ('$', Some('0'..='9')) => {
                let digits = |count: usize| rest.get(1..=count).and_then(|digits| digits.parse::<usize>().ok());
                // Two digits are one group only if there are so many.
                let two = digits(2).filter(|group| *group > 0 && *group < captures.len());
                let index = two.or(digits(1)).unwrap_or_default();
                length = if two.is_some() { 3 } else { 2 };
                if index < captures.len() {
                    out.push_str(&in_case(group(captures, index), &std::mem::take(&mut case)));
                } else {
                    out.push_str(&rest[..length]);
                }
            }
            _ => {
                out.push(c);
                length = c.len_utf8();
            }
        }
        rest = &rest[length..];
    }
    out
}

fn group<'a>(captures: &Captures<'a, str>, index: usize) -> &'a str {
    captures.get(index).map_or("", |group| group.as_str())
}

fn in_case(text: &str, case: &[char]) -> String {
    let mut out = String::new();
    let mut case = case.iter().peekable();
    for c in text.chars() {
        match case.peek() {
            Some('u' | 'U') => out.extend(c.to_uppercase()),
            Some('l' | 'L') => out.extend(c.to_lowercase()),
            _ => out.push(c),
        }
        // The small ones are for one letter.
        case.next_if(|case| matches!(case, 'u' | 'l'));
    }
    out
}

/// `new` in capitals, or with a capital, if `old` is.
fn like(old: &str, new: &str) -> String {
    let has = |test: fn(char) -> bool| old.chars().any(test);
    let first = |text: &str| text.chars().next();
    if has(char::is_uppercase) && !has(char::is_lowercase) {
        return new.to_uppercase();
    }
    if has(char::is_lowercase) && !has(char::is_uppercase) {
        return new.to_lowercase();
    }
    match (first(old), first(new)) {
        (Some(old), Some(letter)) if old.is_uppercase() => letter.to_uppercase().chain(new.chars().skip(1)).collect(),
        (Some(old), Some(letter)) if old.is_lowercase() => letter.to_lowercase().chain(new.chars().skip(1)).collect(),
        _ => new.into(),
    }
}

/// The match after a place, and after the last one the first.
fn next(matches: &[Range<usize>], from: &Range<usize>, is_forward: bool) -> Option<usize> {
    let last = matches.len().checked_sub(1)?;
    Some(if is_forward {
        let after = matches.partition_point(|found| found.start < from.end || found == from);
        if after > last { 0 } else { after }
    } else {
        matches.partition_point(|found| found.start < from.start).checked_sub(1).unwrap_or(last)
    })
}

pub struct Find {
    input: Entity<InputState>,
    replacement: Entity<InputState>,
    query: Query,
    keeps_case: bool,
    is_replacing: bool,
    matches: Vec<Range<usize>>,
    problem: Option<SharedString>,
    /// Where the text is searched: what was selected, or everywhere.
    scope: Option<RangeDecorationCollection>,
    marks: RangeDecorationCollection,
    current: RangeDecorationCollection,
    /// Where the caret was when the search began; typing goes on from there.
    from: usize,
    searching: Task<()>,
    _typed: Subscription,
}

#[derive(Clone, Copy, PartialEq)]
enum Go {
    /// To the first match from where the search began.
    Typed,
    Next,
    Stay,
}

impl TextEditor {
    pub(super) fn open_find(&mut self, replaces: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let state = self.state.read(cx);
        let range = state.selected_range();
        // Several lines are where to search, not what for.
        let selected = Some(state.text().slice(range.clone()).to_string());
        let selected = selected.filter(|text| !text.is_empty() && !text.contains('\n') && self.is_focused(window, cx));
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace"));
            let typed = cx.subscribe(&input, |this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.set_query(|query| query.text = text, cx);
                }
            });
            let mut marks = || self.state.update(cx, |state, cx| state.create_range_decorations_collection(vec![], cx));
            self.find = Some(Find {
                input,
                replacement,
                query: Query::default(),
                keeps_case: false,
                is_replacing: false,
                matches: Vec::new(),
                problem: None,
                scope: None,
                marks: marks(),
                current: marks(),
                from: range.start,
                searching: Task::ready(()),
                _typed: typed,
            });
        }
        let is_read_only = self.is_read_only;
        let Some(find) = &mut self.find else { return };
        find.from = range.start;
        find.is_replacing = (find.is_replacing || replaces) && !is_read_only;
        find.input.update(cx, |input, cx| {
            if let Some(text) = selected {
                input.set_value(
                    if find.query.is_regex { fancy_regex::escape(&text).into_owned() } else { text },
                    window,
                    cx,
                );
            }
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let text = find.input.read(cx).value().to_string();
        find.query.text = text;
        self.search(Go::Stay, Duration::ZERO, cx);
        cx.notify();
    }

    fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.state.focus_handle(cx).is_focused(window)
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(find) = self.find.take() else { return false };
        for marks in [Some(find.marks), Some(find.current), find.scope].into_iter().flatten() {
            marks.dispose(cx);
        }
        window.focus(&self.state.focus_handle(cx), cx);
        cx.notify();
        true
    }

    fn set_query(&mut self, change: impl FnOnce(&mut Query), cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let old = find.query.clone();
        change(&mut find.query);
        if find.query != old {
            self.search(Go::Typed, Duration::ZERO, cx);
        }
    }

    /// The text changed.
    pub(super) fn find_again(&mut self, cx: &mut Context<Self>) {
        if self.find.is_some() {
            self.search(Go::Stay, PAUSE, cx);
        }
    }

    fn scope(&self, cx: &App) -> Option<Range<usize>> {
        self.find.as_ref()?.scope.as_ref()?.get_ranges(cx).into_iter().next()
    }

    fn search(&mut self, go: Go, after: Duration, cx: &mut Context<Self>) {
        let Some(query) = self.find.as_ref().map(|find| find.query.clone()) else { return };
        let searching = cx.spawn(async move |this, cx| {
            if !after.is_zero() {
                cx.background_executor().timer(after).await;
            }
            let Ok((text, scope)) = this.read_with(cx, |this, cx| (this.state.read(cx).text().clone(), this.scope(cx)))
            else {
                return;
            };
            let found = blocking::unblock({
                let text = text.clone();
                move || {
                    let text = text.to_string();
                    query.find(&text, &scope.unwrap_or(0..text.len()))
                }
            });
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                // Else it is searched again already.
                if *this.state.read(cx).text() == text {
                    this.found(found, go, cx);
                }
            });
        });
        if let Some(find) = &mut self.find {
            find.searching = searching;
        }
    }

    fn found(&mut self, found: Result<Vec<Range<usize>>, String>, go: Go, cx: &mut Context<Self>) {
        let color = cx.theme().warning;
        let Some(find) = &mut self.find else { return };
        find.problem = found.as_ref().err().map(|problem| problem.clone().into());
        find.matches = found.unwrap_or_default();
        let mark = |range: &Range<usize>| {
            RangeDecoration::new(range.clone()).with_color(color.opacity(0.25)).with_style(RangeDecorationStyle::Fill)
        };
        find.marks.set(find.matches.iter().filter(|range| !range.is_empty()).map(mark).collect(), cx);
        let from = find.from;
        match go {
            Go::Typed => {
                if let Some(at) = next(&find.matches, &(from..from), true) {
                    self.go_to_match(at, cx);
                }
            }
            Go::Next => self.step(true, cx),
            Go::Stay => self.mark_current(cx),
        }
        cx.notify();
    }

    fn go_to_match(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(range) = self.find.as_ref().and_then(|find| find.matches.get(at).cloned()) else { return };
        self.go_to(range, cx);
        self.mark_current(cx);
    }

    /// The match that is selected.
    fn current(&self, cx: &App) -> Option<usize> {
        let selected = self.state.read(cx).selected_range();
        self.find
            .as_ref()?
            .matches
            .binary_search_by_key(&(selected.start, selected.end), |found| (found.start, found.end))
            .ok()
    }

    /// The selection cannot be seen while the keyboard is in the search.
    pub(super) fn mark_current(&mut self, cx: &mut Context<Self>) {
        let current = self.current(cx);
        let color = cx.theme().warning;
        let Some(find) = &self.find else { return };
        let range = current.and_then(|at| find.matches.get(at)).filter(|range| !range.is_empty());
        let mark = |range: &Range<usize>| {
            RangeDecoration::new(range.clone()).with_color(color).with_style(RangeDecorationStyle::Frame)
        };
        find.current.set(range.map(mark).into_iter().collect(), cx);
    }

    fn step(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        let selected = self.state.read(cx).selected_range();
        let Some(find) = &mut self.find else { return };
        if let Some(at) = next(&find.matches, &selected, is_forward) {
            find.from = find.matches[at].start;
            self.go_to_match(at, cx);
            cx.notify();
        }
    }

    pub(super) fn find_next(&mut self, is_forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        match &self.find {
            Some(find) if !find.query.text.is_empty() => self.step(is_forward, cx),
            _ => self.open_find(false, window, cx),
        }
    }

    fn replacement(&self, cx: &App) -> Option<(Query, Replacement)> {
        let find = self.find.as_ref()?;
        let text = find.replacement.read(cx).value().to_string();
        Some((find.query.clone(), Replacement { text, keeps_case: find.keeps_case }))
    }

    /// Replaces the match that is selected, and goes to the next one.
    fn replace_one(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(at), Some((query, replacement))) = (self.current(cx), self.replacement(cx)) else {
            return self.step(true, cx);
        };
        let place = self.find.as_ref().map(|find| find.matches[at].clone()).unwrap_or_default();
        let text = self.state.read(cx).text().to_string();
        // It may be typed over since the last search.
        let is_match = query.find(&text, &(place.start..place.end)).is_ok_and(|found| found.contains(&place));
        let Some(Ok(edits)) = is_match.then(|| query.replace(&text, &[place], &replacement)) else {
            return self.search(Go::Next, Duration::ZERO, cx);
        };
        let end = edits[0].0.start + edits[0].1.len();
        self.apply(Change { edits, selections: vec![(end..end, false)] }, window, cx);
        self.search(Go::Next, Duration::ZERO, cx);
    }

    fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((query, replacement)) = self.replacement(cx) else { return };
        let (text, scope) = (self.state.read(cx).text().clone(), self.scope(cx));
        let replaced = blocking::unblock({
            let text = text.clone();
            move || {
                let text = text.to_string();
                let places = query.find(&text, &scope.unwrap_or(0..text.len()))?;
                query.replace(&text, &places, &replacement)
            }
        });
        let replacing = cx.spawn_in(window, async move |this, cx| {
            let replaced = replaced.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let state = this.state.read(cx);
                let Ok(edits) = replaced else { return };
                if *state.text() != text || edits.is_empty() {
                    return;
                }
                let caret = edits::carried(&text.to_string(), &edits, state.cursor());
                this.apply(Change { edits, selections: vec![(caret..caret, false)] }, window, cx);
                this.search(Go::Stay, Duration::ZERO, cx);
            });
        });
        if let Some(find) = &mut self.find {
            find.searching = replacing;
        }
    }

    fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        let range = self.state.read(cx).selected_range();
        let color = cx.theme().accent;
        let Some(find) = &mut self.find else { return };
        match find.scope.take() {
            Some(scope) => scope.dispose(cx),
            None if range.is_empty() => return,
            None => {
                let mark = RangeDecoration::new(range.clone()).with_color(color.opacity(0.15));
                let mark = mark.with_style(RangeDecorationStyle::Fill);
                let create = |state: &mut gpui_kit::component::input::EditorState, cx: &mut Context<_>| {
                    state.create_range_decorations_collection(vec![mark], cx)
                };
                find.scope = Some(self.state.update(cx, create));
                find.from = range.start;
            }
        }
        self.search(Go::Stay, Duration::ZERO, cx);
        cx.notify();
    }

    fn on_find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let Some(find) = &self.find else { return };
        let is_replacement = find.replacement.focus_handle(cx).is_focused(window);
        let (own, all) = if cfg!(target_os = "macos") {
            let modifiers = keys.modifiers;
            (modifiers.platform && modifiers.alt, modifiers.platform)
        } else {
            (keys.modifiers.alt && !keys.modifiers.control, keys.modifiers.alt && keys.modifiers.control)
        };
        match keys.key.as_str() {
            "escape" => _ = self.close_find(window, cx),
            "enter" if is_replacement && all => self.replace_all(window, cx),
            "enter" if is_replacement => self.replace_one(window, cx),
            "enter" => self.step(!keys.modifiers.shift, cx),
            "c" if own => self.set_query(|query| query.is_case_sensitive = !query.is_case_sensitive, cx),
            "w" if own => self.set_query(|query| query.is_whole_word = !query.is_whole_word, cx),
            "r" if own => self.set_query(|query| query.is_regex = !query.is_regex, cx),
            "l" if own => self.toggle_scope(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_find(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let colors = Colors::get(cx);
        let count = find.matches.len();
        let button = |id: &'static str, name: &'static str, label: &'static str| {
            Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(label).accessibility_label(label)
        };
        let toggle = |id, name, label, is_on: bool, set: fn(&mut Query)| {
            let toggled = cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| this.set_query(set, cx));
            button(id, name, label).toggled(is_on).selected(is_on).on_click(toggled)
        };
        let query = &find.query;
        let place = match (&find.problem, count, self.current(cx)) {
            (Some(_), ..) => "Invalid".into(),
            (None, 0, _) => "No results".into(),
            (None, MAX_MATCHES, at) => format!("{} of {count}+", at.map_or("?".into(), |at| (at + 1).to_string())),
            (None, _, at) => format!("{} of {count}", at.map_or("?".into(), |at| (at + 1).to_string())),
        };
        let is_wrong = !query.text.is_empty() && count == 0;
        let status = div()
            .id("find-results")
            .role(Role::Status)
            .aria_label(format!("Results: {place}"))
            .test_support()
            .flex_none()
            .min_w(px(72.0))
            .text_xs()
            .text_color(if is_wrong { colors.error } else { colors.secondary_text })
            .when(!query.text.is_empty(), |status| status.child(place));
        let has_scope = find.scope.is_some();
        let can_scope = has_scope || !self.state.read(cx).selected_range().is_empty();
        let field = |input: &Entity<InputState>, label: &'static str| {
            div().flex_1().min_w_0().child(Input::new(input).small().aria_label(label))
        };
        let row = || div().flex().items_center().gap_1();
        let first = row()
            .when(!self.is_read_only, |row| {
                let name = if find.is_replacing { "chevron-down" } else { "chevron-right" };
                row.child(button("find-replaces", name, "Toggle Replace").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(find) = &mut this.find {
                        find.is_replacing = !find.is_replacing;
                        cx.notify();
                    }
                })))
            })
            .child(field(&find.input, "Find"))
            .child(toggle("find-case", "case-sensitive", "Match Case", query.is_case_sensitive, |query| {
                query.is_case_sensitive = !query.is_case_sensitive;
            }))
            .child(toggle("find-word", "whole-word", "Match Whole Word", query.is_whole_word, |query| {
                query.is_whole_word = !query.is_whole_word;
            }))
            .child(toggle("find-regex", "regex", "Use Regular Expression", query.is_regex, |query| {
                query.is_regex = !query.is_regex;
            }))
            .child(status)
            .child(
                button("find-previous", "arrow-up", "Previous Match (Shift+Enter)")
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step(false, cx))),
            )
            .child(
                button("find-next", "arrow-down", "Next Match (Enter)")
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.step(true, cx))),
            )
            .child(
                button("find-scope", "scan-text", "Find in Selection")
                    .toggled(has_scope)
                    .selected(has_scope)
                    .disabled(!can_scope)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_scope(cx))),
            )
            .child(
                button("find-close", "x", "Close (Escape)")
                    .on_click(cx.listener(|this, _, window, cx| _ = this.close_find(window, cx))),
            );
        let second = find.is_replacing.then(|| {
            row()
                .pl(px(28.0))
                .child(field(&find.replacement, "Replace"))
                .child(
                    button("replace-case", "case-upper", "Preserve Case")
                        .toggled(find.keeps_case)
                        .selected(find.keeps_case)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(find) = &mut this.find {
                                find.keeps_case = !find.keeps_case;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("replace-one", "replace", "Replace (Enter)")
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, window, cx| this.replace_one(window, cx))),
                )
                .child(
                    button("replace-all", "replace-all", "Replace All")
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, window, cx| this.replace_all(window, cx))),
                )
        });
        let problem = find.problem.clone().map(|problem| {
            div()
                .id("find-problem")
                .role(Role::Alert)
                .aria_label(problem.clone())
                .test_support()
                .pl(px(28.0))
                .text_xs()
                .text_color(colors.error)
                .child(problem)
        });
        let panel = div()
            .id("find")
            .role(Role::Search)
            .aria_label("Find in the file")
            .test_support()
            .absolute()
            .top_0()
            .right(px(16.0))
            .w(WIDTH)
            .max_w(relative(0.95))
            .occlude()
            .font_family(cx.theme().font_family.clone())
            .text_sm()
            .text_color(colors.text)
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .rounded_b_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .capture_key_down(cx.listener(|this, event, window, cx| this.on_find_key(event, window, cx)))
            .child(first)
            .children(second)
            .children(problem);
        Some(panel)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::input::Rope;

    use super::{Query, Replacement, edits, next};

    fn query(text: &str, is_regex: bool) -> Query {
        Query { text: text.into(), is_regex, ..Default::default() }
    }

    fn found<'a>(query: &Query, text: &'a str) -> Vec<&'a str> {
        query.find(text, &(0..text.len())).unwrap().into_iter().map(|range| &text[range]).collect()
    }

    fn replaced(query: &Query, text: &str, new: &str, keeps_case: bool) -> String {
        let places = query.find(text, &(0..text.len())).unwrap();
        let edits = query.replace(text, &places, &Replacement { text: new.into(), keeps_case }).unwrap();
        edits::applied(&Rope::from(text), &edits).to_string()
    }

    #[test]
    fn a_query_has_its_options() {
        let text = "Foo foo_ a.b axb\nfoo";
        assert_eq!(found(&query("foo", false), text).len(), 3);
        assert_eq!(found(&Query { is_case_sensitive: true, ..query("foo", false) }, text).len(), 2);
        assert_eq!(found(&Query { is_whole_word: true, ..query("foo", false) }, text), ["Foo", "foo"]);
        assert_eq!(found(&query("a.b", false), text), ["a.b"]);
        assert_eq!(found(&query("a.b", true), text), ["a.b", "axb"]);
        assert_eq!(found(&query("^foo$", true), "foo\r\nfoo\r\n").len(), 2);
        assert_eq!(found(&query("(?<=a)x", true), "ax bx").len(), 1);
        let within = query("foo", false).find(text, &(4..10)).unwrap();
        assert_eq!((within.len(), &within[0]), (1, &(4..7)));
        assert!(query("(", true).find(text, &(0..1)).is_err());
        assert!(found(&query("", true), text).is_empty());
    }

    #[test]
    fn a_replacement_can_use_what_was_found() {
        let swap = query(r"(\w+) (\w+)", true);
        assert_eq!(replaced(&swap, "ab cd", "$2-$1-$&-$$-$3", false), "cd-ab-ab cd-$-$3");
        assert_eq!(replaced(&swap, "ab cd", r"\u$1\n\U$2\\", false), "Ab\nCD\\");
        assert_eq!(replaced(&query("b", false), "abc", "$1", false), "a$1c");
        assert_eq!(replaced(&query("^", true), "a\nb", "- ", false), "- a\n- b");
        assert_eq!(replaced(&query("foo", false), "FOO Foo foo", "bar", true), "BAR Bar bar");
    }

    #[test]
    fn matches_go_round() {
        let matches = [2..3, 5..6, 9..10];
        assert_eq!(next(&matches, &(2..3), true), Some(1));
        assert_eq!(next(&matches, &(9..10), true), Some(0));
        assert_eq!(next(&matches, &(2..3), false), Some(2));
        assert_eq!(next(&matches, &(7..7), false), Some(1));
        assert_eq!(next(&matches, &(5..5), true), Some(1));
        assert_eq!(next(&[], &(0..0), true), None);
    }
}
