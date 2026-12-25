//! What a view is to the tab that shows it: [`PaneView`], one per kind of pane
//! in [`crate::views`]. The tab draws the frame and the header around it.

use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::de::DeserializeOwned;
use serde_json::Value;
use wave_backend::rpc::BackgroundConfigType;
use wave_backend::{Client, Meta, Request};

use crate::backend::BlockName;
use crate::menu::Menu;
use crate::state::AppState;

/// Where Wave has no button, link or field, the click that brings the window to
/// the front on macOS does nothing else; its pane gets the keyboard, as with any
/// other.
pub trait FirstClick: InteractiveElement + Sized {
    /// Not for what has a button in it, which would not hear of it either.
    fn ignore_first_click(self) -> Self {
        self.capture_any_mouse_down(|event, _, cx| {
            if event.first_mouse {
                cx.stop_propagation();
            }
        })
    }
}

impl<T: InteractiveElement> FirstClick for T {}

/// What a view gets when it opens.
#[derive(Clone)]
pub struct PaneContext {
    pub client: Client,
    pub tab: SharedString,
    /// Its block, which may not exist for the first few milliseconds:
    /// [`BlockName::wait`] on a thread that may wait.
    pub block: BlockName,
    /// Observe it: `wsh setmeta`, other views and the settings change it too.
    pub meta: Entity<BlockMeta>,
}

/// The metadata of a block, kept in step with the store in both directions.
pub struct BlockMeta {
    block: BlockName,
    meta: Meta,
}

impl BlockMeta {
    pub fn new(block: BlockName, meta: Meta) -> Self {
        Self { block, meta }
    }

    pub fn block(&self) -> &BlockName {
        &self.block
    }

    pub fn all(&self) -> &Meta {
        &self.meta
    }

    /// Empty when it is not there.
    pub fn text(&self, key: &str) -> &str {
        self.meta.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.meta.get(key).filter(|value| !value.is_null()).and_then(|value| T::deserialize(value).ok())
    }

    /// Here at once, and to the store; null removes a key.
    pub fn set(&mut self, changes: Meta, cx: &mut Context<Self>) {
        let is_new = |(key, value): (&String, &Value)| self.meta.get(key).unwrap_or(&Value::Null) != value;
        if !changes.iter().any(is_new) {
            return;
        }
        for (key, value) in &changes {
            match value {
                Value::Null => self.meta.remove(key),
                value => self.meta.insert(key.clone(), value.clone()),
            };
        }
        AppState::backend(cx, |backend| backend.set_meta(self.block.clone(), changes));
        cx.notify();
    }

    /// From the store.
    pub fn replace(&mut self, meta: Meta, cx: &mut Context<Self>) {
        if self.meta != meta {
            self.meta = meta;
            cx.notify();
        }
    }
}

#[derive(Clone)]
pub enum PaneEvent {
    /// Title, icon or header buttons are others.
    Changed,
    /// The view took the keyboard in a way GPUI cannot see (a web page).
    Focused,
    /// The view is done; its block goes too.
    Close,
    /// Another block beside this one.
    Open(Meta, Placement),
    /// Another block in this one's place.
    Replace(Meta),
    /// What the user typed into a terminal, as its program gets it: the others
    /// get it too while they are typed into together.
    Typed(SharedString),
    /// A file is on its way to the block, by name; none when it arrived.
    Uploading(Option<SharedString>),
    /// Large over the others, or small again.
    Magnify,
    /// This text is for the next question to Wave AI.
    AddContext(SharedString),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// Where the tab has room for it.
    Auto,
    Left,
    Right,
    Up,
    Down,
    /// Large, over the others.
    Magnified,
    /// Over the others too, but not one of them: it goes when it is left.
    Ephemeral,
}

/// What is unusual about the frame of a view.
#[derive(Default)]
pub struct Chrome {
    /// Nothing above the content.
    pub no_header: bool,
    /// The header has the icon but not the title.
    pub no_title: bool,
    /// Behind the content, instead of the panel's colour. The view leaves its
    /// own background out then.
    pub color: Option<Hsla>,
    /// The block's own background, over that colour.
    pub background: Option<BackgroundConfigType>,
}

/// Commands of the application that a view may take for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneCommand {
    /// Open the search in the pane, or move to its input.
    Search,
    /// Close what is open over the content, such as a search.
    Escape,
}

pub trait PaneView: Render + Focusable + EventEmitter<PaneEvent> + Sized {
    fn title(&self, cx: &App) -> SharedString;

