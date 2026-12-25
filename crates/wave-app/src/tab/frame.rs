//! The frame around a pane, with its header, and what lies between the panes.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::Meta;

use super::{Moving, Numbers, Resize, Slot, TabView, is_shell, placed};
use crate::aipanel::OpenPanels;
use crate::background;
use crate::badges::{self, Badges};
use crate::icons::{icon, spinner};
use crate::layout::{Axis, Divider, PaneId, Rect};
use crate::menu::Menu;
use crate::pane::Placement;
use crate::state::AppState;
use crate::theme::{self, Colors};
use crate::{connections, menu};

const HEADER: f32 = 30.0;
/// Around the content, where the border is.
const EDGE: f32 = 1.0;
const RADIUS: Pixels = px(8.0);
/// The panel's colour lets this much of the tab's background through.
const PANEL: f32 = 0.85;
/// Blue, as Wave marks a block.
const MARK: u32 = 0x3b82f6;

/// What a header shows while it is dragged.
struct Ghost {
    icon: SharedString,
    color: Hsla,
    title: SharedString,
}

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Colors::get(cx);
        div()
            .size(px(300.0))
            .flex()
            .flex_col()
            .rounded(RADIUS)
            .bg(colors.panel.opacity(0.9))
            .border_1()
            .border_color(colors.border)
            .text_color(colors.text)
            .child(
                header(colors)
                    .pl(px(7.0))
                    .child(icon(&self.icon).size(px(14.0)).text_color(self.color.opacity(0.5)))
                    .child(div().truncate().child(self.title.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(&self.icon).size(px(45.0)).text_color(self.color.opacity(0.7))),
            )
    }
}

fn header(colors: Colors) -> Div {
    div()
        .h(px(HEADER))
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .py_1()
        .pr(px(5.0))
        .border_b_1()
        .border_color(colors.border)
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
}

/// Around a pane, but not under it as GPUI draws a shadow: what is in front may
/// be translucent.
fn glow(color: Hsla) -> impl IntoElement {
    const BLUR: Pixels = px(10.0);
    let paint = move |bounds: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
        let shadow = BoxShadow::new(px(0.0), px(0.0), color).blur_radius(BLUR);
        let around = bounds.dilate(BLUR * 3.0);
        let inside = bounds.dilate(-px(EDGE));
        let from = |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
        for side in [
            from(around.left(), around.top(), around.right(), inside.top()),
            from(around.left(), inside.bottom(), around.right(), around.bottom()),
            from(around.left(), inside.top(), inside.left(), inside.bottom()),
            from(inside.right(), inside.top(), around.right(), inside.bottom()),
        ] {
            window.with_content_mask(Some(ContentMask { bounds: side }), |window| {
                window.paint_drop_shadows(bounds, Corners::all(RADIUS), std::slice::from_ref(&shadow));
            });
        }
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}

/// The number of a pane, over all of it but the header. Its parent is as large
/// as the pane.
pub fn number_mark(number: usize, cx: &App) -> impl IntoElement + use<> {
    let colors = Colors::get(cx);
    div()
        .id(("number", number))
        .role(Role::Label)
        .aria_label(number.to_string())
        .test_support()
        .absolute()
        .inset_0()
        .top(px(HEADER))
        .rounded_b(RADIUS)
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(colors.panel.opacity(0.5))
        .child(
            div()
                .text_size(px(60.0))
                .font_weight(FontWeight::BOLD)
                .text_color(colors.text.opacity(0.7))
                .child(number.to_string()),
        )
}

