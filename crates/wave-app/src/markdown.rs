//! Markdown as Wave shows it: files, release notes, help and the answers of the
//! AI.

mod drawing;
mod source;

use std::collections::HashMap;
use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use gpui_kit::base::text::{InlineElement, InlineRenderContext, markdown_ast::Node};
use gpui_kit::base::{TextView, TextViewStyle};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, SelectionFormat, TextViewState,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Client;

use self::drawing::{Drawing, Drawn};
use self::source::{CarriedFile, Details, Heading, Source};
use crate::files::uri;
use crate::http;
use crate::icons::icon;
use crate::pane::BlockMeta;
use crate::picture::Picture;
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

const FONT_SIZE: f64 = 14.0;
const CODE_SIZE: f64 = 12.0;
/// A longer text is not looked through on the interface's thread.
const MAX_AT_ONCE: usize = 64 * 1024;
const MAX_PICTURE: u64 = 64 * 1024 * 1024;
const PICTURE_TIMEOUT: Duration = Duration::from_secs(30);
const DIAGRAM: &str = "mermaid";
const FORMULA: &str = "wave-formula";

pub enum MarkdownEvent {
    /// To something else than a heading of this text.
    Link(String),
}

/// Where the pictures are that the text names by a path.
#[derive(Clone)]
pub struct Pictures {
    pub client: Client,
    pub directory: String,
    pub connection: String,
}

#[derive(Clone, Default)]
pub struct MarkdownOptions {
    pub pictures: Option<Pictures>,
    /// Of the block it is in, which may have its own font sizes.
    pub meta: Option<Entity<BlockMeta>>,
    /// Fills its place and scrolls there; otherwise it is as high as its text.
    pub scrolls: bool,
    /// The look of a conversation: quieter text, and code on black with the
    /// name of its language.
    pub is_chat: bool,
}

/// What a picture or a drawing is while it is made, and after that.
enum Made<T> {
    Waiting,
    Ready(T),
    Failed(SharedString),
}

/// The inside of a `<details>`.
struct Section {
    view: Entity<MarkdownView>,
    is_open: bool,
}

pub struct MarkdownView {
    state: Entity<TextViewState>,
    options: MarkdownOptions,
    extensions: MarkdownExtensions,
    text: SharedString,
    /// The text goes on; its end is completed until it does.
    is_growing: bool,
    headings: Vec<Heading>,
    shows_contents: bool,
    contents_scroll: ScrollHandle,
    pictures: HashMap<SharedString, Made<Picture>>,
    drawings: HashMap<Drawing, Made<Drawn>>,
    /// By where they are in the text.
    sections: HashMap<usize, Section>,
    /// Of a section, the view it is in.
    parent: Option<WeakEntity<Self>>,
    /// Where to scroll to once the text is laid out.
    position: Option<ListOffset>,
    anchor: Option<String>,
    preparing: Task<()>,
    focus: FocusHandle,
    _events: Vec<Subscription>,
}

impl EventEmitter<MarkdownEvent> for MarkdownView {}

