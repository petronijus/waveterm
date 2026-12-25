//! The diff of a file Wave AI changed.

use std::ops::Range;
use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::diff::{Diff, DiffEvent, DiffFile, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use similar::{DiffOp, TextDiff};
use wave_backend::rpc::CommandWaveAIGetToolDiffData;
use wave_backend::{Client, RpcError};

use super::preview::minimap::{self, Minimap, Strip};
use super::preview::{FONT_SIZE, language};
use crate::files::base_name;
use crate::pane::{BlockMeta, Pane, PaneContext, PaneEvent, PaneView};
use crate::state::{AppEvent, AppState, call};
use crate::theme::Colors;

/// A narrower pane has no room for two texts side by side.
const MIN_SPLIT_WIDTH: Pixels = px(900.0);
/// Of a row, in font sizes, as the kit draws it.
const ROW: f32 = 1.6;

/// The new text, small, with what changed marked at its left edge.
struct Overview {
    map: Minimap,
    lines: usize,
    changes: Vec<(Range<usize>, Change)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    New,
    Gone,
}

/// Found and drawn away from the interface.
struct Compared {
    files: Vec<DiffFile>,
    overview: Option<Arc<Overview>>,
}

/// Which change is shown: of the block's metadata.
#[derive(Clone, PartialEq, Default)]
struct Wanted {
    chat: String,
    tool_call: String,
    file: String,
}

impl Wanted {
    fn of(meta: &BlockMeta) -> Self {
        let text = |key: &str| meta.text(key).to_string();
        Self { chat: text("aifilediff:chatid"), tool_call: text("aifilediff:toolcallid"), file: text("file") }
    }

    fn missing(&self) -> Option<&'static str> {
        if self.chat.is_empty() || self.tool_call.is_empty() {
            return Some("Missing chatId or toolCallId in block metadata");
        }
        self.file.is_empty().then_some("Missing file name in block metadata")
    }
}

enum Content {
    Loading,
    Error(SharedString),
    Same,
    Diff(Entity<DiffState>),
}

struct AiDiffView {
    client: Client,
    meta: Entity<BlockMeta>,
    wanted: Wanted,
    content: Content,
    /// Of the pane, as it was laid out.
    origin: Point<Pixels>,
    size: Size<Pixels>,
    overview: Option<Arc<Overview>>,
    /// The first line in sight when the slider was taken, and where that was.
    slide: Option<(f32, Pixels)>,
    scrolls: Option<[Subscription; 2]>,
    loading: Task<()>,
    focus: FocusHandle,
    _events: [Subscription; 2],
}

pub fn open(context: PaneContext, _: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    let view = cx.new(|cx| {
        let events = [
            cx.observe(&context.meta, |this: &mut AiDiffView, _, cx| this.follow(cx)),
            cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    this.follow_settings(cx);
                }
            }),
        ];
        let wanted = Wanted::of(context.meta.read(cx));
        let mut this = AiDiffView {
            client: context.client,
            meta: context.meta,
            wanted,
            content: Content::Loading,
            origin: Point::default(),
            size: Size::default(),
            overview: None,
            slide: None,
            scrolls: None,
            loading: Task::ready(()),
            focus: cx.focus_handle(),
            _events: events,
        };
        this.load(cx);
        this
    });
    Ok(Box::new(view))
}

/// A patch with the whole file in it, as the kit's view wants one, and what
/// changed, in lines of the new text.
fn whole_patch(original: &str, modified: &str) -> (String, Vec<(Range<usize>, Change)>) {
    let lines = original.lines().count().max(modified.lines().count());
    let diff = TextDiff::from_lines(original, modified);
    let changes = diff.ops().iter().filter_map(|op| match op {
        DiffOp::Equal { .. } => None,
        DiffOp::Delete { new_index, .. } => Some((*new_index..new_index + 1, Change::Gone)),
        DiffOp::Insert { .. } | DiffOp::Replace { .. } => Some((op.new_range(), Change::New)),
    });
    let changes = changes.collect();
    (diff.unified_diff().context_radius(lines).header("a/file", "b/file").to_string(), changes)
}

fn compare(
    original: &str,
    modified: &str,
    language: &'static str,
    theme: Option<&Arc<HighlightTheme>>,
) -> Result<Compared, String> {
    let (patch, changes) = whole_patch(original, modified);
    let files = if patch.is_empty() { Ok(Vec::new()) } else { DiffFile::parse(&patch) };
    let files = files.map_err(|error| format!("Error loading diff data: {error}"))?;
    let overview = theme.map(|theme| {
        let text = Rope::from(modified);
        Arc::new(Overview { map: Minimap::new(&text, language, theme), lines: text.lines_len(), changes })
    });
    Ok(Compared { files: files.into_iter().map(|file| file.with_language(language)).collect(), overview })
}

