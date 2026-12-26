//! What `wry` leaves out of WebKit on macOS: failures, dialogs, sound,
//! downloads from the context menu, and the keys while a page has them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::rc::Rc;

use block2::{Block, RcBlock};
use futures::channel::oneshot;
use gpui_kit::Modifiers;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, ProtocolObject, Sel};
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSModalResponse,
    NSTextField, NSView,
};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSKeyValueChangeKey, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLResponse,
    NSUUID, ns_string,
};
use objc2_web_kit::{
    WKDownload, WKDownloadDelegate, WKFrameInfo, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationType, WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use wry::{WebViewBuilder, WebViewBuilderExtMacos as _, WebViewExtMacOS as _};

use super::chords::{Chords, Pressed};
use super::downloads::Downloads;
use super::{Failure, Progress, Signal, Signals, Store};

thread_local! {
    /// They last as long as the app, as in Wave.
    static IN_MEMORY: RefCell<HashMap<String, Retained<WKWebsiteDataStore>>> = RefCell::default();
    /// Whether the navigation that is being decided is one of a frame inside
    /// the page, which `wry` does not tell.
    static IN_FRAME: Cell<bool> = const { Cell::new(false) };
}

pub fn with_store<T>(store: Store, build: impl FnOnce(WebViewBuilder) -> T) -> T {
    let mtm = MainThreadMarker::new().expect("GPUI's windows live on the main thread");
    // SAFETY: plain WebKit calls on the main thread.
    let configuration = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        let data = match store {
            Store::Default => WKWebsiteDataStore::defaultDataStore(mtm),
            Store::Kept(name) => {
                WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(identifier(&name)), mtm)
            }
            Store::Memory(name) => IN_MEMORY.with_borrow_mut(|stores| {
                stores.entry(name).or_insert_with(|| WKWebsiteDataStore::nonPersistentDataStore(mtm)).clone()
            }),
            Store::Own => WKWebsiteDataStore::nonPersistentDataStore(mtm),
        };
        configuration.setWebsiteDataStore(&data);
        // Without it pages take the web view for no browser they know.
        configuration.setApplicationNameForUserAgent(Some(ns_string!("Version/18.0 Safari/605.1.15")));
        configuration
    };
    build(WebViewBuilder::new().with_webview_configuration(configuration))
}

/// Of a persistent store, the same for a name on every start (FNV-1a).
fn identifier(name: &str) -> [u8; 16] {
    let hash = name.bytes().fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
    });
    hash.to_be_bytes()
}

pub fn with_navigation<'a>(
    builder: WebViewBuilder<'a>,
    signals: Signals,
    allowed: Box<dyn Fn(&str) -> bool>,
) -> WebViewBuilder<'a> {
    builder.with_navigation_handler(move |url| {
        let is_allowed = IN_FRAME.get() || allowed(&url);
        if !is_allowed {
            let _ = signals.unbounded_send(Signal::Leaves(url));
        }
        is_allowed
    })
}

/// Windows needs time for it; here only debug builds come this way.
pub fn make(
    store: Store,
    build: impl FnOnce(WebViewBuilder) -> wry::Result<wry::WebView> + 'static,
) -> oneshot::Receiver<wry::Result<wry::WebView>> {
    let (sender, built) = oneshot::channel();
    let _ = sender.send(with_store(store, build));
    built
}

/// Hiding a page takes the keyboard only from that page here.
pub fn keep_keyboard(act: impl FnOnce()) {
    act();
}

pub fn stop(view: &wry::WebView) {
    // SAFETY: a plain WebKit call on the main thread.
    unsafe { view.webview().stopLoading() };
}

/// Through WebKit's private interface, as there is no other; without it the
/// page stays audible.
pub fn set_muted(view: &wry::WebView, is_muted: bool) {
    const AUDIO: usize = 1;
    let page = view.webview();
    if page.respondsToSelector(sel!(_setPageMuted:)) {
        // SAFETY: the page has the method, which takes `_WKMediaMutedState`.
        let () = unsafe { msg_send![&*page, _setPageMuted: if is_muted { AUDIO } else { 0 }] };
    }
}

/// `gpui-webview` does it.
pub fn release_keyboard(_: &wry::WebView) {}

/// Everything added to a web view; dropping it takes it away again.
pub struct Hooks {
    page: Retained<WKWebView>,
    observer: Retained<Observer>,
    observed: Vec<&'static NSString>,
    keys: Option<Retained<AnyObject>>,
    // WebKit does not keep its delegates.
    _navigation: Retained<Navigation>,
    _dialogs: Retained<Dialogs>,
}

