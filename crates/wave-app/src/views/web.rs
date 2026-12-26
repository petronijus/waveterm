//! The browser: a page with its controls in the pane's header. Other panes
//! that show one page of a server use it as well, see [`Flavor`].

mod address;
mod bookmarks;
mod echoes;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::Deserialize as _;
use serde_json::Value;
use url::Url;
use wave_backend::rpc::CommandWebSelectorData;
use wave_backend::{Meta, Request};

use self::address::to_url;
use self::bookmarks::{Bookmarks, BookmarksEvent};
use self::echoes::Echoes;
use crate::backend;
use crate::icons::icon;
use crate::menu::Menu;
use crate::pane::{Pane, PaneCommand, PaneContext, PaneEvent, PaneView, Placement};
use crate::state::{AppEvent, AppState, ObjectUpdate};
use crate::theme::Colors;
use crate::webhost::{self, BLANK, Found, Page, PageEvent, PageOptions, Site, Store};

gpui_kit::actions!([FocusAddress, Reload, Back, Forward, ToggleBookmarks]);

const CONTEXT: &str = "Browser";
const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 \
     (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
const ANDROID: &str = "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/120.0.6099.43 Mobile Safari/537.36";
const ZOOMS: &[u32] = &[25, 50, 70, 80, 90, 100, 110, 120, 130, 150, 175, 200];

pub fn init(cx: &mut App) {
    let main = |mac, other| if cfg!(target_os = "macos") { mac } else { other };
    cx.bind_keys([
        KeyBinding::new(main("cmd-l", "alt-l"), FocusAddress, Some(CONTEXT)),
        KeyBinding::new(main("cmd-r", "alt-r"), Reload, Some(CONTEXT)),
        KeyBinding::new(main("cmd-left", "alt-left"), Back, Some(CONTEXT)),
        KeyBinding::new(main("cmd-right", "alt-right"), Forward, Some(CONTEXT)),
        KeyBinding::new(main("cmd-o", "alt-o"), ToggleBookmarks, Some(CONTEXT)),
    ]);
}

/// Whose page it is.
#[derive(Clone)]
pub enum Flavor {
    /// The person's own browser.
    Web,
    /// The documentation at this address.
    Help(&'static str),
    /// A program on this machine that is shown as a pane of its own.
    Program { home: Url, store: Store },
}

struct Finder {
    input: Entity<InputState>,
    found: Found,
    _asking: Task<()>,
    _typing: Subscription,
}

pub struct Browser {
    context: PaneContext,
    flavor: Flavor,
    page: Entity<Page>,
    address: Entity<InputState>,
    /// It has no page yet, so the keyboard belongs to the address.
    is_new: bool,
    /// What the page was made with; another one needs another page.
    identity: (Store, Option<&'static str>),
    echoes: Echoes,
    finder: Option<Finder>,
    bookmarks: Option<(Entity<Bookmarks>, Subscription)>,
    _page: Subscription,
    _others: Vec<Subscription>,
}

impl EventEmitter<PaneEvent> for Browser {}

impl Focusable for Browser {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if let Some(finder) = &self.finder {
            return finder.input.focus_handle(cx);
        }
        if let Some((bookmarks, _)) = &self.bookmarks {
            return bookmarks.focus_handle(cx);
        }
        if self.is_new && self.has_navigation(cx) { self.address.focus_handle(cx) } else { self.page.focus_handle(cx) }
    }
}

pub fn open(context: PaneContext, window: &mut Window, cx: &mut App) -> anyhow::Result<Box<dyn Pane>> {
    Ok(Box::new(Browser::open(context, Flavor::Web, window, cx)?))
}

impl Browser {
    pub fn open(
        context: PaneContext,
        flavor: Flavor,
        window: &mut Window,
        cx: &mut App,
    ) -> anyhow::Result<Entity<Self>> {
        let identity = identity(&context, &flavor, cx);
        let asked = asked(&context, &flavor, cx);
        let url = to_url(&asked, &AppState::config(cx).settings.web_defaultsearch);
        let page = Page::open(options(&url, &flavor, &identity), window, cx)?;
        Ok(cx.new(|cx| Self::new(context, flavor, page, identity, asked, window, cx)))
    }

    fn new(
        context: PaneContext,
        flavor: Flavor,
        page: Entity<Page>,
        identity: (Store, Option<&'static str>),
        asked: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let address = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search or enter an address").default_value(shown(&asked))
        });
        let others = vec![
            cx.subscribe_in(&address, window, Self::on_address),
            cx.observe_in(&context.meta, window, |this, _, window, cx| this.on_meta(window, cx)),
            cx.subscribe_in(&AppState::entity(cx), window, |this, _, event, window, cx| {
                if let AppEvent::Object(update) = event {
                    this.on_stored(update, window, cx);
                }
            }),
        ];
        let on_page = cx.subscribe_in(&page, window, Self::on_page);
        let stored = context.meta.read(cx).text("url");
        let (is_new, echoes) = (stored.is_empty(), Echoes::new(stored));
        let mut this = Self {
            context,
            flavor,
            page,
            address,
            is_new,
            identity,
            echoes,
            finder: None,
            bookmarks: None,
            _page: on_page,
            _others: others,
        };
        this.prepare(cx);
        this
    }

    /// A page that was just made.
    fn prepare(&mut self, cx: &mut Context<Self>) {
        self.page.read(cx).set_zoom(self.zoom(cx), cx);
    }

    /// The same address with nothing of the page before it.
    fn renew(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let had_keyboard = self.page.focus_handle(cx).contains_focused(window, cx);
        self.identity = identity(&self.context, &self.flavor, cx);
        match Page::open(options(url, &self.flavor, &self.identity), window, cx) {
            Ok(page) => {
                self.close_finder(window, cx);
                self._page = cx.subscribe_in(&page, window, Self::on_page);
                self.page = page;
                self.prepare(cx);
                if had_keyboard {
                    self.focus_page(window, cx);
                }
            }
            Err(error) => tracing::warn!(%error, "no other page"),
        }
        self.changed(cx);
    }

    fn changed(&self, cx: &mut Context<Self>) {
        cx.emit(PaneEvent::Changed);
        cx.notify();
    }

    fn on_page(&mut self, page: &Entity<Page>, event: &PageEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            PageEvent::Changed => {
                self.show_address(window, cx);
                self.changed(cx);
            }
            PageEvent::Arrived(url) => {
                self.close_finder(window, cx);
                let stored = self.context.meta.read(cx).text("url").to_string();
                let is_blank = url == BLANK && stored.is_empty();
                if !is_blank && stored != *url && !matches!(self.flavor, Flavor::Program { .. }) {
                    self.echoes.tell(url);
                    self.set_meta("url", url.to_string().into(), cx);
                }
            }
            PageEvent::NewWindow(url) => cx.emit(PaneEvent::Open(webhost::browser(url), Placement::Auto)),
            PageEvent::Leaves(url) => cx.open_url(url),
            PageEvent::Focused => {
                let focus = page.focus_handle(cx);
                if !focus.contains_focused(window, cx) {
                    cx.emit(PaneEvent::Focused);
                    // After the tab took the focus from everything else.
                    cx.defer_in(window, move |_, window, cx| window.focus(&focus, cx));
                }
            }
            PageEvent::HasFocus(_) | PageEvent::Message(_) => {}
        }
    }

    fn on_address(&mut self, _: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::PressEnter { .. } => {
                let typed = self.address.read(cx).value();
                if !typed.trim().is_empty() {
                    self.go(&typed, window, cx);
                    self.focus_page(window, cx);
                }
            }
            InputEvent::Focus => {
                // Later, as a click that focuses it also sets the cursor.
                cx.defer_in(window, |this, window, cx| {
                    this.address.update(cx, |address, cx| address.select_all(window, cx));
                });
            }
            InputEvent::Blur => self.is_new = false,
            InputEvent::Change => {}
        }
    }

    /// `wsh`, another view or this one changed how the page is shown.
    fn on_meta(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if identity(&self.context, &self.flavor, cx) != self.identity {
            let url = self.page.read(cx).url().to_string();
            return self.renew(&url, window, cx);
        }
        self.page.read(cx).set_zoom(self.zoom(cx), cx);
        self.changed(cx);
    }

    /// The store has another address, or none, for this pane.
    fn on_stored(&mut self, update: &ObjectUpdate, window: &mut Window, cx: &mut Context<Self>) {
        let is_ours = update.otype == "block" && self.context.block.get().is_some_and(|name| name == *update.oid);
        if !is_ours || update.value.is_null() || matches!(self.flavor, Flavor::Program { .. }) {
            return;
        }
        let url = update.value["meta"]["url"].as_str().unwrap_or_default();
        if self.echoes.is_news(url) {
            let url = if url.is_empty() { home(&self.context, &self.flavor, cx) } else { url.to_string() };
            self.go(if url.is_empty() { BLANK } else { &url }, window, cx);
        }
    }

    fn go(&mut self, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.is_new = false;
        let url = to_url(typed, &AppState::config(cx).settings.web_defaultsearch);
        self.address.update(cx, |address, cx| address.set_value(shown(&url), window, cx));
        self.page.update(cx, |page, cx| {
            if page.url() != url || page.failure().is_some() {
                page.load(&url, cx);
            }
        });
    }

    /// Not while somebody types there.
    fn show_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        let url = shown(self.page.read(cx).url());
        self.address.update(cx, |address, cx| {
            if !address.focus_handle(cx).is_focused(window) && address.value() != url && !url.is_empty() {
                address.set_value(url, window, cx);
            }
        });
    }

    fn focus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_new = false;
        window.focus(&self.page.focus_handle(cx), cx);
    }

    fn set_meta(&self, key: &str, value: Value, cx: &mut Context<Self>) {
        self.context.meta.update(cx, |meta, cx| meta.set(Meta::from_iter([(key.to_string(), value)]), cx));
    }

    fn zoom(&self, cx: &App) -> f64 {
        self.context.meta.read(cx).get("web:zoom").map_or(1.0, |zoom: f64| zoom.clamp(0.1, 5.0))
    }

    fn has_navigation(&self, cx: &App) -> bool {
        match self.flavor {
            Flavor::Web => !self.context.meta.read(cx).get("web:hidenav").unwrap_or(false),
            Flavor::Help(_) => true,
            Flavor::Program { .. } => false,
        }
    }

    fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bookmarks = None;
        if self.finder.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
            let typing = cx.subscribe(&input, |this, _, event, cx| match event {
                InputEvent::Change => this.find(0, cx),
                InputEvent::PressEnter { shift, .. } => this.find(if *shift { -1 } else { 1 }, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            });
            self.finder = Some(Finder { input, found: Found::default(), _asking: Task::ready(()), _typing: typing });
            self.page.read(cx).take_escape(true);
        }
        if let Some(finder) = &self.finder {
            finder.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn find(&mut self, step: i32, cx: &mut Context<Self>) {
        let Some(finder) = &mut self.finder else { return };
        let found = self.page.read(cx).find(&finder.input.read(cx).value(), step, cx);
        finder._asking = cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(finder) = &mut this.finder {
                    finder.found = found;
                    cx.notify();
                }
            });
        });
    }

    /// Whether there was one.
    fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(finder) = self.finder.take() else { return false };
        let page = self.page.read(cx);
        page.take_escape(false);
        drop(page.find("", 0, cx));
        if finder.input.focus_handle(cx).is_focused(window) {
            self.focus_page(window, cx);
        }
        cx.notify();
        true
    }

    fn toggle_bookmarks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.flavor, Flavor::Web) || self.close_bookmarks(window, cx) {
            return;
        }
        self.close_finder(window, cx);
        let bookmarks = cx.new(|cx| Bookmarks::new(self.context.client.clone(), window, cx));
        window.focus(&bookmarks.focus_handle(cx), cx);
        let events = cx.subscribe_in(&bookmarks, window, |this, _, event, window, cx| {
            this.close_bookmarks(window, cx);
            match event {
                BookmarksEvent::Open(url) => this.go(url, window, cx),
                BookmarksEvent::Edit => match backend::config_directory() {
                    Ok(directory) => {
                        let file = directory.join("bookmarks.json").display().to_string();
                        let meta = [("view", "preview".into()), ("file", file.into())];
                        let meta = meta.map(|(key, value): (&str, Value)| (key.to_string(), value));
                        cx.emit(PaneEvent::Open(meta.into_iter().collect(), Placement::Ephemeral));
                    }
                    Err(error) => tracing::warn!(%error, "no place for bookmarks"),
                },
                BookmarksEvent::Close => {}
            }
        });
        self.bookmarks = Some((bookmarks, events));
        self.page.read(cx).take_escape(true);
        cx.notify();
    }

    /// Whether they were open.
    fn close_bookmarks(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_open = self.bookmarks.take().is_some();
        if was_open {
            self.page.read(cx).take_escape(false);
            self.focus_page(window, cx);
            cx.notify();
        }
        was_open
    }

    /// Something of ours over the page is closed first.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.close_finder(window, cx) || self.close_bookmarks(window, cx)
    }

    /// The header is outside of this view, and the shortcuts work in both.
    fn with_shortcuts(&self, element: Div, cx: &mut Context<Self>) -> Div {
        element
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &FocusAddress, window, cx| {
                if matches!(this.flavor, Flavor::Web) && this.has_navigation(cx) {
                    this.address.update(cx, |address, cx| {
                        address.focus(window, cx);
                        address.select_all(window, cx);
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.page.update(cx, Page::reload)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.page.read(cx).back(cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.page.read(cx).forward(cx)))
            .on_action(cx.listener(|this, _: &ToggleBookmarks, window, cx| this.toggle_bookmarks(window, cx)))
    }

    fn render_address(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = self.page.read(cx);
        let (is_loading, is_muted, is_audible) = (page.is_loading(), page.is_muted(), page.is_audible());
        let mute = is_audible.then(|| {
            let (symbol, label) = if is_muted { ("volume-slash", "Unmute") } else { ("volume", "Mute") };
            button("mute", symbol, label).on_click(cx.listener(|this, _, _, cx| {
                this.page.update(cx, |page, cx| page.set_muted(!page.is_muted(), cx));
            }))
        });
        let (symbol, label) = if is_loading { ("xmark-large", "Stop") } else { ("rotate-right", "Reload") };
        let reload = button("reload", symbol, label).on_click(cx.listener(move |this, _, _, cx| {
            if this.page.read(cx).is_loading() {
                this.page.read(cx).stop(cx);
            } else {
                this.page.update(cx, Page::reload);
            }
        }));
        div()
            .flex_1()
            .min_w_0()
            .h(px(20.0))
            .flex()
            .items_center()
            .pr_0p5()
            .rounded(px(4.0))
            .hover(|style| style.bg(Colors::get(cx).hover))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.focus_page(window, cx);
                this.show_address(window, cx);
            }))
            .child(
                Input::new(&self.address)
                    .id("address")
                    .aria_label("Address")
                    .xsmall()
                    .appearance(false)
                    .flex_1()
                    .min_w_0(),
            )
            .children(mute)
            .child(reload)
    }

    fn render_finder(&self, finder: &Finder, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let Found(index, count) = finder.found;
        let is_searching = !finder.input.read(cx).value().is_empty();
        let found = if is_searching { format!("{index}/{count}") } else { String::new() };
        div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .p_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_finder(window, cx);
            }))
            .child(
                Input::new(&finder.input).id("find").aria_label("Search in the page").small().max_w(px(260.0)).flex_1(),
            )
            .child(
                div()
                    .id("found")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(found.clone())
                    .flex_none()
                    .min_w(px(36.0))
                    .text_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(found),
            )
            .child(
                button("find-previous", "chevron-up", "Previous Result (Shift+Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.find(-1, cx))),
            )
            .child(
                button("find-next", "chevron-down", "Next Result (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| this.find(1, cx))),
            )
            .child(button("find-close", "xmark-large", "Close (Esc)").on_click(cx.listener(|this, _, window, cx| {
                this.close_finder(window, cx);
            })))
    }

    fn zoom_menu(&self, cx: &Context<Self>) -> Menu {
        let current = self.zoom(cx);
        let set = |value: Value| {
            let this = cx.weak_entity();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.set_meta("web:zoom", value.clone(), cx));
            }
        };
        ZOOMS.iter().fold(Menu::new().item("Reset", set(Value::Null)), |menu, percent| {
            let factor = f64::from(*percent) / 100.0;
            menu.checked(format!("{percent}%"), (factor - current).abs() < 1e-6, set(factor.into()))
        })
    }

    fn agent_menu(&self, cx: &Context<Self>) -> Menu {
        let current = self.identity.1;
        let kinds = [
            ("Default", None, Value::Null),
            ("Mobile: iPhone", Some(IPHONE), "mobile:iphone".into()),
            ("Mobile: Android", Some(ANDROID), "mobile:android".into()),
        ];
        kinds.into_iter().fold(Menu::new(), |menu, (label, agent, value)| {
            let this = cx.weak_entity();
            menu.checked(label, current == agent, move |_, cx| {
                let _ = this.update(cx, |this, cx| this.set_meta("web:useragenttype", value.clone(), cx));
            })
        })
    }

    fn set_home(&self, is_default: bool, cx: &mut Context<Self>) {
        let url = self.page.read(cx).url().to_string();
        if url.is_empty() {
            return;
        }
        if !is_default {
            return self.set_meta("pinnedurl", url.into(), cx);
        }
        self.set_meta("pinnedurl", Value::Null, cx);
        let setting = Meta::from_iter([("web:defaulturl".to_string(), url.into())]);
        AppState::backend(cx, |backend| {
            backend.run("set the default homepage", move |client| client.rpc().set_config(&setting));
        });
    }
}

