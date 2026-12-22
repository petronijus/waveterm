//! The window's content: panes in a [`Layout`], one of them active.

use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_term::SpawnOptions;

use crate::browser::{BLANK_PAGE, BrowserEvent, BrowserView};
use crate::layout::{Axis, Direction, Divider, Layout, PaneId, Rect};
use crate::terminal::{TerminalEvent, TerminalView};
use crate::{ClosePane, FocusDown, FocusLeft, FocusRight, FocusUp, NewBrowser, SplitDown, SplitRight};

const GAP: f32 = 6.0;
const HEADER: Pixels = px(24.0);

enum Content {
    Terminal(Entity<TerminalView>),
    Browser(Entity<BrowserView>),
    /// What was meant to be here could not start.
    Failed(SharedString, FocusHandle),
}

struct Pane {
    id: PaneId,
    content: Content,
    _subscription: Option<Subscription>,
}

impl Pane {
    fn title(&self, cx: &App) -> SharedString {
        match &self.content {
            Content::Terminal(view) => view.read(cx).title(),
            Content::Browser(view) => view.read(cx).title(),
            Content::Failed(..) => "Error".into(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.content {
            Content::Terminal(view) => view.focus_handle(cx),
            Content::Browser(view) => view.focus_handle(cx),
            Content::Failed(_, focus) => focus.clone(),
        }
    }
}

struct Drag {
    divider: Divider,
    layout: Layout,
    from: Point<Pixels>,
}

pub struct Workspace {
    layout: Layout,
    panes: Vec<Pane>,
    active: PaneId,
    next_id: u64,
    /// Where the panes were last laid out, in window coordinates.
    area: Bounds<Pixels>,
    drag: Option<Drag>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let first = PaneId(0);
        let mut this = Self {
            layout: Layout::new(first, GAP),
            panes: Vec::new(),
            active: first,
            next_id: 1,
            area: Bounds::default(),
            drag: None,
        };
        this.open_terminal(first, window, cx);
        this
    }

    fn open_terminal(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let (content, subscription) = match TerminalView::open(SpawnOptions::default(), cx) {
            Ok(view) => {
                let subscription = cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
                    TerminalEvent::TitleChanged => cx.notify(),
                    TerminalEvent::Exited => this.close(id, window, cx),
                });
                (Content::Terminal(view), Some(subscription))
            }
            Err(error) => (Content::Failed(format!("{error:#}").into(), cx.focus_handle()), None),
        };
        self.panes.push(Pane { id, content, _subscription: subscription });
        self.activate(id, window, cx);
    }

    fn open_browser(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let (content, subscription) = match BrowserView::open(BLANK_PAGE, window, cx) {
            Ok(view) => {
                let subscription = cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
                    BrowserEvent::TitleChanged => cx.notify(),
                    BrowserEvent::Focused => this.page_focused(id, window, cx),
                });
                (Content::Browser(view), Some(subscription))
            }
            Err(error) => (Content::Failed(format!("{error:#}").into(), cx.focus_handle()), None),
        };
        self.panes.push(Pane { id, content, _subscription: subscription });
        self.activate(id, window, cx);
    }

    fn new_id(&mut self) -> PaneId {
        self.next_id += 1;
        PaneId(self.next_id - 1)
    }

    fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.new_id();
        self.layout.split(self.active, axis, id);
        self.open_terminal(id, window, cx);
    }

    fn close(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.layout.panes();
        self.layout.remove(id);
        self.panes.retain(|pane| pane.id != id);
        self.drag = None;
        let left = self.layout.panes();
        if left.is_empty() {
            return window.remove_window();
        }
        if self.active == id {
            // The pane before it, as that is the one that grows.
            let at = order.iter().position(|pane| *pane == id).unwrap_or(0);
            self.activate(left[at.saturating_sub(1).min(left.len() - 1)], window, cx);
        }
        cx.notify();
    }

    fn activate(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.release_keyboard(cx);
        self.active = id;
        if let Some(pane) = self.panes.iter().find(|pane| pane.id == id) {
            window.focus(&pane.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// A page took the keyboard itself: follow, but leave it there.
    fn page_focused(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.active = id;
        window.blur(cx);
        cx.notify();
    }

    fn release_keyboard(&self, cx: &App) {
        for pane in &self.panes {
            if let Content::Browser(view) = &pane.content {
                view.read(cx).release_keyboard(cx);
            }
        }
    }

    fn focus_towards(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.layout.neighbour(self.active, direction, to_rect(self.area)) {
            self.activate(id, window, cx);
        }
    }

    fn on_drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        let moved = event.position - drag.from;
        let delta = if drag.divider.axis == Axis::Row { moved.x } else { moved.y };
        let mut layout = drag.layout.clone();
        layout.drag(&drag.divider, delta.as_f32());
        self.layout = layout;
        cx.notify();
    }

    fn render_pane(&self, pane: &Pane, rect: Rect, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, is_active) = (pane.id, pane.id == self.active);
        let theme = cx.theme();
        let header = div()
            .h(HEADER)
            .flex_none()
            .flex()
            .items_center()
            .px_2()
            .text_xs()
            .text_color(if is_active { theme.foreground } else { theme.muted_foreground })
            .child(div().flex_1().truncate().child(pane.title(cx)));
        let content = match &pane.content {
            Content::Terminal(view) => view.clone().into_any_element(),
            Content::Browser(view) => view.clone().into_any_element(),
            Content::Failed(reason, focus) => {
                div().size_full().p_4().track_focus(focus).child(reason.clone()).into_any_element()
            }
        };
        placed(rect)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(6.0))
            .border_1()
            .border_color(if is_active { theme.primary } else { theme.border })
            .capture_any_mouse_down(cx.listener(move |this, _, window, cx| {
                if this.active != id {
                    this.activate(id, window, cx);
                }
            }))
            .child(header)
            .child(div().flex_1().min_h_0().child(content))
    }

    fn render_divider(&self, divider: Divider, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let handle = placed(divider.rect).on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let divider = divider.clone();
                move |this, event: &MouseDownEvent, _, _| {
                    let layout = this.layout.clone();
                    this.drag = Some(Drag { divider: divider.clone(), layout, from: event.position });
                }
            }),
        );
        match divider.axis {
            Axis::Row => handle.cursor_col_resize(),
            Axis::Column => handle.cursor_row_resize(),
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Relative to the panes' own container; its size is known from the
        // last layout, and the canvas below asks for another when it changes.
        let area = Rect { x: 0.0, y: 0.0, ..to_rect(self.area) };
        let (rects, dividers) = self.layout.arrange(area);
        let panes: Vec<_> = rects
            .into_iter()
            .filter_map(|(id, rect)| Some((self.panes.iter().find(|pane| pane.id == id)?, rect)))
            .map(|(pane, rect)| self.render_pane(pane, rect, cx).into_any_element())
            .collect();
        let dividers: Vec<_> =
            dividers.into_iter().map(|divider| self.render_divider(divider, cx).into_any_element()).collect();
        let measured = cx.entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| this.split(Axis::Row, window, cx)))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| this.split(Axis::Column, window, cx)))
            .on_action(cx.listener(|this, _: &NewBrowser, window, cx| {
                let id = this.new_id();
                this.layout.split(this.active, Axis::Row, id);
                this.open_browser(id, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ClosePane, window, cx| this.close(this.active, window, cx)))
            .on_action(cx.listener(|this, _: &FocusLeft, w, cx| this.focus_towards(Direction::Left, w, cx)))
            .on_action(cx.listener(|this, _: &FocusRight, w, cx| this.focus_towards(Direction::Right, w, cx)))
            .on_action(cx.listener(|this, _: &FocusUp, w, cx| this.focus_towards(Direction::Up, w, cx)))
            .on_action(cx.listener(|this, _: &FocusDown, w, cx| this.focus_towards(Direction::Down, w, cx)))
            .on_mouse_move(cx.listener(Self::on_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
            .child(TitleBar::new().child(div().text_xs().child("waveterm-next")))
            .child(
                div().flex_1().min_h_0().p(px(GAP)).child(
                    div()
                        .relative()
                        .size_full()
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    measured.update(cx, |this, cx| {
                                        if this.area != bounds {
                                            this.area = bounds;
                                            cx.notify();
                                        }
                                    });
                                },
                                |_, (), _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .children(panes)
                        .children(dividers),
                ),
            )
    }
}

fn placed(rect: Rect) -> Div {
    div().absolute().left(px(rect.x)).top(px(rect.y)).w(px(rect.width)).h(px(rect.height))
}

fn to_rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: bounds.origin.x.as_f32(),
        y: bounds.origin.y.as_f32(),
        width: bounds.size.width.as_f32(),
        height: bounds.size.height.as_f32(),
    }
}