impl Hooks {
    pub fn attach(view: &wry::WebView, signals: &Signals, chords: &Rc<Chords>, downloads: Downloads) -> Self {
        let mtm = MainThreadMarker::new().expect("GPUI's windows live on the main thread");
        let page = view.webview();
        let page: Retained<WKWebView> = Retained::into_super(page);
        let observer = Observer::new(signals.clone(), mtm);
        let mut observed = vec![ns_string!("URL"), ns_string!("loading")];
        observed.extend([ns_string!("canGoBack"), ns_string!("canGoForward")]);
        if page.respondsToSelector(sel!(_isPlayingAudio)) {
            observed.push(ns_string!("_isPlayingAudio"));
        }
        for key in &observed {
            // SAFETY: the web view has these properties, and `drop` ends this
            // before either of the two is gone.
            unsafe {
                page.addObserver_forKeyPath_options_context(&observer, key, NSKeyValueObservingOptions(0), null_mut());
            }
        }
        // SAFETY: plain WebKit calls on the main thread.
        let (navigation, dialogs) = unsafe {
            let navigation = Navigation::new(page.navigationDelegate(), signals.clone(), downloads, mtm);
            page.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            let dialogs = Dialogs::new(page.UIDelegate(), mtm);
            page.setUIDelegate(Some(ProtocolObject::from_ref(&*dialogs)));
            (navigation, dialogs)
        };
        let keys = watch_keys(page.clone(), signals.clone(), Rc::clone(chords));
        Self { page, observer, observed, keys, _navigation: navigation, _dialogs: dialogs }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for key in &self.observed {
            // SAFETY: added in `attach`, once each.
            unsafe { self.page.removeObserver_forKeyPath(&self.observer, key) };
        }
        if let Some(keys) = &self.keys {
            // SAFETY: AppKit gave it for the monitor that this ends.
            unsafe { NSEvent::removeMonitor(keys) };
        }
    }
}

struct Observing {
    signals: Signals,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Observing]
    struct Observer;

    impl Observer {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            key: Option<&NSString>,
            page: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            let Some(page) = page.and_then(|page| page.downcast_ref::<WKWebView>()) else { return };
            let signal = if key.is_some_and(|key| key.isEqualToString(ns_string!("_isPlayingAudio"))) {
                // SAFETY: observed only where the property exists.
                Signal::Playing(unsafe { msg_send![page, _isPlayingAudio] })
            } else {
                // SAFETY: plain WebKit calls on the main thread.
                Signal::Progress(unsafe {
                    Progress {
                        url: page.URL().and_then(|url| url.absoluteString()).map(|url| url.to_string()).unwrap_or_default(),
                        is_loading: page.isLoading(),
                        can_go_back: page.canGoBack(),
                        can_go_forward: page.canGoForward(),
                    }
                })
            };
            let _ = self.ivars().signals.unbounded_send(signal);
        }
    }

    // SAFETY: it has no rules.
    unsafe impl NSObjectProtocol for Observer {}
);

