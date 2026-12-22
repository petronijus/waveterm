//! The window's content: panes in a [`Layout`], one of them active. Each is a
//! block in Wave's store, and so is their layout.

use gpui_kit::component::{ActiveTheme as _, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;
use wave_backend::rpc::Block;
use wave_backend::{Client, Meta, open_terminal};
use wave_term::Theme;

use crate::backend::{Arrangement, Backend, BlockName, Contents};
use crate::browser::{BLANK_PAGE, BrowserEvent, BrowserView};
use crate::layout::{Axis, Direction, Divider, Layout, PaneId, Rect};
use crate::terminal::{TerminalEvent, TerminalView};
use crate::{ClosePane, FocusDown, FocusLeft, FocusRight, FocusUp, NewBrowser, SplitDown, SplitRight};

const GAP: f32 = 6.0;
const HEADER: Pixels = px(24.0);

enum Content {
    Terminal(Entity<TerminalView>),
    Browser(Entity<BrowserView>),
    /// Why there is nothing else here.
    Message(SharedString, FocusHandle),
}

struct Pane {
    id: PaneId,
    block: BlockName,
    content: Content,
    _subscription: Option<Subscription>,
}

impl Pane {
    fn title(&self, cx: &App) -> SharedString {
        match &self.content {
            Content::Terminal(view) => view.read(cx).title(),
            Content::Browser(view) => view.read(cx).title(),
            Content::Message(..) => "Not available".into(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.content {
            Content::Terminal(view) => view.focus_handle(cx),
            Content::Browser(view) => view.focus_handle(cx),
            Content::Message(_, focus) => focus.clone(),
        }
    }
}

struct Drag {
    divider: Divider,
    layout: Layout,
    from: Point<Pixels>,
}

/// Where new terminals run.
struct Place {
    client: Client,
    tab: String,
}

pub struct Workspace {
    /// None once the app quits.
    backend: Option<Backend>,
    /// None until `wavesrv` runs.
    place: Option<Place>,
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
        let (backend, contents) = Backend::start();
        cx.spawn_in(window, async move |this, cx| {
            let contents = contents.await.unwrap_or_else(|_| Err(anyhow::anyhow!("wavesrv's thread is gone")));
            this.update_in(cx, |this, window, cx| match contents {
                Ok(contents) => this.restore(contents, window, cx),
                Err(error) => {
                    let id = this.new_id();
                    this.layout.append(id);
                    let reason = format!("Wave's backend could not start: {error:#}");
                    this.show_message(id, BlockName::default(), reason, window, cx);
                }
            })
        })
        .detach_and_log_err(cx);
        cx.on_app_quit(|this, _| {
            this.backend = None;
            async {}
        })
        .detach();
        Self {
            backend: Some(backend),
            place: None,
            layout: Layout::new(GAP),
            panes: Vec::new(),
            active: PaneId(0),
            next_id: 1,
            area: Bounds::default(),
            drag: None,
        }
    }

    /// The panes as they were when the app last ran.
    fn restore(&mut self, contents: Contents, window: &mut Window, cx: &mut Context<Self>) {
        let Contents { client, tab, layout, blocks } = contents;
        self.place = Some(Place { client, tab: tab.oid });
        if blocks.is_empty() {
            let id = self.new_id();
            self.layout.append(id);
            return self.create_terminal(id, window, cx);
        }
        let mut missing: Vec<(PaneId, &Block)> = blocks.iter().map(|block| (self.new_id(), block)).collect();
        let ids: Vec<(PaneId, &str)> = missing.iter().map(|(id, block)| (*id, block.oid.as_str())).collect();
        // Each block once, whatever the stored tree says.
        self.layout = Layout::from_wave(layout.root_node, GAP, |name| {
            let at = missing.iter().position(|(_, block)| block.oid == name)?;
            Some(missing.remove(at).0)
        });
        for (id, _) in missing {
            self.layout.append(id);
        }
        for ((id, name), block) in ids.iter().zip(&blocks) {
            self.open(*id, BlockName::known(name), &block.meta, window, cx);
        }
        let focused = ids.iter().find(|(_, name)| *name == layout.focused_node_id).map(|(id, _)| *id);
        if let Some(id) = focused.or_else(|| self.layout.panes().first().copied()) {
            self.activate(id, window, cx);
        }
    }

    /// The pane of a block that is there already.
    fn open(&mut self, id: PaneId, block: BlockName, meta: &Meta, window: &mut Window, cx: &mut Context<Self>) {
        let text = |key: &str| meta.get(key).and_then(|value| value.as_str());
        match text("view").unwrap_or_default() {
            "term" => self.open_terminal(id, block, window, cx),
            "web" => self.open_browser(id, block, text("url").unwrap_or(BLANK_PAGE), window, cx),
            view => {
                let reason = format!("This app cannot show Wave's “{view}” panes yet.");
                self.show_message(id, block, reason, window, cx);
            }
        }
    }

    fn create_terminal(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(block) = self.create(&json!({ "view": "term", "controller": "shell" })) else { return };
        self.open_terminal(id, block, window, cx);
    }

    fn create_browser(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(block) = self.create(&json!({ "view": "web", "url": BLANK_PAGE })) else { return };
        self.open_browser(id, block, BLANK_PAGE, window, cx);
    }

    fn create(&self, meta: &serde_json::Value) -> Option<BlockName> {
        Some(self.backend.as_ref()?.create(meta.as_object()?.clone()))
    }

    fn open_terminal(&mut self, id: PaneId, block: BlockName, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Place { client, tab }) = &self.place else { return };
        let name = block.clone();
        let session = |notify| open_terminal(client, tab, move || name.wait(), None, Theme::default(), notify);
        let view = match TerminalView::open(session, cx) {
            Ok(view) => view,
            Err(error) => return self.show_message(id, block, error.to_string(), window, cx),
        };
        let subscription = cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
            TerminalEvent::TitleChanged => cx.notify(),
            TerminalEvent::Exited => this.close(id, window, cx),
        });
        self.show(Pane { id, block, content: Content::Terminal(view), _subscription: Some(subscription) }, window, cx);
    }

    fn open_browser(&mut self, id: PaneId, block: BlockName, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let view = match BrowserView::open(url, window, cx) {
            Ok(view) => view,
            Err(error) => return self.show_message(id, block, format!("{error:#}"), window, cx),
        };
        let subscription = cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
            BrowserEvent::Moved(url) => this.page_moved(id, url),
            BrowserEvent::TitleChanged => cx.notify(),
            BrowserEvent::Focused => this.page_focused(id, window, cx),
        });
        self.show(Pane { id, block, content: Content::Browser(view), _subscription: Some(subscription) }, window, cx);
    }

    fn show_message(
        &mut self,
        id: PaneId,
        block: BlockName,
        reason: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let content = Content::Message(reason.into(), cx.focus_handle());
        self.show(Pane { id, block, content, _subscription: None }, window, cx);
    }

    fn show(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let id = pane.id;
        self.panes.push(pane);
        self.activate(id, window, cx);
    }

    /// To Wave's store, after every change of the panes, their sizes or the
    /// active one.
    fn store_layout(&self) {
        let Some(backend) = &self.backend else { return };
        // Not while they are being opened: some would be missing.
        if self.panes.len() == self.layout.panes().len() {
            let blocks = self.panes.iter().map(|pane| (pane.id, pane.block.clone())).collect();
            backend.set_layout(Arrangement { layout: self.layout.clone(), active: self.active, blocks });
        }
    }

    fn page_moved(&self, id: PaneId, url: &str) {
        let pane = self.panes.iter().find(|pane| pane.id == id);
        if let (Some(backend), Some(pane)) = (&self.backend, pane) {
            backend.set_meta(pane.block.clone(), Meta::from_iter([("url".to_string(), url.into())]));
        }
    }

    fn new_id(&mut self) -> PaneId {
        self.next_id += 1;
        PaneId(self.next_id - 1)
    }

    /// Room for a new pane beside the active one; none before there are any.
    fn split(&mut self, axis: Axis) -> Option<PaneId> {
        self.place.as_ref()?;
        let id = self.new_id();
        self.layout.split(self.active, axis, id).then_some(id)
    }

    fn split_terminal(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.split(axis) {
            self.create_terminal(id, window, cx);
        }
    }

    fn close(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.layout.panes();
        self.layout.remove(id);
        if let Some(at) = self.panes.iter().position(|pane| pane.id == id) {
            let pane = self.panes.remove(at);
            if let Some(backend) = &self.backend {
                backend.delete(pane.block);
            }
        }
        self.drag = None;
        let left = self.layout.panes();
        if left.is_empty() {
            return window.remove_window();
        }
        if self.active == id {
            // The pane before it, as that is the one that grows.
            let at = order.iter().position(|pane| *pane == id).unwrap_or(0);
            self.activate(left[at.saturating_sub(1).min(left.len() - 1)], window, cx);
        } else {
            self.store_layout();
        }
        cx.notify();
    }

    fn activate(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.release_keyboard(cx);
        self.active = id;
        if let Some(pane) = self.panes.iter().find(|pane| pane.id == id) {
            window.focus(&pane.focus_handle(cx), cx);
        }
        self.store_layout();
        cx.notify();
    }

    /// A page took the keyboard itself: follow, but leave it there.
    fn page_focused(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.active = id;
        window.blur(cx);
        self.store_layout();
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
            return self.end_drag();
        }
        let moved = event.position - drag.from;
        let delta = if drag.divider.axis == Axis::Row { moved.x } else { moved.y };
        let mut layout = drag.layout.clone();
        layout.drag(&drag.divider, delta.as_f32());
        self.layout = layout;
        cx.notify();
    }

    fn end_drag(&mut self) {
        if self.drag.take().is_some() {
            self.store_layout();
        }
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
            Content::Message(reason, focus) => {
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
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| this.split_terminal(Axis::Row, window, cx)))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| this.split_terminal(Axis::Column, window, cx)))
            .on_action(cx.listener(|this, _: &NewBrowser, window, cx| {
                if let Some(id) = this.split(Axis::Row) {
                    this.create_browser(id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ClosePane, window, cx| this.close(this.active, window, cx)))
            .on_action(cx.listener(|this, _: &FocusLeft, w, cx| this.focus_towards(Direction::Left, w, cx)))
            .on_action(cx.listener(|this, _: &FocusRight, w, cx| this.focus_towards(Direction::Right, w, cx)))
            .on_action(cx.listener(|this, _: &FocusUp, w, cx| this.focus_towards(Direction::Up, w, cx)))
            .on_action(cx.listener(|this, _: &FocusDown, w, cx| this.focus_towards(Direction::Down, w, cx)))
            .on_mouse_move(cx.listener(Self::on_drag))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.end_drag()))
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
