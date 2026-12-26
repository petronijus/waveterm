//! Web pages in panes: [`Page`] is the system's web view with what WebKit and
//! WebView2 do differently behind one face (`webhost/{macos,linux,windows}.rs`).
//!
//! Pages from the network are untrusted and have no way to send the app
//! anything: what the app knows about them it learns from the web view. The
//! app's own pages ([`pages`]) can send messages.

mod chords;
mod downloads;
pub mod host;
#[cfg_attr(target_os = "macos", path = "webhost/macos.rs")]
#[cfg_attr(target_os = "windows", path = "webhost/windows.rs")]
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), path = "webhost/linux.rs")]
mod native;
pub mod pages;
#[cfg(target_os = "windows")]
mod turns;

use std::rc::Rc;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::channel::oneshot;
use gpui_kit::component::WindowExt as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_webview::{WebView, WebViewHandle};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use wave_backend::Meta;
use wave_backend::rpc::CommandWebSelectorData;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebViewBuilder};

use self::chords::Chords;
use self::downloads::Downloads;
use self::host::{Host, HostEvent};
use self::pages::{OwnPage, Resources};
use crate::keys::{self, HostKey};
use crate::pane::{PaneEvent, Placement};
use crate::state::{AppEvent, AppState};
use crate::theme::Colors;

pub const BLANK: &str = "about:blank";

/// Where cookies and everything else a page stores are kept. Pages with the
/// same place share it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Store {
    /// The one of all browser panes.
    Default,
    /// On the disk, by name.
    Kept(String),
    /// Until the app quits, by name.
    Memory(String),
    /// For one page only, and gone with it.
    Own,
}

impl Store {
    /// As Electron reads the names in `web:partition`.
    pub fn named(partition: &str) -> Self {
        match (partition, partition.strip_prefix("persist:")) {
            ("" | "persist:", _) => Self::Default,
            (_, Some(name)) => Self::Kept(name.into()),
            (name, None) => Self::Memory(name.into()),
        }
    }
}

/// What may be shown.
pub enum Site {
    /// Any page.
    Any,
    /// Only the server at this address; links to others leave the page.
    Only(Url),
    /// One of the app's own.
    Own(OwnPage, Option<Resources>),
}

pub struct PageOptions {
    pub url: String,
    pub site: Site,
    pub store: Store,
    pub user_agent: Option<&'static str>,
}

/// What the web view says about its page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Progress {
    url: String,
    is_loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
}

#[derive(Debug)]
enum Signal {
    Progress(Progress),
    /// Another document is here.
    Arrived(String),
    Title(String),
    Failed(Failure),
    /// The process behind the page is gone.
    Crashed,
    Playing(bool),
    /// A link that wants a window of its own.
    NewWindow(String),
    /// A link to where this page may not go.
    Leaves(String),
    Key(HostKey),
    Modifiers(Modifiers),
    /// The page took the keyboard, where GPUI does not notice by itself.
    #[cfg_attr(not(windows), allow(dead_code))]
    Focused,
    Message(String),
}

type Signals = UnboundedSender<Signal>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub url: String,
    pub reason: String,
}

pub enum PageEvent {
    /// Something the page's getters tell is another.
    Changed,
    /// The page has another address.
    Arrived(SharedString),
    NewWindow(SharedString),
    /// See [`Site::Only`].
    Leaves(SharedString),
    /// The page took the keyboard.
    Focused,
    /// Whether the focus is in the page now.
    HasFocus(bool),
    /// From one of the app's own pages.
    Message(Value),
}

/// Which match of how many, from 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Found(pub u32, pub u32);