impl Observer {
    fn new(signals: Signals, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(Observing { signals });
        // SAFETY: NSObject's initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

struct Navigating {
    wry: Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>,
    signals: Signals,
    downloads: Retained<ImageDownload>,
}

define_class!(
    // Before `wry`'s own delegate, which gets everything that this one lets
    // through or does not know.
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Navigating]
    struct Navigation;

    impl Navigation {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to(&self, selector: Sel) -> Bool {
            // SAFETY: NSObject's own method.
            let here: Bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            let wrys = || self.ivars().wry.as_ref().is_some_and(|wry| wry.respondsToSelector(selector));
            Bool::new(here.as_bool() || wrys())
        }

        #[unsafe(method(forwardingTargetForSelector:))]
        fn forward_to(&self, _: Sel) -> *mut AnyObject {
            self.ivars().wry.as_ref().map_or(null_mut(), |wry| Retained::as_ptr(wry).cast_mut().cast())
        }

        // WebKit asks for it when "Download Image" is chosen, and cancels the
        // download without it.
        #[unsafe(method(_webView:contextMenuDidCreateDownload:))]
        fn download_from_menu(&self, _: &WKWebView, download: &WKDownload) {
            let delegate = ProtocolObject::from_ref(&*self.ivars().downloads);
            // SAFETY: a plain WebKit call; `downloads` lives as long as this.
            unsafe { download.setDelegate(Some(delegate)) };
        }
    }

    // SAFETY: it has no rules.
    unsafe impl NSObjectProtocol for Navigation {}

    // SAFETY: the methods have the types that the protocol gives them.
    unsafe impl WKNavigationDelegate for Navigation {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            page: &WKWebView,
            action: &WKNavigationAction,
            decide: &Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let Some(wry) = &self.ivars().wry else { return decide.call((WKNavigationActionPolicy::Allow,)) };
            if let Some(url) = link_for_window(action) {
                let _ = self.ivars().signals.unbounded_send(Signal::NewWindow(url));
                return decide.call((WKNavigationActionPolicy::Cancel,));
            }
            // Without a frame it is for a new window, which is asked for next.
            // SAFETY: plain WebKit calls on the main thread; wry's delegate
            // has the method.
            unsafe {
                IN_FRAME.set(!action.targetFrame().is_some_and(|frame| frame.isMainFrame()));
                let () = msg_send![
                    &**wry,
                    webView: page,
                    decidePolicyForNavigationAction: action,
                    decisionHandler: decide
                ];
                IN_FRAME.set(false);
            }
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_to_start(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            self.failed(error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_to_finish(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            self.failed(error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _: &WKWebView) {
            let _ = self.ivars().signals.unbounded_send(Signal::Crashed);
        }
    }
);

/// The address of a link that was clicked in a way that asks for a window.
fn link_for_window(action: &WKNavigationAction) -> Option<String> {
    // Not the number that AppKit gives it.
    const MIDDLE: isize = 1 << 2;
    // SAFETY: plain WebKit calls on the main thread.
    unsafe {
        // Without a frame it asks for one anyway.
        if action.navigationType() != WKNavigationType::LinkActivated
            || action.targetFrame().is_none()
            || action.shouldPerformDownload()
            || !super::wants_window(action.buttonNumber() == MIDDLE, modifiers(action.modifierFlags()))
        {
            return None;
        }
        let url = action.request().URL()?.absoluteString()?.to_string();
        super::is_web(&url).then_some(url)
    }
}

impl Navigation {
    fn new(
        wry: Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>,
        signals: Signals,
        downloads: Downloads,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(Navigating { wry, signals, downloads: ImageDownload::new(downloads, mtm) });
        // SAFETY: NSObject's initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn failed(&self, error: &NSError) {
        const CANCELLED: isize = -999;
        // The address became a download, or a link that may not leave.
        const INTERRUPTED: isize = 102;
        let is_webkits = error.domain().isEqualToString(ns_string!("WebKitErrorDomain"));
        if error.code() == CANCELLED || (is_webkits && error.code() == INTERRUPTED) {
            return;
        }
        let info = error.userInfo();
        let url = info.objectForKey(ns_string!("NSErrorFailingURLKey"));
        let url = url.and_then(|url| url.downcast::<NSURL>().ok()).and_then(|url| url.absoluteString());
        let url = url.map(|url| url.to_string()).unwrap_or_default();
        let reason = error.localizedDescription().to_string();
        let _ = self.ivars().signals.unbounded_send(Signal::Failed(Failure { url, reason }));
    }
}

define_class!(
    // "Download Image" of the context menu. The other downloads are `wry`'s.
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Downloads]
    struct ImageDownload;

    // SAFETY: it has no rules.
    unsafe impl NSObjectProtocol for ImageDownload {}

    // SAFETY: the methods have the types that the protocol gives them.
    unsafe impl WKDownloadDelegate for ImageDownload {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn destination(
            &self,
            download: &WKDownload,
            response: &NSURLResponse,
            name: &NSString,
            decide: &Block<dyn Fn(*const NSURL)>,
        ) {
            let folder = std::env::home_dir().map(|home| home.join("Downloads")).unwrap_or_else(std::env::temp_dir);
            let kind = response.MIMEType().map(|kind| kind.to_string()).unwrap_or_default();
            let mut place = folder.join(super::downloads::picture_name(&name.to_string(), &kind));
            if !self.ivars().start(name_of(download), &mut place) {
                return decide.call((null(),));
            }
            let place = NSURL::fileURLWithPath(&NSString::from_str(&place.to_string_lossy()));
            decide.call((Retained::as_ptr(&place),));
        }

        #[unsafe(method(downloadDidFinish:))]
        fn finished(&self, download: &WKDownload) {
            self.ivars().end(&name_of(download), true);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn failed(&self, download: &WKDownload, _: &NSError, _: Option<&NSData>) {
            self.ivars().end(&name_of(download), false);
        }
    }
);

/// The same picture may be on its way twice, so not by its address.
fn name_of(download: &WKDownload) -> String {
    format!("picture {download:p}")
}

impl ImageDownload {
    fn new(downloads: Downloads, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(downloads);
        // SAFETY: NSObject's initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

struct Asking {
    wry: Option<Retained<ProtocolObject<dyn WKUIDelegate>>>,
}

define_class!(
    // The dialogs of JavaScript, in front of `wry`'s delegate as above.
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Asking]
    struct Dialogs;

    impl Dialogs {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to(&self, selector: Sel) -> Bool {
            // SAFETY: NSObject's own method.
            let here: Bool = unsafe { msg_send![super(self), respondsToSelector: selector] };
            let wrys = || self.ivars().wry.as_ref().is_some_and(|wry| wry.respondsToSelector(selector));
            Bool::new(here.as_bool() || wrys())
        }

        #[unsafe(method(forwardingTargetForSelector:))]
        fn forward_to(&self, _: Sel) -> *mut AnyObject {
            self.ivars().wry.as_ref().map_or(null_mut(), |wry| Retained::as_ptr(wry).cast_mut().cast())
        }
    }

    // SAFETY: it has no rules.
    unsafe impl NSObjectProtocol for Dialogs {}

    // SAFETY: the methods have the types that the protocol gives them, and
    // each calls its handler once.
    unsafe impl WKUIDelegate for Dialogs {
        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(&self, page: &WKWebView, message: &NSString, frame: &WKFrameInfo, done: &Block<dyn Fn()>) {
            let done = done.copy();
            self.ask(page, frame, message, &["OK"], None, move |_, _| done.call(()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(&self, page: &WKWebView, message: &NSString, frame: &WKFrameInfo, done: &Block<dyn Fn(Bool)>) {
            let done = done.copy();
            self.ask(page, frame, message, &["OK", "Cancel"], None, move |yes, _| done.call((Bool::new(yes),)));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            page: &WKWebView,
            message: &NSString,
            text: Option<&NSString>,
            frame: &WKFrameInfo,
            done: &Block<dyn Fn(*mut NSString)>,
        ) {
            let done = done.copy();
            let text = text.map(ToString::to_string).unwrap_or_default();
            self.ask(page, frame, message, &["OK", "Cancel"], Some(&text), move |yes, text| {
                let text = text.filter(|_| yes);
                done.call((text.as_ref().map_or(null_mut(), |text| Retained::as_ptr(text).cast_mut()),));
            });
        }
    }
);

impl Dialogs {
    fn new(wry: Option<Retained<ProtocolObject<dyn WKUIDelegate>>>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(Asking { wry });
        // SAFETY: NSObject's initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn ask(
        &self,
        page: &WKWebView,
        frame: &WKFrameInfo,
        message: &NSString,
        answers: &[&str],
        text: Option<&str>,
        done: impl Fn(bool, Option<Retained<NSString>>) + 'static,
    ) {
        let mtm = self.mtm();
        let Some(window) = page.window() else { return done(false, None) };
        let alert = NSAlert::new(mtm);
        // SAFETY: a plain WebKit call on the main thread.
        let host = unsafe { frame.securityOrigin().host() }.to_string();
        let whose = if host.is_empty() { "This page says".to_string() } else { format!("{host} says") };
        alert.setMessageText(&NSString::from_str(&whose));
        alert.setInformativeText(message);
        for answer in answers {
            alert.addButtonWithTitle(&NSString::from_str(answer));
        }
        let field = text.map(|text| {
            let field = NSTextField::textFieldWithString(&NSString::from_str(text), mtm);
            field.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(260.0, 24.0)));
            alert.setAccessoryView(Some(&field));
            alert.window().setInitialFirstResponder(Some(&field));
            field
        });
        let done = RcBlock::new(move |response: NSModalResponse| {
            done(response == NSAlertFirstButtonReturn, field.as_ref().map(|field| field.stringValue()));
        });
        alert.beginSheetModalForWindow_completionHandler(&window, Some(&done));
    }
}

/// Keys go to the page without passing GPUI's view, so they are looked at
/// before AppKit hands them out.
fn watch_keys(page: Retained<WKWebView>, signals: Signals, chords: Rc<Chords>) -> Option<Retained<AnyObject>> {
    let watch = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit gives a valid event.
        let key = unsafe { event.as_ref() };
        if !has_keyboard(&page, key) {
            return event.as_ptr();
        }
        if key.r#type() == NSEventType::FlagsChanged {
            // The page needs them as well.
            let _ = signals.unbounded_send(Signal::Modifiers(modifiers(key.modifierFlags())));
            return event.as_ptr();
        }
        match chords.press(&pressed(key)) {
            Some(keystroke) => {
                let _ = signals.unbounded_send(Signal::Key(keystroke));
                null_mut()
            }
            None => event.as_ptr(),
        }
    });
    let mask = NSEventMask::KeyDown | NSEventMask::FlagsChanged;
    // SAFETY: the handler gives back the event it got, or none.
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &watch) }
}

/// Tells a page of the click that activates its window, just before it comes.
/// Both go to the page's process in this order.
pub struct ClickWatch(Retained<AnyObject>);

impl ClickWatch {
    pub fn start(view: &wry::WebView) -> Option<Self> {
        let page: Retained<WKWebView> = Retained::into_super(view.webview());
        let watch = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit gives a valid event.
            if is_first_click(&page, unsafe { event.as_ref() }) {
                // SAFETY: a plain call on the main thread, without a handler.
                unsafe { page.evaluateJavaScript_completionHandler(ns_string!("expectFirstClick()"), None) };
            }
            event.as_ptr()
        });
        // SAFETY: the handler gives back the event it got.
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &watch) }.map(Self)
    }
}