fn read(client: &Client, wanted: &Wanted) -> Result<(String, String), String> {
    let data = CommandWaveAIGetToolDiffData { chat_id: wanted.chat.clone(), tool_call_id: wanted.tool_call.clone() };
    let failed = |error: String| format!("Error loading diff data: {error}");
    let found = client.rpc().wave_ai_get_tool_diff(&data).map_err(|error: RpcError| failed(error.to_string()))?;
    let found = found.ok_or("No diff data returned from server")?;
    let text = |contents: &str| {
        let bytes = BASE64_STANDARD.decode(contents).map_err(|error| failed(error.to_string()))?;
        Ok::<_, String>(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok((text(&found.original_contents64)?, text(&found.modified_contents64)?))
}

impl AiDiffView {
    fn follow(&mut self, cx: &mut Context<Self>) {
        let wanted = Wanted::of(self.meta.read(cx));
        if self.wanted != wanted {
            self.wanted = wanted;
            self.load(cx);
        }
        self.follow_settings(cx);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.loading = Task::ready(());
        self.content = Content::Loading;
        cx.notify();
        if let Some(error) = self.wanted.missing() {
            self.content = Content::Error(error.into());
            return;
        }
        let wanted = self.wanted.clone();
        let theme = self.has_minimap(cx).then(|| cx.theme().highlight_theme.clone());
        let compared = call(&self.client, move |client| {
            let compare = |(original, modified): (String, String)| {
                compare(&original, &modified, language(&wanted.file, ""), theme.as_ref())
            };
            Ok(read(client, &wanted).and_then(compare))
        });
        self.loading = cx.spawn(async move |this, cx| {
            let compared = compared.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = this.update(cx, |this, cx| {
                match compared {
                    Ok(compared) => this.show(compared, cx),
                    Err(error) => this.content = Content::Error(error.into()),
                }
                cx.notify();
            });
        });
    }

    fn show(&mut self, compared: Compared, cx: &mut Context<Self>) {
        self.overview = compared.overview;
        if compared.files.is_empty() {
            self.content = Content::Same;
            return;
        }
        let mode = self.mode(cx);
        let state = cx.new(|cx| DiffState::new(compared.files, cx).with_mode(mode).with_context_lines(None));
        self.scrolls = Some([
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe(&state, |_, _, event, cx| {
                if matches!(event, DiffEvent::Scrolled) {
                    cx.notify();
                }
            }),
        ]);
        self.content = Content::Diff(state);
    }

    fn has_minimap(&self, cx: &App) -> bool {
        let setting = AppState::config(cx).settings.editor_minimapenabled;
        self.meta.read(cx).get("editor:minimapenabled").unwrap_or(setting)
    }

    /// The first line in sight, and the strip that fits it.
    fn strip(&self, overview: &Overview, cx: &App) -> Option<(f32, Strip)> {
        let Content::Diff(state) = &self.content else { return None };
        let first = state.read(cx).top_visible_line(DiffSide::Modified).map_or(0, |line| line.line().saturating_sub(1));
        let lines = overview.lines.max(1) as f32;
        let shown = self.size.height / (self.font_size(cx) * ROW);
        let top = first as f32 / lines;
        Some((top, Strip::new(overview.lines, f32::from(self.size.height), top, shown / lines)))
    }

    fn scroll_to(&mut self, top: f32, cx: &mut Context<Self>) {
        let (Content::Diff(state), Some(overview)) = (&self.content, &self.overview) else { return };
        let line = (top * overview.lines as f32).round() as usize + 1;
        state.update(cx, |state, cx| {
            let Some(path) = state.files().first().map(|file| file.path().clone()) else { return };
            state.scroll_to_line(DiffLinePosition::new(path, DiffSide::Modified, line), cx);
        });
    }

    fn render_minimap(&self, overview: &Arc<Overview>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let this = cx.entity();
        let (drawn, taken) = (Arc::clone(overview), Arc::clone(overview));
        let draw = canvas(
            |_, _, _| {},
            move |bounds, (), window, cx| {
                let Some((_, strip)) = this.read(cx).strip(&drawn, cx) else { return };
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for (lines, change) in &drawn.changes {
                        let color = if *change == Change::New { colors.success } else { colors.error };
                        let y = strip.lines(lines);
                        let mark = size(px(3.0), px((y.end - y.start).max(2.0)));
                        window.paint_quad(fill(Bounds::new(bounds.origin + point(px(0.0), px(y.start)), mark), color));
                    }
                    let text = Bounds::new(bounds.origin + point(px(3.0), px(0.0)), bounds.size);
                    drawn.map.paint(text, &strip, (colors.text, colors.text.opacity(0.12)), window);
                });
            },
        );
        let take = cx.listener(move |this, event: &MouseDownEvent, _, cx| {
            let Some((mut top, strip)) = this.strip(&taken, cx) else { return };
            let y = f32::from(event.position.y - this.origin.y);
            if !strip.is_on_slider(y) {
                top = strip.centered(y);
                this.scroll_to(top, cx);
            }
            this.slide = Some((top, event.position.y));
        });
        div()
            .id("minimap")
            .aria_label("Minimap")
            .flex_none()
            .w(minimap::WIDTH)
            .h_full()
            .border_l_1()
            .border_color(colors.border)
            .child(draw.size_full())
            .on_mouse_down(MouseButton::Left, take)
    }

    fn on_slide(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (Some((top, from)), Some(overview)) = (self.slide, self.overview.clone()) else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.slide = None;
        }
        let Some((_, strip)) = self.strip(&overview, cx) else { return };
        self.scroll_to(strip.dragged(top, f32::from(event.position.y - from)), cx);
    }

    fn mode(&self, cx: &App) -> DiffMode {
        let is_inline = AppState::config(cx).settings.editor_inlinediff;
        let is_inline = self.meta.read(cx).get("editor:inlinediff").unwrap_or(is_inline);
        if is_inline || self.size.width < MIN_SPLIT_WIDTH { DiffMode::Unified } else { DiffMode::Split }
    }

    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        self.set_mode(cx);
        if self.has_minimap(cx) != self.overview.is_some() && matches!(self.content, Content::Diff(_)) {
            self.load(cx);
        }
    }

    fn set_mode(&mut self, cx: &mut Context<Self>) {
        let mode = self.mode(cx);
        if let Content::Diff(state) = &self.content {
            state.update(cx, |state, cx| state.set_mode(mode, cx));
        }
        cx.notify();
    }

    fn set_bounds(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        self.origin = bounds.origin;
        if self.size != bounds.size {
            self.size = bounds.size;
            self.set_mode(cx);
        }
    }

    fn font_size(&self, cx: &App) -> Pixels {
        let setting = AppState::config(cx).settings.editor_fontsize;
        let size = self.meta.read(cx).get("editor:fontsize").unwrap_or(setting);
        px(if size == 0.0 { FONT_SIZE } else { size.clamp(6.0, 64.0) } as f32)
    }
}

