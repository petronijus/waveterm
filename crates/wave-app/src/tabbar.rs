//! The tabs of a window, in its title bar or in a column at the left
//! (`app:tabbar`), with their menus, names and badges, and dragging them into
//! another order.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::{Sizable as _, TITLE_BAR_HEIGHT, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use wave_backend::Meta;
use wave_backend::rpc::{Badge, Tab, TabFlagType};

use crate::badges::{self, Badges};
use crate::dialogs::icon_button;
use crate::icons::icon;
use crate::menu::Menu;
use crate::state::{AppState, call};
use crate::theme::{self, Colors};
use crate::views::config_error_button;
use crate::window::AppWindow;
use crate::{appmenu, changelog, package, zoom};

const WIDTH: Rems = rems(130.0 / 16.0);
const LEAST_WIDTH: Rems = rems(100.0 / 16.0);
const HEIGHT: Rems = rems(26.0 / 16.0);
const ROW: Rems = rems(36.0 / 16.0);
const SIDE: f32 = 220.0;
const LEAST_SIDE: f32 = 110.0;
const MOST_SIDE: f32 = 280.0;
const SIDE_WIDTH: &str = "layout:vtabbarwidth";
/// Of a name in the title bar.
const LONGEST: usize = 14;
/// A press becomes a drag after this way.
const DRAG_FROM: Pixels = px(4.0);
/// Near an edge, a drag scrolls: at most so far for each step.
const EDGE: f32 = 60.0;
const FASTEST: f32 = 12.0;
const STEP: Duration = Duration::from_millis(16);
const SLIDE: Duration = Duration::from_millis(150);

struct Rename {
    tab: String,
    input: Entity<InputState>,
    _events: Subscription,
}

struct Drag {
    tab: String,
    /// In the coordinates of what scrolls.
    from: Point<Pixels>,
    at: Point<Pixels>,
    pointer: Point<Pixels>,
    index: usize,
    /// None until the pointer went far enough.
    order: Option<Vec<String>>,
    /// Between which rows it would go, in the column at the left.
    gap: usize,
    scrolling: Option<Task<()>>,
}

#[derive(Default)]
pub struct Bar {
    scroll: ScrollHandle,
    to_reveal: Option<String>,
    rename: Option<Rename>,
    drag: Option<Drag>,
    /// The width of the column while its edge is dragged.
    side: Option<Pixels>,
    /// Tabs on their way to another place: how many places away they were,
    /// and which way it is, as each has an animation of its own.
    slides: HashMap<String, (f32, usize)>,
    slide: usize,
    hovered: Option<String>,
}

impl Bar {
    pub fn reveal(&mut self, tab: &str) {
        self.to_reveal = Some(tab.to_string());
    }
}

#[derive(Deserialize)]
struct Closed {
    #[serde(rename = "tabid")]
    tab: String,
    #[serde(default)]
    name: String,
}

pub fn is_left(cx: &App) -> bool {
    AppState::config(cx).settings.app_tabbar == "left"
}

/// Whether the column at the left reaches the top of the window and has what
/// is in the title bar otherwise, as the traffic lights leave no room for it.
pub fn is_whole_column(cx: &App) -> bool {
    cfg!(target_os = "macos") && is_left(cx)
}

/// Where a tab goes that was dragged by so many places.
fn target(index: usize, moved: f32, count: usize) -> usize {
    (index as f32 + moved).round().clamp(0.0, count.saturating_sub(1) as f32) as usize
}

fn moved(order: &[String], from: usize, to: usize) -> Vec<String> {
    let mut order = order.to_vec();
    let tab = order.remove(from);
    order.insert(to.min(order.len()), tab);
    order
}

/// How far a step scrolls with the pointer `at` this place of `length`;
/// negative towards the start.
fn edge_speed(at: f32, length: f32) -> f32 {
    // A short bar still has a middle where nothing scrolls.
    let edge = EDGE.min(length / 4.0);
    let part = |inside: f32| (1.0 - inside / edge).clamp(0.0, 1.0);
    if at < edge { -FASTEST * part(at) } else { FASTEST * part(length - at) }
}

fn shortened(name: &str, longest: usize) -> String {
    name.chars().take(longest).collect()
}