impl Drop for ClickWatch {
    fn drop(&mut self) {
        // SAFETY: AppKit gave it for the monitor that this ends.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

fn is_first_click(page: &WKWebView, event: &NSEvent) -> bool {
    let (Some(window), Some(mtm)) = (page.window(), MainThreadMarker::new()) else { return false };
    let is_here = event.window(mtm).is_some_and(|target| Retained::as_ptr(&target) == Retained::as_ptr(&window));
    let place = page.convertPoint_fromView(event.locationInWindow(), None);
    is_here && !window.isKeyWindow() && !page.isHiddenOrHasHiddenAncestor() && page.mouse_inRect(place, page.bounds())
}

fn has_keyboard(page: &WKWebView, event: &NSEvent) -> bool {
    let (Some(window), Some(mtm)) = (page.window(), MainThreadMarker::new()) else { return false };
    let is_here = event.window(mtm).is_some_and(|target| Retained::as_ptr(&target) == Retained::as_ptr(&window));
    let responder = window.firstResponder().filter(|_| is_here);
    responder.is_some_and(|responder| responder.downcast_ref::<NSView>().is_some_and(|view| view.isDescendantOf(page)))
}

fn pressed(event: &NSEvent) -> Pressed {
    let place = place(event.keyCode());
    let with = |flags| event.charactersByApplyingModifiers(flags).map(|text| text.to_string()).unwrap_or_default();
    let is_named = place.len() > 1;
    Pressed {
        modifiers: modifiers(event.modifierFlags()),
        key: if is_named { place.into() } else { with(NSEventModifierFlags(0)).to_lowercase() },
        shifted: if is_named { place.into() } else { with(NSEventModifierFlags::Shift) },
        place,
    }
}

fn modifiers(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        control: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        shift: flags.contains(NSEventModifierFlags::Shift),
        platform: flags.contains(NSEventModifierFlags::Command),
        function: false,
    }
}

/// Apple's key codes are places on the keyboard.
fn place(code: u16) -> &'static str {
    const PLACES: &[&str] = &[
        "a",
        "s",
        "d",
        "f",
        "h",
        "g",
        "z",
        "x",
        "c",
        "v",
        "",
        "b",
        "q",
        "w",
        "e",
        "r",
        "y",
        "t",
        "1",
        "2",
        "3",
        "4",
        "6",
        "5",
        "=",
        "9",
        "7",
        "-",
        "8",
        "0",
        "]",
        "o",
        "u",
        "[",
        "i",
        "p",
        "enter",
        "l",
        "j",
        "'",
        "k",
        ";",
        "\\",
        ",",
        "/",
        "n",
        "m",
        ".",
        "tab",
        "space",
        "`",
        "backspace",
        "",
        "escape",
    ];
    match code {
        96 => "f5",
        97 => "f6",
        98 => "f7",
        99 => "f3",
        100 => "f8",
        101 => "f9",
        103 => "f11",
        109 => "f10",
        111 => "f12",
        115 => "home",
        116 => "pageup",
        117 => "delete",
        118 => "f4",
        119 => "end",
        120 => "f2",
        121 => "pagedown",
        122 => "f1",
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        _ => PLACES.get(usize::from(code)).copied().unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_have_stable_identifiers() {
        assert_eq!(identifier("work"), identifier("work"));
        assert_ne!(identifier("work"), identifier("home"));
        assert_ne!(identifier(""), [0; 16]);
    }

    #[test]
    fn key_codes_are_places() {
        for (code, name) in [(0, "a"), (18, "1"), (29, "0"), (33, "["), (36, "enter"), (53, "escape"), (126, "up")] {
            assert_eq!(place(code), name);
        }
        assert_eq!(place(500), "");
    }
}
