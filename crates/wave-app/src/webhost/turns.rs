//! Work on the main thread that lets the window's messages run meanwhile, as
//! making a WebView2 does. It cannot be done in a task: GPUI runs none while one
//! is running, not even in a message loop inside of it. In a message of our own
//! everything goes on, as long as nobody holds the app, which is so in any
//! message that the main loop hands out.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_MESSAGE, PostMessageW, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WNDCLASSW,
};
use windows::core::w;

type Job = Box<dyn FnOnce()>;

thread_local! {
    static WAITING: RefCell<VecDeque<Job>> = const { RefCell::new(VecDeque::new()) };
    static IS_BUSY: Cell<bool> = const { Cell::new(false) };
    /// Gets the messages; nobody sees it, and it stays until the app ends.
    static WINDOW: Cell<Option<HWND>> = const { Cell::new(None) };
}

/// Runs `job` later, and one job after the other: the loop that waits in one
/// would otherwise run inside of that of another, and hold it up. A job that
/// cannot run is dropped.
pub fn run(job: impl FnOnce() + 'static) {
    WAITING.with_borrow_mut(|waiting| waiting.push_back(Box::new(job)));
    // SAFETY: a plain call; the window is this thread's.
    let posted = window().and_then(|window| unsafe { PostMessageW(Some(window), WM_APP, WPARAM(0), LPARAM(0)) });
    if let Err(error) = posted {
        tracing::warn!(%error, "no message for ourselves");
        drop(WAITING.with_borrow_mut(VecDeque::pop_back));
    }
}

fn window() -> windows::core::Result<HWND> {
    if let Some(window) = WINDOW.get() {
        return Ok(window);
    }
    let name = w!("WaveTurns");
    // SAFETY: plain calls. The name is static, and `on_message` is what a
    // window's procedure has to be.
    let window = unsafe {
        let instance = GetModuleHandleW(None)?.into();
        let class =
            WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: instance, lpszClassName: name, ..Default::default() };
        RegisterClassW(&class);
        let (style, parent) = (WINDOW_STYLE::default(), Some(HWND_MESSAGE));
        CreateWindowExW(WINDOW_EX_STYLE::default(), name, None, style, 0, 0, 0, 0, parent, None, Some(instance), None)?
    };
    WINDOW.set(Some(window));
    Ok(window)
}

/// # Safety
/// Only Windows calls it, on the thread of the window.
unsafe extern "system" fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if message != WM_APP {
        // SAFETY: what came in goes on as it is.
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    }
    // Else a job is waiting further up, and goes on to this one when it is done.
    if !IS_BUSY.replace(true) {
        while let Some(job) = WAITING.with_borrow_mut(VecDeque::pop_front) {
            job();
        }
        IS_BUSY.set(false);
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

    use super::run;

    fn pump() {
        let mut message = MSG::default();
        // SAFETY: plain calls on the thread that owns the window.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: as above.
            unsafe { DispatchMessageW(&message) };
        }
    }

    #[test]
    fn a_job_that_runs_messages_holds_the_next_one_back() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let note = |text: &'static str| {
            let seen = Rc::clone(&seen);
            move || seen.borrow_mut().push(text)
        };
        let (starts, ends) = (note("first starts"), note("first ends"));
        run(move || {
            starts();
            pump();
            ends();
        });
        run(note("second"));
        assert!(seen.borrow().is_empty());
        pump();
        assert_eq!(*seen.borrow(), ["first starts", "first ends", "second"]);
    }
}
