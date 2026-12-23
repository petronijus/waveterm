//! Wave AI: the panel at the left side of a window. Every tab has a chat of
//! its own, and its own word on whether the panel is open and how wide.

mod chat;
mod files;
mod messages;
mod modes;
mod restore;
mod tools;
mod view;
mod welcome;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::base::{Transition, transition};
use gpui_kit::prelude::*;
use gpui_kit::*;
use wave_backend::rpc::Tab;
use wave_backend::{Client, Meta};

use self::chat::{Chat, Place};
use self::modes::Modes;
use crate::pane::Placement;
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

gpui_kit::actions!([FocusAi, HideAi, NewChat]);

/// Around the panel, as around the panes.
const GAP: f32 = 6.0;
const MIN_WIDTH: f32 = 300.0;
const DEFAULT_SHARE: f32 = 0.33;
const MAX_SHARE: f32 = 0.66;
const SLIDE: Duration = Duration::from_millis(200);
/// The width is stored when the pointer has rested that long.
const RESIZE_REST: Duration = Duration::from_millis(300);

pub enum AiEvent {
    /// A block with this metadata is wanted.
    Open(Meta, Placement),
    /// The keyboard goes back to the active block.
    FocusBlocks,
    /// The block a tool is about, while the pointer is on the tool.
    Highlight(Option<SharedString>),
}

/// The windows whose panel is open. What a pane shows only then observes it.
#[derive(Default)]
pub struct OpenPanels(HashSet<WindowId>);

impl Global for OpenPanels {}

impl OpenPanels {
    pub fn is_in(window: &Window, cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|open| open.0.contains(&window.window_handle().window_id()))
    }

    pub fn set(is_open: bool, window: &Window, cx: &mut App) {
        let window = window.window_handle().window_id();
        // Asking for it to change it tells who observes it.
        if cx.try_global::<Self>().is_some_and(|open| open.0.contains(&window)) == is_open {
            return;
        }
        let open = &mut cx.default_global::<Self>().0;
        if is_open {
            open.insert(window);
        } else {
            open.remove(&window);
        }
    }
}

pub struct AiPanel {
    modes: Option<Entity<Modes>>,
    chats: HashMap<SharedString, (Entity<Chat>, Subscription)>,
    /// The tab the window shows, or the builder.
    tab: SharedString,
    /// It fills what it is in, instead of being as wide as its tab says.
    is_builder: bool,
    is_resizing: bool,
    _resized: Task<()>,
    _objects: Subscription,
}

impl EventEmitter<AiEvent> for AiPanel {}

/// What is dragged when the panel is resized.
struct Edge;

impl Render for Edge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl AiPanel {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let objects = cx.subscribe(&AppState::entity(cx), |this, _, event, cx| {
            let AppEvent::Object(update) = event else { return };
            if update.otype != "tab" {
                return;
            }
            if update.value.is_null() {
                this.chats.remove(&update.oid);
                return;
            }
            let Some((chat, _)) = this.chats.get(&update.oid) else { return };
            let mut meta = update.value["meta"].as_object().cloned().unwrap_or_default();
            chat.update(cx, |chat, cx| {
                // What the store says of the width is older than the drag.
                if this.is_resizing {
                    meta.remove("waveai:panelwidth");
                    let width = chat.width;
                    chat.set_meta(&meta, cx);
                    chat.width = width;
                } else {
                    chat.set_meta(&meta, cx);
                }
            });
            cx.notify();
        });
        Self {
            modes: None,
            chats: HashMap::new(),
            tab: SharedString::default(),
            is_builder: false,
            is_resizing: false,
            _resized: Task::ready(()),
            _objects: objects,
        }
    }

    /// Shows the chat of a tab. The others stay, with the answers they get.
    pub fn open_tab(&mut self, client: &Client, tab: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.open(client, Place::Tab(tab.oid.clone().into()), &tab.meta, window, cx);
    }

    /// Shows the chat of an app builder, which cannot be hidden.
    pub fn open_builder(
        &mut self,
        client: &Client,
        name: &str,
        app: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_builder = true;
        let place = Place::Builder { name: name.to_string().into(), app: app.to_string().into() };
        self.open(client, place, &Meta::default(), window, cx);
    }

    fn open(&mut self, client: &Client, place: Place, meta: &Meta, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = match &place {
            Place::Tab(name) | Place::Builder { name, .. } => name.clone(),
        };
        if !self.chats.contains_key(&self.tab) {
            let modes = self.modes.get_or_insert_with(|| cx.new(|cx| Modes::new(client, cx))).clone();
            let chat = cx.new(|cx| Chat::new(client, place, meta, modes, window, cx));
            let events = cx.subscribe(&chat, |_, _, event: &AiEvent, cx| {
                cx.emit(match event {
                    AiEvent::Open(meta, placement) => AiEvent::Open(meta.clone(), *placement),
                    AiEvent::FocusBlocks => AiEvent::FocusBlocks,
                    AiEvent::Highlight(block) => AiEvent::Highlight(block.clone()),
                });
            });
            let shown = cx.observe(&chat, |_, _, cx| cx.notify());
            self.chats.insert(self.tab.clone(), (chat, Subscription::join(events, shown)));
        }
        cx.notify();
    }

    /// Without the keyboard and with it, when the tab has colours of its own.
    pub fn set_borders(&mut self, borders: [Option<Hsla>; 2], cx: &mut Context<Self>) {
        let Some(chat) = self.chat().filter(|chat| chat.read(cx).borders != borders).cloned() else { return };
        chat.update(cx, |chat, _| chat.borders = borders);
    }

    fn chat(&self) -> Option<&Entity<Chat>> {
        self.chats.get(&self.tab).map(|(chat, _)| chat)
    }

    pub fn is_open(&self, cx: &App) -> bool {
        self.chat().is_some_and(|chat| chat.read(cx).is_open)
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.chat().is_some_and(|chat| chat.read(cx).focus.contains_focused(window, cx))
    }

    /// Whether the tab's chat has anything in it, so that the tab is worth
    /// keeping without blocks.
    pub fn has_content(&self, cx: &App) -> bool {
        self.chat().is_some_and(|chat| {
            let chat = chat.read(cx);
            chat.is_open && (!chat.messages.is_empty() || chat.has_input(cx))
        })
    }

    /// Whether closing the tab would lose an answer or what is being written.
    pub fn has_unsaved(&self, tab: &str, cx: &App) -> bool {
        self.chats.get(tab).is_some_and(|(chat, _)| chat.read(cx).has_unsaved(cx))
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open(cx) { self.hide(window, cx) } else { self.focus(window, cx) }
    }

    pub fn hide(&mut self, window: &Window, cx: &mut Context<Self>) {
        let had_focus = self.has_focus(window, cx);
        if let Some(chat) = self.chat() {
            chat.update(cx, |chat, cx| chat.set_open(false, cx));
        }
        if had_focus {
            cx.emit(AiEvent::FocusBlocks);
        }
    }

    /// Opens the panel when it is hidden, and gives it the keyboard.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chat().cloned() else { return };
        chat.update(cx, |chat, cx| chat.set_open(true, cx));
        window.focus(&chat.focus_handle(cx), cx);
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat() {
            chat.update(cx, |chat, cx| chat.new_chat(cx));
        }
    }

    /// Adds text, such as what is selected in a terminal, to what is being
    /// written, for the user to go on with.
    pub fn add_context(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chat) = self.chat().cloned() {
            chat.update(cx, |chat, cx| chat.append(text, true, window, cx));
            self.focus(window, cx);
        }
    }

    /// Adds text to what is being written, and sends it.
    pub fn ask(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.add_context(text, window, cx);
        if let Some(chat) = self.chat() {
            chat.update(cx, |chat, cx| chat.submit(window, cx));
        }
    }

    /// Whether an answer is on its way.
    pub fn is_busy(&self, cx: &App) -> bool {
        self.chat().is_some_and(|chat| chat.read(cx).is_busy())
    }

    fn resize(&mut self, width: f32, whole: f32, cx: &mut Context<Self>) {
        let Some(chat) = self.chat().cloned() else { return };
        self.is_resizing = true;
        chat.update(cx, |chat, cx| {
            chat.width = Some(fit(Some(width), whole));
            cx.notify();
        });
        self._resized = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_REST).await;
            let _ = this.update(cx, |this, cx| {
                this.is_resizing = false;
                chat.read(cx).store_width(cx);
            });
        });
    }
}

