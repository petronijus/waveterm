//! What `wry` leaves out of WebView2: progress, failures, sound, and the
//! keyboard between the page and the window.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use futures::channel::oneshot;
use gpui_kit::Modifiers;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContentLoadingEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, IsDocumentPlayingAudioChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, ProcessFailedEventHandler, SourceChangedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, MAPVK_VK_TO_CHAR, MapVirtualKeyW, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetParent, PostQuitMessage};
use windows::core::{BOOL, Interface as _, PWSTR};
use wry::{WebContext, WebViewBuilder, WebViewBuilderExtWindows as _, WebViewExtWindows as _};

use super::chords::{Chords, Pressed};
use super::downloads::Downloads;
use super::{Failure, Progress, Signal, Signals, Store, turns};

thread_local! {
    /// One browser process for all pages: the stores are its profiles.
    static CONTEXT: RefCell<Option<WebContext>> = const { RefCell::new(None) };
}

pub fn with_store<T>(store: Store, build: impl FnOnce(WebViewBuilder) -> T) -> T {
    // Taken out meanwhile: building a page runs the window's messages.
    let mut context = CONTEXT.take().unwrap_or_else(|| WebContext::new(Some(directory())));
    let builder = WebViewBuilder::new_with_web_context(&mut context).with_browser_accelerator_keys(true);
    let built = build(match &store {
        Store::Default => builder,
        Store::Kept(name) => builder.with_profile_name(profile("kept", name)),
        Store::Memory(name) => builder.with_incognito(true).with_profile_name(profile("memory", name)),
        Store::Own => {
            thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
            let number = NEXT.replace(NEXT.get() + 1);
            builder.with_incognito(true).with_profile_name(format!("own-{number}"))
        }
    });
    CONTEXT.set(Some(context));
    built
}

/// As [`with_store`], but later and with the app going on meanwhile. Nothing is
/// made any more when nobody waits for it.
pub fn make(
    store: Store,
    build: impl FnOnce(WebViewBuilder) -> wry::Result<wry::WebView> + 'static,
) -> oneshot::Receiver<wry::Result<wry::WebView>> {
    let (sender, built) = oneshot::channel();
    turns::run(move || {
        if sender.is_canceled() {
            return;
        }
        let built = with_store(store, build);
        if let Err(wry::Error::WebView2Error(webview2_com::Error::TaskCanceled)) = built {
            // The app was to end, and only the loop in there heard of it.
            // SAFETY: a plain call.
            unsafe { PostQuitMessage(0) };
        }
        // When the pane was closed meanwhile, the view ends here.
        let _ = sender.send(built);
    });
    built
}

/// A page that is hidden gives the keyboard to the window, whoever has it.
pub fn keep_keyboard(act: impl FnOnce()) {
    // SAFETY: plain calls; the handle was this thread's a moment ago, and with
    // that of a window that is gone the second one fails.
    let before = unsafe { GetFocus() };
    act();
    // SAFETY: as above.
    unsafe {
        if !before.is_invalid() && GetFocus() != before {
            super::report(SetFocus(Some(before)).map(drop));
        }
    }
}

fn directory() -> PathBuf {
    let home = || std::env::home_dir().unwrap_or_default().join("AppData").join("Local");
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|path| path.is_absolute());
    base.unwrap_or_else(home).join(crate::package::directory()).join("web")
}

/// A profile's name has at most 64 letters, digits and a few signs, and
/// capitals do not count in it.
fn profile(kind: &str, name: &str) -> String {
    let hash = name
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3));
    let readable: String = name.chars().filter(char::is_ascii_alphanumeric).take(24).collect();
    format!("{kind}-{readable}-{hash:016x}")
}

pub fn with_navigation<'a>(
    builder: WebViewBuilder<'a>,
    signals: Signals,
    allowed: Box<dyn Fn(&str) -> bool>,
) -> WebViewBuilder<'a> {
    builder.with_navigation_handler(move |url| {
        let is_allowed = allowed(&url);
        if !is_allowed {
            let _ = signals.unbounded_send(Signal::Leaves(url));
        }
        is_allowed
    })
}

pub fn stop(view: &wry::WebView) {
    // SAFETY: a plain call on the thread of the web view.
    super::report(unsafe { view.webview().Stop() });
}

pub fn set_muted(view: &wry::WebView, is_muted: bool) {
    // SAFETY: as above.
    super::report(view.webview().cast::<ICoreWebView2_8>().and_then(|page| unsafe { page.SetIsMuted(is_muted) }));
}