pub struct Page {
    host: Entity<Host>,
    chords: Rc<Chords>,
    progress: Progress,
    /// What was to be loaded last from here.
    asked: String,
    /// The last address that [`PageEvent::Arrived`] told.
    arrived: String,
    title: SharedString,
    failure: Option<Failure>,
    is_playing: bool,
    is_muted: bool,
    is_own: bool,
    /// Messages for one of the app's own pages that does not listen yet.
    waiting: Option<Vec<Value>>,
    /// What the view is watched with, once it is there.
    watch: Option<Watch>,
    signals: Signals,
    downloads: Downloads,
    _received: Task<()>,
    _subscriptions: Vec<Subscription>,
}

struct Watch {
    _hooks: native::Hooks,
    _first_clicks: Option<FirstClicks>,
    _focus: [Option<Subscription>; 3],
}

impl EventEmitter<PageEvent> for Page {}

/// In a page of the app's own, the click that activates the window does what it
/// does everywhere in it: nothing, except on a button, a link or a field. Pages
/// from the network get it as with Wave. Only macOS gives such a click to a
/// view at all without a difference.
const FIRST_CLICK_SCRIPT: &str = "(() => { \
     let until = 0, ignored = false; \
     window.expectFirstClick = () => { until = performance.now() + 200; }; \
     const guard = (event) => { \
         if (event.type === 'pointerdown') { \
             const acts = event.target.closest?.('button, input, textarea, select, a[href]'); \
             ignored = performance.now() < until && !acts; \
             until = 0; \
         } \
         if (!ignored) return; \
         event.preventDefault(); \
         event.stopImmediatePropagation(); \
     }; \
     for (const name of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) \
         window.addEventListener(name, guard, true); })();";

/// Lets a view of the app's own page ignore such clicks; add
/// [`FirstClicks::script`] to it. For as long as it is kept.
pub struct FirstClicks {
    #[cfg(target_os = "macos")]
    _watch: Option<native::ClickWatch>,
}

impl FirstClicks {
    pub fn script(builder: WebViewBuilder<'_>) -> WebViewBuilder<'_> {
        if cfg!(target_os = "macos") { builder.with_initialization_script(FIRST_CLICK_SCRIPT) } else { builder }
    }

    #[cfg_attr(not(target_os = "macos"), expect(unused_variables))]
    pub fn watch(view: &wry::WebView) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            _watch: native::ClickWatch::start(view),
        }
    }
}

impl Focusable for Page {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.host.focus_handle(cx)
    }
}

impl Page {
    pub fn open(options: PageOptions, window: &mut Window, cx: &mut App) -> anyhow::Result<Entity<Self>> {
        let PageOptions { url, site, store, user_agent } = options;
        // The web view of macOS panics on an address it cannot read.
        let url = Url::parse(&url).map_or_else(|_| BLANK.to_string(), Into::into);
        let is_own = matches!(site, Site::Own(..));
        let (signals, received) = unbounded();
        let downloads = Downloads::of(cx);
        let host = Host::open(store, window, cx, {
            let (url, signals, downloads) = (url.clone(), signals.clone(), downloads.clone());
            move |builder| {
                let builder = builder
                    .with_url(&url)
                    .with_focused(false)
                    .with_accept_first_mouse(true)
                    .with_back_forward_navigation_gestures(!is_own)
                    .with_clipboard(true)
                    .with_devtools(true);
                let builder = match user_agent {
                    Some(user_agent) => builder.with_user_agent(user_agent),
                    None => builder,
                };
                let builder = if is_own { FirstClicks::script(builder) } else { builder };
                restrict(downloads.attach(listen(builder, &signals)), site, &signals)
            }
        })?;
        Ok(cx.new(|cx| {
            let mut page = Self::new(host, &url, is_own, (signals, received), downloads, window, cx);
            page.watch(window, cx);
            page
        }))
    }