    /// As Wave names icons, see [`crate::icons`].
    fn icon(&self, cx: &App) -> SharedString;

    fn chrome(&self, _: &App) -> Chrome {
        Chrome::default()
    }

    /// Unless the block has one of its own (`icon:color`).
    fn icon_color(&self, _: &App) -> Option<Hsla> {
        None
    }

    /// In the header before the icon, such as a button to go back.
    fn lead(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    /// In the header after the title: a path, a status, small inputs.
    fn header(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<AnyElement> {
        None
    }

    /// Buttons at the right end of the header, before the frame's own.
    fn actions(&mut self, _: &mut Window, _: &mut Context<Self>) -> Vec<AnyElement> {
        Vec::new()
    }

    /// What the menu needs to know from elsewhere; it opens when this is done.
    fn prepare_menu(&mut self, _: &mut Context<Self>) -> Option<Task<()>> {
        None
    }

    /// The view's own part of the header's context menu.
    fn menu(&mut self, _: &mut Window, _: &mut Context<Self>) -> Menu {
        Menu::new()
    }

    /// Whether the header offers the connection the block runs on (its
    /// `connection` in the metadata).
    fn has_connection(&self, _: &App) -> bool {
        false
    }

    /// Whether closing it would lose something.
    fn has_unsaved(&self, _: &App) -> bool {
        false
    }

    /// Whether something plays that would fall silent without the view.
    fn is_audible(&self, _: &App) -> bool {
        false
    }

    /// Whether the view did something about it.
    fn command(&mut self, _: PaneCommand, _: &mut Window, _: &mut Context<Self>) -> bool {
        false
    }

    /// Answers a command that others send to this block, such as
    /// `webselector`; gives the request back when it is not for this view.
    fn answer(&mut self, _: &str, request: Request, _: &mut Window, _: &mut Context<Self>) -> Option<Request> {
        Some(request)
    }

    /// The user typed this into another terminal of the tab, and into all of
    /// them with it. See [`PaneEvent::Typed`].
    fn type_text(&mut self, _: &str, _: &mut Context<Self>) {}

    /// Whether it lies large over the others now.
    fn set_magnified(&mut self, _: bool, _: &mut Context<Self>) {}

    /// Whether its tab is the one that is shown. What asks for news again and
    /// again stops while it is not.
    fn set_visible(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// Whether native child views may be on the screen: not in a hidden tab,
    /// and not where GPUI draws something over the pane, which would be below
    /// them. The pane itself may be seen all the same.
    fn show_native(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {}

    /// Give the keyboard back to the window, for a view that holds it outside
    /// of GPUI.
    fn release_keyboard(&mut self, _: &mut Context<Self>) {}

    /// Whether its last picture may be shown again while only others change.
    /// The view has to call `cx.notify()` for everything it draws from then:
    /// other entities, globals and what it shares with other threads.
    fn keeps_picture(&self) -> bool {
        false
    }
}

/// A [`PaneView`] of any kind.
pub trait Pane {
    fn view(&self) -> AnyView;
    fn focus_handle(&self, cx: &App) -> FocusHandle;
    fn title(&self, cx: &App) -> SharedString;
    fn icon(&self, cx: &App) -> SharedString;
    fn chrome(&self, cx: &App) -> Chrome;
    fn icon_color(&self, cx: &App) -> Option<Hsla>;
    fn lead(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement>;
    fn header(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement>;
    fn actions(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement>;
    fn prepare_menu(&self, cx: &mut App) -> Option<Task<()>>;
    fn menu(&self, window: &mut Window, cx: &mut App) -> Menu;
    fn has_connection(&self, cx: &App) -> bool;
    fn has_unsaved(&self, cx: &App) -> bool;
    fn is_audible(&self, cx: &App) -> bool;
    fn command(&self, command: PaneCommand, window: &mut Window, cx: &mut App) -> bool;
    fn answer(&self, command: &str, request: Request, window: &mut Window, cx: &mut App) -> Option<Request>;
    fn type_text(&self, text: &str, cx: &mut App);
    fn set_magnified(&self, magnified: bool, cx: &mut App);
    fn set_visible(&self, visible: bool, window: &mut Window, cx: &mut App);
    fn show_native(&self, shown: bool, window: &mut Window, cx: &mut App);
    fn release_keyboard(&self, cx: &mut App);
    fn keeps_picture(&self, cx: &App) -> bool;
    fn subscribe(&self, window: &mut Window, cx: &mut App, handle: PaneHandler) -> Subscription;
}

pub type PaneHandler = Box<dyn FnMut(&PaneEvent, &mut Window, &mut App)>;

impl<V: PaneView> Pane for Entity<V> {
    fn view(&self) -> AnyView {
        self.clone().into()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        Focusable::focus_handle(self, cx)
    }

    fn title(&self, cx: &App) -> SharedString {
        self.read(cx).title(cx)
    }

    fn icon(&self, cx: &App) -> SharedString {
        self.read(cx).icon(cx)
    }

    fn chrome(&self, cx: &App) -> Chrome {
        self.read(cx).chrome(cx)
    }

    fn icon_color(&self, cx: &App) -> Option<Hsla> {
        self.read(cx).icon_color(cx)
    }

    fn lead(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.update(cx, |view, cx| view.lead(window, cx))
    }

    fn header(&self, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.update(cx, |view, cx| view.header(window, cx))
    }

    fn actions(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        self.update(cx, |view, cx| view.actions(window, cx))
    }

    fn prepare_menu(&self, cx: &mut App) -> Option<Task<()>> {
        self.update(cx, |view, cx| view.prepare_menu(cx))
    }

    fn menu(&self, window: &mut Window, cx: &mut App) -> Menu {
        self.update(cx, |view, cx| view.menu(window, cx))
    }

    fn has_connection(&self, cx: &App) -> bool {
        self.read(cx).has_connection(cx)
    }

    fn has_unsaved(&self, cx: &App) -> bool {
        self.read(cx).has_unsaved(cx)
    }

    fn is_audible(&self, cx: &App) -> bool {
        self.read(cx).is_audible(cx)
    }

    fn command(&self, command: PaneCommand, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |view, cx| view.command(command, window, cx))
    }

    fn answer(&self, command: &str, request: Request, window: &mut Window, cx: &mut App) -> Option<Request> {
        self.update(cx, |view, cx| view.answer(command, request, window, cx))
    }

    fn type_text(&self, text: &str, cx: &mut App) {
        self.update(cx, |view, cx| view.type_text(text, cx));
    }

    fn set_magnified(&self, magnified: bool, cx: &mut App) {
        self.update(cx, |view, cx| view.set_magnified(magnified, cx));
    }

    fn set_visible(&self, visible: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.set_visible(visible, window, cx));
    }

    fn show_native(&self, shown: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |view, cx| view.show_native(shown, window, cx));
    }

    fn release_keyboard(&self, cx: &mut App) {
        self.update(cx, |view, cx| view.release_keyboard(cx));
    }

    fn keeps_picture(&self, cx: &App) -> bool {
        self.read(cx).keeps_picture()
    }

    fn subscribe(&self, window: &mut Window, cx: &mut App, mut handle: PaneHandler) -> Subscription {
        window.subscribe(self, cx, move |_, event, window, cx| handle(event, window, cx))
    }
}

#[cfg(all(test, feature = "driver"))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::prelude::*;
    use gpui_kit::{
        Context, IntoElement, Modifiers, MouseButton, MouseDownEvent, Render, TestAppContext, Window, div, point, px,
    };

    use super::FirstClick as _;

    /// How often the pane and what is in it heard of a click.
    #[derive(Clone, Default)]
    struct Clicked(Rc<Cell<usize>>, Rc<Cell<usize>>);

    impl Render for Clicked {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let Self(pane, content) = self.clone();
            let content = div()
                .id("content")
                .size_full()
                .ignore_first_click()
                .on_click(move |_, _, _| content.set(content.get() + 1));
            div().size_full().capture_any_mouse_down(move |_, _, _| pane.set(pane.get() + 1)).child(content)
        }
    }

    #[test]
    fn the_click_that_activates_the_window_reaches_only_the_pane() {
        let mut cx = TestAppContext::single();
        let clicked = Clicked::default();
        let (_, cx) = cx.add_window_view(|_, _| clicked.clone());
        for (first_mouse, expected) in [(true, (1, 0)), (false, (2, 1))] {
            let position = point(px(20.0), px(20.0));
            let (button, modifiers) = (MouseButton::Left, Modifiers::default());
            cx.simulate_event(MouseDownEvent { position, modifiers, button, click_count: 1, first_mouse });
            cx.simulate_mouse_up(position, button, modifiers);
            assert_eq!((clicked.0.get(), clicked.1.get()), expected);
        }
    }
}