fn header_button(
    id: &'static str,
    name: &str,
    label: &'static str,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement + Styled {
    let text = Colors::get(cx).text;
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .w(px(24.0))
        .h(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_sm()
        .cursor_pointer()
        .opacity(0.7)
        .hover(|button| button.opacity(1.0))
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .on_click(on_click)
        .child(icon(name).size(px(13.0)).text_color(text))
        .test_support()
}

impl TabView {
    pub(super) fn title(&self, slot: &Slot, cx: &App) -> SharedString {
        match slot.meta.read(cx).text("frame:title") {
            "" => slot.pane.title(cx),
            title => title.to_string().into(),
        }
    }

    fn icon_of(slot: &Slot, cx: &App) -> SharedString {
        match slot.meta.read(cx).text("frame:icon") {
            "" => slot.pane.icon(cx),
            name => name.to_string().into(),
        }
    }

    /// A pane that is drawn at `shown`, on its way to `full`.
    pub(super) fn render_pane(
        &self,
        slot: &Slot,
        shown: Rect,
        full: Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = slot.id;
        let is_active = self.active() == Some(id) && !self.is_aside;
        let is_large = self.magnified == Some(id) || self.ephemeral == Some(id);
        let is_dragged = self.moving.as_ref().is_some_and(|moving| moving.pane == id);
        // Alone in the window there is nothing to tell apart.
        let is_alone = self.slots.len() == 1 && !OpenPanels::is_in(window, cx);
        let chrome = slot.pane.chrome(cx);
        // For the entry in the view's own menu.
        slot.pane.set_magnified(self.magnified == Some(id), cx);
        let config = AppState::config(cx);
        let colors = Colors::get(cx);

        let border = self.border_color(slot, is_active, cx);
        let border = if is_alone && is_active { None } else { border };
        slot.backdrop.update(cx, |backdrop, cx| backdrop.set(chrome.background.as_ref(), 1.0, cx));
        let panel = colors.panel.opacity(PANEL);
        let panel = if is_active { mix(panel, colors.background, 0.25) } else { panel };
        let base = chrome.color.or_else(|| chrome.background.is_none().then_some(panel));
        let behind = config.settings.window_magnifiedblockopacity.unwrap_or(0.6).clamp(0.0, 1.0) as f32;

        let header = (!chrome.no_header).then(|| self.render_header(slot, is_active, chrome.no_title, window, cx));
        let has_connection = slot.pane.has_connection(cx);
        let overlay = has_connection.then(|| connections::overlay(&slot.meta, window, cx)).flatten();
        let above = if header.is_some() { HEADER } else { 0.0 };
        // Other panes would be drawn with every line that one program prints. A
        // picture that is shown again has nothing to tell a screen reader.
        let view = if slot.pane.keeps_picture(cx) && !window.is_a11y_active() {
            slot.pane.view().cached(StyleRefinement::default().size_full()).into_any_element()
        } else {
            slot.pane.view().into_any_element()
        };
        // At its last size already while the frame is on its way, so that a
        // program in a terminal hears of one new size and not of ten.
        let content = div()
            .absolute()
            .top_0()
            .left_0()
            .w(px((full.width - 2.0 * EDGE).max(0.0)))
            .h(px((full.height - 2.0 * EDGE - above).max(0.0)))
            .child(view);
        let label = self.title(slot, cx);
        placed(shown)
            .id(("pane", id.0))
            .role(Role::Group)
            .aria_label(label)
            .test_support()
            .rounded(RADIUS)
            .when(is_large, |pane| pane.occlude().bg(colors.panel.opacity(behind)))
            .when(is_active && !is_alone, |pane| pane.child(glow(colors.accent.opacity(0.4))))
            .when(is_dragged, |pane| pane.opacity(0.4))
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if this.active() != Some(id) || !this.has_focus(window, cx) {
                    this.activate(id, window, cx);
                }
            }))
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, window, cx| this.point_at(id, event, window, cx)),
            )
            .child(
                div()
                    .absolute()
                    .inset(px(EDGE))
                    .rounded(RADIUS)
                    .overflow_hidden()
                    .when_some(base, |inner, base| inner.bg(base))
                    .when(chrome.background.is_some(), |inner| inner.child(slot.backdrop.clone()))
                    .flex()
                    .flex_col()
                    .children(header)
                    .child(div().relative().flex_1().min_h_0().overflow_hidden().child(content).children(overlay)),
            )
            .children(self.render_mark(slot, cx))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(RADIUS)
                    .border_1()
                    .border_color(border.unwrap_or_else(transparent_black)),
            )
            .into_any_element()
    }

    /// None for the usual one of a pane that is not active.
    fn border_color(&self, slot: &Slot, is_active: bool, cx: &App) -> Option<Hsla> {
        let own = if is_active { "frame:activebordercolor" } else { "frame:bordercolor" };
        let own = theme::parse(slot.meta.read(cx).text(own));
        let own = own.or_else(|| background::border_color(&self.meta, &AppState::config(cx), is_active));
        own.or_else(|| {
            if slot.highlight.is_some() {
                Some(rgb(MARK).into())
            } else if is_active {
                Some(Colors::get(cx).accent.opacity(0.6))
            } else {
                (self.ephemeral == Some(slot.id)).then(|| white().opacity(0.7))
            }
        })
    }

    /// What lies over the whole content for a while.
    fn render_mark(&self, slot: &Slot, cx: &App) -> Option<AnyElement> {
        let colors = Colors::get(cx);
        let over = || {
            let over = div().absolute().inset(px(EDGE)).rounded(RADIUS).flex().items_center().justify_center();
            over.occlude()
        };
        let number = self.layout.panes().iter().position(|pane| *pane == slot.id);
        if let (Numbers::Shown, Some(number)) = (&self.numbers, number) {
            let mark = div().absolute().inset(px(EDGE)).child(number_mark(number + 1, cx));
            return Some(mark.into_any_element());
        }
        if let Some(name) = &slot.highlight {
            let mark = icon(name).size(px(48.0)).text_color(colors.text.opacity(0.5));
            return Some(over().bg(Hsla::from(rgb(MARK)).opacity(0.1)).child(mark).into_any_element());
        }
        let file = slot.upload.as_ref()?;
        let text = if file.is_empty() { "Uploading…".into() } else { format!("Uploading {file}…") };
        let box_ = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(black().opacity(0.7))
            .text_color(white())
            .text_sm()
            .child(spinner("loader").color(colors.accent))
            .child(text);
        Some(over().bg(black().opacity(0.4)).child(box_).into_any_element())
    }

    fn render_header(
        &self,
        slot: &Slot,
        is_active: bool,
        no_title: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = slot.id;
        let colors = Colors::get(cx);
        // A terminal's says where it runs instead of what it is.
        let is_terminal = is_shell(&slot.meta, cx);
        let (title, name) = (self.title(slot, cx), Self::icon_of(slot, cx));
        let icon_color = icon_color(slot.meta.read(cx).text("icon:color")).or_else(|| slot.pane.icon_color(cx));
        let icon_color = icon_color.unwrap_or(colors.text);
        let fixed = cx.theme().mono_font_family.clone();
        let text = |text: SharedString| {
            let text = div().truncate().font_family(fixed.clone()).font_weight(FontWeight::NORMAL).child(text);
            text.opacity(0.7).into_any_element()
        };
        let own_text: SharedString = slot.meta.read(cx).text("frame:text").to_string().into();
        let extra = if own_text.is_empty() { slot.pane.header(window, cx) } else { Some(text(own_text)) };
        let connection = slot.pane.has_connection(cx).then(|| connections::button(&slot.meta, window, cx)).flatten();
        let badge = Badges::entity(cx).filter(|_| is_terminal).and_then(|badges| {
            let badges = badges.read(cx);
            let badge = badges.of_block(&slot.block.get()?)?;
            Some(div().flex_none().px_1().child(badges::picture(badge, px(13.0))))
        });
        let lead = slot.pane.lead(window, cx);
        let can_move = self.layout.panes().len() > 1 && self.magnified != Some(id) && self.ephemeral != Some(id);
        let ghost = (name.clone(), icon_color, title.clone());

        header(colors)
            .id("header")
            .role(Role::Banner)
            .aria_label(title.clone())
            .test_support()
            .pl(px(if is_terminal { 2.0 } else { 7.0 }))
            .text_color(if is_active { colors.text } else { colors.text.opacity(0.85) })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.show_menu(id, event.position, window, cx);
                }),
            )
            .when(can_move, |header| {
                header.on_drag(Moving(id), move |_, _, _, cx| {
                    let (icon, color, title) = ghost.clone();
                    cx.new(|_| Ghost { icon, color, title })
                })
            })
            .children(lead)
            .when(!is_terminal, |header| {
                header.child(
                    div()
                        .flex()
                        .flex_shrink(3.0)
                        .min_w(px(17.0))
                        .items_center()
                        .gap_2()
                        .overflow_hidden()
                        .child(icon(&name).size(px(14.0)).flex_none().text_color(icon_color.opacity(0.5)))
                        .when(!no_title, |view| view.child(div().truncate().child(title))),
                )
            })
            .children(connection)
            .children(badge)
            .child(
                div()
                    .id("header-content")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            // An input took the keyboard: what follows selects its text.
                            let own = this.slot(id).map(|slot| slot.pane.focus_handle(cx));
                            if window.focused(cx).is_some_and(|focus| own.is_none_or(|own| own != focus)) {
                                cx.stop_propagation();
                                window.prevent_default();
                            }
                        }),
                    )
                    .children(extra),
            )
            .child(self.render_buttons(slot, is_terminal, window, cx))
    }

    fn render_buttons(
        &self,
        slot: &Slot,
        is_terminal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = slot.id;
        let own = slot.pane.actions(window, cx);
        let this = cx.weak_entity();
        let button =
            |name: &'static str, label: &'static str, act: fn(&mut Self, PaneId, &mut Window, &mut Context<Self>)| {
                let this = this.clone();
                header_button(label, name, label, cx, move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| act(this, id, window, cx));
                })
            };
        let splits = (is_terminal && AppState::config(cx).settings.term_showsplitbuttons).then(|| {
            [
                button("columns", "Split Horizontally", |this, id, window, cx| {
                    this.place(Some(id), this.meta_of(id, cx), Placement::Right, window, cx);
                }),
                button("grip-lines", "Split Vertically", |this, id, window, cx| {
                    this.place(Some(id), this.meta_of(id, cx), Placement::Down, window, cx);
                }),
            ]
        });
        let into_all = (is_terminal && self.types_into_all).then(|| {
            let label = "Input goes to all terminals of the tab (click to stop)";
            let button = button("keyboard", label, |this, _, _, cx| {
                this.types_into_all = false;
                cx.notify();
            });
            button.opacity(1.0).bg(Colors::get(cx).accent.opacity(0.4))
        });
        let settings = {
            let this = this.clone();
            header_button("Settings", "cog", "Settings", cx, move |event, window, cx| {
                let at = event.position();
                let _ = this.update(cx, |this, cx| this.show_menu(id, at, window, cx));
            })
        };
        let size = if self.ephemeral == Some(id) {
            Some(button("circle-plus", "Add to Layout", Self::toggle_magnified))
        } else if self.magnified == Some(id) {
            Some(button("minimize", "Minimize", Self::toggle_magnified))
        } else {
            // Alone it is as large as it can be.
            (self.layout.panes().len() > 1).then(|| button("maximize", "Magnify", Self::toggle_magnified))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            // A button is pressed, not dragged.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(own)
            .children(into_all)
            .children(splits.into_iter().flatten())
            .child(settings)
            .children(size)
            .child(button("xmark-large", "Close", Self::close))
    }

    fn meta_of(&self, id: PaneId, cx: &App) -> Meta {
        self.slot(id).map(|slot| slot.meta.read(cx).all().clone()).unwrap_or_default()
    }

    fn show_menu(&mut self, id: PaneId, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.slot(id) else { return };
        let Some(prepared) = slot.pane.prepare_menu(cx) else { return self.show_prepared_menu(id, at, window, cx) };
        cx.spawn_in(window, async move |this, cx| {
            prepared.await;
            let _ = this.update_in(cx, |this, window, cx| this.show_prepared_menu(id, at, window, cx));
        })
        .detach();
    }

    fn show_prepared_menu(&self, id: PaneId, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.slot(id) else { return };
        let this = cx.weak_entity();
        let act = |act: fn(&mut Self, PaneId, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| act(this, id, window, cx));
            }
        };
        let is_magnified = self.magnified == Some(id);
        let block = slot.block.clone();
        let own = slot.pane.menu(window, cx);
        let size = if is_magnified { "Un-Magnify Block" } else { "Magnify Block" };
        menu::Menu::new()
            .item(size, act(Self::toggle_magnified))
            .separator()
            .item("Copy BlockId", move |_, cx| {
                if let Some(name) = block.get() {
                    cx.write_to_clipboard(ClipboardItem::new_string(name));
                }
            })
            .section(own)
            .section(Menu::new().item("Close Block", act(Self::close)))
            .show(at, window, cx);
    }

    pub(super) fn render_divider(&self, divider: Divider, cx: &mut Context<Self>) -> AnyElement {
        // Wide enough to be hit, however narrow the gap is.
        let gap = self.layout.gap;
        let thickness = if gap > 5.0 { gap * 2.0 } else { 6.0 };
        let grown = (thickness - gap) / 2.0;
        let rect = divider.rect;
        let rect = match divider.axis {
            Axis::Row => Rect { x: rect.x - grown, width: thickness, ..rect },
            Axis::Column => Rect { y: rect.y - grown, height: thickness, ..rect },
        };
        let is_lit = self.hovered.as_ref().is_some_and(|hovered| hovered.is_lit && hovered.divider.is_same(&divider))
            || self.resize.as_ref().is_some_and(|resize| resize.divider.is_same(&divider));
        let line = div().bg(Colors::get(cx).accent);
        let line = match divider.axis {
            Axis::Row => line.w(px(2.0)).h_full(),
            Axis::Column => line.h(px(2.0)).w_full(),
        };
        let hovered = divider.clone();
        let name = ElementId::Name(divider.name().into());
        let handle = placed(rect)
            .id(name)
            .role(Role::Splitter)
            .aria_label("Resize")
            .test_support()
            .flex()
            .items_center()
            .justify_center()
            .on_hover(cx.listener(move |this, is_over: &bool, _, cx| this.hover_divider(&hovered, *is_over, cx)))
            .when(is_lit, |handle| handle.child(line));
        let handle = match divider.axis {
            Axis::Row => handle.cursor_col_resize(),
            Axis::Column => handle.cursor_row_resize(),
        };
        handle
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    let layout = this.layout.clone();
                    this.resize = Some(Resize { divider: divider.clone(), layout, from: event.position });
                }),
            )
            .into_any_element()
    }

    /// Between a large pane and the others. Wave blurs those, which GPUI
    /// cannot: they are dimmed instead.
    pub(super) fn render_backdrop(&self, id: &'static str, cx: &App) -> Stateful<Div> {
        let dims = AppState::config(cx).settings.window_magnifiedblockblursecondarypx != Some(0);
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            .when(dims, |backdrop| backdrop.bg(Colors::get(cx).background.opacity(0.5)))
    }
}

