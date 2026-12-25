//! What a terminal or the system sends to end the app: SIGINT, SIGTERM and
//! SIGHUP, and on Windows the same from a console. The app ends in order then,
//! without a question, so that `wavesrv` stores what it has and an update that
//! waits is put in place. The end of a session on Windows comes to GPUI's own
//! window, which quits the app the same way.

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::*;

use crate::windows;

pub fn start(cx: &mut App) {
    let (sender, mut asked) = unbounded();
    if let Err(error) = system::watch(sender) {
        return tracing::warn!(%error, "a signal will end the app at once");
    }
    cx.spawn(async move |cx| {
        while let Some(signal) = asked.next().await {
            tracing::info!(signal, "the app is told to end");
            cx.update(windows::quit_now);
        }
    })
    .detach();
}

#[cfg(unix)]
mod system {
    use std::io;
    use std::thread;

    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;

    use super::UnboundedSender;

    pub fn watch(sender: UnboundedSender<i32>) -> io::Result<()> {
        let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
        // It sleeps in the system until there is one.
        let body = move || signals.forever().for_each(|signal| drop(sender.unbounded_send(signal)));
        thread::Builder::new().name("signals".into()).spawn(body).map(drop)
    }
}

#[cfg(windows)]
mod system {
    use std::io;
    use std::sync::OnceLock;
    use std::thread;

    use ::windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
    use ::windows::core::BOOL;

    use super::UnboundedSender;

    static SENDER: OnceLock<UnboundedSender<i32>> = OnceLock::new();

    pub fn watch(sender: UnboundedSender<i32>) -> io::Result<()> {
        let _ = SENDER.set(sender);
        // SAFETY: the function lives as long as the program.
        unsafe { SetConsoleCtrlHandler(Some(on_event), true) }.map_err(io::Error::from)
    }

    /// On a thread that the system makes for it.
    unsafe extern "system" fn on_event(event: u32) -> BOOL {
        if let Some(sender) = SENDER.get() {
            let _ = sender.unbounded_send(event as i32);
        }
        if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
            return true.into();
        }
        // The console closes, or the user leaves: the system ends the program
        // as soon as this returns, and after some seconds in any case.
        loop {
            thread::park();
        }
    }
}
