//! The window of the global hotkey, which comes to the display with the
//! pointer and goes out of sight, neither of which GPUI can do.
//!
//! macOS and Windows tell GPUI of a change at once, so nothing here may run
//! while the app is borrowed. On Linux it is a connection of its own to the X
//! server; Wayland lets no program hide or move its windows, and there the
//! window is minimized instead.

use std::time::Duration;

use gpui_kit::*;

#[cfg(target_os = "linux")]
use linux as native;
#[cfg(target_os = "macos")]
use macos as native;
#[cfg(target_os = "windows")]
use windows as native;

/// As Wave waits.
const LONGEST: Duration = Duration::from_secs(2);

pub struct Summoned(native::Handle);

impl Summoned {
    /// None where the system leaves it to the user.
    pub fn of(window: &Window) -> Option<Self> {
        native::Handle::of(window).map(Self)
    }

    /// Whether it is there afterwards. It still has to get the keyboard.
    pub async fn toggle(self) -> bool {
        self.run(|window| match window.is_visible() {
            true => {
                window.hide();
                false
            }
            false => {
                window.show(true);
                true
            }
        })
        .await
    }

    /// Where it was.
    pub async fn show(self) {
        self.run(|window| window.show(false)).await;
    }

    #[cfg(target_os = "linux")]
    async fn run<T: Send + 'static>(self, act: impl FnOnce(&native::Handle) -> T + Send + 'static) -> T {
        blocking::unblock(move || act(&self.0)).await
    }

    #[cfg(not(target_os = "linux"))]
    fn run<T>(self, act: impl FnOnce(&native::Handle) -> T) -> impl Future<Output = T> {
        std::future::ready(act(&self.0))
    }
}