    fn new(
        host: Entity<Host>,
        url: &str,
        is_own: bool,
        (signals, mut received): (Signals, UnboundedReceiver<Signal>),
        downloads: Downloads,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let receiving = cx.spawn_in(window, async move |this, cx| {
            while let Some(signal) = received.next().await {
                if this.update_in(cx, |this, window, cx| this.on_signal(signal, window, cx)).is_err() {
                    return;
                }
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(&host, window, |this, _, event, window, cx| {
                match event {
                    HostEvent::Here => this.watch(window, cx),
                    HostEvent::Failed(reason) => this.lack(reason),
                }
                cx.emit(PageEvent::Changed);
                cx.notify();
            }),
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
                // Shortcuts may be others, after everybody heard of it.
                if matches!(event, AppEvent::Config) && this.focus_handle(cx).contains_focused(window, cx) {
                    cx.defer_in(window, |this, window, cx| this.chords.update(window, cx));
                }
            }),
            cx.observe_global::<Colors>(|this, cx| {
                if this.is_own && this.waiting.is_none() {
                    this.send(theme(cx), cx);
                }
            }),
        ];
        Self {
            host,
            chords: Rc::default(),
            progress: Progress { is_loading: true, ..Progress::default() },
            asked: url.into(),
            arrived: String::new(),
            title: SharedString::default(),
            failure: None,
            is_playing: false,
            is_muted: false,
            is_own,
            waiting: is_own.then(Vec::new),
            watch: None,
            signals,
            downloads,
            _received: receiving,
            _subscriptions: subscriptions,
        }
    }

