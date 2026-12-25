//! The search in the terminal and its history.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_term::{Match, Query};

use super::TerminalView;
use crate::icons::icon;
use crate::theme::Colors;

/// Output goes on while the search is open; it is searched now and then.
const AGAIN: Duration = Duration::from_millis(200);
const WIDTH: Pixels = px(330.0);

pub struct Search {
    input: Entity<InputState>,
    query: Query,
    matches: Vec<Match>,
    current: usize,
    searching: Option<Task<()>>,
    /// Something was written since the last search.
    is_stale: bool,
    _events: Subscription,
}

#[derive(Clone, Copy)]
enum Go {
    /// The newest, as that is where the user looks.
    Last,
    /// Where it is, although there may be more by now.
    Stay,
}

impl Search {
    /// The matches among the visible rows.
    pub fn visible(&self, top: usize, rows: usize, columns: usize) -> Vec<(usize, Range<usize>, bool)> {
        let ends_above = self.matches.partition_point(|found| found.end.0 < top);
        let shown = self.matches.iter().enumerate().skip(ends_above);
        let shown = shown.take_while(|(_, found)| found.start.0 < top + rows);
        shown
            .flat_map(|(index, found)| {
                let rows = found.start.0.max(top)..=found.end.0.min(top + rows - 1);
                let is_current = index == self.current;
                rows.filter_map(move |row| Some((row - top, found.on_row(row, columns)?, is_current)))
            })
            .collect()
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }

    fn step(&mut self, is_forward: bool) {
        self.current = turn(self.current, self.matches.len(), is_forward);
    }
}

/// The next of `count`, and after the last one the first.
fn turn(current: usize, count: usize, is_forward: bool) -> usize {
    if count == 0 {
        return 0;
    }
    (current + if is_forward { 1 } else { count - 1 }) % count
}

impl TerminalView {
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.search.get_or_insert_with(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            let events = cx.subscribe(&input, |this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.set_query(|query| query.text = text, cx);
                }
            });
            Search {
                input,
                query: Query { text: String::new(), is_case_sensitive: false, is_whole_word: false, is_regex: false },
                matches: Vec::new(),
                current: 0,
                searching: None,
                is_stale: false,
                _events: events,
            }
        });
        search.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn set_query(&mut self, change: impl FnOnce(&mut Query), cx: &mut Context<Self>) {
        if let Some(search) = &mut self.search {
            change(&mut search.query);
            self.run_search(Go::Last, Duration::ZERO, cx);
        }
    }

    /// The screen changed.
    pub fn search_again(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else { return };
        search.is_stale = !search.query.text.is_empty();
        if search.is_stale && search.searching.is_none() {
            self.run_search(Go::Stay, AGAIN, cx);
        }
    }

    fn run_search(&mut self, go: Go, after: Duration, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else { return };
        search.is_stale = false;
        let (terminal, query) = (Arc::clone(&self.terminal), search.query.clone());
        search.searching = Some(cx.spawn(async move |this, cx| {
            if !after.is_zero() {
                cx.background_executor().timer(after).await;
            }
            let found =
                blocking::unblock(move || if query.text.is_empty() { Vec::new() } else { terminal.find(&query) });
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                let Some(search) = &mut this.search else { return };
                let last = found.len().saturating_sub(1);
                search.current = match go {
                    Go::Last => last,
                    Go::Stay => search.current.min(last),
                };
                search.matches = found;
                search.searching = None;
                if matches!(go, Go::Last) {
                    this.show_match();
                }
                // What came while it searched. Its own scrolling is no news.
                if this.search.as_ref().is_some_and(|search| search.is_stale) {
                    this.search_again(cx);
                }
                cx.notify();
            });
        }));
    }

    /// Scrolls to the current match, unless it can be seen.
    fn show_match(&self) {
        let screen = &self.grid.screen;
        let Some(found) = self.search.as_ref().and_then(|search| search.matches.get(search.current)) else { return };
        let (row, rows) = (found.start.0, screen.rows.len());
        if !(screen.top..screen.top + rows).contains(&row) {
            self.terminal.scroll_to(row.saturating_sub(rows / 2));
        }
    }

    fn go_to_match(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.search {
            search.step(is_forward);
            self.show_match();
            cx.notify();
        }
    }

    pub fn render_search(&self, search: &Search, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let count = search.matches.len();
        let toggle = |id: &'static str, name: &'static str, label: &'static str, is_on: bool, set: fn(&mut Query)| {
            Button::new(id)
                .ghost()
                .xsmall()
                .icon(icon(name))
                .tooltip(label)
                .accessibility_label(label)
                .toggled(is_on)
                .selected(is_on)
                .on_click(cx.listener(move |this, _, _, cx| this.set_query(set, cx)))
        };
        let button = |id: &'static str, name: &'static str, label: &'static str| {
            Button::new(id).ghost().xsmall().icon(icon(name)).tooltip(label).accessibility_label(label)
        };
        let query = &search.query;
        div()
            .id("terminal-search")
            .role(Role::Search)
            .aria_label("Search in the terminal")
            .absolute()
            .top(px(10.0))
            .right(px(10.0))
            .w(WIDTH)
            .max_w(relative(0.95))
            .occlude()
            .flex()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(6.0))
            .border_1()
            .border_color(colors.border)
            .bg(colors.modal)
            .shadow_lg()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => _ = this.close_overlay(window, cx),
                    "enter" => this.go_to_match(!event.keystroke.modifiers.shift, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(div().flex_1().min_w_0().child(Input::new(&search.input).small().aria_label("Search")))
            .when(!query.text.is_empty(), |bar| {
                let place = if count == 0 { "0/0".into() } else { format!("{}/{count}", search.current + 1) };
                bar.child(
                    div()
                        .id("search-results")
                        .role(Role::Status)
                        .aria_label(format!("Search results: {place}"))
                        .test_support()
                        .flex_none()
                        .px_1()
                        .text_xs()
                        .text_color(colors.secondary_text)
                        .child(place),
                )
            })
            .child(toggle("search-case", "case-sensitive", "Case Sensitive", query.is_case_sensitive, |query| {
                query.is_case_sensitive = !query.is_case_sensitive;
            }))
            .child(toggle("search-word", "whole-word", "Whole Word", query.is_whole_word, |query| {
                query.is_whole_word = !query.is_whole_word;
            }))
            .child(toggle("search-regex", "regex", "Regular Expression", query.is_regex, |query| {
                query.is_regex = !query.is_regex;
            }))
            .child(
                button("search-previous", "chevron-up", "Previous Result (Shift+Enter)")
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_match(false, cx))),
            )
            .child(
                button("search-next", "chevron-down", "Next Result (Enter)")
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.go_to_match(true, cx))),
            )
            .child(
                button("search-close", "x", "Close (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| _ = this.close_overlay(window, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::turn;

    #[test]
    fn results_go_round() {
        assert_eq!((turn(2, 3, true), turn(0, 3, false), turn(0, 3, true)), (0, 2, 1));
        assert_eq!((turn(0, 0, true), turn(0, 0, false)), (0, 0));
    }
}
