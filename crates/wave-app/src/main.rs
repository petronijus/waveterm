//! waveterm-next: terminals and web pages side by side in one native window.

mod backend;
mod browser;
mod layout;
mod terminal;
mod workspace;

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::workspace::Workspace;

gpui_kit::actions!([
    Copy, Paste, SplitRight, SplitDown, NewBrowser, ClosePane, FocusLeft, FocusRight, FocusUp, FocusDown, Quit,
]);

#[cfg(target_os = "macos")]
macro_rules! main_key {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! main_key {
    ($key:literal) => {
        concat!("alt-", $key)
    };
}
#[cfg(target_os = "macos")]
macro_rules! edit_key {
    ($key:literal) => {
        concat!("cmd-", $key)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! edit_key {
    ($key:literal) => {
        concat!("ctrl-shift-", $key)
    };
}

/// Wave's own shortcuts: Command on macOS, Alt elsewhere, where the terminal
/// needs Control for itself.
fn key_bindings() -> Vec<KeyBinding> {
    const PANES: Option<&str> = Some("Workspace");
    const TERMINAL: Option<&str> = Some("Terminal");
    vec![
        KeyBinding::new(main_key!("d"), SplitRight, PANES),
        KeyBinding::new(main_key!("shift-d"), SplitDown, PANES),
        KeyBinding::new(main_key!("b"), NewBrowser, PANES),
        KeyBinding::new(main_key!("w"), ClosePane, PANES),
        KeyBinding::new("ctrl-shift-left", FocusLeft, PANES),
        KeyBinding::new("ctrl-shift-right", FocusRight, PANES),
        KeyBinding::new("ctrl-shift-up", FocusUp, PANES),
        KeyBinding::new("ctrl-shift-down", FocusDown, PANES),
        KeyBinding::new(edit_key!("c"), Copy, TERMINAL),
        KeyBinding::new(edit_key!("v"), Paste, TERMINAL),
        KeyBinding::new(main_key!("q"), Quit, None),
        // GPUI Kit binds these for every window (next control, copy, context
        // menu); in a terminal they belong to the program. Its plain Ctrl-C
        // exists only on Linux and Windows.
        KeyBinding::new("tab", NoAction {}, TERMINAL),
        KeyBinding::new("shift-tab", NoAction {}, TERMINAL),
        KeyBinding::new("ctrl-c", NoAction {}, TERMINAL),
        KeyBinding::new("shift-f10", NoAction {}, TERMINAL),
    ]
}

/// On macOS the menu is also what makes the shortcuts work while a web page
/// has the keyboard.
fn menus() -> Vec<Menu> {
    vec![
        Menu::new("waveterm-next").items([MenuItem::action("Quit waveterm-next", Quit)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
        ]),
        Menu::new("Pane").items([
            MenuItem::action("Split Right", SplitRight),
            MenuItem::action("Split Down", SplitDown),
            MenuItem::action("New Browser", NewBrowser),
            MenuItem::separator(),
            MenuItem::action("Close Pane", ClosePane),
        ]),
    ]
}

/// GPUI's web views need X11 on Linux, or XWayland in a Wayland session.
fn application() -> Application {
    #[cfg(target_os = "linux")]
    return gpui_kit::platform::linux(WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    gpui_kit::application()
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    application().run(|cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        cx.bind_keys(key_bindings());
        cx.on_action(|_: &Quit, cx| {
            // The windows first, as ending wavesrv takes a moment. The last
            // one ends the app. Later, as this comes from a window that is
            // still busy with the key.
            cx.defer(|cx| {
                for window in cx.windows() {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
        });
        cx.set_menus(menus());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1200.0), px(760.0)), cx)),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Workspace::new(window, cx))).detach_and_log_err(cx);
        cx.activate(true);
    });
}
