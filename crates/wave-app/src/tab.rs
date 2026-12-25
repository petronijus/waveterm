//! The panes of a tab in a [`Layout`], one of them active. Each is a block in
//! Wave's store, and so is their layout.

pub mod frame;
mod live;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::Value;
use wave_backend::rpc::{Block, LayoutActionData, LayoutState};
use wave_backend::{Client, Meta, ORef, Request};

use crate::backend::{Arrangement, BlockName, TabContents};
use crate::background::Backdrop;
use crate::badges::Badges;
use crate::connections::ConnectionEvent;
use crate::keys::{Command, RunCommand};
use crate::layout::{Axis, Direction, Divider, Drop, Layout, Neighbour, PaneId, Rect, Zone};
use crate::pane::{BlockMeta, Pane, PaneCommand, PaneContext, PaneEvent, Placement};
use crate::state::{AppEvent, AppState, ObjectUpdate};
use crate::theme::Colors;
use crate::{capture, connections, keys, views};

/// How long the block that a tool is about stays marked.
const HIGHLIGHT: Duration = Duration::from_secs(2);
/// How long panes take to their new places.
const GLIDE: Duration = Duration::from_millis(150);
/// How long Control and Shift are held before the panes show their numbers.
const HELD: Duration = Duration::from_millis(400);
/// How long the pointer is over a divider before that lights up.
const HOVERED: Duration = Duration::from_millis(150);

/// Opens a block in the tab that is shown; for [`keys::tell_panes`].
#[derive(Clone, PartialEq, Action)]
#[action(namespace = tab, no_json)]
pub struct OpenBlock {
    pub meta: Meta,
    pub placement: Placement,
}

/// Something that GPUI draws lies over the panes from now on, or no longer.
/// Native views would hide it.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = tab, no_json)]
pub struct CoverPanes(pub bool);

struct Slot {
    id: PaneId,
    block: BlockName,
    meta: Entity<BlockMeta>,
    pane: Box<dyn Pane>,
    backdrop: Entity<Backdrop>,
    /// The kind of view the pane was opened as.
    view: String,
    /// What its native views were told last.
    is_shown: bool,
    /// The icon of a mark over the whole pane, such as while Wave AI is about
    /// to change its file.
    highlight: Option<SharedString>,
    /// The name of the file that is on its way to it.
    upload: Option<SharedString>,
    _events: [Subscription; 2],
}

/// The divider that is dragged.
struct Resize {
    divider: Divider,
    layout: Layout,
    from: Point<Pixels>,
}

/// The pane whose header is dragged, and what dropping it now would do.
struct Move {
    pane: PaneId,
    drop: Option<Drop>,
}

/// What GPUI carries along while a header is dragged.
struct Moving(PaneId);

/// The panes on their way from where they were.
struct Glide {
    from: Vec<(PaneId, Rect)>,
    start: Instant,
}

/// The large numbers over the panes.
enum Numbers {
    Hidden,
    Coming { _wait: Task<()> },
    Shown,
}

struct Hovered {
    divider: Divider,
    is_lit: bool,
    _wait: Task<()>,
}

pub enum TabEvent {
    /// The last pane is to close. It is still there: the window closes the
    /// whole tab, which can be undone, or has it start over with
    /// [`TabView::start_over`].
    Empty,
    /// A pane with a change that Wave AI proposed was closed.
    DiffClosed,
    /// This text is for the next question to Wave AI.
    AddContext(SharedString),
}

pub struct TabView {
    client: Client,
    tab: SharedString,
    meta: Meta,
    /// As the store had it, for what this view does not change.
    stored: LayoutState,
    layout: Layout,
    /// The names of the nodes in the tree the layout was read from.
    nodes: Vec<(String, PaneId)>,
    slots: Vec<Slot>,
    /// The active pane, and before that the ones that were active.
    recent: Vec<PaneId>,
    magnified: Option<PaneId>,
    /// A pane over the others that is not in the layout.
    ephemeral: Option<PaneId>,
    /// The one that goes back to its place, above the others.
    returning: Option<PaneId>,
    next_id: u64,
    /// For the keys while no pane has the keyboard.
    focus: FocusHandle,
    /// Something else in the window is active, such as Wave AI.
    is_aside: bool,
    /// Whether the panes can be seen at all.
    is_visible: bool,
    /// See [`CoverPanes`].
    is_covered: bool,
    /// The active pane gets the keyboard when they can.
    focuses_later: bool,
    /// Where the panes were last laid out, in window coordinates.
    area: Bounds<Pixels>,
    /// Where each was drawn last, relative to it.
    places: Vec<(PaneId, Rect)>,
    glide: Option<Glide>,
    resize: Option<Resize>,
    hovered: Option<Hovered>,
    moving: Option<Move>,
    /// The pane the pointer is over.
    pointed: Option<PaneId>,
    numbers: Numbers,
    /// What is typed into one terminal goes to all.
    types_into_all: bool,
    /// Ends the mark on the block of a tool.
    _highlighting: Option<Task<()>>,
    /// What `wavesrv` wants of the layout, in its order, and what it wanted.
    actions: VecDeque<Vec<LayoutActionData>>,
    done: HashSet<String>,
    acting: Option<Task<()>>,
    _events: Vec<Subscription>,
}