impl Focusable for MarkdownView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MarkdownView {
    pub fn new(text: SharedString, options: MarkdownOptions, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| TextViewState::markdown("", cx).selection_format(SelectionFormat::Plain));
        let mut events = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    this.remeasure(cx);
                }
            }),
        ];
        events.extend(options.meta.as_ref().map(|meta| cx.observe(meta, |this, _, cx| this.remeasure(cx))));
        cx.on_release(|this, cx| {
            let pictures = this.pictures.drain().map(|(_, made)| made);
            let drawings = this.drawings.drain().map(|(_, made)| match made {
                Made::Ready(drawn) => Made::Ready(drawn.picture),
                _ => Made::Waiting,
            });
            for made in pictures.chain(drawings) {
                if let Made::Ready(picture) = made {
                    cx.drop_image(picture.image, None);
                }
            }
        })
        .detach();
        let mut this = Self {
            state,
            options,
            extensions: extensions(cx.weak_entity()),
            text: SharedString::default(),
            is_growing: false,
            headings: Vec::new(),
            shows_contents: false,
            contents_scroll: ScrollHandle::new(),
            pictures: HashMap::new(),
            drawings: HashMap::new(),
            sections: HashMap::new(),
            parent: None,
            position: None,
            anchor: None,
            preparing: Task::ready(()),
            focus: cx.focus_handle(),
            _events: events,
        };
        this.set_text(text, cx);
        this
    }

    /// The directory its pictures are looked up in.
    pub fn base(&self) -> &str {
        self.options.pictures.as_ref().map_or("", |pictures| &pictures.directory)
    }

    /// Another text in the same place, as after a change of the file: what was
    /// in sight stays there.
    pub fn set_text(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.replace(text, false, cx);
    }

    /// The text so far, of one that is being written.
    pub fn set_growing_text(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.replace(text, true, cx);
    }

    fn replace(&mut self, text: SharedString, is_growing: bool, cx: &mut Context<Self>) {
        if self.text == text && self.is_growing == is_growing {
            return;
        }
        (self.text, self.is_growing) = (text.clone(), is_growing);
        let is_dark = cx.theme().is_dark();
        let prepare = move || {
            if is_growing { Source::new(&source::completed(&text), is_dark) } else { Source::new(&text, is_dark) }
        };
        if self.text.len() <= MAX_AT_ONCE {
            self.preparing = Task::ready(());
            return self.set_source(prepare(), cx);
        }
        let source = blocking::unblock(prepare);
        self.preparing = cx.spawn(async move |this, cx| {
            let source = source.await;
            let _ = this.update(cx, |this, cx| this.set_source(source, cx));
        });
    }

    fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.headings = source.headings;
        let scroll = self.state.read(cx).list_state().logical_scroll_top();
        if self.options.scrolls && (scroll.item_ix > 0 || scroll.offset_in_item > px(0.0)) {
            self.position.get_or_insert(scroll);
        }
        self.state.update(cx, |state, cx| state.set_text(&source.text, cx));
        if let Some(anchor) = self.anchor.take() {
            self.go_to(&anchor, cx);
        }
        self.remeasure(cx);
    }

    /// After a change of the size of something in the text.
    fn remeasure(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.invalidate_inline_layout(cx));
        if let Some(parent) = self.parent.as_ref().and_then(WeakEntity::upgrade) {
            parent.update(cx, |parent, cx| parent.remeasure(cx));
        }
        cx.notify();
    }

    /// Scrolls to a heading, by its anchor with the `#`.
    pub fn go_to(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if self.headings.is_empty() {
            // The text may still be on its way.
            self.anchor = Some(anchor.to_string());
            return;
        }
        let anchor = percent_decoded(anchor).to_lowercase();
        let Some(heading) = self.headings.iter().find(|heading| heading.anchor == anchor) else { return };
        self.position = Some(ListOffset { item_ix: heading.block, offset_in_item: px(0.0) });
        cx.notify();
    }

    /// The anchor of the part of the text that is at the top.
    pub fn current_anchor(&self, cx: &App) -> Option<String> {
        let top = self.state.read(cx).list_state().logical_scroll_top().item_ix;
        let above = self.headings.iter().rev().find(|heading| heading.block <= top);
        above.or(self.headings.first()).map(|heading| heading.anchor.clone())
    }

    pub fn toggle_contents(&mut self, cx: &mut Context<Self>) {
        self.shows_contents = !self.shows_contents;
        self.remeasure(cx);
    }

    fn emit(&mut self, event: MarkdownEvent, cx: &mut Context<Self>) {
        match self.parent.as_ref().and_then(WeakEntity::upgrade) {
            Some(parent) => parent.update(cx, |parent, cx| parent.emit(event, cx)),
            None => cx.emit(event),
        }
    }

    fn on_link(&mut self, url: &str, cx: &mut Context<Self>) {
        match (&self.parent, url.starts_with('#')) {
            // Its headings are among those of the whole text.
            (Some(parent), true) => {
                let url = url.to_string();
                let _ = parent.update(cx, |parent, cx| parent.on_link(&url, cx));
            }
            (None, true) => self.go_to(url, cx),
            (_, false) => self.emit(MarkdownEvent::Link(url.to_string()), cx),
        }
    }

    /// The font sizes of the text and of code.
    fn sizes(&self, cx: &App) -> (Pixels, Pixels) {
        let settings = &AppState::config(cx).settings;
        let size = |key: &str, setting: f64, otherwise: f64| {
            let own = self.options.meta.as_ref().and_then(|meta| meta.read(cx).get::<f64>(key));
            let size = own.unwrap_or(setting);
            px(if size == 0.0 { otherwise } else { size.clamp(6.0, 64.0) } as f32)
        };
        if self.options.is_chat {
            return (px(FONT_SIZE as f32), px(CODE_SIZE as f32));
        }
        (
            size("markdown:fontsize", settings.markdown_fontsize, FONT_SIZE),
            size("markdown:fixedfontsize", settings.markdown_fixedfontsize, CODE_SIZE),
        )
    }

    fn style(&self, cx: &App) -> TextViewStyle {
        let (colors, theme) = (Colors::get(cx), cx.theme());
        let (size, code_size) = self.sizes(cx);
        let is_chat = self.options.is_chat;
        let heading = move |level: u8| {
            let scale = match (level, is_chat) {
                (1, true) => 24.0 / 14.0,
                (2, true) => 20.0 / 14.0,
                (3, true) => 18.0 / 14.0,
                (4, true) => 16.0 / 14.0,
                (1, false) => 2.0,
                (2, false) => 1.5,
                (3, false) => 1.25,
                (5, false) => 0.875,
                (6, false) => 0.85,
                _ => 1.0,
            };
            let style = StyleRefinement::default().text_size(size * scale).text_color(colors.text);
            match level {
                1 | 2 if !is_chat => {
                    style.pb(size * scale * 0.3).mb(size * 0.6).border_b_1().border_color(colors.border)
                }
                _ => style,
            }
        };
        let code_background = if is_chat && theme.is_dark() { black() } else { colors.hover };
        let code_block = StyleRefinement::default()
            .px_3()
            .py_2()
            .rounded(px(if is_chat { 8.0 } else { 4.0 }))
            .border_0()
            .font_family(theme.mono_font_family.clone())
            .text_size(code_size);
        let code_block = if is_chat { code_block.pt_8() } else { code_block };
        let inline_code = StyleRefinement::default()
            .font_family(theme.mono_font_family.clone())
            .text_size(code_size)
            .rounded_sm()
            .px_1()
            .bg(colors.hover);
        let quote = StyleRefinement::default().text_color(colors.secondary_text);
        let mut table = StyleRefinement::default();
        table.overflow.x = Some(Overflow::Scroll);
        TextViewStyle::default()
            .with_foreground(if is_chat { colors.secondary_text } else { colors.text })
            .with_muted_foreground(colors.secondary_text)
            .with_link(colors.link)
            .with_link_hover(colors.link)
            .with_selection(theme.selection)
            .with_code_background(code_background)
            .with_border(colors.border)
            .with_heading(heading)
            .with_code_block(code_block)
            .with_inline_code_style(inline_code)
            .with_blockquote_style(if is_chat { quote.italic() } else { quote })
            .with_table(table)
            .with_table_row_hover(colors.hover)
            .with_dark(theme.is_dark())
    }

    /// Asks for a picture when it is first shown.
    fn picture(
        &mut self,
        source: &SharedString,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, SharedString>> {
        match self.pictures.get(source) {
            Some(Made::Ready(picture)) => return Some(Ok(Arc::clone(&picture.image))),
            Some(Made::Failed(error)) => return Some(Err(error.clone())),
            Some(Made::Waiting) => return None,
            None => {}
        }
        self.pictures.insert(source.clone(), Made::Waiting);
        let (pictures, renderer) = (self.options.pictures.clone(), cx.svg_renderer());
        let made = blocking::unblock({
            let source = source.clone();
            move || load_picture(&source, pictures.as_ref(), &renderer)
        });
        let source = source.clone();
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| {
                let made = match made {
                    Ok(picture) => Made::Ready(picture),
                    Err(error) => {
                        tracing::warn!("no picture from {source}: {error:#}");
                        Made::Failed(format!("[img:{source}]").into())
                    }
                };
                this.pictures.insert(source, made);
                this.remeasure(cx);
            });
        })
        .detach();
        None
    }

    fn drawing(&mut self, drawing: &Drawing, cx: &mut Context<Self>) -> &Made<Drawn> {
        if !self.drawings.contains_key(drawing) {
            let (what, renderer) = (drawing.clone(), cx.svg_renderer());
            let made = blocking::unblock(move || what.draw(&renderer));
            let what = drawing.clone();
            cx.spawn(async move |this, cx| {
                let made = made.await;
                let _ = this.update(cx, |this, cx| {
                    this.drawings.insert(what, made.map_or_else(|error| Made::Failed(error.into()), Made::Ready));
                    this.remeasure(cx);
                });
            })
            .detach();
        }
        self.drawings.entry(drawing.clone()).or_insert(Made::Waiting)
    }

    fn render_diagram(&mut self, text: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let drawing = Drawing::Diagram { text: text.clone(), is_dark: cx.theme().is_dark() };
        let error_color = Colors::get(cx).error;
        let content = match self.drawing(&drawing, cx) {
            Made::Waiting => return div().py_2().child("Loading diagram...").into_any_element(),
            Made::Failed(error) => {
                let error = format!("Error: Failed to render diagram: {error}");
                return div().py_2().text_color(error_color).child(error).into_any_element();
            }
            Made::Ready(drawn) => shown(&drawn.picture),
        };
        div().w_full().py_2().flex().justify_center().child(content).into_any_element()
    }

    fn render_formula(&mut self, text: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let colors = Colors::get(cx);
        let color = if self.options.is_chat { colors.secondary_text } else { colors.text };
        let drawing = formula(text, true, self.sizes(cx).0 * 1.2, color);
        let content = match self.drawing(&drawing, cx) {
            Made::Ready(drawn) => shown(&drawn.picture).into_any_element(),
            Made::Waiting => text.clone().into_any_element(),
            Made::Failed(_) => div().text_color(colors.error).child(text.clone()).into_any_element(),
        };
        div().w_full().py_2().flex().justify_center().child(content).into_any_element()
    }

    fn render_inline_formula(
        &mut self,
        text: &SharedString,
        context: &InlineRenderContext,
        cx: &mut Context<Self>,
    ) -> InlineElement {
        let drawing = formula(text, false, context.font_size() * 1.1, context.text_style().color);
        let error = Colors::get(cx).error;
        match self.drawing(&drawing, cx) {
            Made::Ready(drawn) => {
                let element = InlineElement::new(shown(&drawn.picture));
                drawn.baseline.map_or_else(|| InlineElement::new(div()), |baseline| element.with_baseline(baseline))
            }
            Made::Waiting => InlineElement::new(text.clone()),
            Made::Failed(_) => InlineElement::new(div().text_color(error).child(text.clone())),
        }
    }

    fn render_file(&self, file: &CarriedFile, cx: &App) -> AnyElement {
        let colors = Colors::get(cx);
        let size = self.sizes(cx).0;
        let sign = div().size(size * 2.8).flex().items_center().justify_center().rounded_lg().bg(black());
        div()
            .w_full()
            .my_3()
            .p_3()
            .flex()
            .items_center()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(colors.border)
            .bg(colors.hover)
            .child(sign.child(icon("file-code").size(size * 1.125).text_color(colors.secondary_text)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::MEDIUM).child(file.name.clone()))
                    .child(div().text_size(size * 0.857).text_color(colors.secondary_text).child(kilobytes(file.size))),
            )
            .into_any_element()
    }

    /// A film has its own pane; here it can be opened.
    fn render_video(&self, address: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let (colors, link) = (Colors::get(cx), address.clone());
        let name = crate::files::base_name(address).to_string();
        div()
            .id("video")
            .role(Role::Link)
            .aria_label(format!("Play {name}"))
            .test_support()
            .my_2()
            .w(px(320.0))
            .max_w_full()
            .h(px(96.0))
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .rounded_md()
            .bg(black())
            .text_color(white())
            .cursor_pointer()
            .hover(|this| this.text_color(colors.link))
            .child(icon("circle-play").size(px(22.0)))
            .child(div().truncate().child(name))
            .on_click(cx.listener(move |this, _, _, cx| this.on_link(&link, cx)))
            .into_any_element()
    }

    fn render_details(&mut self, at: usize, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        let options = MarkdownOptions { scrolls: false, ..self.options.clone() };
        let parent = cx.weak_entity();
        let section = self.sections.entry(at).or_insert_with(|| {
            let view = cx.new(|cx| Self { parent: Some(parent), ..Self::new("".into(), options, cx) });
            Section { view, is_open: details.is_open }
        });
        let (view, is_open) = (section.view.clone(), section.is_open);
        if is_open && view.read(cx).text != details.text {
            // Its height changes, and this one is just being laid out.
            let text = SharedString::from(details.text.clone());
            cx.defer({
                let view = view.clone();
                move |cx| view.update(cx, |view, cx| view.set_text(text, cx))
            });
        }
        let colors = Colors::get(cx);
        let sign = icon(if is_open { "caret-down" } else { "caret-right" }).size_3();
        let title = div()
            .id("title")
            .role(Role::Button)
            .aria_label(details.title.clone())
            .test_support()
            .flex()
            .items_center()
            .gap_2()
            .font_weight(FontWeight::MEDIUM)
            .text_color(colors.secondary_text)
            .cursor_pointer()
            .hover(|this| this.text_color(colors.text))
            .child(sign)
            .child(details.title.clone())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(section) = this.sections.get_mut(&at) {
                    section.is_open = !section.is_open;
                }
                this.remeasure(cx);
            }));
        let content = div().mt_2().ml_1().pl_3().border_l_2().border_color(colors.border).child(view);
        div()
            .id(("details", at))
            .w_full()
            .my_2()
            .child(title)
            .when(is_open, |this| this.child(content))
            .into_any_element()
    }

    fn render_contents(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let headings = self.headings.iter().filter(|heading| heading.is_listed && heading.level > 1);
        let items = headings.enumerate().map(|(at, heading)| {
            let anchor = heading.anchor.clone();
            div()
                .id(("heading", at))
                .role(Role::Link)
                .aria_label(heading.text.clone())
                .test_support()
                .pl(px(5.0 + 10.0 * f32::from(heading.level - 1)))
                .pr_2()
                .text_color(colors.link)
                .cursor_pointer()
                .hover(|this| this.underline())
                .child(heading.text.clone())
                .on_click(cx.listener(move |this, _, _, cx| this.go_to(&anchor, cx)))
        });
        let items: Vec<_> = items.collect();
        let is_empty = items.is_empty();
        div()
            .id("contents")
            .role(Role::Navigation)
            .aria_label("Table of Contents")
            .test_support()
            .flex_none()
            .max_w(relative(0.4))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.contents_scroll)
            .border_l_1()
            .border_color(colors.border)
            .py_1()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(div().px(px(5.0)).font_weight(FontWeight::BOLD).child("Table of Contents"))
            .children(items)
            .when(is_empty, |this| {
                this.child(div().pl(px(15.0)).pr_2().text_color(colors.secondary_text).child("No sub-headings found"))
            })
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if !self.options.scrolls || key.modifiers.modified() && !(key.key == "space" && key.modifiers.shift) {
            return;
        }
        let list = self.state.read(cx).list_state().clone();
        let page = list.viewport_bounds().size.height * 0.9;
        let distance = match key.key.as_str() {
            "up" => -window.line_height() * 2.0,
            "down" => window.line_height() * 2.0,
            "pageup" => -page,
            "space" if key.modifiers.shift => -page,
            "pagedown" | "space" => page,
            "home" => px(-1e7),
            "end" => px(1e7),
            _ => return,
        };
        list.scroll_by(distance);
        cx.stop_propagation();
        cx.notify();
    }
}

