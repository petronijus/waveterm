//! Wave: terminals and web pages side by side in one native window.

// A release build on Windows opens no console beside its window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod aipanel;
mod appclient;
mod appmenu;
mod assets;
mod backend;
mod background;
mod badges;
mod builder;
mod capture;
mod changelog;
mod connections;
mod dialogs;
mod files;
mod flight;
mod hotkey;
mod http;
mod icons;
mod instance;
mod keys;
mod layout;
mod logging;
mod markdown;
mod menu;
mod notify;
mod onboarding;
mod open;
mod package;
mod pane;
mod picture;
mod placement;
mod sidebar;
mod signals;
mod state;
mod suggestions;
mod summon;
mod syncmenu;
mod tab;
mod tabbar;
mod tabclient;
mod theme;
mod updater;
mod vault;
mod views;
mod webhost;
mod window;
mod windows;
mod workspaces;
mod zoom;

use gpui_kit::*;

use crate::aipanel::NewChat;
use crate::instance::Claim;
use crate::state::AppState;
use crate::updater::Updater;

gpui_kit::actions!([Copy, Paste, Quit]);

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

/// The keys that are not in Wave's configuration; those are in [`keys`].
fn key_bindings() -> Vec<KeyBinding> {
    const TERMINAL: Option<&str> = Some("Terminal");
    let mut keys = vec![
        KeyBinding::new(edit_key!("c"), Copy, TERMINAL),
        KeyBinding::new(edit_key!("v"), Paste, TERMINAL),
        KeyBinding::new(main_key!("k"), NewChat, None),
        // It clears a terminal.
        KeyBinding::new(main_key!("k"), NoAction {}, TERMINAL),
        KeyBinding::new(main_key!("q"), Quit, None),
        KeyBinding::new(main_key!("s"), views::SaveConfig, Some("Config")),
        // GPUI Kit binds these for every window (next control, copy, context
        // menu); in a terminal they belong to the program. Its plain Ctrl-C
        // exists only on Linux and Windows.
        KeyBinding::new("tab", NoAction {}, TERMINAL),
        KeyBinding::new("shift-tab", NoAction {}, TERMINAL),
        KeyBinding::new("ctrl-c", NoAction {}, TERMINAL),
        KeyBinding::new("shift-f10", NoAction {}, TERMINAL),
    ];
    keys.extend(appmenu::key_bindings());
    keys
}

/// GPUI's web views need X11 on Linux, or XWayland in a Wayland session.
fn application() -> Application {
    #[cfg(target_os = "linux")]
    return gpui_kit::platform::linux(WindowingModes::X11);
    #[cfg(not(target_os = "linux"))]
    gpui_kit::application()
}

/// Another copy has the data and does not answer. Without that one's log, as
/// two cannot write it.
fn refuse() {
    let text = format!("{} runs already, but does not answer. End it and try again.", package::NAME);
    eprintln!("{text}");
    application().with_assets(assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        theme::start(cx);
        cx.bind_keys([KeyBinding::new(main_key!("q"), Quit, None)]);
        cx.on_action(|_: &Quit, _| std::process::exit(1));
        cx.on_window_closed(|_, _| std::process::exit(1)).detach();
        windows::show_problem(text.into(), cx);
    });
}

fn main() {
    // This program is its own guard too.
    blackbox::guard_if_asked();
    if std::env::args().nth(1).is_some_and(|argument| argument == "--version") {
        return println!("{} {}", package::NAME, package::VERSION);
    }
    let data = backend::data_directory();
    let instance = match data.as_ref().map(|data| instance::claim(data, instance::PATIENCE)) {
        Ok(Claim::First(instance)) => Some(instance),
        Ok(Claim::Handed) => return,
        Ok(Claim::Silent) => return refuse(),
        // There is nothing to share. The backend says what is wrong.
        Err(_) => None,
    };
    let data = data.unwrap_or_default();
    logging::start(&data);
    let reports = flight::start(&data);
    let app = application().with_assets(assets::Assets);
    app.on_reopen(windows::reopen);
    let (sender, addresses) = futures::channel::mpsc::unbounded();
    app.on_open_urls(move |addresses| {
        let _ = sender.unbounded_send(addresses);
    });
    app.run(move |cx| {
        cx.set_app_identity(package::ID, package::NAME);
        gpui_kit::init(cx);
        signals::start(cx);
        http::init(cx);
        menu::init(cx);
        AppState::start(cx);
        flight::init(reports, cx);
        Updater::start(&data, cx);
        cx.on_system_notification_response(|response, cx| {
            updater::on_notification(&response, cx);
            flight::on_notification(&response, cx);
            notify::on_response(&response, cx);
        });
        keys::init(cx);
        cx.bind_keys(key_bindings());
        cx.bind_keys(views::preview::key_bindings());
        views::init(cx);
        builder::init(cx);
        cx.on_action(|_: &Quit, cx| windows::quit(cx));
        appmenu::init(cx);
        windows::init(cx);
        if let Some(instance) = instance {
            instance.serve(cx);
        }
        open::start(addresses, cx);
    });
}