impl EventEmitter<PaneEvent> for AiDiffView {}

impl Focusable for AiDiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PaneView for AiDiffView {
    fn title(&self, _: &App) -> SharedString {
        "AI Diff Viewer".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "file-lines".into()
    }

    fn header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let file = &self.wanted.file;
        let is_shown = matches!(self.content, Content::Diff(_) | Content::Same);
        let color = Colors::get(cx).secondary_text;
        is_shown.then(|| div().truncate().text_color(color).child(file.clone()).into_any_element())
    }
}

impl Render for AiDiffView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let message = |text: SharedString, color: Hsla| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let content = match &self.content {
            Content::Loading => message("Loading diff...".into(), colors.secondary_text),
            Content::Error(error) => message(error.clone(), colors.error),
            Content::Same => {
                let name = base_name(&self.wanted.file);
                message(format!("{name} is the same before and after").into(), colors.secondary_text)
            }
            Content::Diff(state) => Diff::new(state).header_visible(false).size_full().into_any_element(),
        };
        let overview = self.overview.clone().filter(|_| matches!(self.content, Content::Diff(_)));
        let minimap = overview.map(|overview| self.render_minimap(&overview, cx));
        let this = cx.weak_entity();
        // The size of the pane is known only while it is laid out.
        let measure = canvas(
            move |bounds, _, cx| {
                let this = this.clone();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| this.set_bounds(bounds, cx));
                });
            },
            |_, (), _, _| {},
        );
        div()
            .id("aidiff")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(self.font_size(cx))
            .flex()
            .child(measure.absolute().size_full())
            .child(div().flex_1().min_w_0().h_full().child(content))
            .children(minimap)
            .on_mouse_move(cx.listener(|this, event, _, cx| this.on_slide(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.slide = None))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::DiffFile;

    use super::{Change, whole_patch};

    #[test]
    fn a_patch_holds_the_whole_file() {
        let original: String = (0..50).map(|line| format!("line {line}\n")).collect();
        let modified = original.replace("line 20\n", "line twenty\nand one more\n");
        let (patch, changes) = whole_patch(&original, &modified);
        assert_eq!(changes, [(20..22, Change::New)]);
        let files = DiffFile::parse(&patch).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions(), files[0].deletions()), (2, 1));
        // The new file, and the line that is gone.
        assert_eq!(files[0].source_lines().count(), 51 + 1);
        assert!(whole_patch(&original, &original).0.is_empty());
        assert_eq!(DiffFile::parse(&whole_patch("", "a\n").0).unwrap()[0].additions(), 1);
        assert_eq!(whole_patch("a\nb\nc\n", "a\nc\n").1, [(1..2, Change::Gone)]);
    }
}