fn formula(text: &SharedString, is_block: bool, size: Pixels, color: Hsla) -> Drawing {
    let color = Rgba::from(color);
    let part = |part: f32| (part * 255.0).round() as u32;
    let color = part(color.r) << 16 | part(color.g) << 8 | part(color.b);
    Drawing::Formula { text: text.clone(), is_block, size: (f32::from(size) * 10.0).round() as u32, color }
}

fn shown(picture: &Picture) -> Img {
    img(ImageSource::Render(Arc::clone(&picture.image))).w(picture.size.width).max_w_full()
}

/// As Wave shows the size of a file the text carries.
fn kilobytes(bytes: usize) -> String {
    format!("{} KB", (bytes as f64 / 1024.0 * 10.0).round() / 10.0)
}

fn percent_decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).and_then(|code| u8::from_str_radix(str::from_utf8(code).ok()?, 16).ok());
        match code.filter(|_| *first == b'%') {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// From the net, from the text itself, or from beside the file.
fn load_picture(source: &str, pictures: Option<&Pictures>, renderer: &SvgRenderer) -> anyhow::Result<Picture> {
    if let Some(data) = source.strip_prefix("data:") {
        let (head, data) = data.split_once(',').ok_or_else(|| anyhow::anyhow!("it has no data"))?;
        let bytes = match head.strip_suffix(";base64") {
            Some(_) => base64::engine::general_purpose::STANDARD.decode(percent_decoded(data).trim())?,
            None => percent_decoded(data).into_bytes(),
        };
        return Picture::decode(head.split(';').next().unwrap_or_default(), bytes, renderer);
    }
    let (mime_type, body): (String, Box<dyn std::io::Read>) =
        if source.starts_with("http://") || source.starts_with("https://") {
            let request = http::agent().get(source).config().timeout_global(Some(PICTURE_TIMEOUT));
            let response = request.http_status_as_error(true).build().call()?;
            let mime_type = response.headers().get("content-type").and_then(|value| value.to_str().ok());
            (mime_type.unwrap_or_default().to_string(), Box::new(response.into_body().into_reader()))
        } else {
            let pictures = pictures.ok_or_else(|| anyhow::anyhow!("the text is not from a file"))?;
            let directory = uri(&pictures.directory, &pictures.connection);
            let parts = [directory, percent_decoded(source)];
            let file = pictures.client.rpc().file_join(&parts)?.ok_or_else(|| anyhow::anyhow!("no such file"))?;
            let stream = pictures.client.stream_file(&uri(&file.path, &pictures.connection), None)?;
            (stream.mime_type, stream.body)
        };
    let mut bytes = Vec::new();
    body.take(MAX_PICTURE).read_to_end(&mut bytes)?;
    Picture::decode(&mime_type, bytes, renderer)
}

/// The blocks of [`source`], diagrams and formulas. The view calls them while
/// it is laid out, when this one can be changed.
fn extensions(view: WeakEntity<MarkdownView>) -> MarkdownExtensions {
    let parse = |node: &Node, _: &MarkdownParseContext<'_>| {
        let (name, value): (&'static str, &str) = match node {
            Node::Math(math) => (FORMULA, &math.value),
            Node::Code(code) => {
                let lang = code.lang.as_deref()?;
                let name =
                    [DIAGRAM, source::FILE, source::VIDEO, source::DETAILS].into_iter().find(|name| *name == lang)?;
                (name, &code.value)
            }
            _ => return None,
        };
        let new = |text: &str| MarkdownNode::new(name, SharedString::from(text.to_string())).text(text.to_string());
        Some(match name {
            source::FILE => {
                let file: CarriedFile = serde_json::from_str(value).ok()?;
                let title = file.name.clone();
                MarkdownNode::new(name, file).text(title)
            }
            source::DETAILS => {
                let details: Details = serde_json::from_str(value).ok()?;
                let title = details.title.clone();
                MarkdownNode::new(name, details).text(title)
            }
            _ => new(value),
        })
    };
    let mut extensions = MarkdownExtensions::default().block_parser(parse);
    for name in [DIAGRAM, FORMULA, source::FILE, source::VIDEO, source::DETAILS] {
        let view = view.clone();
        extensions = extensions.block_renderer(name, move |node, _, cx| {
            let drawn = view.update(cx, |view, cx| match (name, node.data::<SharedString>()) {
                (DIAGRAM, Some(text)) => Some(view.render_diagram(text, cx)),
                (FORMULA, Some(text)) => Some(view.render_formula(text, cx)),
                (source::VIDEO, Some(address)) => Some(view.render_video(address, cx)),
                (source::FILE, _) => Some(view.render_file(node.data()?, cx)),
                _ => {
                    let at = node.source_range().map_or(0, |range| range.start);
                    Some(view.render_details(at, node.data()?, cx))
                }
            });
            drawn.ok().flatten().unwrap_or_else(|| div().into_any_element())
        });
    }
    extensions.plugin(InlineFormula(view))
}

