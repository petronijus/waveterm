//! Choose what a new pane shows, among Wave's widgets.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::WidgetConfigType;

use crate::icons::icon;
use crate::pane::{Chrome, FirstClick as _, Pane, PaneCommand, PaneContext, PaneEvent, PaneView};
use crate::sidebar;
use crate::state::{AppEvent, AppState};
use crate::theme::{self, Colors};

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    // Drawn once in the size it names, which must be the largest it is shown in.
    let logo = include_str!("../../assets/wave-logo.svg");
    let logo = logo.replacen(r#"width="48" height="34""#, r#"width="600" height="425""#, 1);
    Arc::new(Image::from_bytes(ImageFormat::Svg, logo.into_bytes()))
});

const PADDING: f32 = 16.0;
const GAP: f32 = 16.0;
/// Lower tiles have no label.
const LABELLED: f32 = 60.0;
const LARGEST: f32 = 120.0;
const BELOW_LOGO: f32 = 24.0;
/// The height of the logo for its width.
const LOGO_SHAPE: f32 = 34.0 / 48.0;
/// The line below the tiles, with its margin.
const HINT: f32 = 32.0;

pub fn open(_: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(cx.new(|cx| Launcher::new(window, cx))))
}

struct Launcher {
    /// Not seen; it is where the user types what to look for.
    input: Entity<InputState>,
    selected: usize,
    /// Of the content, without the padding.
    size: Size<Pixels>,
    _events: [Subscription; 2],
}

/// How the tiles share the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Grid {
    columns: usize,
    tile: Size<Pixels>,
    has_labels: bool,
    /// Zero when there is no room for it.
    logo: f32,
}

impl Grid {
    /// The largest tiles that fit, below the logo unless that leaves no room
    /// for their labels.
    fn fitting(count: usize, width: f32, height: f32) -> Self {
        let height = height - HINT;
        let logo = if width >= 100.0 { (width * 0.3).clamp(100.0, 300.0) } else { 0.0 };
        let below = Self { logo, ..Self::filling(count, width, height - logo * LOGO_SHAPE - BELOW_LOGO) };
        if logo > 0.0 && below.has_labels { below } else { Self::filling(count, width, height) }
    }

    fn filling(count: usize, width: f32, height: f32) -> Self {
        let (mut columns, mut tile) = (1, (90.0, 90.0));
        if width > 0.0 && height > 0.0 {
            let mut best = 0.0;
            for across in 1..=count {
                let down = count.div_ceil(across);
                let part = |length: f32, count: usize| (length - (count - 1) as f32 * GAP) / count as f32;
                let fitting = (part(width, across), part(height, down));
                if fitting.0.min(fitting.1) > best {
                    best = fitting.0.min(fitting.1);
                    (columns, tile) = (across, fitting);
                }
            }
        }
        let has_labels = height > 0.0 && tile.1 >= LABELLED;
        let width = tile.0.min(LARGEST);
        let height = if has_labels { tile.1.min(LARGEST) } else { width.min(tile.1) };
        Self { columns, tile: size(px(width), px(height)), has_labels, logo: 0.0 }
    }
}

/// The tile an arrow key leads to.
fn step(key: &str, selected: usize, count: usize, columns: usize) -> usize {
    let column = selected % columns;
    match key {
        "up" if selected >= columns => selected - columns,
        "down" if selected + columns < count => selected + columns,
        "left" if column > 0 => selected - 1,
        "right" if column + 1 < columns && selected + 1 < count => selected + 1,
        _ => selected,
    }
}