impl PaneView for Browser {
    fn is_audible(&self, cx: &App) -> bool {
        self.page.read(cx).is_heard()
    }

    fn title(&self, cx: &App) -> SharedString {
        match self.flavor {
            Flavor::Help(_) => "Help".into(),
            _ if self.has_navigation(cx) => SharedString::default(),
            _ => self.page.read(cx).title(),
        }
    }

    fn icon(&self, _: &App) -> SharedString {
        if matches!(self.flavor, Flavor::Help(_)) { "circle-question".into() } else { "globe".into() }
    }

    fn header(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_navigation(cx) {
            return None;
        }
        let home = home(&self.context, &self.flavor, cx);
        let page = self.page.read(cx);
        let is_home = home.is_empty() || page.url().trim_end_matches('/') == home.trim_end_matches('/');
        let back = button("back", "chevron-left", "Back").disabled(!page.can_go_back());
        let forward = button("forward", "chevron-right", "Forward").disabled(!page.can_go_forward());
        let controls = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .child(back.on_click(cx.listener(|this, _, _, cx| this.page.read(cx).back(cx))))
            .child(forward.on_click(cx.listener(|this, _, _, cx| this.page.read(cx).forward(cx))))
            .child(
                button("home", "house", "Home")
                    .disabled(is_home)
                    .on_click(cx.listener(move |this, _, window, cx| this.go(&home, window, cx))),
            );
        let address = matches!(self.flavor, Flavor::Web).then(|| self.render_address(cx));
        Some(self.with_shortcuts(controls, cx).children(address).into_any_element())
    }