/// The width of the panel in a window that is `whole` wide.
fn fit(width: Option<f32>, whole: f32) -> f32 {
    let width = width.filter(|width| *width > 0.0).unwrap_or(whole * DEFAULT_SHARE);
    width.min((whole * MAX_SHARE).floor()).max(MIN_WIDTH).round()
}

impl Render for AiPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(chat) = self.chat().cloned() else { return Empty.into_any_element() };
        if self.is_builder {
            let new_chat = cx.listener(|this, _: &NewChat, _, cx| this.new_chat(cx));
            return div().size_full().on_action(new_chat).child(chat).into_any_element();
        }
        let whole = f32::from(window.viewport_size().width);
        let (is_open, width) = {
            let chat = chat.read(cx);
            (chat.is_open, fit(chat.width, whole))
        };
        let slide = Transition::new(SLIDE).ease(ease_in_out);
        let id = ElementId::from(SharedString::from(format!("ai-slide-{}", self.tab)));
        let share: f32 = transition(id, if is_open { 1.0 } else { 0.0 }, slide, window, cx);
        if share <= 0.0 {
            return Empty.into_any_element();
        }
        let accent = Colors::get(cx).accent;
        let edge = div()
            .id("ai-edge")
            .absolute()
            .top(px(GAP))
            .bottom(px(GAP))
            .right(px(-GAP / 2.0))
            .w(px(GAP))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .group("ai-edge")
            .child(div().w(px(2.0)).h_full().group_hover("ai-edge", |line| line.bg(accent.opacity(0.5))))
            .on_drag(Edge, |_, _, _, cx| cx.new(|_| Edge));
        div()
            .id("ai-panel")
            .relative()
            .flex_none()
            .h_full()
            .w(px((width * share).round()))
            .on_drag_move(cx.listener(move |this, event: &DragMoveEvent<Edge>, _, cx| {
                this.resize(f32::from(event.event.position.x - event.bounds.left()), whole, cx);
            }))
            // The content keeps its width while the panel slides.
            .child(
                div()
                    .size_full()
                    .overflow_hidden()
                    .flex()
                    .justify_end()
                    .child(div().flex_none().w(px(width)).h_full().pl(px(GAP)).py(px(GAP)).child(chat)),
            )
            .child(edge)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn the_width_stays_within_the_window() {
        assert_eq!(fit(None, 1200.0), 396.0);
        assert_eq!(fit(None, 600.0), 300.0);
        assert_eq!(fit(Some(100.0), 1200.0), 300.0);
        assert_eq!(fit(Some(1000.0), 1200.0), 792.0);
        assert_eq!(fit(Some(450.0), 1200.0), 450.0);
        // In a small window the least width wins.
        assert_eq!(fit(Some(450.0), 400.0), 300.0);
    }
}