impl Launcher {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let events = [
            cx.subscribe(&input, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.selected = 0;
                    cx.notify();
                }
            }),
            cx.subscribe(&AppState::entity(cx), |_, _, event, cx| {
                if matches!(event, AppEvent::Config) {
                    cx.notify();
                }
            }),
        ];
        Self { input, selected: 0, size: Size::default(), _events: events }
    }

    fn found(&self, cx: &App) -> Vec<WidgetConfigType> {
        let wanted = self.input.read(cx).value().to_lowercase();
        let mut widgets = sidebar::widgets(&AppState::config(cx), None);
        widgets.retain(|widget| widget.label.to_lowercase().contains(&wanted));
        widgets
    }

    fn grid(&self, count: usize) -> Grid {
        Grid::fitting(count, self.size.width.as_f32(), self.size.height.as_f32())
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let widgets = self.found(cx);
        let Keystroke { key, modifiers, .. } = &event.keystroke;
        if modifiers.modified() {
            return;
        }
        match key.as_str() {
            "up" | "down" | "left" | "right" => {
                self.selected = step(key, self.selected, widgets.len(), self.grid(widgets.len()).columns);
                cx.notify();
            }
            "enter" => {
                if let Some(widget) = widgets.get(self.selected) {
                    cx.emit(PaneEvent::Replace(widget.block_def.meta.clone()));
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_tile(
        &self,
        index: usize,
        widget: &WidgetConfigType,
        grid: Grid,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = Colors::get(cx);
        let is_selected = index == self.selected;
        let color = theme::parse(&widget.color);
        let color = color.unwrap_or(if is_selected { colors.text } else { colors.secondary_text });
        let about = if widget.description.is_empty() { &widget.label } else { &widget.description };
        let about: SharedString = about.clone().into();
        let name = if widget.icon.is_empty() { "browser" } else { &widget.icon };
        let meta = widget.block_def.meta.clone();
        div()
            .id(("tile", index))
            .role(Role::Button)
            .aria_label(widget.label.clone())
            .aria_selected(is_selected)
            .test_support()
            .w(grid.tile.width)
            .h(grid.tile.height)
            .p_2()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .bg(colors.text.opacity(if is_selected { 0.2 } else { 0.05 }))
            .text_color(if is_selected { colors.text } else { colors.secondary_text })
            .when(!is_selected, |tile| tile.hover(|tile| tile.bg(colors.text.opacity(0.1)).text_color(colors.text)))
            .when(!about.is_empty(), |tile| {
                tile.tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
            })
            .ignore_first_click()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(PaneEvent::Replace(meta.clone()))))
            .child(icon(name).size(px(16.0)).flex_none().text_color(color))
            .when(grid.has_labels && !widget.label.is_empty(), |tile| {
                let label = div().w_full().mt_1().text_size(px(11.0)).line_height(px(16.0)).text_center().truncate();
                tile.child(label.child(widget.label.clone()))
            })
    }
}

impl EventEmitter<PaneEvent> for Launcher {}

impl Focusable for Launcher {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl PaneView for Launcher {
    fn title(&self, _: &App) -> SharedString {
        "Widget Launcher".into()
    }

    fn icon(&self, _: &App) -> SharedString {
        "shapes".into()
    }

    fn chrome(&self, _: &App) -> Chrome {
        Chrome { no_header: true, ..Default::default() }
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if command != PaneCommand::Escape {
            return false;
        }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.selected = 0;
        cx.notify();
        true
    }
}

impl Render for Launcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        let widgets = self.found(cx);
        let grid = self.grid(widgets.len());
        let wanted = self.input.read(cx).value();
        let hint = if widgets.is_empty() {
            "No widgets found. Press Escape to clear search.".to_string()
        } else if wanted.is_empty() {
            "Type to Filter, Enter to Launch, Arrow Keys to Navigate".to_string()
        } else {
            format!("Searching “{wanted}”, Enter to Launch")
        };
        let tiles = widgets.iter().enumerate().map(|(index, widget)| self.render_tile(index, widget, grid, cx));
        let tiles: Vec<_> = tiles.collect();
        let across = grid.tile.width * grid.columns as f32 + px(GAP) * grid.columns.saturating_sub(1) as f32;
        let logo = (grid.logo > 0.0).then(|| {
            let logo = img(Arc::clone(&LOGO)).size_full().object_fit(ObjectFit::Contain).grayscale(true);
            let place = div().flex_none().w(px(grid.logo)).h(px(grid.logo * LOGO_SHAPE)).mb(px(BELOW_LOGO));
            place.opacity(0.5).child(logo)
        });
        let measured = cx.entity();
        div()
            .id("launcher")
            .relative()
            .size_full()
            .p(px(PADDING))
            .capture_key_down(cx.listener(Self::on_key))
            // A click beside the tiles leaves the keyboard where it is.
            .on_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.input.update(cx, |input, cx| input.focus(window, cx));
                window.prevent_default();
            }))
            .child(
                div()
                    .absolute()
                    .size(px(1.0))
                    .overflow_hidden()
                    .opacity(0.0)
                    .child(Input::new(&self.input).appearance(false).aria_label("Search widgets")),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                measured.update(cx, |this, cx| {
                                    if this.size != bounds.size {
                                        this.size = bounds.size;
                                        cx.notify();
                                    }
                                });
                            },
                            |_, (), _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .children(logo)
                    .child(div().flex_none().w(across).flex().flex_wrap().gap(px(GAP)).children(tiles))
                    .child(
                        div()
                            .mt_4()
                            .text_xs()
                            .line_height(px(16.0))
                            .truncate()
                            .text_center()
                            .text_color(colors.secondary_text)
                            .child(hint),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::{Grid, step};

    #[test]
    fn tiles_are_as_large_as_they_can_be() {
        let wide = Grid::fitting(6, 1000.0, 600.0);
        assert_eq!((wide.columns, wide.tile.width, wide.logo), (3, px(120.0), 300.0));
        let narrow = Grid::fitting(6, 90.0, 900.0);
        assert_eq!((narrow.columns, narrow.logo), (1, 0.0));
        assert!(narrow.has_labels);
        let low = Grid::fitting(6, 570.0, 210.0);
        assert!(low.has_labels && low.logo == 0.0, "labels go before the logo: {low:?}");
        let flat = Grid::fitting(6, 600.0, 80.0);
        assert!(!flat.has_labels && flat.tile.height <= px(48.0), "{flat:?}");
        assert_eq!(Grid::fitting(0, 600.0, 600.0).columns, 1);
    }

    #[test]
    fn arrows_stay_in_the_grid() {
        // Five tiles in rows of three.
        for (key, from, to) in [
            ("up", 1, 1),
            ("up", 4, 1),
            ("down", 1, 4),
            ("down", 2, 2),
            ("left", 3, 3),
            ("left", 4, 3),
            ("right", 2, 2),
            ("right", 3, 4),
            ("right", 4, 4),
        ] {
            assert_eq!(step(key, from, 5, 3), to, "{key} from {from}");
        }
    }
}
