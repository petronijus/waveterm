//! The input under the header that opens a path, with what `wavesrv` suggests
//! for it.

use std::ops::Range;

use gpui_kit::component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{FetchSuggestionsData, SuggestionType};

use crate::files::{is_local, look, resolve};
use crate::icons::icon;
use crate::pane::FirstClick as _;
use crate::state::{AppState, call};
use crate::theme::Colors;

const PAGE: isize = 10;

pub enum OpenEvent {
    Open(String),
    Close,
}

pub struct OpenFile {
    client: Client,
    connection: String,
    directory: String,
    /// `wavesrv` keeps what it listed under this name until it is told that
    /// nobody needs it.
    widget: String,
    input: Entity<InputState>,
    suggestions: Vec<SuggestionType>,
    is_fetched: bool,
    selected: usize,
    requests: i64,
    fetching: Task<()>,
    scroll: ScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<OpenEvent> for OpenFile {}

impl Focusable for OpenFile {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl OpenFile {
    pub fn new(
        client: Client,
        connection: String,
        directory: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Open File..."));
        let typed = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.selected = 0;
                this.fetch(cx);
            }
        });
        let mut this = Self {
            client,
            connection,
            directory,
            widget: uuid::Uuid::new_v4().to_string(),
            input,
            suggestions: Vec::new(),
            is_fetched: false,
            selected: 0,
            requests: 0,
            fetching: Task::ready(()),
            scroll: ScrollHandle::new(),
            _typed: typed,
        };
        this.fetch(cx);
        this
    }

    fn route(connection: &str) -> Option<String> {
        (!is_local(connection)).then(|| format!("conn:{connection}"))
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.requests += 1;
        let request = FetchSuggestionsData {
            suggestion_type: "file".into(),
            query: self.input.read(cx).value().to_string(),
            widget_id: self.widget.clone(),
            req_num: self.requests,
            file_cwd: self.directory.clone(),
            file_connection: self.connection.clone(),
            ..Default::default()
        };
        let route = Self::route(&self.connection);
        let answer = call(&self.client, move |client| {
            let caller = client.rpc();
            match &route {
                Some(route) => caller.route(route).fetch_suggestions(&request),
                None => caller.fetch_suggestions(&request),
            }
        });
        self.fetching = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.suggestions = match answer {
                    Ok(answer) => answer.unwrap_or_default().suggestions,
                    Err(error) => {
                        tracing::warn!(%error, "no suggestions");
                        Vec::new()
                    }
                };
                this.is_fetched = true;
                this.selected = this.selected.min(this.suggestions.len().saturating_sub(1));
                cx.notify();
            });
        });
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.suggestions.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
        self.scroll.scroll_to_item(self.selected);
        cx.stop_propagation();
        cx.notify();
    }

    fn choose(&mut self, at: usize, cx: &mut Context<Self>) {
        let typed = resolve(&self.directory, self.input.read(cx).value().trim());
        let path = self.suggestions.get(at).map_or(typed, |suggestion| suggestion.file_path.clone());
        cx.emit(if path.is_empty() { OpenEvent::Close } else { OpenEvent::Open(path) });
    }

    /// Writes out the selected name, and for a directory goes on inside it.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(suggestion) = self.suggestions.get(self.selected) else { return };
        let end = if suggestion.file_mimetype == "directory" { "/" } else { "" };
        let text = format!("{}{end}", suggestion.file_name);
        self.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
        });
        self.selected = 0;
        self.fetch(cx);
    }

    fn render_suggestion(&self, at: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let suggestion = &self.suggestions[at];
        let (name, color) = look(&suggestion.file_mimetype, &AppState::config(cx), cx);
        let is_match =
            HighlightStyle { color: Some(colors.accent), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let matches = match_ranges(&suggestion.display, &suggestion.match_pos);
        let text = StyledText::new(suggestion.display.clone())
            .with_highlights(matches.into_iter().map(|range| (range, is_match)));
        let is_selected = at == self.selected;
        div()
            .id(("suggestion", at))
            .role(Role::ListBoxOption)
            .aria_label(suggestion.display.clone())
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .map(|this| if is_selected { this.bg(colors.highlight) } else { this.hover(|this| this.bg(colors.hover)) })
            .child(icon(&name).size_3p5().text_color(color))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .ignore_first_click()
            .on_click(cx.listener(move |this, _, _, cx| this.choose(at, cx)))
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        let caller = self.client.rpc().no_answer();
        let route = Self::route(&self.connection);
        let told = match &route {
            Some(route) => caller.route(route).dispose_suggestions(&self.widget),
            None => caller.dispose_suggestions(&self.widget),
        };
        if let Err(error) = told {
            tracing::debug!(%error, "suggestions are not disposed of");
        }
    }
}

impl Render for OpenFile {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let rows: Vec<_> = (0..self.suggestions.len()).map(|at| self.render_suggestion(at, cx)).collect();
        let is_empty = self.is_fetched && rows.is_empty();
        let list = div()
            .id("suggestions")
            .role(Role::ListBox)
            .aria_label("Suggestions")
            .test_support()
            .max_h(px(320.0))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .children(rows);
        div()
            .id("open-file")
            .test_support()
            .occlude()
            .w(px(384.0))
            .max_w_full()
            .rounded_b_lg()
            .bg(colors.modal)
            .border_1()
            .border_color(colors.border)
            .shadow_lg()
            .text_xs()
            .text_color(colors.text)
            .overflow_hidden()
            // The input would take these keys for its text.
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| this.step(-PAGE, cx)))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| this.step(PAGE, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| this.complete(window, cx)))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                this.choose(this.selected, cx);
            }))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(OpenEvent::Close);
            }))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(OpenEvent::Close)))
            .child(div().p_2().child(Input::new(&self.input).aria_label("Open File")))
            .child(list)
            .when(is_empty, |this| {
                this.child(div().p_4().text_center().text_color(colors.secondary_text).child("No Suggestions"))
            })
    }
}

/// `wavesrv` counts characters, the text here is measured in bytes.
fn match_ranges(text: &str, positions: &[i64]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (at, (start, c)) in text.char_indices().enumerate() {
        if !positions.contains(&(at as i64)) {
            continue;
        }
        let end = start + c.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::match_ranges;

    #[test]
    fn matches_are_joined_and_counted_in_bytes() {
        assert_eq!(match_ranges("žluť.txt", &[0, 1, 4]), [0..3, 6..7]);
        assert!(match_ranges("abc", &[]).is_empty());
        assert_eq!(match_ranges("abcd", &[0, 2, 9]), [0..1, 2..3]);
    }
}