/// False when the window itself has the keyboard. The browser, another process,
/// tells that it got it, and that may arrive after somebody went on.
pub fn may_have_keyboard(view: &wry::WebView) -> bool {
    let mut container = HWND::default();
    // SAFETY: plain calls on the thread of the view and its window.
    unsafe {
        super::report(view.controller().ParentWindow(&mut container));
        GetParent(container).map_or(true, |window| GetFocus() != window)
    }
}

/// `gpui-webview` does it on the other systems only.
pub fn release_keyboard(view: &wry::WebView) {
    super::report(view.focus_parent());
}

/// Everything added to a web view, which ends with it.
pub struct Hooks;

impl Hooks {
    pub fn attach(view: &wry::WebView, signals: &Signals, chords: &Rc<Chords>, _: Downloads) -> Self {
        // SAFETY: plain calls on the thread of the web view, which keeps the
        // handlers as long as it lives.
        if let Err(error) = unsafe { attach(view, signals, chords) } {
            tracing::warn!(%error, "WebView2 lacks something");
        }
        Self
    }
}

/// What went wrong with a page, which no single event tells.
#[derive(Default)]
struct Trouble {
    /// The navigation that brought the browser's own page about an error.
    page: Option<u64>,
    told: Option<Failure>,
    /// The browser tries again by itself: after a second, after five and so on.
    is_retry: bool,
}

/// # Safety
/// On the thread of the web view.
unsafe fn attach(view: &wry::WebView, signals: &Signals, chords: &Rc<Chords>) -> windows::core::Result<()> {
    let (page, controller) = (view.webview(), view.controller());
    let token = &mut 0i64;
    let is_loading = Rc::new(Cell::new(false));
    let trouble = Rc::new(RefCell::new(Trouble::default()));
    let progress = {
        let (signals, is_loading) = (signals.clone(), Rc::clone(&is_loading));
        Rc::new(move |page: &ICoreWebView2, url: Option<String>| -> windows::core::Result<()> {
            let (mut back, mut forward) = (BOOL::default(), BOOL::default());
            // SAFETY: plain calls, inside of an event of the web view.
            unsafe {
                page.CanGoBack(&mut back)?;
                page.CanGoForward(&mut forward)?;
            }
            let _ = signals.unbounded_send(Signal::Progress(Progress {
                url: url.map_or_else(|| address(page), Ok)?,
                is_loading: is_loading.get(),
                can_go_back: back.as_bool(),
                can_go_forward: forward.as_bool(),
            }));
            Ok(())
        })
    };
    // SAFETY: plain calls with handlers of the right types.
    unsafe {
        page.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new({
                let (progress, is_loading, trouble) =
                    (Rc::clone(&progress), Rc::clone(&is_loading), Rc::clone(&trouble));
                move |page, args| {
                    let (Some(page), Some(args)) = (page, args) else { return Ok(()) };
                    let (mut url, mut is_cancelled) = (PWSTR::null(), BOOL::default());
                    args.Uri(&mut url)?;
                    args.Cancel(&mut is_cancelled)?;
                    let url = take_pwstr(url);
                    if is_cancelled.as_bool() {
                        return Ok(());
                    }
                    let is_retry = trouble.borrow().told.is_some() && is_by_itself(&args)?;
                    if is_retry {
                        // What was told stays until there is a page.
                        trouble.borrow_mut().is_retry = true;
                        return Ok(());
                    }
                    trouble.take();
                    is_loading.set(true);
                    progress(&page, Some(url))
                }
            })),
            token,
        )?;
        // After `wry`'s own, which tells that a document is here.
        page.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new({
                let (signals, trouble) = (signals.clone(), Rc::clone(&trouble));
                move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let (mut is_error, mut id) = (BOOL::default(), 0);
                    args.IsErrorPage(&mut is_error)?;
                    args.NavigationId(&mut id)?;
                    if !is_error.as_bool() {
                        trouble.take();
                        return Ok(());
                    }
                    let mut trouble = trouble.borrow_mut();
                    trouble.page = Some(id);
                    if let (true, Some(failure)) = (trouble.is_retry, &trouble.told) {
                        let _ = signals.unbounded_send(Signal::Failed(failure.clone()));
                    }
                    Ok(())
                }
            })),
            token,
        )?;
        page.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new({
                let (progress, signals, trouble) = (Rc::clone(&progress), signals.clone(), Rc::clone(&trouble));
                move |page, args| {
                    let (Some(page), Some(args)) = (page, args) else { return Ok(()) };
                    is_loading.set(false);
                    let (mut is_success, mut status) = (BOOL::default(), COREWEBVIEW2_WEB_ERROR_STATUS::default());
                    let mut id = 0;
                    args.IsSuccess(&mut is_success)?;
                    args.WebErrorStatus(&mut status)?;
                    args.NavigationId(&mut id)?;
                    let has_error_page = trouble.borrow().page == Some(id);
                    if !is_success.as_bool() {
                        tracing::debug!(id, status = status.0, has_error_page, "a page did not end well");
                    }
                    // An answer such as 404 is a page as well.
                    let is_failure = !is_success.as_bool() && !is_answered(&args);
                    if let Some(reason) = is_failure.then(|| reason(status, has_error_page)).flatten() {
                        let failure = Failure { url: address(&page)?, reason: reason.into() };
                        trouble.borrow_mut().told = Some(failure.clone());
                        let _ = signals.unbounded_send(Signal::Failed(failure));
                    }
                    trouble.borrow_mut().is_retry = false;
                    progress(&page, None)
                }
            })),
            token,
        )?;
        page.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new({
                let progress = Rc::clone(&progress);
                move |page, _| page.map_or(Ok(()), |page| progress(&page, None))
            })),
            token,
        )?;
        page.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |page, _| {
                page.map_or(Ok(()), |page| progress(&page, None))
            })),
            token,
        )?;
        page.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new({
                let signals = signals.clone();
                move |_, args| {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    if let Some(args) = args {
                        args.ProcessFailedKind(&mut kind)?;
                    }
                    let is_page = kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                    if is_page {
                        let _ = signals.unbounded_send(Signal::Crashed);
                    }
                    Ok(())
                }
            })),
            token,
        )?;
        controller.add_GotFocus(
            &FocusChangedEventHandler::create(Box::new({
                let signals = signals.clone();
                move |_, _| {
                    let _ = signals.unbounded_send(Signal::Focused);
                    Ok(())
                }
            })),
            token,
        )?;
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new({
                let (signals, chords) = (signals.clone(), Rc::clone(chords));
                move |_, args| args.map_or(Ok(()), |args| on_key(&args, &signals, &chords))
            })),
            token,
        )?;
        page.cast::<ICoreWebView2_8>()?.add_IsDocumentPlayingAudioChanged(
            &IsDocumentPlayingAudioChangedEventHandler::create(Box::new({
                let signals = signals.clone();
                move |page, _| {
                    let Some(page) = page else { return Ok(()) };
                    let mut is_playing = BOOL::default();
                    page.cast::<ICoreWebView2_8>()?.IsDocumentPlayingAudio(&mut is_playing)?;
                    let _ = signals.unbounded_send(Signal::Playing(is_playing.as_bool()));
                    Ok(())
                }
            })),
            token,
        )
    }
}