/// `$$…$$` within a line.
struct InlineFormula(WeakEntity<MarkdownView>);

impl MarkdownPlugin for InlineFormula {
    fn name(&self) -> &str {
        "wave-inline-formula"
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(math) = node else { return None };
        let text = SharedString::from(math.value.clone());
        Some(MarkdownNode::new("wave-inline-formula", text.clone()).text(text))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let text: &SharedString = node.data()?;
        self.0.update(cx, |view, cx| view.render_inline_formula(text, context, cx)).ok()
    }
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (scrolls, is_chat) = (self.options.scrolls, self.options.is_chat);
        if self.position.is_some() && !self.state.read(cx).is_parsing() {
            // The kit forgets the position with the old text while it lays out
            // the new one, so it can be set only after that.
            cx.on_next_frame(window, |this, _, cx| {
                if let Some(position) = this.position.take() {
                    this.state.read(cx).list_state().scroll_to(position);
                    cx.notify();
                }
            });
        }
        let colors = Colors::get(cx);
        let this = cx.weak_entity();
        let image_source = {
            let this = this.clone();
            move |source: &SharedUri| {
                let (this, source) = (this.clone(), SharedString::from(source.to_string()));
                ImageSource::Custom(Arc::new(move |_: &mut Window, cx: &mut App| {
                    let picture = this.update(cx, |this, cx| this.picture(&source, cx)).ok()??;
                    Some(picture.map_err(ImageCacheError::Asset))
                }))
            }
        };
        let on_link = move |url: &SharedString, _: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.on_link(url, cx));
        };
        let actions = move |block: &gpui_kit::base::text::CodeBlock, _: &mut Window, _: &mut App| {
            let code = block.code();
            let language = block.lang().filter(|lang| !lang.is_empty()).unwrap_or_else(|| "text".into());
            div()
                .flex()
                .items_center()
                .gap_1()
                .when(is_chat, |this| {
                    this.child(div().mr_1().text_size(px(11.0)).text_color(colors.grey_text).child(language))
                })
                .child(Clipboard::new("copy").value(code.trim_end_matches('\n').to_string()).tooltip("Copy"))
        };
        let text = TextView::new(&self.state)
            .style(self.style(cx))
            .selectable(true)
            .scrollable(scrolls)
            .markdown_extensions(self.extensions.clone())
            // Inside of the scroll bar.
            .when(scrolls, |this| this.pr(px(15.0)))
            .image_source(image_source)
            .on_link_click(on_link)
            .code_block_actions(actions);
        let contents = self.shows_contents.then(|| self.render_contents(cx));
        div()
            .id("markdown")
            .role(Role::Document)
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .w_full()
            .when(scrolls, |this| this.h_full())
            .flex()
            .text_size(self.sizes(cx).0)
            .line_height(relative(1.5))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(scrolls, |this| this.h_full().pt(px(5.0)).pl(px(15.0)).pb(px(5.0)))
                    .child(text),
            )
            .children(contents)
    }
}

#[cfg(test)]
mod tests {
    use super::{kilobytes, percent_decoded};

    #[test]
    fn sizes_are_in_kilobytes() {
        assert_eq!([0, 100, 1024, 1536].map(kilobytes), ["0 KB", "0.1 KB", "1 KB", "1.5 KB"]);
    }

    #[test]
    fn addresses_are_decoded() {
        assert_eq!(percent_decoded("a%20b%C3%A1%zz%"), "a bá%zz%");
    }
}
