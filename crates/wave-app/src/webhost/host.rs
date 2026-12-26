//! Where the system's web view is made, and what waits for it.
//!
//! WebView2 can only be made while the window's messages run: `wry` waits for
//! it in a loop of its own. Whatever GPUI has to do meanwhile needs the app,
//! and panics when somebody holds it. So on Windows nobody does (`turns.rs`),
//! and the pane is there before its view. The other systems make one at once.

use std::cell::RefCell;

use gpui_kit::*;
use gpui_webview::WebView;
use wry::WebViewBuilder;

use super::{Store, native};

type Act = Box<dyn FnOnce(&WebView)>;

#[cfg_attr(target_os = "linux", expect(dead_code))]
pub enum HostEvent {
    /// The view is there now.
    Here,
    /// There will be none.
    Failed(SharedString),
}

/// A web view, or its place until there is one.
pub struct Host {
    state: State,
    /// Has the focus until there is a view; none where that is so from the start.
    place: Option<FocusHandle>,
}

enum State {
    #[cfg_attr(target_os = "linux", expect(dead_code))]
    Coming {
        /// In the order in which it was asked for.
        waiting: RefCell<Vec<Act>>,
        making: Task<()>,
    },
    Here(Entity<WebView>),
    #[cfg_attr(target_os = "linux", expect(dead_code))]
    Failed(SharedString),
}

impl EventEmitter<HostEvent> for Host {}

impl Focusable for Host {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match (&self.state, &self.place) {
            (State::Here(view), _) => view.focus_handle(cx),
            (_, Some(place)) => place.clone(),
            (_, None) => cx.focus_handle(),
        }
    }
}

impl Host {
    /// `recipe` says what is special about the view. Who asks for one looks at
    /// [`Host::view`] first: when it is there at once, no event tells of it.
    pub fn open(
        store: Store,
        window: &mut Window,
        cx: &mut App,
        recipe: impl for<'a> FnOnce(WebViewBuilder<'a>) -> WebViewBuilder<'a> + 'static,
    ) -> anyhow::Result<Entity<Self>> {
        #[cfg(not(target_os = "linux"))]
        if late::is_on() {
            return Ok(late::open(store, window, cx, recipe));
        }
        let view = native::with_store(store, |builder| WebView::build(recipe(builder), window, cx))?;
        let view = cx.new(|_| view);
        Ok(cx.new(|_| Self { state: State::Here(view), place: None }))
    }

    pub fn view(&self) -> Option<&Entity<WebView>> {
        if let State::Here(view) = &self.state { Some(view) } else { None }
    }

    /// What had the focus before the view, and may get it again: a dialog that
    /// was opened meanwhile gives it back to where it was.
    pub fn place(&self) -> Option<&FocusHandle> {
        self.place.as_ref()
    }

    /// Why there is no view and will be none.
    pub fn problem(&self) -> Option<&SharedString> {
        if let State::Failed(reason) = &self.state { Some(reason) } else { None }
    }

    /// Now, or as soon as there is a view.
    pub fn with(&self, cx: &App, act: impl FnOnce(&WebView) + 'static) {
        match &self.state {
            State::Coming { waiting, .. } => waiting.borrow_mut().push(Box::new(act)),
            State::Here(view) => act(view.read(cx)),
            State::Failed(_) => {}
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod late {
    use std::time::Instant;

    use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};

    use super::*;

    /// Also where a test asks for it, to cover this without Windows.
    pub fn is_on() -> bool {
        cfg!(target_os = "windows") || cfg!(debug_assertions) && std::env::var_os("WAVETERM_LATE_PAGES").is_some()
    }

    /// The window, for when GPUI is not there to be asked.
    struct Parent(RawWindowHandle);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: on Windows this is a number and not a pointer. When the
            // window was closed meanwhile, calls with it fail; at worst another
            // window has the number by then, and gets a view that is dropped at
            // once with the pane that asked for it. On macOS it is a pointer,
            // but there it is used right after the window was asked for it.
            Ok(unsafe { WindowHandle::borrow_raw(self.0) })
        }
    }

    pub fn open(
        store: Store,
        window: &mut Window,
        cx: &mut App,
        recipe: impl for<'a> FnOnce(WebViewBuilder<'a>) -> WebViewBuilder<'a> + 'static,
    ) -> Entity<Host> {
        cx.new(|cx: &mut Context<Host>| {
            let making = cx.spawn_in(window, async move |this, cx| {
                let start = Instant::now();
                let parent = this.update_in(cx, |_, window, _| {
                    HasWindowHandle::window_handle(window).map(|handle| Parent(handle.as_raw()))
                });
                // The pane or the window was closed at once.
                let Ok(parent) = parent else { return };
                let built = match parent {
                    Ok(parent) => {
                        let built = native::make(store, move |builder| recipe(builder).build_as_child(&parent));
                        built.await.map_err(anyhow::Error::from).and_then(|built| Ok(built?))
                    }
                    Err(error) => Err(error.into()),
                };
                tracing::debug!(milliseconds = start.elapsed().as_millis(), "a web view was made");
                let _ = this.update_in(cx, |this, window, cx| this.arrive(built, window, cx));
            });
            let state = State::Coming { waiting: RefCell::default(), making };
            Host { state, place: Some(cx.focus_handle()) }
        })
    }

    impl Host {
        fn arrive(&mut self, built: anyhow::Result<wry::WebView>, window: &mut Window, cx: &mut Context<Self>) {
            let built = match built {
                Ok(built) => built,
                Err(error) => {
                    tracing::warn!(%error, "no web view");
                    let reason = SharedString::from(error.to_string());
                    self.state = State::Failed(reason.clone());
                    cx.emit(HostEvent::Failed(reason));
                    return cx.notify();
                }
            };
            let view = WebView::new(built, window, cx);
            let view = cx.new(|_| view);
            if self.place.as_ref().is_some_and(|place| place.is_focused(window)) {
                window.focus(&view.focus_handle(cx), cx);
            }
            let before = std::mem::replace(&mut self.state, State::Here(view.clone()));
            if let State::Coming { waiting, making } = before {
                // This is the end of it, not a reason to stop it.
                making.detach();
                native::keep_keyboard(|| {
                    for act in waiting.into_inner() {
                        act(view.read(cx));
                    }
                });
            }
            cx.emit(HostEvent::Here);
            cx.notify();
        }
    }
}