impl EventEmitter<TabEvent> for TabView {}

impl Focusable for TabView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.active_slot().map_or_else(|| self.focus.clone(), |slot| slot.pane.focus_handle(cx))
    }
}

impl TabView {
    /// The panes as they are in the store.
    pub fn new(client: Client, contents: TabContents, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut events = vec![
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| match event {
                AppEvent::Object(update) => this.on_update(update, window, cx),
                AppEvent::Config => {
                    this.layout.gap = gap(cx);
                    cx.notify();
                }
                _ => {}
            }),
            cx.observe_window_activation(window, |this, _, cx| this.hide_numbers(cx)),
            cx.subscribe_in(&connections::entity(cx), window, |this, _, event, window, cx| {
                if let ConnectionEvent::Open(from, meta) = event
                    && let Some(id) = this.slots.iter().find(|slot| slot.meta == *from).map(|slot| slot.id)
                {
                    this.on_pane_event(id, &PaneEvent::Open(meta.clone(), Placement::Ephemeral), window, cx);
                }
            }),
        ];
        events.extend(Badges::entity(cx).map(|badges| cx.observe(&badges, |_, _, cx| cx.notify())));
        let TabContents { tab, layout: stored, blocks } = contents;
        let mut this = Self {
            client,
            tab: tab.oid.into(),
            meta: tab.meta,
            layout: Layout::new(gap(cx)),
            nodes: Vec::new(),
            slots: Vec::new(),
            recent: Vec::new(),
            magnified: None,
            ephemeral: None,
            returning: None,
            next_id: 1,
            focus: cx.focus_handle(),
            is_aside: false,
            is_visible: true,
            is_covered: false,
            focuses_later: false,
            area: Bounds::default(),
            places: Vec::new(),
            glide: None,
            resize: None,
            hovered: None,
            moving: None,
            pointed: None,
            numbers: Numbers::Hidden,
            types_into_all: false,
            _highlighting: None,
            actions: VecDeque::new(),
            done: HashSet::new(),
            acting: None,
            stored,
            _events: events,
        };
        this.restore(blocks, window, cx);
        this
    }

    fn restore(&mut self, blocks: Vec<Block>, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self.stored.pending_backend_actions.take().unwrap_or_default();
        let named: HashMap<_, _> = blocks.iter().map(|block| (block.oid.clone(), block.clone())).collect();
        self.set_tree(self.stored.root_node.clone(), &named, window, cx);
        let named = (self.stored.focused_node_id.clone(), self.stored.magnified_node_id.clone());
        self.name_nodes(&named.0, &named.1);
        if actions.is_empty() && self.slots.is_empty() {
            // A tab of a program that did not say how its blocks lie.
            for block in &blocks {
                let id = self.new_id();
                self.layout.insert(id);
                self.mount(id, BlockName::known(&block.oid), block.meta.clone(), window, cx);
            }
            if blocks.is_empty() {
                let id = self.new_id();
                self.layout.insert(id);
                self.create(id, terminal(), window, cx);
            }
        }
        self.settle(true, window, cx);
        self.follow(actions, window, cx);
        // Blocks nobody can reach, such as an ephemeral one of the last time.
        let orphans = LayoutActionData { action_type: live::CLEAN_UP.into(), ..Default::default() };
        self.act(vec![orphans], window, cx);
    }

    fn on_update(&mut self, update: &ObjectUpdate, window: &mut Window, cx: &mut Context<Self>) {
        let is_own = |name: &str| *update.oid == *name;
        match &*update.otype {
            // Gone from the store, but maybe not from the layout: `wavesrv`
            // says what comes in its place.
            "block" if update.value.is_null() => {}
            "block" => {
                let slot = self.slots.iter().find(|slot| slot.block.get().is_some_and(|name| is_own(&name)));
                if let (Some(slot), Value::Object(meta)) = (slot, &update.value["meta"]) {
                    slot.meta.update(cx, |block, cx| block.replace(meta.clone(), cx));
                }
            }
            "tab" if is_own(&self.tab) => {
                if let Value::Object(meta) = &update.value["meta"]
                    && self.meta != *meta
                {
                    self.meta = meta.clone();
                    cx.notify();
                }
            }
            "layout" if is_own(&self.stored.oid) => {
                match serde_json::from_value(update.value["pendingbackendactions"].clone()) {
                    Ok(actions) => self.follow(Option::<Vec<_>>::unwrap_or_default(actions), window, cx),
                    Err(error) => tracing::warn!(%error, "unreadable changes of the layout"),
                }
            }
            _ => {}
        }
    }

    /// The layout and the blocks, by their names in the store.
    pub fn objects(&self, names: &mut Vec<ORef>) {
        names.push(ORef::new("layout", &self.stored.oid));
        names.extend(self.slots.iter().filter_map(|slot| Some(ORef::new("block", &slot.block.get()?))));
    }

    // ── panes ────────────────────────────────────────────────────────────

    fn new_id(&mut self) -> PaneId {
        self.next_id += 1;
        PaneId(self.next_id - 1)
    }

    fn slot(&self, id: PaneId) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.id == id)
    }

    fn slot_of(&self, block: &str) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.block.get().is_some_and(|name| name == block))
    }

    fn active(&self) -> Option<PaneId> {
        self.recent.first().copied()
    }

    fn active_slot(&self) -> Option<&Slot> {
        self.slot(self.active()?)
    }

    /// Makes a block for a pane that has its place already.
    fn create(&mut self, id: PaneId, meta: Meta, window: &mut Window, cx: &mut Context<Self>) {
        let block = AppState::backend(cx, |backend| backend.create(&self.tab, meta.clone()));
        if let Some(block) = block {
            self.mount(id, block, meta, window, cx);
        }
    }

    /// Shows a block in a pane that has its place already.
    fn mount(&mut self, id: PaneId, block: BlockName, meta: Meta, window: &mut Window, cx: &mut Context<Self>) {
        let meta = cx.new(|_| BlockMeta::new(block.clone(), meta));
        let (pane, pane_events) = self.open_view(id, &block, &meta, window, cx);
        let follow = cx.observe_in(&meta, window, move |this, _, window, cx| this.on_meta(id, window, cx));
        self.slots.push(Slot {
            id,
            block,
            view: meta.read(cx).text("view").to_string(),
            meta,
            pane,
            backdrop: cx.new(|_| Backdrop::default()),
            is_shown: true,
            highlight: None,
            upload: None,
            _events: [pane_events, follow],
        });
    }

    fn open_view(
        &self,
        id: PaneId,
        block: &BlockName,
        meta: &Entity<BlockMeta>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Box<dyn Pane>, Subscription) {
        let context = PaneContext {
            client: self.client.clone(),
            tab: self.tab.clone(),
            block: block.clone(),
            meta: meta.clone(),
        };
        let pane = views::open(context, window, cx);
        let this = cx.weak_entity();
        let handle = Box::new(move |event: &PaneEvent, window: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| this.on_pane_event(id, event, window, cx));
        });
        let events = pane.subscribe(window, cx, handle);
        if !self.is_visible {
            pane.set_visible(false, window, cx);
        }
        (pane, events)
    }

    /// A block that is of another kind now, such as after `wsh setmeta
    /// view=git`, gets the view for it.
    fn on_meta(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        let Some(at) = self.slots.iter().position(|slot| slot.id == id) else { return };
        let (block, meta) = (self.slots[at].block.clone(), self.slots[at].meta.clone());
        let view = meta.read(cx).text("view").to_string();
        if view == self.slots[at].view {
            return;
        }
        let had_focus = self.active() == Some(id) && self.has_focus(window, cx);
        self.slots[at].pane.release_keyboard(cx);
        let (pane, events) = self.open_view(id, &block, &meta, window, cx);
        let slot = &mut self.slots[at];
        (slot.pane, slot._events[0], slot.view) = (pane, events, view);
        (slot.is_shown, slot.upload) = (true, None);
        if had_focus {
            self.focus_active(window, cx);
        }
    }

    /// Forgets a pane and everything that names it.
    fn take(&mut self, id: PaneId) -> Option<Slot> {
        self.layout.remove(id);
        self.recent.retain(|pane| *pane != id);
        for named in [&mut self.magnified, &mut self.ephemeral, &mut self.returning, &mut self.pointed] {
            named.take_if(|pane| *pane == id);
        }
        self.resize = None;
        self.moving = None;
        let at = self.slots.iter().position(|slot| slot.id == id)?;
        Some(self.slots.remove(at))
    }

    /// After panes came or went. `focuses` gives the active one the keyboard.
    fn settle(&mut self, focuses: bool, window: &mut Window, cx: &mut Context<Self>) {
        let panes = self.layout.panes();
        if panes.len() < 2 {
            self.magnified = None;
        }
        if self.recent.is_empty() {
            self.recent.extend(self.ephemeral.or(panes.first().copied()));
        }
        if focuses && !self.is_aside {
            self.focus_active(window, cx);
        }
        self.store_layout(cx);
        cx.notify();
    }

    fn on_pane_event(&mut self, id: PaneId, event: &PaneEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PaneEvent::Changed => cx.notify(),
            PaneEvent::Focused => self.page_focused(id, window, cx),
            PaneEvent::Close => self.close_now(id, window, cx),
            PaneEvent::Open(meta, placement) => self.place(Some(id), meta.clone(), *placement, window, cx),
            PaneEvent::Replace(meta) => self.replace(id, meta.clone(), window, cx),
            PaneEvent::Typed(text) => self.type_into_others(id, text, cx),
            PaneEvent::Magnify => self.toggle_magnified(id, window, cx),
            PaneEvent::AddContext(text) => cx.emit(TabEvent::AddContext(text.clone())),
            PaneEvent::Uploading(file) => {
                if let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) {
                    slot.upload.clone_from(file);
                    cx.notify();
                }
            }
        }
    }

    /// Opens a new block, beside a pane if the placement asks for it.
    fn place(
        &mut self,
        beside: Option<PaneId>,
        meta: Meta,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_glide(cx);
        let id = self.new_id();
        let side = match placement {
            Placement::Left => Some(Direction::Left),
            Placement::Right => Some(Direction::Right),
            Placement::Up => Some(Direction::Up),
            Placement::Down => Some(Direction::Down),
            Placement::Auto | Placement::Magnified | Placement::Ephemeral => None,
        };
        let target = side.zip(beside.filter(|pane| self.layout.contains(*pane)));
        if placement == Placement::Ephemeral {
            self.show_ephemeral(id, cx);
        } else if let Some((direction, target)) = target {
            let axis = match direction {
                Direction::Left | Direction::Right => Axis::Row,
                Direction::Up | Direction::Down => Axis::Column,
            };
            let before = matches!(direction, Direction::Left | Direction::Up);
            self.layout.split(target, axis, before, None, id);
        } else {
            self.layout.insert(id);
            if placement == Placement::Magnified {
                self.magnified = Some(id);
            }
        }
        self.create(id, meta, window, cx);
        self.activate(id, window, cx);
        self.settle(false, window, cx);
    }

    /// Makes a pane the one over the others; the one before it goes.
    fn show_ephemeral(&mut self, id: PaneId, cx: &App) {
        if let Some(slot) = self.ephemeral.and_then(|old| self.take(old)) {
            AppState::backend(cx, |backend| backend.delete(slot.block));
        }
        self.ephemeral = Some(id);
    }

    /// Another block in the place of a pane.
    fn replace(&mut self, old: PaneId, meta: Meta, window: &mut Window, cx: &mut Context<Self>) {
        let new = self.new_id();
        let was_active = self.active() == Some(old);
        self.exchange(old, new);
        let slot = self.take(old);
        // First the new one: the last block would take the tab along.
        self.create(new, meta, window, cx);
        if let Some(slot) = slot {
            AppState::backend(cx, |backend| backend.delete(slot.block));
        }
        self.settle(was_active, window, cx);
    }

    /// `new` is wherever `old` was.
    fn exchange(&mut self, old: PaneId, new: PaneId) {
        self.layout.replace(old, new);
        self.inherit(old, new);
    }

    /// What `old` was among the panes, `new` is.
    fn inherit(&mut self, old: PaneId, new: PaneId) {
        let named = [&mut self.magnified, &mut self.ephemeral].into_iter().flatten();
        for pane in named.chain(&mut self.recent).filter(|pane| **pane == old) {
            *pane = new;
        }
    }

    /// What the user asks for, so it asks back when something would be lost.
    fn close(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slot) = self.slot(id) else { return };
        if self.slots.len() == 1 {
            return cx.emit(TabEvent::Empty);
        }
        if !slot.pane.has_unsaved(cx) {
            return self.close_now(id, window, cx);
        }
        let (title, this) = (self.title(slot, cx), cx.weak_entity());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Unsaved Changes")
                .description(format!("“{title}” has unsaved changes, which would be lost."))
                .show_cancel(true)
                .ok_text("Close Without Saving")
                .on_ok(move |_, window, cx| {
                    let this = this.clone();
                    // The dialog first gives the keyboard back.
                    window.defer(cx, move |window, cx| {
                        let _ = this.update(cx, |this, cx| this.close_now(id, window, cx));
                    });
                    true
                })
        });
    }

    fn close_now(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.slots.len() == 1 {
            return cx.emit(TabEvent::Empty);
        }
        let is_diff = self.slot(id).is_some_and(|slot| slot.view == "aifilediff");
        self.remove(id, true, window, cx);
        if is_diff {
            cx.emit(TabEvent::DiffClosed);
        }
    }

    fn remove(&mut self, id: PaneId, deletes: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.start_glide(cx);
        let was_active = self.active() == Some(id);
        if let Some(slot) = self.take(id)
            && deletes
        {
            AppState::backend(cx, |backend| backend.delete(slot.block));
        }
        self.settle(was_active, window, cx);
    }

    /// To Wave's store, after every change of the panes, their sizes or the
    /// active one.
    fn store_layout(&self, cx: &App) {
        let panes = self.layout.panes();
        // Not while they are being opened: some would be missing.
        if panes.iter().any(|pane| self.slot(*pane).is_none()) {
            return;
        }
        let active = self.recent.iter().find(|pane| panes.contains(pane)).or(panes.first());
        let arrangement = Arrangement {
            state: self.stored.clone(),
            layout: self.layout.clone(),
            active: active.copied().unwrap_or(PaneId(0)),
            magnified: self.magnified,
            blocks: self.slots.iter().map(|slot| (slot.id, slot.block.clone())).collect(),
        };
        AppState::backend(cx, |backend| backend.set_layout(arrangement));
    }

    // ── focus ────────────────────────────────────────────────────────────

    fn activate(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.is_aside = false;
        self.set_active(id);
        self.focus_active(window, cx);
        self.store_layout(cx);
        cx.notify();
    }

    fn set_active(&mut self, id: PaneId) {
        self.recent.retain(|pane| *pane != id);
        self.recent.insert(0, id);
    }

    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Not from a dialog, or from the tab that is shown.
        self.focuses_later = !self.is_visible;
        if self.focuses_later {
            return;
        }
        self.release_keyboard(cx);
        window.focus(&self.focus_handle(cx), cx);
    }

    /// A page took the keyboard itself: follow, but leave it there.
    fn page_focused(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.is_aside = false;
        self.set_active(id);
        window.focus(&self.focus, cx);
        self.store_layout(cx);
        cx.notify();
    }

    fn release_keyboard(&self, cx: &mut App) {
        for slot in &self.slots {
            slot.pane.release_keyboard(cx);
        }
    }

    /// False at the left edge, where the window may have Wave AI.
    fn focus_towards(&mut self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let panes = self.layout.panes();
        if self.is_aside {
            // From Wave AI, which is to the left of all of them.
            if direction == Direction::Right {
                self.refocus(window, cx);
            }
            return true;
        }
        let from = self.recent.iter().find(|pane| panes.contains(pane));
        let Some(&from) = from else { return direction != Direction::Left };
        match self.layout.neighbour(from, direction, to_rect(self.area)) {
            Neighbour::Pane(id) => self.activate(id, window, cx),
            Neighbour::Edge => return direction != Direction::Left,
        }
        true
    }

    /// The pointer came to a pane, or left one for none.
    fn point_at(&mut self, id: PaneId, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pointed.replace(id) == Some(id) || event.pressed_button.is_some() {
            return;
        }
        let config = AppState::config(cx);
        let follows = match config.settings.app_focusfollowscursor.as_str() {
            "on" => true,
            "term" => self.slot(id).is_some_and(|slot| slot.meta.read(cx).text("view") == "term"),
            _ => false,
        };
        let is_below = self.ephemeral.or(self.magnified).is_some_and(|top| top != id);
        let is_busy = self.resize.is_some() || self.moving.is_some() || window.has_active_dialog(cx);
        let has_focus = self.active() == Some(id) && self.has_focus(window, cx);
        if follows && !is_below && !is_busy && !has_focus {
            self.activate(id, window, cx);
        }
    }

    // ── large panes ──────────────────────────────────────────────────────

    fn toggle_magnified(&mut self, id: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        if self.ephemeral == Some(id) {
            return self.keep_ephemeral(window, cx);
        }
        if self.layout.panes().len() < 2 {
            return;
        }
        self.start_glide(cx);
        self.returning = self.magnified.take();
        if self.returning != Some(id) {
            self.magnified = Some(id);
        }
        self.activate(id, window, cx);
    }

    /// The ephemeral pane becomes one of the others.
    fn keep_ephemeral(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.ephemeral else { return };
        self.start_glide(cx);
        self.ephemeral = None;
        self.magnified = None;
        self.returning = Some(id);
        self.layout.insert(id);
        self.activate(id, window, cx);
    }

    fn start_glide(&mut self, cx: &App) {
        let is_still = AppState::config(cx).settings.window_reducedmotion || cx.reduce_motion();
        self.returning = None;
        // Before the first frame nothing has a place to come from.
        let seen = |(_, at): &&(PaneId, Rect)| at.width > 0.0 && at.height > 0.0;
        let from: Vec<_> = self.places.iter().filter(seen).copied().collect();
        self.glide = (!is_still && !from.is_empty()).then(|| Glide { from, start: Instant::now() });
    }

    // ── commands ─────────────────────────────────────────────────────────

    /// Whether there was something to do.
    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let active = self.active();
        match command {
            Command::NewBlock => self.place(None, self.default_block(cx), Placement::Auto, window, cx),
            Command::SplitRight | Command::Split(Direction::Right) => self.split(Placement::Right, window, cx),
            Command::SplitDown | Command::Split(Direction::Down) => self.split(Placement::Down, window, cx),
            Command::Split(Direction::Left) => self.split(Placement::Left, window, cx),
            Command::Split(Direction::Up) => self.split(Placement::Up, window, cx),
            Command::CloseBlock => match active {
                Some(id) => self.close(id, window, cx),
                None => cx.emit(TabEvent::Empty),
            },
            Command::Magnify => {
                if let Some(id) = self.ephemeral.or(active) {
                    self.toggle_magnified(id, window, cx);
                }
            }
            Command::Refocus => self.refocus(window, cx),
            Command::Focus(direction) => {
                if keys::leaves_arrows(cx) {
                    return false;
                }
                return self.focus_towards(direction, window, cx);
            }
            Command::FocusNumber(number) => {
                if let Some(id) = number.checked_sub(1).and_then(|at| self.layout.panes().get(at).copied()) {
                    self.activate(id, window, cx);
                }
            }
            Command::ReplaceWithLauncher => {
                let is_launcher = |id| self.slot(id).is_some_and(|slot| slot.meta.read(cx).text("view") == "launcher");
                if let Some(id) = active.filter(|id| !is_launcher(*id)) {
                    self.replace(id, block("launcher", &[]), window, cx);
                }
            }
            Command::Connection => {
                if let Some(slot) = self.active_slot().filter(|slot| slot.pane.has_connection(cx)) {
                    connections::choose(slot.meta.clone(), window, cx);
                }
            }
            Command::Search => {
                let Some(slot) = self.active_slot() else { return false };
                // Control-F is for the program in a terminal.
                if keys::modifiers(cx).control && slot.meta.read(cx).text("view") == "term" {
                    return false;
                }
                return slot.pane.command(PaneCommand::Search, window, cx);
            }
            Command::Escape => {
                if self.moving.take().is_some() {
                    cx.stop_active_drag(window);
                    cx.notify();
                    return true;
                }
                // The dialog closes itself.
                if window.has_active_dialog(cx) {
                    return false;
                }
                let Some(slot) = self.active_slot() else { return false };
                return connections::dismiss_prompt(&slot.meta, cx)
                    || slot.pane.command(PaneCommand::Escape, window, cx);
            }
            Command::MultiInput => {
                let terminals = self.slots.iter().filter(|slot| is_shell(&slot.meta, cx)).count();
                self.types_into_all = !self.types_into_all && terminals > 1;
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    fn split(&mut self, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        // Beside an ephemeral pane there is no place.
        let panes = self.layout.panes();
        if let Some(id) = self.recent.iter().find(|pane| panes.contains(pane)).copied() {
            self.place(Some(id), self.default_block(cx), placement, window, cx);
        }
    }

    /// What the settings want for a new pane; a terminal starts where the
    /// active one is.
    fn default_block(&self, cx: &App) -> Meta {
        if AppState::config(cx).settings.app_defaultnewblock == "launcher" {
            return block("launcher", &[]);
        }
        let mut meta = terminal();
        if let Some(active) = self.active_slot().map(|slot| slot.meta.read(cx)) {
            let is_terminal = active.text("view") == "term";
            for key in ["connection"].into_iter().chain(is_terminal.then_some("cmd:cwd")) {
                meta.extend(active.all().get(key).filter(|value| !value.is_null()).map(|it| (key.into(), it.clone())));
            }
        }
        meta
    }

    fn type_into_others(&self, from: PaneId, text: &str, cx: &mut App) {
        let is_shell = |slot: &&Slot| is_shell(&slot.meta, cx);
        if !self.types_into_all || !self.slot(from).as_ref().is_some_and(is_shell) {
            return;
        }
        let others: Vec<_> = self.slots.iter().filter(|slot| slot.id != from).filter(is_shell).collect();
        for slot in others {
            slot.pane.type_text(text, cx);
        }
    }

    // ── the pointer and held keys ────────────────────────────────────────

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(resize) = &self.resize else { return };
        if event.pressed_button != Some(MouseButton::Left) {
            return self.end_resize(cx);
        }
        let moved = event.position - resize.from;
        let delta = if resize.divider.axis == Axis::Row { moved.x } else { moved.y };
        let mut layout = resize.layout.clone();
        layout.drag(&resize.divider, delta.as_f32());
        self.layout = layout;
        cx.notify();
    }

    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resize.take().is_some() {
            self.store_layout(cx);
            cx.notify();
        }
    }

    fn hover_divider(&mut self, divider: &Divider, is_over: bool, cx: &mut Context<Self>) {
        if !is_over {
            if self.hovered.take_if(|hovered| hovered.divider.is_same(divider)).is_some() {
                cx.notify();
            }
            return;
        }
        let wait = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVERED).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(hovered) = &mut this.hovered {
                    hovered.is_lit = true;
                    cx.notify();
                }
            });
        });
        self.hovered = Some(Hovered { divider: divider.clone(), is_lit: false, _wait: wait });
    }

    fn on_drag_move(&mut self, event: &DragMoveEvent<Moving>, _: &mut Window, cx: &mut Context<Self>) {
        let pane = event.drag(cx).0;
        let at = event.event.position - self.area.origin;
        let (x, y) = (at.x.as_f32(), at.y.as_f32());
        let (panes, _) = self.layout.arrange(self.local_area());
        let drop = panes
            .into_iter()
            .find_map(|(target, rect)| Some((target, Zone::at(rect, x, y)?)))
            .and_then(|(target, zone)| self.layout.drop_on(pane, target, zone));
        if self.moving.as_ref().is_none_or(|moving| moving.drop != drop) {
            self.moving = Some(Move { pane, drop });
            cx.notify();
        }
    }

    fn drop_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Move { pane, drop }) = self.moving.take() else { return };
        if let Some(drop) = drop {
            self.start_glide(cx);
            self.layout.apply(pane, &drop);
        }
        self.activate(pane, window, cx);
    }

    /// The window calls it too, for when something beside the panes has the
    /// keyboard.
    pub fn on_modifiers(&mut self, held: Modifiers, cx: &mut Context<Self>) {
        if !(held.control && held.shift) {
            return self.hide_numbers(cx);
        }
        let settings = &AppState::config(cx).settings;
        let is_wanted = !settings.app_disablectrlshiftdisplay && settings.app_showoverlayblocknums.unwrap_or(true);
        if !is_wanted || !matches!(self.numbers, Numbers::Hidden) {
            return;
        }
        let wait = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HELD).await;
            let _ = this.update(cx, |this, cx| {
                this.numbers = Numbers::Shown;
                cx.notify();
            });
        });
        self.numbers = Numbers::Coming { _wait: wait };
    }

    fn hide_numbers(&mut self, cx: &mut Context<Self>) {
        if matches!(std::mem::replace(&mut self.numbers, Numbers::Hidden), Numbers::Shown) {
            cx.notify();
        }
    }

    // ── geometry ─────────────────────────────────────────────────────────

    fn local_area(&self) -> Rect {
        Rect { x: 0.0, y: 0.0, ..to_rect(self.area) }
    }

    /// Where a pane over the others goes.
    fn large(&self, id: PaneId, cx: &App) -> Rect {
        let size = AppState::config(cx).settings.window_magnifiedblocksize.unwrap_or(0.95).clamp(0.1, 1.0) as f32;
        let is_over_large = self.ephemeral == Some(id) && self.magnified.is_some();
        self.local_area().scaled(if is_over_large { size * size } else { size })
    }

    /// Whether nothing that GPUI draws lies over a pane: it would be below the
    /// pane's native views.
    fn is_clear(&self, slot: &Slot) -> bool {
        let is_top = self.ephemeral.or(self.magnified).is_none_or(|top| top == slot.id);
        let is_marked = matches!(self.numbers, Numbers::Shown) || slot.highlight.is_some() || slot.upload.is_some();
        self.is_visible && !self.is_covered && is_top && !is_marked && self.moving.is_none()
    }

    /// Tells the native views whether they are seen.
    fn show_native_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clear: Vec<bool> = self.slots.iter().map(|slot| self.is_clear(slot)).collect();
        for (slot, is_clear) in self.slots.iter_mut().zip(clear) {
            if slot.is_shown != is_clear {
                slot.is_shown = is_clear;
                slot.pane.show_native(is_clear, window, cx);
            }
        }
    }
}