    /// Listens to the view, if it is there.
    fn watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.host.read(cx).view().cloned() else { return };
        let focus = view.focus_handle(cx);
        // A click moves GPUI's focus here, and so do the app's shortcuts; the
        // keyboard follows only the click by itself.
        let focus_in = cx.on_focus_in(&focus, window, |this, window, cx| {
            this.chords.update(window, cx);
            this.host.read(cx).with(cx, |view| {
                if let Err(error) = view.focus() {
                    tracing::warn!(%error, "the page did not take the keyboard");
                }
            });
            cx.emit(PageEvent::HasFocus(true));
        });
        let place = self.host.read(cx).place().cloned();
        let from_place =
            place.map(|place| cx.on_focus(&place, window, |this, window, cx| window.focus(&this.focus_handle(cx), cx)));
        let focus_out = cx.on_focus_out(&focus, window, |this, _, _, cx| {
            this.host.read(cx).with(cx, |view| native::release_keyboard(view.raw()));
            cx.emit(PageEvent::HasFocus(false));
        });
        let view = view.read(cx);
        // Until the first frame places and shows it. In a window that nobody
        // sees, WebKit keeps the size it has now, and pages ask for it.
        report(view.raw().set_visible(false));
        report(view.set_bounds(everything(window)));
        self.watch = Some(Watch {
            _hooks: native::Hooks::attach(view.raw(), &self.signals, &self.chords, self.downloads.clone()),
            _first_clicks: self.is_own.then(|| FirstClicks::watch(view.raw())),
            _focus: [Some(focus_in), Some(focus_out), from_place],
        });
    }

    /// There is no view, and there will be none.
    fn lack(&mut self, reason: &SharedString) {
        self.progress.is_loading = false;
        self.failure = Some(Failure { url: self.asked.clone(), reason: reason.to_string() });
    }

    fn with(&self, cx: &App, act: impl FnOnce(&WebView) + 'static) {
        self.host.read(cx).with(cx, act);
    }

    fn on_signal(&mut self, signal: Signal, window: &mut Window, cx: &mut Context<Self>) {
        match signal {
            Signal::Progress(progress) => {
                if progress == self.progress {
                    return;
                }
                if progress.is_loading && !self.progress.is_loading {
                    self.failure = None;
                }
                self.progress = progress;
                // Pages also change their address without loading another.
                if !self.progress.is_loading && self.failure.is_none() {
                    self.arrive(self.progress.url.clone(), cx);
                }
            }
            Signal::Arrived(url) => {
                self.failure = None;
                self.arrive(url, cx);
            }
            Signal::Title(title) => self.title = title.into(),
            Signal::Failed(mut failure) => {
                tracing::debug!(reason = failure.reason, "a page did not load");
                if failure.url.is_empty() {
                    // Not every failure says of what.
                    failure.url.clone_from(&self.asked);
                }
                self.failure = Some(failure);
            }
            Signal::Crashed => {
                let url = self.url().to_string();
                self.failure = Some(Failure { url, reason: "the page crashed".into() });
            }
            Signal::Playing(is_playing) => self.is_playing = is_playing,
            Signal::NewWindow(url) => return cx.emit(PageEvent::NewWindow(url.into())),
            Signal::Leaves(url) => return self.leave(url, window, cx),
            Signal::Key(keystroke) => {
                keys::dispatch(keystroke, window, cx);
                return;
            }
            Signal::Modifiers(modifiers) => {
                let event = ModifiersChangedEvent { modifiers, capslock: window.capslock() };
                window.dispatch_event(PlatformInput::ModifiersChanged(event), cx);
                return;
            }
            #[cfg(target_os = "windows")]
            Signal::Focused
                if self.host.read(cx).view().is_some_and(|view| !native::may_have_keyboard(view.read(cx).raw())) =>
            {
                tracing::debug!("a page had the keyboard only for a moment");
                return;
            }
            Signal::Focused => return cx.emit(PageEvent::Focused),
            Signal::Message(text) => return self.on_message(&text, cx),
        }
        cx.emit(PageEvent::Changed);
        cx.notify();
    }

    fn arrive(&mut self, url: String, cx: &mut Context<Self>) {
        if !url.is_empty() && url != self.arrived {
            self.arrived.clone_from(&url);
            cx.emit(PageEvent::Arrived(url.into()));
        }
    }

    /// Web addresses are for the pane to open; for others there may be an
    /// application, which no page starts without being allowed to.
    fn leave(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if is_web(&url) {
            return cx.emit(PageEvent::Leaves(url.into()));
        }
        let scheme = url.split(':').next().unwrap_or_default();
        let question = format!("Open this “{scheme}” link in another application?");
        let detail: String = url.chars().take(300).collect();
        let answer = window.prompt(PromptLevel::Info, &question, Some(&detail), &["Open", "Cancel"], cx);
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| cx.open_url(&url));
            }
        })
        .detach();
    }

    fn on_message(&mut self, text: &str, cx: &mut Context<Self>) {
        match serde_json::from_str::<Value>(text) {
            Ok(message) => {
                if message["type"] == "ready" {
                    // Also when it was loaded again.
                    self.waiting.get_or_insert_default().insert(0, theme(cx));
                    for message in self.waiting.take().unwrap_or_default() {
                        self.send(message, cx);
                    }
                }
                cx.emit(PageEvent::Message(message));
            }
            Err(error) => tracing::warn!(%error, "unreadable message from the app's own page"),
        }
    }

    /// To one of the app's own pages, as soon as it listens.
    pub fn send(&mut self, message: Value, cx: &App) {
        debug_assert!(self.is_own);
        match &mut self.waiting {
            Some(waiting) => waiting.push(message),
            None => self.run(&format!("fromApp({message})"), cx),
        }
    }

    pub fn url(&self) -> &str {
        match &self.failure {
            Some(failure) => &failure.url,
            None => &self.progress.url,
        }
    }

    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    pub fn is_loading(&self) -> bool {
        self.progress.is_loading
    }

    pub fn can_go_back(&self) -> bool {
        self.progress.can_go_back
    }

    pub fn can_go_forward(&self) -> bool {
        self.progress.can_go_forward
    }

    /// Whether there is something to mute.
    pub fn is_audible(&self) -> bool {
        self.is_playing || self.is_muted
    }

    pub fn is_heard(&self) -> bool {
        self.is_playing && !self.is_muted
    }

    pub fn is_muted(&self) -> bool {
        self.is_muted
    }

    pub fn set_muted(&mut self, is_muted: bool, cx: &mut Context<Self>) {
        self.with(cx, move |view| native::set_muted(view.raw(), is_muted));
        self.is_muted = is_muted;
        cx.emit(PageEvent::Changed);
    }

    pub fn load(&mut self, url: &str, cx: &mut Context<Self>) {
        match Url::parse(url) {
            Ok(url) => {
                self.failure = None;
                self.asked = url.into();
                match self.host.read(cx).problem().cloned() {
                    Some(reason) => self.lack(&reason),
                    None => {
                        let url = self.asked.clone();
                        self.with(cx, move |view| report(view.raw().load_url(&url)));
                    }
                }
            }
            Err(error) => self.failure = Some(Failure { url: url.into(), reason: error.to_string() }),
        }
        cx.emit(PageEvent::Changed);
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match self.failure.take() {
            // The web view would load the page before it again.
            Some(failure) => self.load(&failure.url, cx),
            None => self.with(cx, |view| report(view.raw().reload())),
        }
    }

    pub fn stop(&self, cx: &App) {
        self.with(cx, |view| native::stop(view.raw()));
    }

    pub fn back(&self, cx: &App) {
        self.with(cx, |view| report(view.raw().go_back()));
    }

    pub fn forward(&self, cx: &App) {
        self.with(cx, |view| report(view.raw().go_forward()));
    }

    pub fn set_zoom(&self, factor: f64, cx: &App) {
        self.with(cx, move |view| report(view.set_zoom(factor)));
    }

    pub fn is_inspected(&self, cx: &App) -> bool {
        self.host.read(cx).view().is_some_and(|view| view.read(cx).raw().is_devtools_open())
    }

    pub fn toggle_inspector(&self, cx: &App) {
        self.with(cx, |view| {
            let view = view.raw();
            if view.is_devtools_open() { view.close_devtools() } else { view.open_devtools() }
        });
    }

    /// Cookies and everything else of all pages with the same [`Store`].
    pub fn clear_store(&self, cx: &App) {
        self.with(cx, |view| report(view.raw().clear_all_browsing_data()));
    }

    /// For what the frame does not draw it is hidden without this.
    pub fn set_visible(&self, visible: bool, cx: &App) {
        self.with(cx, move |view| report(view.set_visible(visible)));
    }

    /// While something of the app's is open over the page, Escape closes it.
    pub fn take_escape(&self, take: bool) {
        self.chords.take_escape(take);
    }

    /// Searches in the page and marks the matches; `step` goes from the
    /// current one to another. An empty text ends it.
    pub fn find(&self, text: &str, step: i32, cx: &App) -> impl Future<Output = Found> + use<> {
        let found = self.ask(&format!("({})({}, {step})", include_str!("webhost/find.js"), json!(text)), cx);
        async move { found.await.and_then(|found| serde_json::from_str(&found).ok()).unwrap_or_default() }
    }

    /// The HTML of the elements that match a CSS selector.
    pub fn select(
        &self,
        data: &CommandWebSelectorData,
        cx: &App,
    ) -> impl Future<Output = Result<Value, String>> + use<> {
        #[derive(Deserialize)]
        struct Selected {
            #[serde(default)]
            value: Vec<String>,
            error: Option<String>,
        }
        let (all, inner) = data.opts.as_ref().map(|opts| (opts.all, opts.inner)).unwrap_or_default();
        let selected = self.ask(
            &format!(
                "(() => {{ try {{ const found = [...document.querySelectorAll({})]; \
                 return {{ value: found.slice(0, {}).map((element) => element.{}) }}; }} \
                 catch (error) {{ return {{ error: `${{error.message}}` }}; }} }})()",
                json!(data.selector),
                if all { "undefined" } else { "1" },
                if inner { "innerHTML" } else { "outerHTML" },
            ),
            cx,
        );
        async move {
            let selected = selected.await.ok_or("the page is gone")?;
            let selected: Selected = serde_json::from_str(&selected).map_err(|error| error.to_string())?;
            selected.error.map_or(Ok(json!(selected.value)), Err)
        }
    }

    fn run(&self, script: &str, cx: &App) {
        let script = script.to_string();
        self.with(cx, move |view| report(view.raw().evaluate_script(&script)));
    }

    /// The value of a script as JSON; none when the page went away meanwhile.
    fn ask(&self, script: &str, cx: &App) -> impl Future<Output = Option<String>> + use<> {
        let (sender, answer) = oneshot::channel();
        let sender = std::sync::Mutex::new(Some(sender));
        let script = script.to_string();
        self.with(cx, move |view| {
            report(view.raw().evaluate_script_with_callback(&script, move |value| {
                if let Some(sender) = sender.lock().ok().and_then(|mut sender| sender.take()) {
                    let _ = sender.send(value);
                }
            }));
        });
        async move { answer.await.ok() }
    }
}

