//! A box over a pane's content that offers files, addresses and the like while
//! the user types. A view shows it at the top of its content for as long as it
//! has one, and drops it when it hears [`SuggestionsEvent::Close`].

use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{FetchSuggestionsData, SuggestionType};

use crate::icons::icon;
use crate::pane::FirstClick as _;
use crate::state::{AppState, call};
use crate::theme::{self, Colors};

const WIDTH: Pixels = px(384.0);
const MOST_HEIGHT: Pixels = px(384.0);
const PAGE: usize = 10;

/// What choosing one leads to.
pub enum Chosen {
    Close,
    /// Search on with this text, such as in a folder.
    Search(String),
}

/// Gets the suggestion, or none when Enter was pressed without one, and what
/// was typed.
type Choose = Box<dyn Fn(Option<&SuggestionType>, &str, &mut Window, &mut App) -> Chosen>;
/// The text to go on with when Tab is pressed.
type Complete = Box<dyn Fn(&SuggestionType, &str) -> Option<String>>;

pub enum SuggestionsEvent {
    Close,
}

pub struct Suggestions {
    client: Client,
    /// What is searched; the text and the numbers are filled in here.
    request: FetchSuggestionsData,
    input: Entity<InputState>,
    found: Vec<SuggestionType>,
    selected: usize,
    /// `wavesrv` answered once, so an empty list means there are none.
    is_searched: bool,
    scroll: ScrollHandle,
    choose: Choose,
    complete: Option<Complete>,
    _events: Subscription,
}

impl EventEmitter<SuggestionsEvent> for Suggestions {}

impl Focusable for Suggestions {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Suggestions {
    /// `request` says what to search: `suggestion_type` (`file`, `url` or
    /// `bookmark`) and where. Takes the keyboard.
    pub fn new(
        client: Client,
        request: FetchSuggestionsData,
        placeholder: impl Into<SharedString>,
        choose: impl Fn(Option<&SuggestionType>, &str, &mut Window, &mut App) -> Chosen + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let widget_id = format!("suggestions-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.into()));
        input.update(cx, |input, cx| input.focus(window, cx));
        let events = cx.subscribe(&input, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.search(cx);
            }
        });
        cx.on_release(|this, _| this.forget()).detach();
        let mut this = Self {
            client,
            request: FetchSuggestionsData { widget_id, ..request },
            input,
            found: Vec::new(),
            selected: 0,
            is_searched: false,
            scroll: ScrollHandle::new(),
            choose: Box::new(choose),
            complete: None,
            _events: events,
        };
        this.search(cx);
        this
    }

    pub fn on_tab(mut self, complete: impl Fn(&SuggestionType, &str) -> Option<String> + 'static) -> Self {
        self.complete = Some(Box::new(complete));
        self
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        self.request.req_num += 1;
        self.request.query = self.input.read(cx).value().to_string();
        let request = self.request.clone();
        let answer = call(&self.client, move |client| {
            let route = route(&request);
            route.as_deref().map_or(client.rpc(), |route| client.rpc().route(route)).fetch_suggestions(&request)
        });
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                match answer {
                    Ok(Some(answer)) if answer.req_num == this.request.req_num => this.found = answer.suggestions,
                    // Something else was typed meanwhile.
                    Ok(Some(_)) => return,
                    Ok(None) => this.found.clear(),
                    Err(error) => {
                        tracing::warn!(%error, "no suggestions");
                        this.found.clear();
                    }
                }
                this.is_searched = true;
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
        cx.notify();
    }