fn side_width(wanted: f32) -> Pixels {
    px(wanted.clamp(LEAST_SIDE, MOST_SIDE))
}

impl AppWindow {
    // ── moving tabs ──────────────────────────────────────────────────────

    fn press_tab(&mut self, tab: &str, index: usize, at: Point<Pixels>) {
        if self.bar.rename.as_ref().is_some_and(|rename| rename.tab == tab) {
            return;
        }
        let from = at - self.bar.scroll.offset();
        let tab = tab.to_string();
        self.bar.drag =
            Some(Drag { tab, from, at: from, pointer: at, index, order: None, gap: index, scrolling: None });
    }

    pub(crate) fn drag_tab(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let is_held = event.pressed_button == Some(MouseButton::Left);
        if self.bar.side.is_some() && is_held {
            self.bar.side = Some(side_width(event.position.x.as_f32()));
            return cx.notify();
        }
        let Some(drag) = &mut self.bar.drag else { return };
        if !is_held {
            return self.drop_tab(window, cx);
        }
        drag.pointer = event.position;
        self.follow_pointer(window, cx);
    }

    fn follow_pointer(&mut self, window: &Window, cx: &mut Context<Self>) {
        let is_left = is_left(cx);
        let known = self.workspace().tab_ids.clone();
        let bar = &mut self.bar;
        let Some(drag) = &mut bar.drag else { return };
        drag.at = drag.pointer - bar.scroll.offset();
        let way = drag.at - drag.from;
        if drag.order.is_none() {
            if way.x.abs().max(way.y.abs()) < DRAG_FROM {
                return;
            }
            bar.slides.clear();
        }
        let order = drag.order.get_or_insert(known);
        let area = bar.scroll.bounds();
        if is_left {
            let row = (drag.pointer.y - area.origin.y - bar.scroll.offset().y) / ROW.to_pixels(zoom::font_size(cx));
            drag.gap = row.round().clamp(0.0, order.len() as f32) as usize;
        } else {
            let Some(width) = bar.scroll.bounds_for_item(0).map(|item| item.size.width) else { return };
            let before = order.iter().position(|tab| *tab == drag.tab).unwrap_or(drag.index);
            let after = target(drag.index, way.x / width, order.len());
            if before != after {
                *order = moved(order, before, after);
                bar.slide += 1;
                let (passed, by) = if after > before { (before..after, 1.0) } else { (after + 1..before + 1, -1.0) };
                for tab in &order[passed] {
                    bar.slides.insert(tab.clone(), (by, bar.slide));
                }
            }
        }
        let speed = match is_left {
            true => edge_speed((drag.pointer.y - area.origin.y).as_f32(), area.size.height.as_f32()),
            false => edge_speed((drag.pointer.x - area.origin.x).as_f32(), area.size.width.as_f32()),
        };
        let offset = bar.scroll.offset();
        let along = if is_left { offset.y } else { offset.x };
        let end = if is_left { bar.scroll.max_offset().y } else { bar.scroll.max_offset().x };
        let next = (along - px(speed)).clamp(-end.abs(), px(0.0));
        let scrolls = next != along;
        drag.scrolling = scrolls.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(STEP).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let scroll = &this.bar.scroll;
                    scroll.set_offset(if is_left { point(offset.x, next) } else { point(next, offset.y) });
                    if let Some(drag) = &mut this.bar.drag
                        && let Some(task) = drag.scrolling.take()
                    {
                        // It is the one that runs this.
                        task.detach();
                    }
                    this.follow_pointer(window, cx);
                });
            })
        });
        cx.notify();
    }

    pub(crate) fn drop_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(width) = self.bar.side.take() {
            let workspace = self.workspace().oid.clone();
            let width = width.as_f32().round();
            self.set_meta("workspace", &workspace, [(SIDE_WIDTH.to_string(), width.into())].into_iter().collect(), cx);
        }
        let Some(drag) = self.bar.drag.take() else { return };
        let Some(order) = drag.order else { return };
        if is_left(cx) {
            let known = self.workspace().tab_ids.clone();
            let Some(from) = known.iter().position(|tab| *tab == drag.tab) else { return };
            let to = if from < drag.gap { drag.gap - 1 } else { drag.gap };
            return self.order_tabs(moved(&known, from, to), window, cx);
        }
        // It goes the rest of the way by itself.
        let place = order.iter().position(|tab| *tab == drag.tab).unwrap_or(drag.index);
        if let Some(width) = self.bar.scroll.bounds_for_item(0).map(|item| item.size.width) {
            self.bar.slide += 1;
            let rest = (drag.at.x - drag.from.x) / width - (place as f32 - drag.index as f32);
            self.bar.slides.insert(drag.tab, (rest, self.bar.slide));
        }
        self.order_tabs(order, window, cx);
        cx.notify();
    }

    fn is_dragging_tab(&self) -> bool {
        self.bar.drag.as_ref().is_some_and(|drag| drag.order.is_some())
    }

    // ── names ────────────────────────────────────────────────────────────

    pub fn rename_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active_tab().to_string();
        self.start_rename(&tab, window, cx);
    }

    pub fn start_rename(&mut self, tab: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.tab(tab).map(|tab| tab.name.clone()) else { return };
        self.bar.drag = None;
        self.bar.reveal(tab);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| match event {
            InputEvent::Change if !is_left(cx) => {
                let value = input.read(cx).value();
                if value.chars().count() > LONGEST {
                    input.update(cx, |input, cx| input.set_value(shortened(&value, LONGEST), window, cx));
                }
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.finish_rename(true, window, cx),
            _ => {}
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.bar.rename = Some(Rename { tab: tab.to_string(), input, _events: events });
        cx.notify();
    }

    fn finish_rename(&mut self, is_wanted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Rename { tab, input, .. }) = self.bar.rename.take() else { return };
        let name = input.read(cx).value().trim().to_string();
        let is_new = self.tab(&tab).is_some_and(|tab| tab.name != name);
        if is_wanted && is_new && !name.is_empty() {
            self.rename_tab(&tab, &name, cx);
        }
        self.refocus(window, cx);
        cx.notify();
    }

    fn render_name(&self, tab: &str, name: &str, cx: &mut Context<Self>) -> AnyElement {
        match self.bar.rename.as_ref().filter(|rename| rename.tab == tab) {
            Some(rename) => div()
                .size_full()
                .flex()
                .items_center()
                .on_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.finish_rename(false, window, cx);
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Input::new(&rename.input).xsmall().appearance(false).aria_label("Tab name"))
                .into_any_element(),
            None => div().truncate().child(name.to_string()).into_any_element(),
        }
    }

    // ── menus ────────────────────────────────────────────────────────────

    /// Asks for the closed tabs first, which are part of the menu.
    fn show_tab_menu(&mut self, tab: &str, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        let (tab, workspace) = (tab.to_string(), self.workspace().oid.clone());
        let closed = call(&client, move |client| {
            client.service::<Option<Vec<Closed>>>("workspace", "ListClosedTabs", "", json!([workspace]))
        });
        cx.spawn_in(window, async move |this, cx| {
            let closed = closed.await.unwrap_or_else(|error| {
                tracing::warn!(%error, "the closed tabs could not be read");
                None
            });
            this.update_in(cx, |this, window, cx| {
                if let Some(menu) = this.tab_menu(&tab, &closed.unwrap_or_default(), cx) {
                    menu.show(at, window, cx);
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn tab_menu(&self, id: &str, closed: &[Closed], cx: &mut Context<Self>) -> Option<Menu> {
        let meta = self.tab(id)?.meta.clone();
        let view = cx.weak_entity();
        // An entry that does something in this window with the tab.
        let on = |act: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
            let (view, id) = (view.clone(), id.to_string());
            move |window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| act(view, &id, window, cx));
            }
        };
        let describe = |changes: Meta| {
            let (view, id) = (view.clone(), id.to_string());
            move |_: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |view, cx| view.set_meta("tab", &id, changes.clone(), cx));
            }
        };
        let reopened = closed.iter().take(10).fold(Menu::new(), |menu, closed| {
            let (view, tab) = (view.clone(), closed.tab.clone());
            let name = if closed.name.is_empty() { "Untitled Tab" } else { &closed.name };
            menu.item(name.to_string(), move |window, cx| {
                let _ = view.update(cx, |view, cx| view.reopen_tab(&tab, window, cx));
            })
        });
        let menu = Menu::new()
            .item("Rename Tab", on(|view, id, window, cx| view.start_rename(id, window, cx)))
            .item("Duplicate Tab", on(|view, id, window, cx| view.duplicate_tab(id, window, cx)))
            .item("Copy TabId", on(|_, id, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()))))
            .separator()
            .submenu("Flag Tab", flag_menu(&meta, &AppState::config(cx).flags, describe))
            .separator();
        let menu = match background_menu(&meta, cx, describe) {
            Some(backgrounds) => menu.submenu("Backgrounds", backgrounds).separator(),
            None => menu,
        };
        let menu = menu
            .submenu("Tab Bar Position", position_menu(cx))
            .separator()
            .item("Close Tab", on(|view, id, window, cx| view.close_tab(id, window, cx)));
        Some(match closed.is_empty() {
            true => menu.entry("Reopen Closed Tab", false, true, |_, _| {}),
            false => menu.submenu("Reopen Closed Tab", reopened),
        })
    }

    // ── what is drawn ────────────────────────────────────────────────────

    /// The tabs as they are shown: in the order the user drags them to.
    fn shown_order(&self, is_left: bool) -> Vec<String> {
        let known = &self.workspace().tab_ids;
        let dragged = self.bar.drag.as_ref().filter(|_| !is_left).and_then(|drag| drag.order.as_ref());
        // Another program may add and close tabs meanwhile.
        dragged.filter(|order| order.len() == known.len()).unwrap_or(known).clone()
    }

    fn scroll_to_revealed(&mut self, order: &[String]) {
        if let Some(tab) = self.bar.to_reveal.take()
            && let Some(at) = order.iter().position(|id| *id == tab)
        {
            self.bar.scroll.scroll_to_item(at);
        }
    }

    fn title_bar(cx: &mut Context<Self>) -> TitleBar {
        // It grows with the zoom, but the system's buttons do not shrink.
        TitleBar::new()
            .h(TITLE_BAR_HEIGHT * zoom::factor(cx).max(1.0))
            .bg(transparent_black())
            .border_color(transparent_black())
            .on_close_window(cx.listener(|this, _, window, cx| this.close(window, cx)))
    }

    /// None where the column has all of it, below the traffic lights.
    pub(crate) fn render_top_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if is_whole_column(cx) {
            return None;
        }
        let has_tabs = !is_left(cx);
        let row = div()
            .id("tab-bar")
            .size_full()
            .flex()
            .items_center()
            .gap_1()
            .pr_2()
            .on_mouse_down(MouseButton::Right, |event, window, cx| {
                Menu::new().submenu("Tab Bar Position", position_menu(cx)).show(event.position, window, cx);
            })
            .children(appmenu::button(cx))
            .children(self.render_ai_button(cx))
            .child(self.switcher.clone())
            .when(has_tabs, |row| row.child(self.render_tabs(cx)))
            .when(has_tabs, |row| row.child(self.render_add_button(cx)))
            .child(div().flex_1())
            .children(config_error_button(cx))
            .child(self.update.clone())
            .child(version_badge())
            .child(self.sync.clone());
        Some(Self::title_bar(cx).child(row))
    }

    fn render_ai_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        if AppState::config(cx).settings.app_hideaibutton {
            return None;
        }
        let is_open = self.is_ai_panel_open(cx);
        let colors = Colors::get(cx);
        let color = if is_open { colors.accent } else { colors.secondary_text };
        Some(
            Button::new("ai-panel")
                .ghost()
                .xsmall()
                .label("AI")
                .icon(icon("sparkles"))
                .text_color(color)
                .tooltip("Toggle Wave AI Panel")
                .accessibility_label("Toggle Wave AI Panel")
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                    if !event.first_focus() {
                        this.toggle_ai_panel(window, cx);
                    }
                })),
        )
    }

    fn render_add_button(&self, cx: &mut Context<Self>) -> Button {
        icon_button("add-tab", "plus", "Add Tab").on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
    }

    fn render_tabs(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let order = self.shown_order(false);
        self.scroll_to_revealed(&order);
        let is_dragging = self.is_dragging_tab();
        let tabs: Vec<AnyElement> = order
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let before = index.checked_sub(1).map(|at| order[at].as_str());
                self.render_tab(id, before, index, is_dragging, cx)
            })
            .collect();
        div()
            .id("tabs")
            .test_support()
            .role(Role::TabList)
            .h_full()
            .min_w(LEAST_WIDTH)
            .flex_shrink_1()
            .flex()
            .items_center()
            .overflow_x_scroll()
            .track_scroll(&self.bar.scroll)
            .children(tabs)
    }

    fn render_tab(
        &self,
        id: &str,
        before: Option<&str>,
        index: usize,
        is_dragging: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = Colors::get(cx);
        let is_active = id == self.active_tab();
        let dragged = self.bar.drag.as_ref().filter(|drag| is_dragging && drag.tab == id);
        let stands_out = |id: &str| {
            id == self.active_tab()
                || self.bar.hovered.as_deref() == Some(id)
                || self.bar.drag.as_ref().is_some_and(|drag| is_dragging && drag.tab == id)
        };
        let has_divider = before.is_some_and(|before| !stands_out(before)) && !stands_out(id);
        let is_renamed = self.bar.rename.as_ref().is_some_and(|rename| rename.tab == id);
        let tab = self.tab(id);
        let name = tab.map(|tab| tab.name.clone()).unwrap_or_default();
        let badges = render_badges(tab, rems(0.75), cx);
        let group = SharedString::from(format!("tab-{id}"));
        let body = div()
            .group(group.clone())
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .px(rems(1.25))
            .rounded(px(6.0))
            .text_size(rems(11.0 / 16.0))
            .font_weight(if is_active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
            .text_color(if is_active { colors.text } else { colors.secondary_text })
            .when(is_active || dragged.is_some(), |body| body.bg(colors.text.opacity(0.1)))
            .when(!is_dragging, |body| body.hover(|style| style.bg(colors.text.opacity(0.1)).text_color(colors.text)))
            .when(is_renamed, |body| body.border_1().border_color(colors.accent))
            .children(badges.map(|badges| div().absolute().left_1().child(badges)))
            .child(self.render_name(id, &shortened(&name, LONGEST), cx))
            .when(!is_dragging && !is_renamed, |body| body.child(self.render_close(id, &group, cx)));
        let whole = self
            .tab_element(id, index, &name, cx)
            .test_support()
            .flex_1()
            .min_w(LEAST_WIDTH)
            .max_w(WIDTH)
            .w(WIDTH)
            .h(HEIGHT)
            .px(px(1.0))
            .when(has_divider, |whole| {
                let line = div().absolute().left_0().top(rems(0.375)).w(px(1.0)).h(rems(0.875));
                whole.child(line.bg(colors.text.opacity(0.2)))
            })
            .child(body);
        let width =
            self.bar.scroll.bounds_for_item(0).map_or(WIDTH.to_pixels(zoom::font_size(cx)), |item| item.size.width);
        if let Some(drag) = dragged {
            // Not further than the first and the last place.
            let count = self.workspace().tab_ids.len() as f32;
            let places = ((drag.at.x - drag.from.x) / width + drag.index as f32).clamp(0.0, count - 1.0);
            return whole.left(width * (places - index as f32)).into_any_element();
        }
        match self.bar.slides.get(id) {
            Some(&(places, slide)) => whole
                .with_animation(
                    ("slide", slide),
                    Animation::new(SLIDE).with_easing(ease_out_quint()),
                    move |whole, done| whole.left(width * (places * (1.0 - done))),
                )
                .into_any_element(),
            None => whole.into_any_element(),
        }
    }

    /// What a tab does wherever it is.
    fn tab_element(&self, id: &str, index: usize, name: &str, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = |id: &str| id.to_string();
        let (pressed, clicked, menu, hovered) = (on(id), on(id), on(id), on(id));
        div()
            .id(SharedString::from(id.to_string()))
            .role(Role::Tab)
            .aria_label(name.to_string())
            .aria_selected(id == self.active_tab())
            .relative()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    // Otherwise the title bar moves the window.
                    cx.stop_propagation();
                    // As with Wave, the click that activates the window does no more.
                    if !event.first_mouse {
                        this.press_tab(&pressed, index, event.position);
                    }
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.first_focus() {
                    return;
                }
                if event.click_count() == 2 {
                    return this.start_rename(&clicked, window, cx);
                }
                this.show_tab(&clicked, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.show_tab_menu(&menu, event.position, window, cx);
                }),
            )
            .on_hover(cx.listener(move |this, is_over: &bool, _, cx| {
                match is_over {
                    true => this.bar.hovered = Some(hovered.clone()),
                    false if this.bar.hovered.as_ref() == Some(&hovered) => this.bar.hovered = None,
                    false => return,
                }
                cx.notify();
            }))
    }

    /// Seen while the pointer is over the tab.
    fn render_close(&self, id: &str, group: &SharedString, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tab = id.to_string();
        div()
            .absolute()
            .right_1()
            .invisible()
            .group_hover(group.clone(), |style| style.visible())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icon_button(SharedString::from(format!("close-{id}")), "xmark", "Close Tab").on_click(cx.listener(
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_tab(&tab, window, cx);
                },
            )))
    }

    // ── the column at the left ───────────────────────────────────────────

    fn side_width(&self) -> Pixels {
        let stored = self.workspace().meta.get(SIDE_WIDTH).and_then(Value::as_f64);
        self.bar.side.unwrap_or_else(|| side_width(stored.map_or(SIDE, |width| width as f32)))
    }

    pub(crate) fn render_left_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !is_left(cx) {
            return None;
        }
        let colors = Colors::get(cx);
        let order = self.shown_order(true);
        self.scroll_to_revealed(&order);
        let is_dragging = self.is_dragging_tab();
        let rows: Vec<AnyElement> =
            (0..order.len()).map(|index| self.render_row(&order, index, is_dragging, cx)).collect();
        let gap = self.bar.drag.as_ref().filter(|_| is_dragging).map(|drag| drag.gap);
        let is_whole = is_whole_column(cx);
        let header = is_whole.then(|| {
            div()
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_2()
                .pb_1()
                .children(self.render_ai_button(cx))
                .child(self.sync.clone())
                .child(self.switcher.clone())
                .children(config_error_button(cx))
                .child(self.update.clone())
                .child(version_badge())
        });
        let list = div()
            .id("tabs")
            .test_support()
            .role(Role::TabList)
            .relative()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .track_scroll(&self.bar.scroll)
            .children(rows)
            .children(gap.map(|gap| {
                let line = div().absolute().left_0().right_0().h(px(2.0)).bg(colors.accent);
                line.top((ROW.to_pixels(zoom::font_size(cx)) * gap as f32 - px(1.0)).max(px(0.0)))
            }));
        let add = div()
            .id("add-tab")
            .test_support()
            .role(Role::Button)
            .aria_label("New Tab")
            .flex_none()
            .h(ROW)
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(colors.secondary_text)
            .hover(|style| style.text_color(colors.text))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)))
            .child(icon("plus").size_3())
            .child("New Tab");
        let edge = div()
            .id("tab-bar-edge")
            .absolute()
            .top_0()
            .right(px(-3.0))
            .w(px(6.0))
            .h_full()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.bar.side = Some(this.side_width());
                    cx.stop_propagation();
                }),
            );
        Some(
            div()
                .relative()
                .flex_none()
                .w(self.side_width())
                .h_full()
                .flex()
                .flex_col()
                .bg(black().opacity(0.35))
                .on_mouse_down(MouseButton::Right, |event, window, cx| {
                    Menu::new().submenu("Tab Bar Position", position_menu(cx)).show(event.position, window, cx);
                })
                .when(is_whole, |column| column.child(Self::title_bar(cx)))
                .children(header)
                .child(list)
                .child(add)
                .child(edge),
        )
    }

    fn render_row(&self, order: &[String], index: usize, is_dragging: bool, cx: &mut Context<Self>) -> AnyElement {
        let (id, colors) = (&order[index], Colors::get(cx));
        let is_active = id == self.active_tab();
        let is_dragged = is_dragging && self.bar.drag.as_ref().is_some_and(|drag| drag.tab == *id);
        let stands_out = |id: &String| id == self.active_tab() || self.bar.hovered.as_ref() == Some(id);
        let has_divider = !stands_out(id) && order.get(index + 1).is_none_or(|next| !stands_out(next));
        let is_renamed = self.bar.rename.as_ref().is_some_and(|rename| rename.tab == *id);
        let tab = self.tab(id);
        let name = tab.map(|tab| tab.name.clone()).unwrap_or_default();
        let badges = render_badges(tab, rems(0.625), cx);
        let group = SharedString::from(format!("tab-{id}"));
        let tab = id.clone();
        let close = icon_button(SharedString::from(format!("close-{id}")), "xmark", "Close Tab").on_click(cx.listener(
            move |this, _, window, cx| {
                cx.stop_propagation();
                // As in Wave, the column does not ask, unless work is lost.
                match this.has_unsaved_in(&tab, cx) {
                    true => this.close_tab(&tab, window, cx),
                    false => this.close_tab_now(&tab, window, cx),
                }
            },
        ));
        self.tab_element(id, index, &name, cx)
            .test_support()
            .group(group.clone())
            .flex_none()
            .h(ROW)
            .w_full()
            .px_1()
            .py_1()
            .text_xs()
            .text_color(if is_active { colors.text } else { colors.secondary_text })
            .when(is_dragged, |row| row.opacity(0.5))
            .child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_1()
                    .rounded(px(4.0))
                    .when(is_active, |pill| pill.bg(colors.text.opacity(0.1)))
                    .when(!is_dragging, |pill| {
                        pill.group_hover(group.clone(), |style| {
                            style.bg(colors.text.opacity(0.1)).text_color(colors.text)
                        })
                    })
                    .when(is_renamed, |pill| pill.border_1().border_color(colors.accent))
                    .children(badges)
                    .child(div().flex_1().min_w_0().child(self.render_name(id, &name, cx)))
                    .when(!is_dragging && !is_renamed, |pill| {
                        pill.child(
                            div()
                                .flex_none()
                                .invisible()
                                .group_hover(group, |style| style.visible())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(close),
                        )
                    }),
            )
            .when(has_divider, |row| {
                let line = div().absolute().bottom_0().left(relative(0.05)).right(relative(0.05)).h(px(1.0));
                row.child(line.bg(colors.border))
            })
            .into_any_element()
    }
}

