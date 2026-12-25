//! What `wry` leaves out of WebKitGTK: progress, failures, sound, and the keys
//! while a page has them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::Modifiers;
use gtk::gdk::{EventKey, ModifierType, keys};
use gtk::glib::object::ObjectExt as _;
use gtk::glib::{Propagation, SignalHandlerId, WeakRef};
use gtk::prelude::*;
use webkit2gtk::{
    NavigationAction, NavigationPolicyDecision, NavigationPolicyDecisionExt as _, NavigationType,
    PolicyDecisionExt as _, PolicyDecisionType, SettingsExt as _, URIRequestExt as _, WebView, WebViewExt as _,
};
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtUnix as _, WebViewExtUnix as _};

use super::chords::{Chords, Pressed};
use super::downloads::Downloads;
use super::{Failure, Progress, Signal, Signals, Store};

thread_local! {
    static ON_DISK: RefCell<HashMap<Store, WebContext>> = RefCell::default();
    /// A page of each store in memory: the next one shares its context, which
    /// goes with the last of them.
    static IN_MEMORY: RefCell<HashMap<String, WeakRef<WebView>>> = RefCell::default();
}

thread_local! {
    /// The store in memory that the page being built starts.
    static STARTED: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn with_store<T>(store: Store, build: impl FnOnce(WebViewBuilder) -> T) -> T {
    if let Err(error) = start_gtk() {
        // The same stops the page, which says so in its pane.
        tracing::error!(%error, "GTK does not start");
        return build(WebViewBuilder::new());
    }
    let name = match &store {
        Store::Default => "default".to_string(),
        Store::Kept(name) => format!("kept-{}", escape(name)),
        Store::Memory(name) => {
            let related = IN_MEMORY.with_borrow(|pages| pages.get(name).and_then(WeakRef::upgrade));
            return match related {
                Some(page) => build(WebViewBuilder::new().with_related_view(page)),
                None => {
                    STARTED.set(Some(name.clone()));
                    let built = build(WebViewBuilder::new().with_incognito(true));
                    STARTED.set(None);
                    built
                }
            };
        }
        Store::Own => return build(WebViewBuilder::new().with_incognito(true)),
    };
    // Taken out meanwhile: building a page may run other code of GTK's.
    let context = ON_DISK.with_borrow_mut(|contexts| contexts.remove(&store));
    let mut context = context.unwrap_or_else(|| WebContext::new(Some(directory().join(name))));
    let built = build(WebViewBuilder::new_with_web_context(&mut context));
    ON_DISK.with_borrow_mut(|contexts| contexts.insert(store, context));
    built
}

/// A context needs it before `gpui-webview` starts it for the first page, which
/// happens in the same way.
fn start_gtk() -> Result<(), gtk::glib::BoolError> {
    if gtk::is_initialized_main_thread() {
        return Ok(());
    }
    gtk::gdk::set_allowed_backends("x11");
    gtk::init()?;
    // GDK ends the program at the first error of the X server that nobody
    // expects, and a window that closes takes the page's window in it along
    // before GTK knows. Errors are no reason to end: this trap stays set.
    // SAFETY: GTK runs, and this is its thread.
    unsafe { gtk::gdk::ffi::gdk_error_trap_push() };
    Ok(())
}

fn directory() -> PathBuf {
    let home = || std::env::home_dir().unwrap_or_default().join(".local/share");
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    base.unwrap_or_else(home).join(crate::package::directory()).join("web")
}

/// A name of any characters as one of a directory.
fn escape(name: &str) -> String {
    percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// `wry` asks for the frames inside a page as well, so this is in
/// [`Hooks::attach`] instead.
pub fn with_navigation<'a>(builder: WebViewBuilder<'a>, _: Signals, allowed: Allowed) -> WebViewBuilder<'a> {
    ALLOWED.set(Some(allowed));
    builder
}

/// Whether a page may go to an address.
type Allowed = Box<dyn Fn(&str) -> bool>;

thread_local! {
    /// Of the page being built.
    static ALLOWED: RefCell<Option<Allowed>> = const { RefCell::new(None) };
}

pub fn stop(view: &wry::WebView) {
    view.webview().stop_loading();
}

pub fn set_muted(view: &wry::WebView, is_muted: bool) {
    view.webview().set_is_muted(is_muted);
}

/// `gpui-webview` does it.
pub fn release_keyboard(_: &wry::WebView) {}