/// For the app's own pages, which name the colours in their CSS like this.
fn theme(cx: &App) -> Value {
    let colors = Colors::get(cx);
    let css = |color: Hsla| format!("#{:08x}", u32::from(color.to_rgb()));
    json!({
        "type": "theme",
        "dark": colors.background.l < 0.5,
        "colors": {
            "background": css(colors.background),
            "panel": css(colors.panel),
            "text": css(colors.text),
            "secondary-text": css(colors.secondary_text),
            "grey-text": css(colors.grey_text),
            "accent": css(colors.accent),
            "link": css(colors.link),
            "error": css(colors.error),
            "warning": css(colors.warning),
            "success": css(colors.success),
            "border": css(colors.border),
            "hover": css(colors.hover),
            "highlight": css(colors.highlight),
            "modal": css(colors.modal),
        },
    })
}

/// Hides the native view when GPUI stops drawing the page: it would stay on
/// top of what is there instead, be it another tab or a magnified pane.
struct Shown(WebViewHandle);

impl Drop for Shown {
    fn drop(&mut self) {
        report(self.0.raw().set_visible(false));
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = div().size_full();
        if window.has_active_dialog(cx) || window.has_active_sheet(cx) {
            // It would lie over them.
            return page.into_any_element();
        }
        if let Some(Failure { url, reason }) = &self.failure {
            return page
                .id("page-error")
                .test_support()
                .role(Role::Alert)
                .aria_label(reason.clone())
                .track_focus(&self.focus_handle(cx))
                .flex()
                .items_center()
                .justify_center()
                .p_8()
                .text_center()
                .text_color(Colors::get(cx).error)
                .child(div().w_full().child(format!("Failed to load {url}: {reason}")))
                .into_any_element();
        }
        let Some(view) = self.host.read(cx).view().cloned() else {
            return page.id("page").track_focus(&self.focus_handle(cx)).into_any_element();
        };
        let handle = view.read(cx).handle();
        page.id("page")
            .when_some(self.host.read(cx).place(), |page, place| page.track_focus(place))
            .child(view)
            .child(
                canvas(
                    move |_, window, cx| {
                        window.use_keyed_state("shown", cx, |_, _| Shown(handle));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_0(),
            )
            .into_any_element()
    }
}

fn listen<'a>(builder: WebViewBuilder<'a>, signals: &Signals) -> WebViewBuilder<'a> {
    let send = |signals: &Signals| {
        let signals = signals.clone();
        move |signal| drop(signals.unbounded_send(signal))
    };
    let (on_load, on_title, on_window) = (send(signals), send(signals), send(signals));
    builder
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Started) {
                on_load(Signal::Arrived(url));
            }
        })
        .with_document_title_changed_handler(move |title| on_title(Signal::Title(title)))
        .with_new_window_req_handler(move |url, _| {
            if !url.is_empty() && url != BLANK {
                on_window(Signal::NewWindow(url));
            }
            NewWindowResponse::Deny
        })
        // macOS and Windows ask the person, for each site. WebKitGTK only
        // refuses, so there it is as in Wave, where every page may.
        .with_permission_handler(|_| {
            if cfg!(target_os = "linux") { PermissionResponse::Allow } else { PermissionResponse::Default }
        })
}