fn address(page: &ICoreWebView2) -> windows::core::Result<String> {
    let mut url = PWSTR::null();
    // SAFETY: a plain call; the text is ours to free, which `take_pwstr` does.
    unsafe { page.Source(&mut url)? };
    Ok(take_pwstr(url))
}

/// None when there is nothing to tell: the person stopped it, or it became a
/// download.
/// Whether the browser loads the page again without being asked to.
fn is_by_itself(args: &ICoreWebView2NavigationStartingEventArgs) -> windows::core::Result<bool> {
    let (mut kind, mut is_asked) = (COREWEBVIEW2_NAVIGATION_KIND::default(), BOOL::default());
    // SAFETY: plain calls inside of the event.
    unsafe {
        args.IsUserInitiated(&mut is_asked)?;
        // An older WebView2 does not tell.
        if let Ok(args) = args.cast::<ICoreWebView2NavigationStartingEventArgs3>() {
            args.NavigationKind(&mut kind)?;
        }
    }
    Ok(kind == COREWEBVIEW2_NAVIGATION_KIND_RELOAD && !is_asked.as_bool())
}

/// Whether there was an answer, be it one about an error.
fn is_answered(args: &ICoreWebView2NavigationCompletedEventArgs) -> bool {
    let mut status = 0;
    // SAFETY: a plain call inside of the event.
    let told = args
        .cast::<ICoreWebView2NavigationCompletedEventArgs2>()
        .and_then(|args| unsafe { args.HttpStatusCode(&mut status) });
    told.is_ok() && status != 0
}

/// WebView2 says "aborted" of a page that another took the place of, but also
/// when nobody listens at the address. Only then it has a page about it.
fn reason(status: COREWEBVIEW2_WEB_ERROR_STATUS, has_error_page: bool) -> Option<&'static str> {
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED if has_error_page => "could not connect to the server",
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => "the server could not be found",
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => {
            "could not connect to the server"
        }
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => "the server did not answer in time",
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => "there is no connection to the internet",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => "the server closed the connection",
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => "the server sent it in a circle",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
        | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => "its certificate is not trusted",
        _ if has_error_page => "the page could not be loaded",
        _ => return None,
    })
}