    fn actions(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !matches!(self.flavor, Flavor::Web) || !self.has_navigation(cx) {
            return Vec::new();
        }
        let mobile = match self.identity.1 {
            Some(IPHONE) => Some(("mobile-screen", "Mobile User Agent: iPhone")),
            Some(_) => Some(("mobile-screen-button", "Mobile User Agent: Android")),
            None => None,
        };
        let mobile = mobile.map(|(symbol, label)| {
            let sign = div()
                .id("mobile")
                .test_support()
                .role(Role::Image)
                .aria_label(label)
                .px_1()
                .child(icon(symbol).size_3p5());
            sign.tooltip(move |window, cx| Tooltip::new(label).build(window, cx)).into_any_element()
        });
        let external = button("open-external", "arrow-up-right-from-square", "Open in External Browser").on_click(
            cx.listener(|this, _, _, cx| {
                let url = this.page.read(cx).url().to_string();
                if !url.is_empty() {
                    cx.open_url(&url);
                }
            }),
        );
        mobile.into_iter().chain([external.into_any_element()]).collect()
    }

    fn menu(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Menu {
        let this = cx.weak_entity();
        let act = |act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| act(this, window, cx));
            }
        };
        let inspector = if self.page.read(cx).is_inspected(cx) { "Close DevTools" } else { "Open DevTools" };
        let inspect = act(|this, _, cx| this.page.read(cx).toggle_inspector(cx));
        if matches!(self.flavor, Flavor::Help(_)) {
            return Menu::new().item(inspector, inspect).submenu("Set Zoom Factor", self.zoom_menu(cx));
        }
        let is_web = matches!(self.flavor, Flavor::Web);
        let mut menu = Menu::new().item(
            "Copy URL to Clipboard",
            act(|this, _, cx| {
                let url = this.page.read(cx).url().to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(url));
            }),
        );
        if is_web {
            menu = menu
                .item("Set Block Homepage", act(|this, _, cx| this.set_home(false, cx)))
                .item("Set Default Homepage", act(|this, _, cx| this.set_home(true, cx)));
        }
        menu = menu.separator().submenu("User Agent Type", self.agent_menu(cx)).separator();
        if is_web {
            let label = if self.has_navigation(cx) { "Hide Navigation" } else { "Un-Hide Navigation" };
            menu = menu.item(
                label,
                act(|this, _, cx| {
                    let is_shown = this.has_navigation(cx);
                    this.set_meta("web:hidenav", is_shown.into(), cx);
                }),
            );
        }
        menu.submenu("Set Zoom Factor", self.zoom_menu(cx))
            .item(inspector, inspect)
            .separator()
            .item(
                "Clear History",
                act(|this, window, cx| {
                    let url = this.page.read(cx).url().to_string();
                    this.renew(&url, window, cx);
                }),
            )
            .item("Clear Cookies and Storage (All Web Widgets)", act(|this, _, cx| this.page.read(cx).clear_store(cx)))
    }

    /// `wsh web get`.
    fn answer(&mut self, command: &str, request: Request, _: &mut Window, cx: &mut Context<Self>) -> Option<Request> {
        if command != "webselector" {
            return Some(request);
        }
        match CommandWebSelectorData::deserialize(&request.data) {
            Ok(it) if it.selector.is_empty() => request.answer(Ok(Value::Null)),
            Ok(it) => {
                let selected = self.page.read(cx).select(&it, cx);
                cx.spawn(async move |_, _| request.answer(selected.await)).detach();
            }
            Err(error) => request.answer(Err(error.to_string())),
        }
        None
    }

    fn command(&mut self, command: PaneCommand, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match command {
            PaneCommand::Search => {
                self.open_finder(window, cx);
                true
            }
            PaneCommand::Escape => self.escape(window, cx),
        }
    }

    fn show_native(&mut self, shown: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.page.read(cx).set_visible(shown, cx);
    }
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The page is a native view, which nothing drawn here can lie over:
        // it makes room instead.
        let finder = self.finder.as_ref().map(|finder| self.render_finder(finder, cx).into_any_element());
        let bookmarks = self.bookmarks.as_ref().map(|(bookmarks, _)| bookmarks.clone());
        self.with_shortcuts(div(), cx)
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.escape(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(finder)
            .children(bookmarks)
            .child(div().flex_1().min_h_0().child(self.page.clone()))
    }
}