fn restrict<'a>(builder: WebViewBuilder<'a>, site: Site, signals: &Signals) -> WebViewBuilder<'a> {
    let allowed: Box<dyn Fn(&str) -> bool> = match &site {
        Site::Any => Box::new(is_page),
        Site::Only(home) => {
            let origin = home.origin();
            Box::new(move |url| Url::parse(url).is_ok_and(|url| url.origin() == origin) || url == BLANK)
        }
        Site::Own(..) => Box::new(pages::is_own),
    };
    let builder = native::with_navigation(builder, signals.clone(), allowed);
    let Site::Own(page, resources) = site else { return builder };
    let signals = signals.clone();
    pages::serve(builder, page, resources).with_ipc_handler(move |request| {
        // A page of somebody else may be embedded in it, as in Excalidraw.
        if pages::is_own(&request.uri().to_string()) {
            let _ = signals.unbounded_send(Signal::Message(request.into_body()));
        }
    })
}

fn everything(window: &Window) -> Rect {
    let Size { width, height } = window.viewport_size().map(f64::from);
    Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(width, height).into() }
}

/// Whether a click on a link asks for a window of its own, as in Chromium.
/// WebView2 is one and knows it by itself; WebKit leaves it to the browser.
#[cfg(any(not(target_os = "windows"), test))]
fn wants_window(is_middle: bool, held: Modifiers) -> bool {
    is_middle || held.shift || if cfg!(target_os = "macos") { held.platform } else { held.control }
}