/// Everything added to a web view; dropping it takes it away again.
pub struct Hooks {
    page: WebView,
    handlers: Vec<SignalHandlerId>,
}

impl Hooks {
    pub fn attach(view: &wry::WebView, signals: &Signals, chords: &Rc<Chords>, _: Downloads) -> Self {
        let page = view.webview();
        if let Some(name) = STARTED.take() {
            IN_MEMORY.with_borrow_mut(|pages| pages.insert(name, page.downgrade()));
        }
        // As the other systems' views do: the pane decides about new windows.
        if let Some(settings) = webkit2gtk::WebViewExt::settings(&page) {
            settings.set_javascript_can_open_windows_automatically(true);
        }
        let progress = |signals: Signals| {
            move |page: &WebView| {
                let _ = signals.unbounded_send(Signal::Progress(Progress {
                    url: page.uri().map(|url| url.to_string()).unwrap_or_default(),
                    is_loading: page.is_loading(),
                    can_go_back: page.can_go_back(),
                    can_go_forward: page.can_go_forward(),
                }));
            }
        };
        let mut handlers = vec![
            page.connect_uri_notify(progress(signals.clone())),
            page.connect_is_loading_notify(progress(signals.clone())),
        ];
        handlers.push(page.connect_is_playing_audio_notify({
            let signals = signals.clone();
            move |page| drop(signals.unbounded_send(Signal::Playing(page.is_playing_audio())))
        }));
        handlers.push(page.connect_load_failed({
            let signals = signals.clone();
            move |_, _, url, error| {
                let is_no_failure = error.matches(webkit2gtk::NetworkError::Cancelled)
                    || error.matches(webkit2gtk::PolicyError::FrameLoadInterruptedByPolicyChange);
                if !is_no_failure {
                    let failure = Failure { url: url.into(), reason: error.message().into() };
                    let _ = signals.unbounded_send(Signal::Failed(failure));
                }
                true
            }
        }));
        handlers.push(page.connect_load_failed_with_tls_errors({
            let signals = signals.clone();
            move |_, url, _, errors| {
                let reason = format!("its certificate is not trusted ({errors:?})");
                let _ = signals.unbounded_send(Signal::Failed(Failure { url: url.into(), reason }));
                true
            }
        }));
        handlers.push(page.connect_web_process_terminated({
            let signals = signals.clone();
            move |_, _| drop(signals.unbounded_send(Signal::Crashed))
        }));
        if let Some(allowed) = ALLOWED.take() {
            let signals = signals.clone();
            handlers.push(page.connect_decide_policy(move |_, decision, kind| {
                let action = (kind == PolicyDecisionType::NavigationAction)
                    .then(|| decision.downcast_ref::<NavigationPolicyDecision>()?.navigation_action())
                    .flatten();
                let Some(mut action) = action else { return false };
                let signal = link_for_window(&action)
                    .map(Signal::NewWindow)
                    .or_else(|| leaves(&mut action, &allowed).map(Signal::Leaves));
                let Some(signal) = signal else { return false };
                let _ = signals.unbounded_send(signal);
                decision.ignore();
                true
            }));
        }
        handlers.extend(watch_keys(&page, signals, chords));
        Self { page, handlers }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            self.page.disconnect(handler);
        }
    }
}

/// The address of a link that was clicked in a way that asks for a window.
fn link_for_window(action: &NavigationAction) -> Option<String> {
    let held = ModifierType::from_bits_truncate(action.modifiers());
    let is_middle = action.mouse_button() == gtk::gdk::BUTTON_MIDDLE;
    if action.navigation_type() != NavigationType::LinkClicked || !super::wants_window(is_middle, modifiers(held)) {
        return None;
    }
    let url = action.request()?.uri()?.to_string();
    super::is_web(&url).then_some(url)
}

/// WebKitGTK does not say whether it is about a frame inside the page. Such a
/// frame loads by itself, and a link is clicked.
fn leaves(action: &mut NavigationAction, allowed: &dyn Fn(&str) -> bool) -> Option<String> {
    let url = action.request()?.uri()?.to_string();
    (action.is_user_gesture() && !allowed(&url)).then_some(url)
}

