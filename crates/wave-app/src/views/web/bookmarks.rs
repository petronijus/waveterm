//! The bookmarks of `bookmarks.json`, searched as they are typed.

use std::ops::Range;
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;
use wave_backend::rpc::{FetchSuggestionsData, SuggestionType};

use crate::icons::icon;
use crate::state::call;
use crate::theme::{self, Colors};

const PAGE: isize = 10;

pub enum BookmarksEvent {
    Open(SharedString),
    /// The file with them is to be edited.
    Edit,
    Close,
}

pub struct Bookmarks {
    client: Client,
    /// For `wavesrv`, which ends an older search of the same one.
    widget: String,
    input: Entity<InputState>,
    /// None until the first answer.
    found: Option<Vec<Bookmark>>,
    selected: usize,
    requests: i64,
    scroll: UniformListScrollHandle,
    _fetching: Task<()>,
    _typing: Subscription,
}

struct Bookmark {
    is: SuggestionType,
    favicon: Option<Arc<Image>>,
}

impl EventEmitter<BookmarksEvent> for Bookmarks {}

impl Focusable for Bookmarks {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Bookmarks {
    pub fn new(client: Client, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Open Bookmark..."));
        let typing = cx.subscribe(&input, |this, _, event, cx| match event {
            InputEvent::Change => this.fetch(cx),
            InputEvent::PressEnter { .. } => this.open(this.selected, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        cx.on_release(|this, cx| {
            let widget = std::mem::take(&mut this.widget);
            let dispose = call(&this.client, move |client| client.rpc().dispose_suggestions(&widget));
            cx.background_executor().spawn(async move { drop(dispose.await) }).detach();
        })
        .detach();
        let mut this = Self {
            client,
            widget: format!("bookmarks-{}", cx.entity_id()),
            input,
            found: None,
            selected: 0,
            requests: 0,
            scroll: UniformListScrollHandle::new(),
            _fetching: Task::ready(()),
            _typing: typing,
        };
        this.fetch(cx);
        this
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.requests += 1;
        let ask = FetchSuggestionsData {
            suggestion_type: "bookmark".into(),
            query: self.input.read(cx).value().to_string(),
            widget_id: self.widget.clone(),
            req_num: self.requests,
            ..Default::default()
        };
        let answer = call(&self.client, move |client| client.rpc().fetch_suggestions(&ask));
        self._fetching = cx.spawn(async move |this, cx| {
            let found = match answer.await {
                Ok(answer) => answer.map(|answer| answer.suggestions).unwrap_or_default(),
                Err(error) => return tracing::warn!(%error, "no bookmarks"),
            };
            let bookmark = |is: SuggestionType| Bookmark { favicon: favicon(&is.icon_src), is };
            let _ = this.update(cx, |this, cx| {
                this.found = Some(found.into_iter().map(bookmark).collect());
                this.select(0, cx);
            });
        });
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.found.as_ref().map_or(0, Vec::len).saturating_sub(1);
        self.select(self.selected.saturating_add_signed(by).min(last), cx);
    }

    fn open(&self, index: usize, cx: &mut Context<Self>) {
        let bookmark = self.found.as_ref().and_then(|found| found.get(index));
        if let Some(Bookmark { is, .. }) = bookmark.filter(|bookmark| bookmark.is.r#type == "url") {
            cx.emit(BookmarksEvent::Open(is.url_url.clone().into()));
        }
    }

    fn render_row(&self, index: usize, bookmark: &Bookmark, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let SuggestionType { display, sub_text, icon: name, icon_color, match_pos, sub_match_pos, .. } = &bookmark.is;
        let symbol = if name.is_empty() { "globe" } else { name };
        let symbol = match &bookmark.favicon {
            Some(image) => img(Arc::clone(image)).size_4().rounded_sm().into_any_element(),
            None => icon(symbol)
                .size_4()
                .text_color(theme::parse(icon_color).unwrap_or(colors.secondary_text))
                .into_any_element(),
        };
        let marked = HighlightStyle { color: Some(colors.accent), font_weight: Some(FontWeight::BOLD), ..default() };
        let text = |text: &str, matched: &[i64]| {
            StyledText::new(text.to_string())
                .with_highlights(characters(text, matched).into_iter().map(|range| (range, marked)))
        };
        div()
            .id(("bookmark", index))
            .test_support()
            .role(Role::ListBoxOption)
            .aria_label(display.clone())
            .aria_selected(index == self.selected)
            .w_full()
            .h(px(28.0))
            .px_3()
            .flex()
            .items_center()
            .gap_2p5()
            .cursor_pointer()
            .when(index == self.selected, |row| row.bg(colors.highlight))
            .when(index != self.selected, |row| row.hover(|style| style.bg(colors.hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.open(index, cx)))
            .child(div().flex_none().child(symbol))
            .child(div().flex_none().max_w(relative(0.6)).truncate().child(text(display, match_pos)))
            .when(!sub_text.is_empty(), |row| {
                let address = div().flex_1().min_w_0().truncate().text_xs().text_color(colors.secondary_text);
                row.child(address.child(text(sub_text, sub_match_pos)))
            })
    }

    fn render_none(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let is_searching = !self.input.read(cx).value().is_empty();
        let colors = Colors::get(cx);
        let edit = Button::new("edit-bookmarks").primary().small().on_click(cx.listener(|_, _, _, cx| {
            cx.emit(BookmarksEvent::Edit);
        }));
        let none = div().py_4().px_3().flex().flex_col().items_center().gap_2().text_center();
        if is_searching {
            return none
                .child(div().text_color(colors.secondary_text).child("No matching bookmarks"))
                .child(edit.label("Edit bookmarks.json"));
        }
        let hint = "Edit your bookmarks.json file to configure bookmarks.";
        none.child(div().font_weight(FontWeight::BOLD).child("No Bookmarks Configured"))
            .child(div().text_color(colors.secondary_text).child(hint))
            .child(edit.label("Open bookmarks.json"))
    }
}

impl Render for Bookmarks {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = match &self.found {
            None => None,
            Some(found) if found.is_empty() => Some(self.render_none(cx).into_any_element()),
            Some(found) => Some(
                uniform_list(
                    "bookmarks",
                    found.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        let found = this.found.iter().flatten().enumerate();
                        let shown = found.skip(range.start).take(range.len());
                        shown.map(|(index, bookmark)| this.render_row(index, bookmark, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .with_sizing_behavior(ListSizingBehavior::Infer)
                .max_h(px(280.0))
                .into_any_element(),
            ),
        };
        div()
            .id("bookmarks-panel")
            .flex_none()
            .flex()
            .flex_col()
            .text_sm()
            .bg(Colors::get(cx).modal)
            .border_y_1()
            .border_color(cx.theme().border)
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(BookmarksEvent::Close);
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(-1, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(1, cx)))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| this.step(-PAGE, cx)))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| this.step(PAGE, cx)))
            .child(div().p_1p5().child(Input::new(&self.input).small().aria_label("Open Bookmark")))
            .children(list)
    }
}

fn default<T: Default>() -> T {
    T::default()
}

/// The characters at these places, as ranges of bytes.
fn characters(text: &str, matched: &[i64]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (place, (start, character)) in text.char_indices().enumerate() {
        if !matched.contains(&(place as i64)) {
            continue;
        }
        let end = start + character.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
    ranges
}

/// `wavesrv` fetches them and sends them as `data:` addresses.
fn favicon(source: &str) -> Option<Arc<Image>> {
    let (kind, data) = source.strip_prefix("data:")?.split_once(";base64,")?;
    let kind = kind.split(';').next().unwrap_or(kind).trim();
    let format = match kind {
        "image/x-icon" | "image/vnd.microsoft.icon" => ImageFormat::Ico,
        kind => ImageFormat::from_mime_type(kind)?,
    };
    Some(Arc::new(Image::from_bytes(format, BASE64_STANDARD.decode(data).ok()?)))
}

#[cfg(test)]
mod tests {
    use super::{characters, favicon};

    #[test]
    fn matches_are_characters() {
        assert_eq!(characters("Žluťoučký", &[0, 1, 4]), [0..3, 6..7]);
        assert!(characters("abc", &[]).is_empty());
        assert!(characters("abc", &[7, -1]).is_empty());
    }

    #[test]
    fn favicons_come_as_data() {
        assert!(favicon("data:image/x-icon;base64,AAAB").is_some());
        assert!(favicon("data:image/png; charset=binary;base64,AAAB").is_some());
        for source in ["", "https://example.com/favicon.ico", "data:text/html;base64,AAAB", "data:image/png;base64,?"] {
            assert!(favicon(source).is_none(), "{source}");
        }
    }
}