/// The colour of a tab's flag as CSS writes it: the named one's, or one the tab
/// has itself.
fn flag_color(meta: &Meta, cx: &App) -> Option<String> {
    let text = |key: &str| meta.get(key).and_then(Value::as_str);
    let config = AppState::config(cx);
    let named = text("tab:flag").and_then(|name| config.flags.get(name)).map(|flag| flag.color.as_str());
    let color = named.or_else(|| text("tab:flagcolor"))?;
    theme::parse(color).is_some().then(|| color.to_string())
}

/// The most important one as an icon, two more as dots.
fn render_badges(tab: Option<&Tab>, extent: Rems, cx: &App) -> Option<impl IntoElement + use<>> {
    let tab = tab?;
    let mut badges = Badges::entity(cx).map(|badges| badges.read(cx).of_tab(tab)).unwrap_or_default();
    if let Some(color) = flag_color(&tab.meta, cx) {
        // Below what happened, above what matters less than nothing.
        let at = badges.partition_point(|badge| badge.priority >= 0.0);
        badges.insert(at, Badge { icon: "circle".into(), color, ..Default::default() });
    }
    let first = badges.first()?;
    let dots = badges.iter().skip(1).take(2);
    let dots = dots.map(|badge| div().size_1().rounded_full().bg(badges::color(badge, cx)));
    Some(
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_0p5()
            .child(badges::picture(first, extent))
            .child(div().flex().flex_col().gap_0p5().children(dots)),
    )
}