fn watch_keys(page: &WebView, signals: &Signals, chords: &Rc<Chords>) -> [SignalHandlerId; 2] {
    let changed = |signals: &Signals, key: &EventKey, is_down: bool| {
        if let Some(modifiers) = with_modifier(key, is_down) {
            let _ = signals.unbounded_send(Signal::Modifiers(modifiers));
        }
    };
    let down = page.connect_key_press_event({
        let (signals, chords) = (signals.clone(), Rc::clone(chords));
        move |_, key| {
            changed(&signals, key, true);
            if with_modifier(key, true).is_some() {
                return Propagation::Proceed;
            }
            match chords.press(&pressed(key)) {
                Some(keystroke) => {
                    let _ = signals.unbounded_send(Signal::Key(keystroke));
                    Propagation::Stop
                }
                None => Propagation::Proceed,
            }
        }
    });
    let up = page.connect_key_release_event({
        let signals = signals.clone();
        move |_, key| {
            changed(&signals, key, false);
            Propagation::Proceed
        }
    });
    [down, up]
}

fn modifiers(state: ModifierType) -> Modifiers {
    Modifiers {
        control: state.contains(ModifierType::CONTROL_MASK),
        alt: state.contains(ModifierType::MOD1_MASK),
        shift: state.contains(ModifierType::SHIFT_MASK),
        platform: state.contains(ModifierType::SUPER_MASK) || state.contains(ModifierType::MOD4_MASK),
        function: false,
    }
}

/// The modifiers after one of them went down or up; the event has those from
/// before. None for any other key.
fn with_modifier(key: &EventKey, is_down: bool) -> Option<Modifiers> {
    use keys::constants as k;
    let mut modifiers = modifiers(key.state());
    let changed = match key.keyval() {
        k::Control_L | k::Control_R => &mut modifiers.control,
        k::Shift_L | k::Shift_R => &mut modifiers.shift,
        k::Alt_L | k::Alt_R | k::Meta_L | k::Meta_R => &mut modifiers.alt,
        k::Super_L | k::Super_R => &mut modifiers.platform,
        _ => return None,
    };
    *changed = is_down;
    Some(modifiers)
}

fn pressed(key: &EventKey) -> Pressed {
    let value = key.keyval();
    let place = place(key.hardware_keycode());
    let text = |value: keys::Key| value.to_unicode().map(String::from).unwrap_or_default();
    let modifiers = modifiers(key.state());
    let mut pressed = Pressed { modifiers, key: text(value.to_lower()), shifted: text(value.to_upper()), place };
    if place.len() > 1 {
        (pressed.key, pressed.shifted) = (place.into(), place.into());
    } else if modifiers.shift && value.to_lower() == value.to_upper() {
        // It gives what Shift made of it; what is on the key without is the
        // place on an American keyboard.
        pressed.key = place.into();
    }
    pressed
}

/// X11's key codes are those of the kernel plus 8, places on the keyboard.
fn place(code: u16) -> &'static str {
    const PLACES: &[&str] = &[
        "",
        "escape",
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "0",
        "-",
        "=",
        "backspace",
        "tab",
        "q",
        "w",
        "e",
        "r",
        "t",
        "y",
        "u",
        "i",
        "o",
        "p",
        "[",
        "]",
        "enter",
        "",
        "a",
        "s",
        "d",
        "f",
        "g",
        "h",
        "j",
        "k",
        "l",
        ";",
        "'",
        "`",
        "",
        "\\",
        "z",
        "x",
        "c",
        "v",
        "b",
        "n",
        "m",
        ",",
        ".",
        "/",
        "",
        "",
        "",
        "space",
        "",
        "f1",
        "f2",
        "f3",
        "f4",
        "f5",
        "f6",
        "f7",
        "f8",
        "f9",
        "f10",
    ];
    match code.saturating_sub(8) {
        87 => "f11",
        88 => "f12",
        102 => "home",
        103 => "up",
        104 => "pageup",
        105 => "left",
        106 => "right",
        107 => "end",
        108 => "down",
        109 => "pagedown",
        111 => "delete",
        code => PLACES.get(usize::from(code)).copied().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::{escape, place};

    #[test]
    fn key_codes_are_places() {
        for (code, name) in [(9, "escape"), (10, "1"), (24, "q"), (34, "["), (38, "a"), (68, "f2"), (111, "up")] {
            assert_eq!(place(code), name);
        }
    }

    #[test]
    fn names_of_stores_stay_in_their_directory() {
        assert_eq!(escape("../a b"), "%2E%2E%2Fa%20b");
    }
}
