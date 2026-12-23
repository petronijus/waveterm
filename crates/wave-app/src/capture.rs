//! A picture of a part of our own window, web pages included, for Wave AI.
//!
//! macOS gives a program what it shows itself without the user's consent to
//! record the screen, as long as the window is on it: in the UI check, whose
//! window never is, macOS refuses. GPUI's own drawing would lack the native views.

use gpui_kit::*;

/// `area` of the window as a `data:` URL with a PNG.
#[cfg(target_os = "macos")]
pub fn capture(window: &Window, area: Bounds<Pixels>) -> impl Future<Output = Result<String, String>> + use<> {
    macos::capture(window, area)
}

#[cfg(not(target_os = "macos"))]
pub fn capture(_: &Window, _: Bounds<Pixels>) -> impl Future<Output = Result<String, String>> + use<> {
    std::future::ready(Err("pictures of a block are only possible on macOS".to_string()))
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::Mutex;

    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;
    use block2::RcBlock;
    use futures::channel::oneshot::{self, Sender};
    use gpui_kit::{Bounds, Pixels, Window};
    use objc2::rc::Retained;
    use objc2::{AnyThread as _, available};
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSView};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGImage;
    use objc2_foundation::{NSDictionary, NSError};
    use objc2_screen_capture_kit::{SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    type Picture = Result<Vec<u8>, String>;

    /// Answers once, from whatever thread the system calls back on.
    struct Answer(Mutex<Option<Sender<Picture>>>);

    impl Answer {
        fn give(&self, picture: Picture) {
            let sender = self.0.lock().ok().and_then(|mut sender| sender.take());
            if let Some(sender) = sender {
                // Nobody waits any more, otherwise.
                let _ = sender.send(picture);
            }
        }
    }

    pub fn capture(window: &Window, area: Bounds<Pixels>) -> impl Future<Output = Result<String, String>> + use<> {
        let (sender, receiver) = oneshot::channel();
        let answer = Answer(Mutex::new(Some(sender)));
        match number_of(window) {
            _ if !available!(macos = 14.4) => answer.give(Err("pictures of a block need macOS 14.4".into())),
            Some(number) => request(number, area, window.scale_factor(), answer),
            None => answer.give(Err("the window has no number".into())),
        }
        async move {
            let picture = receiver.await.map_err(|_| "macOS did not answer".to_string())??;
            Ok(format!("data:image/png;base64,{}", BASE64_STANDARD.encode(picture)))
        }
    }

    fn number_of(window: &Window) -> Option<u32> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
        // SAFETY: GPUI's view lives as long as the window, which is borrowed here,
        // and this is the main thread, the only one that has a `Window`.
        let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
        u32::try_from(view.window()?.windowNumber()).ok()
    }

    fn request(number: u32, area: Bounds<Pixels>, scale: f32, answer: Answer) {
        let (x, y) = (f64::from(area.origin.x), f64::from(area.origin.y));
        let (width, height) = (f64::from(area.size.width), f64::from(area.size.height));
        let answer = std::sync::Arc::new(answer);
        let found = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: the system passes a valid object or null, for as long as this runs.
            let Some(content) = (unsafe { content.as_ref() }) else { return answer.give(Err(describe(error))) };
            // SAFETY: these only read what the object holds.
            let window = unsafe { content.windows() }.iter().find(|window| unsafe { window.windowID() } == number);
            let Some(window) = window else { return answer.give(Err("macOS does not know the window".into())) };
            // SAFETY: the objects are new and nobody else has them yet; the sizes are positive.
            let (filter, options) = unsafe {
                let filter = SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window);
                let options = SCStreamConfiguration::new();
                options.setSourceRect(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
                options.setWidth((width * f64::from(scale)).round().max(1.0) as usize);
                options.setHeight((height * f64::from(scale)).round().max(1.0) as usize);
                options.setIgnoreShadowsSingleWindow(true);
                options.setShowsCursor(false);
                (filter, options)
            };
            let answer = std::sync::Arc::clone(&answer);
            let taken = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                // SAFETY: as above.
                let image = unsafe { image.as_ref() };
                answer.give(image.map_or_else(|| Err(describe(error)), to_png));
            });
            // SAFETY: the class exists since macOS 14, which was checked; it copies the block.
            unsafe {
                SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                    &filter,
                    &options,
                    Some(&taken),
                );
            }
        });
        // SAFETY: the method exists since macOS 14.4, which was checked; it copies the block.
        unsafe { SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&found) };
    }

    fn to_png(image: &CGImage) -> Picture {
        let picture: Retained<NSBitmapImageRep> = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
        // SAFETY: no property is given, so none has the wrong type.
        let png =
            unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) };
        png.map(|png| png.to_vec()).ok_or_else(|| "the picture could not be written as PNG".into())
    }

    fn describe(error: *mut NSError) -> String {
        // SAFETY: the system passes a valid error or null, for as long as its caller runs.
        let error = unsafe { error.as_ref() };
        error.map_or_else(|| "macOS gave no picture".into(), |error| error.localizedDescription().to_string())
    }
}