/// A window in full screen can be neither hidden nor moved everywhere. Returns
/// when the system is done with it, or takes too long.
pub async fn leave_full_screen(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    #[cfg(target_os = "macos")]
    let left = cx.update(|cx| handle.update(cx, |_, window, _| macos::left_full_screen(window)).ok().flatten());
    let _ = cx.update(|cx| handle.update(cx, |_, window, _| window.toggle_fullscreen()));
    #[cfg(target_os = "macos")]
    if let Some(left) = left {
        // It says that it is over before its animation ends.
        let longest = cx.background_executor().timer(LONGEST);
        futures::future::select(left, Box::pin(longest)).await;
    }
    #[cfg(not(target_os = "macos"))]
    {
        const STEP: Duration = Duration::from_millis(20);
        let is_full = |cx: &mut AsyncApp| {
            cx.update(|cx| handle.update(cx, |_, window, _| window.is_fullscreen()).unwrap_or_default())
        };
        let mut waited = Duration::ZERO;
        while waited < LONGEST && is_full(cx) {
            cx.background_executor().timer(STEP).await;
            waited += STEP;
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::Cell;
    use std::ptr::NonNull;

    use block2::RcBlock;
    use futures::channel::oneshot::{self, Receiver};
    use gpui_kit::{Bounds, Pixels, Window, point, px, size};
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_app_kit::{NSApplication, NSEvent, NSScreen, NSView, NSWindow, NSWindowDidExitFullScreenNotification};
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use crate::placement;

    pub struct Handle(Retained<NSWindow>, MainThreadMarker);

    impl Handle {
        pub fn of(window: &Window) -> Option<Self> {
            Some(Self(window_of(window)?, MainThreadMarker::new()?))
        }

        pub fn is_visible(&self) -> bool {
            self.0.isVisible() && !self.0.isMiniaturized()
        }

        /// The application used before gets the keyboard when nothing else of
        /// ours is left.
        pub fn hide(&self) {
            self.0.orderOut(None);
            let app = NSApplication::sharedApplication(self.1);
            if !app.windows().iter().any(|window| window.isVisible() && window.canBecomeMainWindow()) {
                app.hide(None);
            }
        }

        pub fn show(&self, at_pointer: bool) {
            if at_pointer {
                self.move_to_pointer();
            }
            let app = NSApplication::sharedApplication(self.1);
            if app.isHidden() {
                app.unhide(None);
            }
            if self.0.isMiniaturized() {
                self.0.deminiaturize(None);
            }
        }

        fn move_to_pointer(&self) {
            let screens = NSScreen::screens(self.1);
            let pointer = NSEvent::mouseLocation();
            let Some(to) = screens.iter().find(|screen| contains(screen.frame(), pointer)) else { return };
            let own = self.0.frame();
            // A hidden window is on no screen as far as AppKit is concerned.
            let shared = |screen: &NSScreen| shared_area(screen.frame(), own);
            let Some(from) = screens.iter().max_by(|a, b| shared(a).total_cmp(&shared(b))) else { return };
            if from != to {
                let moved = placement::moved(flipped(own), flipped(from.visibleFrame()), flipped(to.visibleFrame()));
                self.0.setFrame_display(back(moved), true);
            }
        }
    }

    fn window_of(window: &Window) -> Option<Retained<NSWindow>> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
        // SAFETY: GPUI's view lives as long as the window, which is borrowed here,
        // and this is the main thread, the only one that has a `Window`.
        let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
        view.window()
    }

    /// Resolves when the window has left full screen for the next time.
    pub fn left_full_screen(window: &Window) -> Option<Receiver<()>> {
        let window = window_of(window)?;
        let (sender, left) = oneshot::channel();
        let sender = Cell::new(Some(sender));
        let observer = std::rc::Rc::new(Cell::new(None::<Retained<ProtocolObject<dyn NSObjectProtocol>>>));
        let own = observer.clone();
        let on_left = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(());
            }
            if let Some(observer) = own.take() {
                // SAFETY: it is what the center gave for this block.
                unsafe { NSNotificationCenter::defaultCenter().removeObserver((*observer).as_ref()) };
            }
        });
        // SAFETY: AppKit posts it on the main thread, where the block stays: no
        // queue is given. The object is the window, as the notification's is.
        let added = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidExitFullScreenNotification),
                Some(&window),
                None,
                &on_left,
            )
        };
        observer.set(Some(added));
        Some(left)
    }

    fn contains(area: NSRect, at: NSPoint) -> bool {
        let (right, top) = (area.origin.x + area.size.width, area.origin.y + area.size.height);
        // The top row of a screen has the position of its upper edge.
        (area.origin.x..right).contains(&at.x) && at.y > area.origin.y && at.y <= top
    }

    fn shared_area(a: NSRect, b: NSRect) -> f64 {
        let side = |a: f64, a_size: f64, b: f64, b_size: f64| ((a + a_size).min(b + b_size) - a.max(b)).max(0.0);
        side(a.origin.x, a.size.width, b.origin.x, b.size.width)
            * side(a.origin.y, a.size.height, b.origin.y, b.size.height)
    }

    /// AppKit counts upwards.
    fn flipped(area: NSRect) -> Bounds<Pixels> {
        let top = -(area.origin.y + area.size.height);
        Bounds::new(
            point(px(area.origin.x as f32), px(top as f32)),
            size(px(area.size.width as f32), px(area.size.height as f32)),
        )
    }

    fn back(area: Bounds<Pixels>) -> NSRect {
        let size = NSSize::new(area.size.width.into(), area.size.height.into());
        NSRect::new(NSPoint::new(area.origin.x.into(), -f64::from(area.origin.y) - size.height), size)
    }

    #[cfg(test)]
    mod tests {
        use objc2_foundation::{NSPoint, NSRect, NSSize};

        use super::{back, contains, flipped, shared_area};

        fn at(x: f64, y: f64, width: f64, height: f64) -> NSRect {
            NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
        }

        #[test]
        fn a_place_survives_the_way_to_gpuis_coordinates_and_back() {
            let place = at(-300.0, 200.0, 800.0, 500.0);
            assert_eq!(back(flipped(place)), place);
        }

        #[test]
        fn screens_side_by_side_share_no_point() {
            let (left, right) = (at(0.0, 0.0, 100.0, 100.0), at(100.0, 0.0, 100.0, 100.0));
            let edge = NSPoint::new(100.0, 100.0);
            assert!(!contains(left, edge) && contains(right, edge));
            assert!(shared_area(left, at(90.0, 0.0, 50.0, 50.0)) < shared_area(right, at(90.0, 0.0, 50.0, 50.0)));
        }
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use ::windows::Win32::Foundation::{HWND, POINT, RECT};
    use ::windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    };
    use ::windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, IsIconic, IsWindowVisible, IsZoomed, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOW,
        SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow,
    };
    use gpui_kit::{Bounds, Pixels, Window, point, px, size};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use crate::placement;

    /// A window that is gone meanwhile is an error of the call, and no more.
    pub struct Handle(HWND);

    impl Handle {
        pub fn of(window: &Window) -> Option<Self> {
            let handle = HasWindowHandle::window_handle(window).ok()?;
            let RawWindowHandle::Win32(handle) = handle.as_raw() else { return None };
            Some(Self(HWND(handle.hwnd.get() as *mut _)))
        }

        pub fn is_visible(&self) -> bool {
            // SAFETY: they only ask, and take any handle.
            unsafe { IsWindowVisible(self.0).as_bool() && !IsIconic(self.0).as_bool() }
        }

        pub fn hide(&self) {
            // SAFETY: on the thread of the window, with the app not borrowed.
            let _ = unsafe { ShowWindow(self.0, SW_HIDE) };
        }

        pub fn show(&self, at_pointer: bool) {
            if at_pointer && self.move_to_pointer().is_some() {
                return;
            }
            // SAFETY: as in `hide`.
            unsafe {
                let _ = ShowWindow(self.0, if IsIconic(self.0).as_bool() { SW_RESTORE } else { SW_SHOW });
            }
        }

        /// Shows it there too, or does nothing when it is there already.
        fn move_to_pointer(&self) -> Option<()> {
            let mut pointer = POINT::default();
            // SAFETY: as in `hide`; what they write to lives here.
            let (from, to) = unsafe {
                GetCursorPos(&mut pointer).ok()?;
                let to = MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST);
                (MonitorFromWindow(self.0, MONITOR_DEFAULTTONEAREST), to)
            };
            if from == to {
                return None;
            }
            let (from, to) = (work_area(from)?, work_area(to)?);
            // SAFETY: as in `hide`.
            unsafe {
                let is_maximized = IsZoomed(self.0).as_bool();
                // A minimized or maximized window has no place of its own.
                let _ = ShowWindow(self.0, SW_SHOWNORMAL);
                let old = self.bounds()?;
                // The other display may have another scale, by which the system
                // resizes the window as soon as it gets there.
                self.place(Bounds::new(to.origin, old.size));
                let scale = self.bounds()?.size.width / old.size.width;
                let scaled = |area: Bounds<Pixels>| area.map(|side| side * scale);
                self.place(placement::moved(scaled(old), scaled(from), to));
                if is_maximized {
                    let _ = ShowWindow(self.0, SW_MAXIMIZE);
                }
            }
            Some(())
        }

        fn bounds(&self) -> Option<Bounds<Pixels>> {
            let mut place = RECT::default();
            // SAFETY: what it writes to lives here.
            unsafe { GetWindowRect(self.0, &mut place) }.ok()?;
            Some(bounds(place))
        }

        fn place(&self, area: Bounds<Pixels>) {
            let [x, y, width, height] =
                [area.origin.x, area.origin.y, area.size.width, area.size.height].map(|side| f32::from(side) as i32);
            // SAFETY: as in `hide`.
            let placed = unsafe { SetWindowPos(self.0, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE) };
            if let Err(error) = placed {
                tracing::warn!(%error, "the window cannot be moved");
            }
        }
    }

    fn work_area(monitor: HMONITOR) -> Option<Bounds<Pixels>> {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: what it writes to lives here and has its size in it.
        unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then(|| bounds(info.rcWork))
    }

    fn bounds(area: RECT) -> Bounds<Pixels> {
        let side = |side: i32| px(side as f32);
        Bounds::new(
            point(side(area.left), side(area.top)),
            size(side(area.right - area.left), side(area.bottom - area.top)),
        )
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::error::Error;

    use gpui_kit::{Bounds, Pixels, Window, point, px, size};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection as _;
    use x11rb::properties::{WmSizeHints, WmSizeHintsSpecification};
    use x11rb::protocol::randr::ConnectionExt as _;
    use x11rb::protocol::xproto::{
        AtomEnum, ConfigureWindowAux, ConnectionExt as _, EventMask, MapState, UNMAP_NOTIFY_EVENT, UnmapNotifyEvent,
    };
    use x11rb::rust_connection::RustConnection;

    use crate::placement;

    type Result<T> = std::result::Result<T, Box<dyn Error>>;

    /// The window's number, which is the same for every client.
    pub struct Handle(u32);

    impl Handle {
        pub fn of(window: &Window) -> Option<Self> {
            let handle = HasWindowHandle::window_handle(window).ok()?;
            match handle.as_raw() {
                RawWindowHandle::Xcb(handle) => Some(Self(handle.window.get())),
                _ => None,
            }
        }

        pub fn is_visible(&self) -> bool {
            self.with("ask for", Self::is_shown).unwrap_or(true)
        }

        pub fn hide(&self) {
            self.with("hide", Self::withdraw);
        }

        pub fn show(&self, at_pointer: bool) {
            self.with("show", |window, server| window.map(at_pointer, server));
        }

        fn with<T>(&self, what: &str, act: impl FnOnce(&Self, &Server) -> Result<T>) -> Option<T> {
            Server::connect()
                .and_then(|server| act(self, &server))
                .inspect_err(|error| tracing::warn!(%error, "cannot {what} the window"))
                .ok()
        }

        fn is_shown(&self, server: &Server) -> Result<bool> {
            let is_mapped = server.x.get_window_attributes(self.0)?.reply()?.map_state == MapState::VIEWABLE;
            // Some window managers leave a minimized window mapped.
            let hidden = server.atom("_NET_WM_STATE_HIDDEN")?;
            Ok(is_mapped && !server.numbers(self.0, "_NET_WM_STATE", AtomEnum::ATOM.into())?.contains(&hidden))
        }

        /// ICCCM 4.1.4: the message is for a window manager that did not have the
        /// window mapped itself.
        fn withdraw(&self, server: &Server) -> Result<()> {
            server.x.unmap_window(self.0)?;
            let gone = UnmapNotifyEvent {
                response_type: UNMAP_NOTIFY_EVENT,
                sequence: 0,
                event: server.root,
                window: self.0,
                from_configure: false,
            };
            let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            server.x.send_event(false, server.root, to, gone)?;
            server.finish()
        }

        fn map(&self, at_pointer: bool, server: &Server) -> Result<()> {
            let own = server.bounds(self.0)?;
            let moved = if at_pointer { server.at_pointer(own)? } else { None };
            let place = moved.unwrap_or(own);
            // A window manager gives a window that comes back a new place, unless
            // the user chose this one.
            let [x, y, width, height] = [place.origin.x, place.origin.y, place.size.width, place.size.height]
                .map(|side| f32::from(side) as i32);
            let mut hints = WmSizeHints::get_normal_hints(&server.x, self.0)?.reply()?.unwrap_or_default();
            hints.position = Some((WmSizeHintsSpecification::UserSpecified, x, y));
            hints.set_normal_hints(&server.x, self.0)?;
            server.x.map_window(self.0)?;
            if moved.is_some() {
                let place = ConfigureWindowAux::new().x(x).y(y).width(width as u32).height(height as u32);
                server.x.configure_window(self.0, &place)?;
            }
            server.finish()
        }
    }

    struct Server {
        x: RustConnection,
        root: u32,
    }

    impl Server {
        fn connect() -> Result<Self> {
            let (x, screen) = RustConnection::connect(None)?;
            let root = x.setup().roots[screen].root;
            Ok(Self { x, root })
        }

        fn atom(&self, name: &str) -> Result<u32> {
            Ok(self.x.intern_atom(false, name.as_bytes())?.reply()?.atom)
        }

        fn numbers(&self, window: u32, property: &str, kind: u32) -> Result<Vec<u32>> {
            let property = self.x.get_property(false, window, self.atom(property)?, kind, 0, 1024)?.reply()?;
            Ok(property.value32().into_iter().flatten().collect())
        }

        fn bounds(&self, window: u32) -> Result<Bounds<Pixels>> {
            let extent = self.x.get_geometry(window)?.reply()?;
            let at = self.x.translate_coordinates(window, self.root, 0, 0)?.reply()?;
            Ok(bounds(at.dst_x.into(), at.dst_y.into(), extent.width.into(), extent.height.into()))
        }

        /// Where a window goes when the pointer is on another monitor.
        fn at_pointer(&self, own: Bounds<Pixels>) -> Result<Option<Bounds<Pixels>>> {
            let pointer = self.x.query_pointer(self.root)?.reply()?;
            let pointer = point(px(pointer.root_x.into()), px(pointer.root_y.into()));
            let monitors: Vec<_> = self.x.randr_get_monitors(self.root, true)?.reply()?.monitors;
            let monitors = monitors
                .iter()
                .map(|monitor| bounds(monitor.x.into(), monitor.y.into(), monitor.width.into(), monitor.height.into()));
            let monitors: Vec<_> = monitors.collect();
            let shared = |monitor: &Bounds<Pixels>| {
                let shared = monitor.intersect(&own).size;
                f32::from(shared.width).max(0.0) * f32::from(shared.height).max(0.0)
            };
            let from = monitors.iter().max_by(|a, b| shared(a).total_cmp(&shared(b)));
            let to = monitors.iter().find(|monitor| monitor.contains(&pointer));
            let (Some(from), Some(to)) = (from, to) else { return Ok(None) };
            if from == to {
                return Ok(None);
            }
            // One area for all monitors, without bars at the outer edges.
            let desktop = self.numbers(self.root, "_NET_CURRENT_DESKTOP", AtomEnum::CARDINAL.into())?;
            let desktop = desktop.first().map_or(0, |desktop| *desktop as usize);
            let areas = self.numbers(self.root, "_NET_WORKAREA", AtomEnum::CARDINAL.into())?;
            let area = areas.as_chunks::<4>().0.get(desktop);
            let area = area.map(|side| side.map(|side| side as i32)).map(|[x, y, w, h]| bounds(x, y, w, h));
            let free = |monitor: &Bounds<Pixels>| {
                area.map(|area| area.intersect(monitor)).filter(|free| !free.is_empty()).unwrap_or(*monitor)
            };
            Ok(Some(placement::moved(own, free(from), free(to))))
        }

        /// The window manager has heard of everything before anyone else asks it
        /// for something.
        fn finish(&self) -> Result<()> {
            self.x.get_input_focus()?.reply()?;
            Ok(())
        }
    }

    /// Reaches no number that `f32` does not have.
    fn bounds(x: i32, y: i32, width: i32, height: i32) -> Bounds<Pixels> {
        let [x, y, width, height] = [x, y, width, height].map(|side| px(side as f32));
        Bounds::new(point(x, y), size(width, height))
    }
}