/// What a web view can show by itself.
fn is_page(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default().to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "file" | "about" | "data" | "blob" | "javascript" | "view-source")
}

pub fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn report<E: std::fmt::Display>(result: Result<(), E>) {
    if let Err(error) = result {
        tracing::warn!(%error, "the web view refused");
    }
}

/// Opens a link as Wave does: in a new browser pane when that is asked for,
/// here or in the settings, or else in the system's browser.
pub fn follow_link(url: &str, is_inside: bool, cx: &App) -> Option<PaneEvent> {
    if is_inside || AppState::config(cx).settings.web_openlinksinternally {
        return Some(PaneEvent::Open(browser(url), Placement::Auto));
    }
    cx.open_url(url);
    None
}

/// The block of a browser pane.
pub fn browser(url: &str) -> Meta {
    [("view", "web"), ("url", url)].map(|(key, value)| (key.to_string(), value.into())).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;

    use super::{Store, is_page, wants_window};

    #[test]
    fn a_click_with_the_main_key_or_the_middle_button_wants_a_window() {
        let main = if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::control() };
        let other = if cfg!(target_os = "macos") { Modifiers::control() } else { Modifiers::command() };
        assert!(wants_window(true, Modifiers::none()) && wants_window(false, main));
        assert!(wants_window(false, Modifiers::shift()));
        assert!(!wants_window(false, Modifiers::none()) && !wants_window(false, other));
    }

    #[test]
    fn stores_are_named_as_in_electron() {
        assert_eq!(Store::named(""), Store::Default);
        assert_eq!(Store::named("persist:work"), Store::Kept("work".into()));
        assert_eq!(Store::named("work"), Store::Memory("work".into()));
    }

    #[test]
    fn other_applications_links_are_no_pages() {
        for url in ["https://a.b", "http://a", "file:///a", "about:blank", "blob:x", "data:,x"] {
            assert!(is_page(url), "{url}");
        }
        for url in ["mailto:a@b.c", "slack://open", "wave-page://localhost/vdom.html", ""] {
            assert!(!is_page(url), "{url}");
        }
    }
}