/// Opens the changelog.
fn version_badge() -> Button {
    let version = package::VERSION;
    Button::new("version")
        .ghost()
        .xsmall()
        .label(changelog::build_label(version))
        .tooltip(format!("Wave {version} — click for the changelog"))
        .on_click(|event, window, cx| {
            if !event.first_focus() {
                changelog::open(window, cx);
            }
        })
}

fn position_menu(cx: &App) -> Menu {
    let is_left = is_left(cx);
    let set = |position: &'static str| {
        move |_: &mut Window, cx: &mut App| {
            let changes: Meta = [("app:tabbar".to_string(), position.into())].into_iter().collect();
            AppState::backend(cx, |backend| {
                backend.run("move the tab bar", move |client| client.rpc().set_config(&changes));
            });
        }
    };
    Menu::new().checked("Top", !is_left, set("top")).checked("Left", is_left, set("left"))
}

fn flag_menu<Run: Fn(&mut Window, &mut App) + 'static>(
    meta: &Meta,
    flags: &std::collections::BTreeMap<String, TabFlagType>,
    describe: impl Fn(Meta) -> Run,
) -> Menu {
    let changes = |name: Value, color: Value| -> Meta {
        [("tab:flag".to_string(), name), ("tab:flagcolor".to_string(), color)].into_iter().collect()
    };
    let text = |key: &str| meta.get(key).and_then(Value::as_str).unwrap_or_default();
    let (name, color) = (text("tab:flag"), text("tab:flagcolor"));
    let mut flags: Vec<_> = flags.iter().collect();
    flags.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
    let none =
        Menu::new().checked("None", name.is_empty() && color.is_empty(), describe(changes(Value::Null, Value::Null)));
    flags.into_iter().fold(none, |menu, (id, flag)| {
        // A tab flagged before flags had names has only the colour.
        let is_this = if name.is_empty() { flag.color == color } else { id == name };
        let label = if flag.label.is_empty() { id } else { &flag.label };
        menu.checked(label.clone(), is_this, describe(changes(id.as_str().into(), flag.color.as_str().into())))
    })
}

