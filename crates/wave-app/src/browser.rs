//! A browser pane: an address bar above the system's web view.

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_webview::WebView;
use wry::{PageLoadEvent, WebViewBuilder};

pub enum BrowserEvent {
    /// To another address.
    Moved(String),
    TitleChanged,
    /// The page took the keyboard, which GPUI cannot see for itself.
    Focused,
}

enum PageEvent {
    Url(String),
    Title(String),
    Focused,
}

pub const BLANK_PAGE: &str = "about:blank";

/// Tells us when the page is clicked or focused.
const FOCUS_SCRIPT: &str = "for (const name of ['focus', 'pointerdown']) \
     window.addEventListener(name, () => window.ipc.postMessage('focused'), true);";

pub struct BrowserView {
    page: Entity<WebView>,
    address: Entity<InputState>,
    title: SharedString,
    _events: Task<()>,
    _address: Subscription,
}

impl EventEmitter<BrowserEvent> for BrowserView {}

impl Focusable for BrowserView {
    /// The address bar: the page itself takes the keyboard when clicked.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.address.focus_handle(cx)
    }
}

impl BrowserView {
    pub fn open(url: &str, window: &mut Window, cx: &mut App) -> anyhow::Result<Entity<Self>> {
        let (sender, events) = unbounded();
        let (on_load, on_title, on_focus) = (sender.clone(), sender.clone(), sender);
        let builder = WebViewBuilder::new()
            .with_url(url)
            .with_focused(false)
            .with_accept_first_mouse(true)
            .with_back_forward_navigation_gestures(true)
            .with_initialization_script(FOCUS_SCRIPT)
            .with_on_page_load_handler(move |event, url| {
                if matches!(event, PageLoadEvent::Started) {
                    let _ = on_load.unbounded_send(PageEvent::Url(url));
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = on_title.unbounded_send(PageEvent::Title(title));
            })
            // Any page can send any message; this one can only move the focus.
            .with_ipc_handler(move |request| {
                if request.body() == "focused" {
                    let _ = on_focus.unbounded_send(PageEvent::Focused);
                }
            });
        let page = WebView::build(builder, window, cx)?;
        Ok(cx.new(|cx| Self::new(page, url, events, window, cx)))
    }

    fn new(
        page: WebView,
        url: &str,
        mut events: UnboundedReceiver<PageEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let page = cx.new(|_| page);
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder("Address or search").default_value(shown(url)));
        let on_address = cx.subscribe_in(&address, window, |this, address, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let url = to_url(&address.read(cx).value());
                this.page.update(cx, |page, _| page.load_url(&url));
            }
        });
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update_in(cx, |this, window, cx| this.on_page_event(event, window, cx)).is_err() {
                    return;
                }
            }
        });
        Self { page, address, title: "Browser".into(), _events: events, _address: on_address }
    }

    pub fn title(&self) -> SharedString {
        self.title.clone()
    }

    /// Give the keyboard back to the window, so that other panes hear it.
    pub fn release_keyboard(&self, cx: &App) {
        if let Err(error) = self.page.read(cx).raw().focus_parent() {
            tracing::warn!(%error, "the web view kept the keyboard");
        }
    }

    fn on_page_event(&mut self, event: PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PageEvent::Url(url) => {
                self.address.update(cx, |address, cx| address.set_value(shown(&url), window, cx));
                cx.emit(BrowserEvent::Moved(url));
            }
            PageEvent::Title(title) => {
                self.title = if title.is_empty() { "Browser".into() } else { title.into() };
                cx.emit(BrowserEvent::TitleChanged);
            }
            PageEvent::Focused => cx.emit(BrowserEvent::Focused),
        }
    }
}

impl Render for BrowserView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, label: &'static str| Button::new(id).ghost().small().label(label);
        let page = &self.page;
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context("Browser")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .child(button("back", "‹").on_click(cx.listener(|this, _, _, cx| {
                        this.page.update(cx, |page, _| log_error(page.back()));
                    })))
                    .child(button("forward", "›").on_click(cx.listener(|this, _, _, cx| {
                        this.page.update(cx, |page, _| log_error(page.forward()));
                    })))
                    .child(button("reload", "↻").on_click(cx.listener(|this, _, _, cx| {
                        log_error(this.page.read(cx).raw().reload());
                    })))
                    .child(div().flex_1().child(Input::new(&self.address).small())),
            )
            .child(div().flex_1().min_h_0().child(page.clone()))
    }
}

fn log_error<E: std::fmt::Display>(result: Result<(), E>) {
    if let Err(error) = result {
        tracing::warn!(%error, "the web view refused");
    }
}

/// The address bar's text for a page; the blank page has none.
fn shown(url: &str) -> String {
    if url == BLANK_PAGE { String::new() } else { url.to_owned() }
}

/// What to load for what was typed: an address as it is, a host with a
/// scheme, anything else as a search.
fn to_url(typed: &str) -> String {
    let typed = typed.trim();
    if typed.contains("://") || typed.starts_with("about:") {
        return typed.to_owned();
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host.split(':').next().unwrap_or_default();
    let is_local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    if is_local {
        return format!("http://{typed}");
    }
    if name.contains('.') && !typed.contains(char::is_whitespace) {
        return format!("https://{typed}");
    }
    let query: String = typed
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("https://duckduckgo.com/?q={query}")
}

#[cfg(test)]
mod tests {
    use super::to_url;

    #[test]
    fn typed_addresses_become_urls() {
        for (typed, url) in [
            ("https://example.com/a?b", "https://example.com/a?b"),
            (" example.com/path ", "https://example.com/path"),
            ("localhost:8080/x", "http://localhost:8080/x"),
            ("127.0.0.1:3000", "http://127.0.0.1:3000"),
            ("rust gpui", "https://duckduckgo.com/?q=rust%20gpui"),
            ("žluť", "https://duckduckgo.com/?q=%C5%BElu%C5%A5"),
            ("about:blank", "about:blank"),
        ] {
            assert_eq!(to_url(typed), url, "{typed}");
        }
    }
}