fn on_key(
    args: &ICoreWebView2AcceleratorKeyPressedEventArgs,
    signals: &Signals,
    chords: &Chords,
) -> windows::core::Result<()> {
    let (mut kind, mut code) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0);
    // SAFETY: plain calls inside of the event.
    unsafe {
        args.KeyEventKind(&mut kind)?;
        args.VirtualKey(&mut code)?;
    }
    let key = VIRTUAL_KEY(code as u16);
    if [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].contains(&key) {
        let _ = signals.unbounded_send(Signal::Modifiers(modifiers()));
        return Ok(());
    }
    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN {
        return Ok(());
    }
    if let Some(keystroke) = chords.press(&pressed(key)) {
        let _ = signals.unbounded_send(Signal::Key(keystroke));
        // SAFETY: as above.
        unsafe { args.SetHandled(true)? };
    }
    Ok(())
}

fn modifiers() -> Modifiers {
    // SAFETY: it reads the state that belongs to the message being handled.
    let is_down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
    Modifiers {
        control: is_down(VK_CONTROL),
        alt: is_down(VK_MENU),
        shift: is_down(VK_SHIFT),
        platform: is_down(VK_LWIN) || is_down(VK_RWIN),
        function: false,
    }
}

fn pressed(key: VIRTUAL_KEY) -> Pressed {
    let place = place(key.0);
    // SAFETY: it only looks into the keyboard layout. The highest bit says
    // that it is a dead key.
    let character = unsafe { MapVirtualKeyW(u32::from(key.0), MAPVK_VK_TO_CHAR) } & 0x7fff_ffff;
    let character = char::from_u32(character).map(|character| character.to_lowercase().to_string()).unwrap_or_default();
    let (name, shifted) = match place.len() {
        2.. => (place.to_string(), place.to_string()),
        _ => (character, shifted(place).to_string()),
    };
    Pressed { modifiers: modifiers(), key: name, shifted, place }
}

/// On an American keyboard, for shortcuts named after such a sign.
fn shifted(place: &str) -> &'static str {
    const SIGNS: &[(&str, &str)] = &[
        ("1", "!"),
        ("2", "@"),
        ("3", "#"),
        ("4", "$"),
        ("5", "%"),
        ("6", "^"),
        ("7", "&"),
        ("8", "*"),
        ("9", "("),
        ("0", ")"),
        ("-", "_"),
        ("=", "+"),
        ("[", "{"),
        ("]", "}"),
        ("\\", "|"),
        (";", ":"),
        ("'", "\""),
        (",", "<"),
        (".", ">"),
        ("/", "?"),
        ("`", "~"),
    ];
    SIGNS.iter().find(|(key, _)| *key == place).map_or("", |(_, sign)| sign)
}

/// Virtual keys keep the digits in their places on every layout, and letters
/// where the layout has them.
fn place(code: u16) -> &'static str {
    const DIGITS: &str = "0123456789";
    const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz";
    const FUNCTIONS: [&str; 12] = ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12"];
    let of = |names: &'static str, first: u16| {
        let at = usize::from(code - first);
        &names[at..=at]
    };
    match code {
        0x08 => "backspace",
        0x09 => "tab",
        0x0d => "enter",
        0x1b => "escape",
        0x20 => "space",
        0x21 => "pageup",
        0x22 => "pagedown",
        0x23 => "end",
        0x24 => "home",
        0x25 => "left",
        0x26 => "up",
        0x27 => "right",
        0x28 => "down",
        0x2e => "delete",
        0x30..=0x39 => of(DIGITS, 0x30),
        0x41..=0x5a => of(LETTERS, 0x41),
        0x70..=0x7b => FUNCTIONS[usize::from(code - 0x70)],
        0xba => ";",
        0xbb => "=",
        0xbc => ",",
        0xbd => "-",
        0xbe => ".",
        0xbf => "/",
        0xc0 => "`",
        0xdb => "[",
        0xdc => "\\",
        0xdd => "]",
        0xde => "'",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::{place, profile};

    #[test]
    fn key_codes_are_places() {
        for (code, name) in [(0x31, "1"), (0x5a, "z"), (0x25, "left"), (0x7b, "f12"), (0xdb, "["), (0xff, "")] {
            assert_eq!(place(code), name);
        }
    }

    #[test]
    fn profiles_have_names_that_webview2_takes() {
        let name = profile("kept", "Příliš žluťoučký kůň úpěl ďábelské ódy, a ještě něco navíc");
        assert!(name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{name}");
        assert_ne!(profile("kept", "a"), profile("kept", "A"));
    }
}