    /// `wavesrv` keeps the last results for the next letters.
    fn forget(&self) {
        let (widget, route) = (self.request.widget_id.clone(), route(&self.request));
        let forgotten = call(&self.client, move |client| {
            route.as_deref().map_or(client.rpc(), |route| client.rpc().route(route)).dispose_suggestions(&widget)
        });
        blocking::unblock(move || futures::executor::block_on(forgotten)).detach();
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index.min(self.found.len().saturating_sub(1));
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
    }

    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value();
        match (self.choose)(self.found.get(index), &typed, window, cx) {
            Chosen::Close => cx.emit(SuggestionsEvent::Close),
            Chosen::Search(text) => self.set_text(text, window, cx),
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" => self.select(self.selected + 1, cx),
            "up" => self.select(self.selected.saturating_sub(1), cx),
            "pagedown" => self.select(self.selected + PAGE, cx),
            "pageup" => self.select(self.selected.saturating_sub(PAGE), cx),
            "enter" => self.choose(self.selected, window, cx),
            "escape" => cx.emit(SuggestionsEvent::Close),
            "tab" => {
                let typed = self.input.read(cx).value();
                let suggestion = self.found.get(self.selected);
                let text = suggestion.zip(self.complete.as_ref()).and_then(|(it, complete)| complete(it, &typed));
                if let Some(text) = text {
                    self.set_text(text, window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let suggestion = &self.found[index];
        let colors = Colors::get(cx);
        let is_selected = index == self.selected;
        let text = |text: &str, matches: &[i64]| {
            let style = HighlightStyle {
                color: Some(colors.accent),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            };
            let highlights = ranges(text, matches).into_iter().map(move |range| (range, style));
            div().truncate().child(StyledText::new(text.to_string()).with_highlights(highlights))
        };
        div()
            .id(("suggestion", index))
            .role(Role::ListBoxOption)
            .aria_label(suggestion.display.clone())
            .aria_selected(is_selected)
            .test_support()
            .flex()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .when(index > 0, |row| row.border_t_1().border_color(colors.border))
            .when(is_selected, |row| row.bg(colors.highlight))
            .when(!is_selected, |row| row.hover(|row| row.bg(colors.hover)))
            .cursor_pointer()
            .ignore_first_click()
            .on_click(cx.listener(move |this, _, window, cx| this.choose(index, window, cx)))
            .child(render_icon(suggestion, cx))
            .child(div().flex_1().min_w_0().child(text(&suggestion.display, &suggestion.match_pos)).when(
                !suggestion.sub_text.is_empty(),
                |column| {
                    let below = text(&suggestion.sub_text, &suggestion.sub_match_pos);
                    column.child(below.text_xs().text_color(colors.secondary_text))
                },
            ))
    }
}

impl Render for Suggestions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let rows: Vec<_> = (0..self.found.len()).map(|index| self.render_row(index, cx)).collect();
        let list = if !self.is_searched {
            None
        } else if rows.is_empty() {
            let empty = div().h(px(120.0)).flex().items_center().justify_center();
            Some(empty.text_color(colors.secondary_text).child("No Suggestions").into_any_element())
        } else {
            let list = div()
                .id("suggestions")
                .role(Role::ListBox)
                .max_h(MOST_HEIGHT)
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(rows);
            Some(list.into_any_element())
        };
        // As wide as the pane at most, below the middle of its header.
        div().absolute().top_0().left_0().w_full().flex().justify_center().child(
            div()
                .w(WIDTH)
                .max_w_full()
                .occlude()
                .capture_key_down(cx.listener(Self::on_key))
                .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(SuggestionsEvent::Close)))
                .rounded_b(px(8.0))
                .border_1()
                .border_color(colors.border)
                .bg(colors.modal)
                .text_color(colors.text)
                .text_sm()
                .shadow_lg()
                .overflow_hidden()
                .child(div().p_2().child(Input::new(&self.input).aria_label("Search")))
                .children(list),
        )
    }
}

/// Files are searched on the computer that has them.
fn route(request: &FetchSuggestionsData) -> Option<String> {
    let connection = request.file_connection.as_str();
    (request.suggestion_type == "file" && !connection.is_empty()).then(|| format!("conn:{connection}"))
}

fn render_icon(suggestion: &SuggestionType, cx: &App) -> AnyElement {
    if !suggestion.icon_src.is_empty() {
        let otherwise = cx.theme().muted_foreground;
        return img(suggestion.icon_src.clone())
            .size_4()
            .flex_none()
            .with_fallback(move || icon("globe").size_4().text_color(otherwise).into_any_element())
            .into_any_element();
    }
    let config = AppState::config(cx);
    let kinds = &config.mime_types;
    // `text/x-rust`, or the nearest beginning of it that has one: `text`.
    let of_file = || {
        let kind = &suggestion.file_mimetype;
        let kind =
            (1..=kind.len()).rev().filter_map(|end| kinds.get(kind.get(..end)?)).find(|kind| !kind.icon.is_empty());
        kind.map(|kind| (kind.icon.as_str(), kind.color.as_str()))
    };
    let (name, color) = match suggestion.r#type.as_str() {
        _ if !suggestion.icon.is_empty() => (suggestion.icon.as_str(), suggestion.icon_color.as_str()),
        "url" => ("globe", suggestion.icon_color.as_str()),
        "file" => of_file().unwrap_or(("file", "")),
        _ => ("file", ""),
    };
    let color = theme::parse(color).unwrap_or(cx.theme().foreground);
    icon(name).size_4().flex_none().text_color(color).into_any_element()
}

/// Where the characters at `positions` are in `text`, neighbours together.
/// `wavesrv` counts characters, GPUI bytes.
fn ranges(text: &str, positions: &[i64]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (index, (start, sign)) in text.char_indices().enumerate() {
        if !positions.contains(&(index as i64)) {
            continue;
        }
        let end = start + sign.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::ranges;

    #[test]
    fn matches_are_found_in_text_of_any_language() {
        assert_eq!(ranges("readme.md", &[0, 1, 7]), [0..2, 7..8]);
        assert_eq!(ranges("žluť.md", &[1, 4]), [2..3, 6..7]);
        assert!(ranges("a", &[5]).is_empty());
    }
}