/// For the window around the tab.
impl TabView {
    /// Whether this is the tab that is shown.
    pub fn set_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_visible != visible {
            self.is_visible = visible;
            for slot in &self.slots {
                slot.pane.set_visible(visible, window, cx);
            }
        }
        if !visible {
            self.numbers = Numbers::Hidden;
        }
        self.show_native_views(window, cx);
        if visible && self.focuses_later {
            self.focus_active(window, cx);
        }
    }

    /// Whether something that GPUI draws, such as a dialog, lies over the
    /// panes. Native views would hide it.
    pub fn set_covered(&mut self, is_covered: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_covered = is_covered;
        self.show_native_views(window, cx);
    }

    /// Instead of closing the tab after [`TabEvent::Empty`]: its last block
    /// becomes the launcher, without the keyboard.
    pub fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_aside = true;
        match self.slots.first().map(|slot| slot.id) {
            Some(id) => self.replace(id, block("launcher", &[]), window, cx),
            None => {
                let id = self.new_id();
                self.layout.insert(id);
                self.create(id, block("launcher", &[]), window, cx);
                self.settle(false, window, cx);
            }
        }
    }

    /// Whether the panes show their numbers. Wave AI beside them is number 0
    /// then: observe the tab, and draw
    /// [`frame::number_mark`] over it.
    /// The views of its panes, as their blocks name them.
    pub fn kinds(&self, cx: &App) -> Vec<String> {
        self.slots.iter().map(|slot| slot.meta.read(cx).text("view").to_owned()).collect()
    }

    pub fn shows_numbers(&self) -> bool {
        matches!(self.numbers, Numbers::Shown)
    }

    pub fn has_unsaved(&self, cx: &App) -> bool {
        self.slots.iter().any(|slot| slot.pane.has_unsaved(cx))
    }

    /// Whether something plays in it that would stop without its panes.
    pub fn is_audible(&self, cx: &App) -> bool {
        self.slots.iter().any(|slot| slot.pane.is_audible(cx))
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Wave AI or something else beside the panes is active now, so none of
    /// them looks like it.
    pub fn set_aside(&mut self, is_aside: bool, cx: &mut Context<Self>) {
        if self.is_aside != is_aside {
            self.is_aside = is_aside;
            cx.notify();
        }
    }

    /// The keyboard to the active pane.
    pub fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_aside = false;
        self.focus_active(window, cx);
        cx.notify();
    }

    pub fn active_block(&self) -> Option<String> {
        self.active_slot()?.block.get()
    }

    pub fn focus_block(&mut self, block: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let id = self.slot_of(block).map(|slot| slot.id);
        if let Some(id) = id {
            self.activate(id, window, cx);
        }
        id.is_some()
    }

    pub fn block_meta(&self, block: &str) -> Option<Entity<BlockMeta>> {
        self.slot_of(block).map(|slot| slot.meta.clone())
    }

    /// Lets the view of a block answer; gives the request back when it does
    /// not, or is not here.
    pub fn ask_block(
        &self,
        block: &str,
        command: &str,
        request: Request,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Request> {
        let Some(slot) = self.slot_of(block) else { return Some(request) };
        let request = slot.pane.answer(command, request, window, cx)?;
        if command != "captureblockscreenshot" {
            return Some(request);
        }
        let Some((_, at)) = self.places.iter().find(|(id, _)| *id == slot.id) else { return Some(request) };
        let area = Bounds::new(self.area.origin + point(px(at.x), px(at.y)), size(px(at.width), px(at.height)));
        let picture = capture::capture(window, area);
        cx.background_spawn(async move { request.answer(picture.await.map(Value::from)) }).detach();
        None
    }

    /// Opens a new block, beside the active one if the placement asks for it.
    pub fn open_block(&mut self, meta: Meta, placement: Placement, window: &mut Window, cx: &mut Context<Self>) {
        self.place(self.active(), meta, placement, window, cx);
    }

    /// Marks a block as what Wave AI is about to use, and no other; none takes
    /// the mark away.
    pub fn highlight_block(&mut self, block: Option<&str>, cx: &mut Context<Self>) {
        let marked = block.and_then(|block| self.slot_of(block)).map(|slot| slot.id);
        for slot in &mut self.slots {
            slot.highlight = (Some(slot.id) == marked).then(|| "sparkles".into());
        }
        self._highlighting = marked.map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HIGHLIGHT).await;
                let _ = this.update(cx, |this, cx| this.highlight_block(None, cx));
            })
        });
        cx.notify();
    }
}