/// As far as Wave allows it: a name, or six to eight digits.
fn icon_color(text: &str) -> Option<Hsla> {
    let is_name = !text.is_empty() && text.bytes().all(|sign| sign.is_ascii_lowercase());
    let is_number = text.strip_prefix('#').is_some_and(|digits| (6..=8).contains(&digits.len()));
    theme::parse(text).filter(|_| is_name || is_number)
}

/// `color-mix(in srgb, …)`: `share` of the second colour.
fn mix(one: Hsla, other: Hsla, share: f32) -> Hsla {
    let (one, other) = (one.to_rgb(), other.to_rgb());
    let a = one.a * (1.0 - share) + other.a * share;
    let part = |one_part: f32, other_part: f32| {
        (one_part * one.a * (1.0 - share) + other_part * other.a * share) / a.max(f32::EPSILON)
    };
    Rgba { r: part(one.r, other.r), g: part(one.g, other.g), b: part(one.b, other.b), a }.into()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Rgba, rgba};

    use super::{icon_color, mix};

    #[test]
    fn icons_have_the_colours_wave_allows() {
        for text in ["red", "#ff0000", "#ff0000ff"] {
            assert!(icon_color(text).is_some(), "{text}");
        }
        for text in ["", "#f00", "rgb(255, 0, 0)", "nonsense"] {
            assert!(icon_color(text).is_none(), "{text}");
        }
    }

    #[test]
    fn colours_mix_by_what_can_be_seen_of_them() {
        let mixed: Rgba = mix(rgba(0xff000080).into(), rgba(0x0000ffff).into(), 0.5).into();
        assert!((mixed.a - 0.75).abs() < 0.01);
        assert!((mixed.r - 1.0 / 3.0).abs() < 0.01 && (mixed.b - 2.0 / 3.0).abs() < 0.01, "{mixed:?}");
    }
}