fn button(id: &'static str, symbol: &str, label: &'static str) -> Button {
    Button::new(id).ghost().xsmall().icon(icon(symbol)).tooltip(label).accessibility_label(label)
}

/// What the metadata want the page to be made with.
fn identity(context: &PaneContext, flavor: &Flavor, cx: &App) -> (Store, Option<&'static str>) {
    let meta = context.meta.read(cx);
    let store = match flavor {
        Flavor::Program { store, .. } => store.clone(),
        _ => Store::named(meta.text("web:partition")),
    };
    let agent = match meta.text("web:useragenttype") {
        "mobile:iphone" => Some(IPHONE),
        "mobile:android" => Some(ANDROID),
        _ => None,
    };
    (store, agent)
}

fn options(url: &str, flavor: &Flavor, (store, user_agent): &(Store, Option<&'static str>)) -> PageOptions {
    let site = match flavor {
        Flavor::Program { home, .. } => Site::Only(home.clone()),
        _ => Site::Any,
    };
    PageOptions { url: url.into(), site, store: store.clone(), user_agent: *user_agent }
}

fn home(context: &PaneContext, flavor: &Flavor, cx: &App) -> String {
    match flavor {
        Flavor::Web => match context.meta.read(cx).text("pinnedurl") {
            "" => AppState::config(cx).settings.web_defaulturl.clone(),
            url => url.into(),
        },
        Flavor::Help(url) => (*url).into(),
        Flavor::Program { home, .. } => home.to_string(),
    }
}

/// The address that the metadata, or else the homepage, want to be shown.
fn asked(context: &PaneContext, flavor: &Flavor, cx: &App) -> String {
    let url = match (flavor, context.meta.read(cx).text("url")) {
        (Flavor::Program { .. }, _) | (_, "") => home(context, flavor, cx),
        (_, url) => url.into(),
    };
    if url.is_empty() { BLANK.into() } else { url }
}

/// The address bar's text for a page; the blank page has none.
fn shown(url: &str) -> SharedString {
    if url == BLANK { SharedString::default() } else { url.to_string().into() }
}