impl Render for TabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        keys::set_home(&self.focus, window, cx);
        // GPUI ends a drag that is dropped elsewhere without telling.
        if self.moving.is_some() && !cx.has_active_drag() {
            self.moving = None;
        }
        if self.slots.iter().any(|slot| slot.is_shown != self.is_clear(slot)) {
            cx.defer_in(window, |this, window, cx| this.show_native_views(window, cx));
        }

        // Relative to the panes' own container; its size is known from the
        // last layout, and the canvas below asks for another when it changes.
        let area = self.local_area();
        let (mut places, dividers) = self.layout.arrange(area);
        for (id, rect) in &mut places {
            if self.magnified == Some(*id) {
                *rect = self.large(*id, cx);
            }
        }
        places.extend(self.ephemeral.map(|id| (id, self.large(id, cx))));

        let share = self.glide.as_ref().map_or(1.0, |glide| glide.start.elapsed().as_secs_f32() / GLIDE.as_secs_f32());
        if share < 1.0 {
            window.request_animation_frame();
        } else {
            self.glide = None;
            self.returning = None;
        }
        let from = |id| self.glide.as_ref()?.from.iter().find(|(pane, _)| *pane == id).map(|(_, rect)| *rect);
        let now: Vec<(PaneId, Rect)> = places
            .iter()
            .map(|(id, rect)| (*id, from(*id).map_or(*rect, |from| from.towards(rect, ease_out(share)))))
            .collect();

        let level = |id: PaneId| match Some(id) {
            id if id == self.ephemeral => 3,
            id if id == self.magnified => 2,
            id if id == self.returning => 1,
            _ => 0,
        };
        let mut levels: [Vec<AnyElement>; 4] = Default::default();
        for ((id, shown), (_, full)) in now.iter().zip(&places) {
            if let Some(slot) = self.slot(*id) {
                levels[level(*id)].push(self.render_pane(slot, *shown, *full, window, cx));
            }
        }
        let [below, returning, magnified, ephemeral] = levels;
        let dividers: Vec<_> = dividers.into_iter().map(|divider| self.render_divider(divider, cx)).collect();
        let drop = self.moving.as_ref().and_then(|moving| moving.drop.as_ref());
        let drop = drop.and_then(|drop| self.layout.preview(drop, area));
        let drop = drop.map(|rect| placed(rect).rounded(px(10.0)).bg(Colors::get(cx).accent.opacity(0.5)));
        let magnified_backdrop = self.magnified.map(|id| {
            self.render_backdrop("magnified-backdrop", cx)
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_magnified(id, window, cx)))
                .test_support()
        });
        let ephemeral_backdrop = self.ephemeral.map(|id| {
            self.render_backdrop("ephemeral-backdrop", cx)
                .on_click(cx.listener(move |this, _, window, cx| this.close(id, window, cx)))
                .test_support()
        });
        self.places = now;

        let measured = cx.entity();
        let has_neighbours = self.layout.panes().len() > 1;
        div()
            .id("tab")
            .size_full()
            .when(has_neighbours, |tab| tab.p(px(self.layout.gap / 2.0)))
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, RunCommand(command): &RunCommand, window, cx| {
                if !this.run(*command, window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, OpenBlock { meta, placement }: &OpenBlock, window, cx| {
                this.open_block(meta.clone(), *placement, window, cx);
            }))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                this.on_modifiers(event.modifiers, cx);
            }))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_resize(cx)))
            .on_drag_move(cx.listener(Self::on_drag_move))
            .on_drop(cx.listener(|this, _: &Moving, window, cx| this.drop_pane(window, cx)))
            .child(
                div()
                    .relative()
                    .size_full()
                    // Only the panes and what is in them take the keyboard.
                    .on_any_mouse_down(|_, window, _| window.prevent_default())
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
                    .children(below)
                    .children(dividers)
                    .children(returning)
                    .children(drop)
                    .children(magnified_backdrop)
                    .children(magnified)
                    .children(ephemeral_backdrop)
                    .children(ephemeral),
            )
    }
}

fn gap(cx: &App) -> f32 {
    AppState::config(cx).settings.window_tilegapsize.unwrap_or(3).clamp(0, 100) as f32
}

/// Close to the `cubic-bezier(0.22, 1, 0.36, 1)` that Wave has.
fn ease_out(share: f32) -> f32 {
    1.0 - (1.0 - share.clamp(0.0, 1.0)).powi(4)
}

/// A terminal somebody types into, not one that shows a program's output.
fn is_shell(meta: &Entity<BlockMeta>, cx: &App) -> bool {
    let meta = meta.read(cx);
    meta.text("view") == "term" && meta.text("controller") != "cmd" && meta.text("term:mode") != "vdom"
}

fn terminal() -> Meta {
    block("term", &[("controller", "shell")])
}

fn block(view: &str, more: &[(&str, &str)]) -> Meta {
    [("view", view)].iter().chain(more).map(|(key, value)| ((*key).to_string(), (*value).into())).collect()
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