fn background_menu<Run: Fn(&mut Window, &mut App) + 'static>(
    meta: &Meta,
    cx: &App,
    describe: impl Fn(Meta) -> Run,
) -> Option<Menu> {
    let config = AppState::config(cx);
    let mut backgrounds: Vec<_> = config.backgrounds.iter().collect();
    if backgrounds.is_empty() {
        return None;
    }
    backgrounds.sort_by(|a, b| a.1.display_order.total_cmp(&b.1.display_order));
    let current = meta.get("tab:background").and_then(Value::as_str).unwrap_or_default();
    // `bg:*` takes away what the tab had of its own.
    let changes = |name: Value| -> Meta {
        [("bg:*".to_string(), true.into()), ("tab:background".to_string(), name)].into_iter().collect()
    };
    let default = Menu::new().checked("Default", current.is_empty(), describe(changes(Value::Null)));
    Some(backgrounds.into_iter().fold(default, |menu, (id, background)| {
        let name = if background.display_name.is_empty() { id } else { &background.display_name };
        menu.checked(name.clone(), id == current, describe(changes(id.as_str().into())))
    }))
}

#[cfg(test)]
mod tests {
    use super::{edge_speed, moved, shortened, target};

    #[test]
    fn a_tab_moves_past_half_of_its_neighbour() {
        assert_eq!(target(1, 0.4, 4), 1);
        assert_eq!(target(1, 0.6, 4), 2);
        assert_eq!(target(1, -5.0, 4), 0);
        assert_eq!(target(1, 9.0, 4), 3);
        assert_eq!(target(0, 1.0, 0), 0);
    }

    #[test]
    fn the_others_keep_their_order() {
        let order = ["a", "b", "c"].map(String::from);
        assert_eq!(moved(&order, 0, 2), ["b", "c", "a"]);
        assert_eq!(moved(&order, 2, 0), ["c", "a", "b"]);
        assert_eq!(moved(&order, 1, 1), order);
    }

    #[test]
    fn a_drag_scrolls_only_near_the_edges() {
        assert_eq!(edge_speed(300.0, 600.0), 0.0);
        assert_eq!((edge_speed(0.0, 600.0), edge_speed(600.0, 600.0)), (-12.0, 12.0));
        assert_eq!(edge_speed(570.0, 600.0), 6.0);
        assert_eq!(edge_speed(-50.0, 600.0), -12.0);
        assert_eq!(edge_speed(50.0, 100.0), 0.0);
    }

    #[test]
    fn long_names_are_cut_between_letters() {
        assert_eq!(shortened("příliš žluťoučký", 6), "příliš");
    }
}
