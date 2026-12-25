//! The application's windows. Each shows one window object of Wave's store,
//! which knows its workspace and its place on the screen.

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use futures::channel::oneshot;
use gpui_kit::component::TitleBar;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};
use wave_backend::rpc::{Client as ClientObject, Tab, Window as WindowObject, Workspace};
use wave_backend::{Client, ORef, RpcError};

use crate::dialogs::{self, Question};
use crate::state::{AppEvent, AppState, ObjectUpdate, Status, call};
use crate::summon::{self, Summoned};
use crate::window::{AppWindow, Problem};
use crate::{appclient, appmenu, badges, connections, hotkey, notify, placement, theme, zoom};

/// The display a window was on, in the metadata of its object: on macOS a
/// position alone does not say it.
pub const DISPLAY_KEY: &str = "next:display";
/// Set by who starts the app from a script.
const NO_CONFIRM_QUIT: &str = "WAVETERM_NOCONFIRMQUIT";

struct Open {
    id: SharedString,
    /// None while the system opens it.
    shown: Option<(AnyWindowHandle, WeakEntity<AppWindow>)>,
}

type Then = Box<dyn FnOnce(&mut AppWindow, &mut Window, &mut Context<AppWindow>)>;

#[derive(Default)]
struct Windows {
    /// The one that had the keyboard last comes first.
    open: Vec<Open>,
    /// More will be opened, or the app ends anyway: no windows is no reason to
    /// end it.
    is_busy: bool,
    is_quitting: bool,
    /// The one of the global hotkey: the first of the app, and when that is
    /// closed, the next one that opens.
    summoned: Option<SharedString>,
    /// The hotkey hid it.
    is_away: bool,
    /// Before the hotkey hid it.
    was_fullscreen: bool,
    is_toggling: bool,
    _events: Vec<Subscription>,
}

impl Global for Windows {}

impl Windows {
    /// Unless it is open.
    fn forget_summoned(&mut self) {
        if !self.open.iter().any(|open| Some(&open.id) == self.summoned.as_ref()) {
            (self.summoned, self.is_away, self.was_fullscreen) = (None, false, false);
        }
    }
}

/// All that a window needs to show itself.
pub struct Stored {
    pub window: WindowObject,
    pub workspace: Workspace,
    pub tabs: Vec<Tab>,
}

pub fn init(cx: &mut App) {
    cx.set_quit_mode(QuitMode::Explicit);
    let state = AppState::entity(cx);
    let events = vec![
        cx.subscribe(&state, |state, event, cx| match event {
            AppEvent::Status => match state.read(cx).status() {
                Status::Starting => {}
                Status::Failed(reason) => show_problem(format!("Wave's backend does not run: {reason}").into(), cx),
                Status::Running { .. } => launch(cx),
            },
            AppEvent::Asked { what, data } => on_asked(what, data, cx),
            AppEvent::Reconnected => catch_up(cx),
            _ => {}
        }),
        cx.on_window_closed(|cx, _| on_closed(cx)),
        cx.on_system_wake(connections::system_resumed),
    ];
    cx.set_global(Windows { _events: events, ..Default::default() });
}

/// Reads what the windows show again, and tells of it as if it had changed.
fn catch_up(cx: &mut App) {
    let mut names = Vec::new();
    for (_, view) in all(cx) {
        if let Some(view) = view.upgrade() {
            view.read(cx).objects(&mut names, cx);
        }
    }
    // In order with the changes that still wait, so that it is not older.
    let found = change(cx, "read the windows again", move |client| {
        let read = |name: &ORef| Some((name.clone(), client.object::<Value>(&name.otype, &name.oid).ok()?));
        Ok(names.iter().filter_map(read).collect::<Vec<_>>())
    });
    cx.spawn(async move |cx| {
        let Ok(found) = found.await else { return };
        cx.update(|cx| {
            AppState::entity(cx).update(cx, |_, cx| {
                for (ORef { otype, oid }, value) in found {
                    let value = Arc::new(value);
                    cx.emit(AppEvent::Object(ObjectUpdate { otype: otype.into(), oid: oid.into(), value }));
                }
            });
        });
    })
    .detach();
}

/// In a window of its own, as there is no other.
pub fn show_problem(reason: SharedString, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(None, placement::MIN_SIZE, cx)),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Problem(reason))).detach_and_log_err(cx);
    cx.activate(true);
}

/// Opens the windows of the last time. The one used last comes last, on top.
fn launch(cx: &mut App) {
    let Some(client) = AppState::client(cx) else { return };
    badges::start(&client, cx);
    appclient::start(cx);
    notify::start(cx);
    hotkey::start(cx);
    let config = AppState::config(cx);
    let all = config.settings.window_restoreallwindows;
    let is_fullscreen = config.settings.window_fullscreenonlaunch;
    let stored = call(&client, move |client| {
        let own: ClientObject = client.service("client", "GetClientData", "", json!([]))?;
        let mut found = Vec::new();
        for (index, id) in own.window_ids.iter().enumerate() {
            if index > 0 && !all {
                client.service::<Value>("window", "CloseWindowKeepWorkspace", "", json!([id]))?;
                continue;
            }
            match read(client, id) {
                Ok(stored) => found.push(stored),
                Err(error) => {
                    tracing::warn!(%error, "a stored window cannot be shown");
                    client.service::<Value>("window", "CloseWindow", "", json!([id, true]))?;
                }
            }
        }
        if found.is_empty() {
            found.push(create(client)?);
        }
        Ok((own, found))
    });
    cx.spawn(async move |cx| match stored.await {
        Ok((own, stored)) => cx.update(|cx| {
            zoom::restore(&own, cx);
            let last = stored.len() - 1;
            cx.global_mut::<Windows>().summoned = Some(stored[0].window.oid.clone().into());
            for (index, stored) in stored.into_iter().rev().enumerate() {
                open(stored, is_fullscreen && index == last, None, cx);
            }
            cx.activate(true);
            warn_of_translation(cx);
        }),
        Err(error) => cx.update(|cx| show_problem(format!("The windows could not be read: {error}").into(), cx)),
    })
    .detach();
}

fn warn_of_translation(cx: &App) {
    if !cfg!(target_arch = "x86_64") || AppState::config(cx).settings.app_dismissarchitecturewarning {
        return;
    }
    cx.spawn(async move |cx| {
        if blocking::unblock(is_translated).await {
            cx.update(|cx| in_current(|_, window, cx| dialogs::warn_of_translation(window, cx), cx));
        }
    })
    .detach();
}

/// Whether this build for x86-64 runs on an ARM processor.
fn is_translated() -> bool {
    if cfg!(target_os = "macos") {
        let asked = Command::new("/usr/sbin/sysctl").args(["-n", "sysctl.proc_translated"]).output();
        return asked.is_ok_and(|answer| answer.stdout.trim_ascii() == b"1");
    }
    // Windows gives the real processor here also to translated programs.
    cfg!(target_os = "windows") && std::env::var("PROCESSOR_IDENTIFIER").is_ok_and(|name| name.starts_with("ARM"))
}

/// Asks the store, so not for the interface's thread.
fn read(client: &Client, id: &str) -> Result<Stored, RpcError> {
    let window: WindowObject = client.object("window", id)?;
    let mut workspace: Workspace = client.object("workspace", &window.workspace_id)?;
    // Its last tab was closed, and the window with it.
    if workspace.tab_ids.is_empty() {
        client.service::<String>("workspace", "CreateTab", "", json!([workspace.oid, "", true]))?;
        workspace = client.object("workspace", &window.workspace_id)?;
    }
    let tabs = workspace.tab_ids.iter().filter_map(|tab| client.object("tab", tab).ok()).collect();
    Ok(Stored { window, workspace, tabs })
}

fn create(client: &Client) -> Result<Stored, RpcError> {
    let window: WindowObject = client.service("window", "CreateWindow", "", json!([null, ""]))?;
    read(client, &window.oid)
}

fn open(stored: Stored, is_fullscreen: bool, then: Option<Then>, cx: &mut App) {
    let id: SharedString = stored.window.oid.clone().into();
    if find(&id, cx).is_some() {
        return focus_then(&id, |view, window, cx| then.into_iter().for_each(|then| then(view, window, cx)), cx);
    }
    let Some(client) = AppState::client(cx) else { return };
    let windows = cx.global_mut::<Windows>();
    windows.open.insert(0, Open { id: id.clone(), shown: None });
    windows.summoned.get_or_insert_with(|| id.clone());
    appmenu::on_windows_changed(cx);
    let config = AppState::config(cx);
    let settings = &config.settings;
    let display = stored.window.meta.get(DISPLAY_KEY).and_then(Value::as_str);
    let display = display
        .and_then(|id| {
            cx.displays().into_iter().find(|display| display.uuid().is_ok_and(|uuid| uuid.to_string() == id))
        })
        .or_else(|| cx.active_display())
        .or_else(|| cx.primary_display());
    let area = display.as_ref().map_or_else(|| Bounds::new(Point::default(), DEFAULT_AREA), |it| it.visible_bounds());
    let (place, extent) = (&stored.window.pos, &stored.window.win_size);
    let bounds = if extent.width > 0 && extent.height > 0 {
        let origin = point(px(place.x as f32), px(place.y as f32));
        placement::fit(Bounds::new(origin, size(px(extent.width as f32), px(extent.height as f32))), area)
    } else {
        placement::default(area, &settings.window_dimensions)
    };
    let options = WindowOptions {
        window_bounds: Some(match is_fullscreen {
            true => WindowBounds::Fullscreen(bounds),
            false => WindowBounds::Windowed(bounds),
        }),
        display_id: display.map(|display| display.id()),
        window_min_size: Some(placement::MIN_SIZE),
        window_background: theme::window_surface(settings, cx).appearance,
        window_decorations: settings.window_nativetitlebar.then_some(WindowDecorations::Server),
        app_id: Some(crate::package::PROGRAM.into()),
        ..TitleBar::window_options()
    };
    let opening = gpui_kit::open_window(options, cx, {
        let id = id.clone();
        move |window, cx| {
            let view = cx.new(|cx| AppWindow::new(client, stored, window, cx));
            let shown = Some((window.window_handle(), view.downgrade()));
            if let Some(open) = cx.global_mut::<Windows>().open.iter_mut().find(|open| open.id == id) {
                open.shown = shown;
            }
            if let Some(then) = then {
                view.update(cx, |view, cx| then(view, window, cx));
            }
            view
        }
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            tracing::error!(%error, "a window did not open");
            cx.update(|cx| forget(&id, cx));
        }
    })
    .detach();
}

const DEFAULT_AREA: Size<Pixels> = size(px(1440.0), px(900.0));

/// Another window with an empty workspace; or, while there is none, the one
/// that was closed last.
pub fn new_window(cx: &mut App) {
    let is_first = cx.global::<Windows>().open.is_empty();
    let stored = change(cx, "open a window", move |client| {
        let known = client.service::<ClientObject>("client", "GetClientData", "", json!([]))?.window_ids;
        let old = known.first().filter(|_| is_first).and_then(|id| read(client, id).ok());
        old.map_or_else(|| create(client), Ok)
    });
    open_when_read(stored, None, cx);
}

/// Somebody started the app again. Whether they get what they want from this
/// one, which they do not when it is about to end.
pub fn on_second_start(cx: &mut App) -> bool {
    if is_quitting(cx) {
        return false;
    }
    match AppState::entity(cx).read(cx).status() {
        Status::Running { .. } => new_window(cx),
        // Its windows are about to come, or the one that says why not is there.
        Status::Starting | Status::Failed(_) => cx.activate(true),
    }
    true
}

fn open_when_read(stored: Changed<Stored>, then: Option<Then>, cx: &mut App) {
    cx.spawn(async move |cx| {
        if let Ok(stored) = stored.await {
            cx.update(|cx| {
                open(stored, false, then, cx);
                cx.activate(true);
            });
        }
    })
    .detach();
}

/// Opens a window for a workspace that has none.
pub fn open_workspace(workspace: String, cx: &mut App) {
    let stored = change(cx, "open a workspace", move |client| {
        let window: WindowObject = client.service("window", "CreateWindow", "", json!([null, workspace]))?;
        read(client, &window.oid)
    });
    open_when_read(stored, None, cx);
}

/// Brings a window to the front, and opens it when it is only in the store.
pub fn focus(id: &str, cx: &mut App) {
    focus_then(id, |_, _, _| {}, cx);
}

/// Then does something in it.
pub fn focus_then(
    id: &str,
    then: impl FnOnce(&mut AppWindow, &mut Window, &mut Context<AppWindow>) + 'static,
    cx: &mut App,
) {
    if let Some((handle, view)) = find(id, cx) {
        let _ = handle.update(cx, |_, window, cx| view.update(cx, |view, cx| then(view, window, cx)));
        return reveal(handle, cx);
    }
    let id = id.to_string();
    let stored = change(cx, "open a stored window", move |client| read(client, &id));
    open_when_read(stored, Some(Box::new(then)), cx);
}

fn find(id: &str, cx: &App) -> Option<(AnyWindowHandle, WeakEntity<AppWindow>)> {
    cx.global::<Windows>().open.iter().find(|open| open.id == id).and_then(|open| open.shown.clone())
}

/// All that are open, the one used last first.
pub fn all(cx: &App) -> Vec<(AnyWindowHandle, WeakEntity<AppWindow>)> {
    cx.global::<Windows>().open.iter().filter_map(|open| open.shown.clone()).collect()
}

/// The window that shows a workspace, and whether it has the keyboard.
pub fn of_workspace(workspace: &str, cx: &App) -> Option<(String, bool)> {
    let active = cx.active_window();
    all(cx).into_iter().find_map(|(handle, view)| {
        let view = view.upgrade()?;
        let view = view.read(cx);
        (view.workspace().oid == workspace).then(|| (view.id().to_string(), Some(handle) == active))
    })
}

/// The window with tabs that something new goes to.
pub fn current(cx: &App) -> Option<(AnyWindowHandle, WeakEntity<AppWindow>)> {
    let all = all(cx);
    let active = cx.active_window();
    let at = all.iter().position(|(handle, _)| Some(*handle) == active).unwrap_or(0);
    all.into_iter().nth(at)
}

/// The window that is in front, one of the builder included. While another
/// application has the keyboard, the one that would get it.
pub fn front(cx: &App) -> Option<AnyWindowHandle> {
    let topmost = || cx.window_stack().and_then(|stack| stack.first().copied());
    let used_last = || current(cx).map(|(handle, _)| handle);
    cx.active_window().or_else(topmost).or_else(used_last).or_else(|| cx.windows().first().copied())
}

/// Runs in the window in front, for a command that every kind of window knows.
/// `run` gets its view too when that is a window with tabs.
pub fn in_front(run: impl FnOnce(Option<Entity<AppWindow>>, &mut Window, &mut App) + 'static, cx: &mut App) {
    cx.defer(move |cx| {
        let Some(handle) = front(cx) else { return };
        let view = all(cx).into_iter().find(|(own, _)| *own == handle).and_then(|(_, view)| view.upgrade());
        let _ = handle.update(cx, |_, window, cx| run(view, window, cx));
    });
}

/// Runs in the window in front when it has tabs, and not in one behind it.
pub fn in_front_tabs(run: impl FnOnce(&mut AppWindow, &mut Window, &mut Context<AppWindow>) + 'static, cx: &mut App) {
    in_front(
        |view, window, cx| {
            if let Some(view) = view {
                view.update(cx, |view, cx| run(view, window, cx));
            }
        },
        cx,
    );
}

/// Runs in the current window with tabs, once whoever asked is done with it.
pub fn in_current(run: impl FnOnce(&mut AppWindow, &mut Window, &mut Context<AppWindow>) + 'static, cx: &mut App) {
    let Some((handle, view)) = current(cx) else { return };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| view.update(cx, |view, cx| run(view, window, cx)));
    });
}

/// The tab that the current window shows.
pub fn current_tab(cx: &App) -> Option<String> {
    let (_, view) = current(cx)?;
    Some(view.upgrade()?.read(cx).active_tab().to_string()).filter(|tab| !tab.is_empty())
}

pub fn count(cx: &App) -> usize {
    cx.global::<Windows>().open.len()
}

pub fn is_quitting(cx: &App) -> bool {
    cx.global::<Windows>().is_quitting
}

/// This one has the keyboard now.
pub fn on_focused(id: &str, cx: &mut App) {
    let open = &mut cx.global_mut::<Windows>().open;
    if let Some(at) = open.iter().position(|open| open.id == id) {
        let used = open.remove(at);
        open.insert(0, used);
    }
}

fn forget(id: &str, cx: &mut App) {
    let windows = cx.global_mut::<Windows>();
    windows.open.retain(|open| open.id != id);
    windows.forget_summoned();
    appmenu::on_windows_changed(cx);
}

fn on_closed(cx: &mut App) {
    let left = cx.windows();
    let windows = cx.global_mut::<Windows>();
    windows.open.retain(|open| open.shown.as_ref().is_none_or(|(handle, _)| left.contains(handle)));
    windows.forget_summoned();
    // On macOS an app lives without windows, unless there never was one.
    let stays =
        windows.is_busy || (cfg!(target_os = "macos") && !windows.is_quitting && AppState::client(cx).is_some());
    if left.is_empty() && !stays {
        return cx.quit();
    }
    appmenu::on_windows_changed(cx);
}

/// What `wavesrv` wants of the application.
fn on_asked(what: &str, data: &Value, cx: &mut App) {
    match what {
        "electron:newwindow" => focus(data.as_str().unwrap_or_default(), cx),
        "electron:closewindow" => {
            if let Some((handle, _)) = find(data.as_str().unwrap_or_default(), cx) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
        "electron:updateactivetab" => {
            let part = |key: &str| data[key].as_str().unwrap_or_default().to_string();
            let (workspace, tab) = (part("workspaceid"), part("newactivetabid"));
            for (handle, view) in all(cx) {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.on_active_tab(&workspace, &tab, window, cx))
                });
            }
        }
        other => tracing::debug!(other, "wavesrv asks for something unknown"),
    }
}

/// Closes every window and opens them again, for settings a window has from
/// its start.
pub fn relaunch(cx: &mut App) {
    cx.global_mut::<Windows>().is_busy = true;
    remove_all(cx);
    cx.defer(|cx| {
        cx.global_mut::<Windows>().open.clear();
        cx.global_mut::<Windows>().forget_summoned();
        cx.global_mut::<Windows>().is_busy = false;
        launch(cx);
    });
}

fn remove_all(cx: &mut App) {
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
}

/// Asks first, when the settings or something unsaved want that.
pub fn quit(cx: &mut App) {
    // The window the key came from is still busy with it.
    cx.defer(|cx| {
        let unsaved = all(cx).iter().any(|(_, view)| view.upgrade().is_some_and(|view| view.read(cx).has_unsaved(cx)));
        let asks = AppState::config(cx).settings.app_confirmquit.unwrap_or(true)
            && std::env::var_os(NO_CONFIRM_QUIT).is_none();
        let running = AppState::client(cx).is_some();
        let Some(handle) = front(cx).filter(|_| running && (asks || unsaved)) else { return quit_now(cx) };
        let _ = handle.update(cx, |_, window, cx| {
            if window.has_active_dialog(cx) {
                window.close_all_dialogs(cx);
            }
            let text = match unsaved {
                true => "There are unsaved changes. Are you sure you want to quit and lose them?".to_string(),
                false => format!("Are you sure you want to quit {}?", crate::package::NAME),
            };
            dialogs::ask(
                Question { title: "Confirm Quit".into(), text: text.into(), yes: "Quit".into() },
                window,
                cx,
                |_, cx| {
                    cx.defer(quit_now);
                },
            );
        });
        reveal(handle, cx);
    });
}

/// Without a question.
pub fn quit_now(cx: &mut App) {
    cx.global_mut::<Windows>().is_quitting = true;
    if cx.windows().is_empty() {
        return cx.quit();
    }
    // The windows first, as ending wavesrv takes a moment. The last one ends
    // the app.
    remove_all(cx);
}

/// The global hotkey: its window goes when it can be seen, also behind others,
/// and comes to the display with the pointer otherwise.
pub fn toggle(cx: &mut App) {
    let windows = cx.global::<Windows>();
    let is_opening =
        windows.open.iter().any(|open| Some(&open.id) == windows.summoned.as_ref() && open.shown.is_none());
    if windows.is_toggling || is_opening {
        return;
    }
    let Some(handle) = summoned(cx) else { return new_window(cx) };
    cx.global_mut::<Windows>().is_toggling = true;
    cx.spawn(async move |cx| {
        // Closed meanwhile, otherwise.
        let _ = toggle_window(handle, cx).await;
        cx.update(|cx| cx.global_mut::<Windows>().is_toggling = false);
    })
    .detach();
}

fn summoned(cx: &App) -> Option<AnyWindowHandle> {
    let id = cx.global::<Windows>().summoned.as_ref()?;
    find(id, cx).map(|(handle, _)| handle)
}

async fn toggle_window(handle: AnyWindowHandle, cx: &mut AsyncApp) -> Result<()> {
    if cx.update(|cx| handle.update(cx, |_, window, _| window.is_fullscreen()))? {
        // On macOS that takes long, and does not always succeed.
        cx.update(|cx| cx.global_mut::<Windows>().was_fullscreen = !cfg!(target_os = "macos"));
        summon::leave_full_screen(handle, cx).await;
    }
    let native = cx.update(|cx| handle.update(cx, |_, window, _| Summoned::of(window)))?;
    let is_there = match native {
        Some(native) => native.toggle().await,
        None => cx.update(|cx| {
            handle.update(cx, |_, window, _| {
                let was_active = window.is_window_active();
                if was_active {
                    window.minimize_window();
                }
                !was_active
            })
        })?,
    };
    cx.update(|cx| {
        cx.global_mut::<Windows>().is_away = !is_there;
        if is_there {
            arrive(handle, cx);
        }
    });
    Ok(())
}

fn arrive(handle: AnyWindowHandle, cx: &mut App) {
    let was_fullscreen = std::mem::take(&mut cx.global_mut::<Windows>().was_fullscreen);
    let _ = handle.update(cx, |_, window, _| {
        if was_fullscreen && !window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        window.activate_window();
    });
    cx.activate(true);
}

/// Brings a window to the front, also the one that the global hotkey hid.
fn reveal(handle: AnyWindowHandle, cx: &mut App) {
    let is_away = cx.global::<Windows>().is_away && summoned(cx) == Some(handle);
    let hidden = is_away.then(|| handle.update(cx, |_, window, _| Summoned::of(window)).ok().flatten()).flatten();
    let Some(hidden) = hidden else {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        return cx.activate(true);
    };
    cx.global_mut::<Windows>().is_away = false;
    cx.spawn(async move |cx| {
        hidden.show().await;
        cx.update(|cx| arrive(handle, cx));
    })
    .detach();
}

/// A click on the Dock's icon while no window can be seen.
pub fn reopen(cx: &mut App) {
    if let Some(handle) = summoned(cx) {
        reveal(handle, cx);
    } else if count(cx) == 0 && AppState::client(cx).is_some() {
        new_window(cx);
    }
}

pub type Changed<T> = oneshot::Receiver<T>;

/// Changes the store in order with everything else that does. The answer does
/// not come when it failed, which is in the log.
pub fn change<T: Send + 'static>(
    cx: &App,
    what: &'static str,
    act: impl FnOnce(&Client) -> Result<T, RpcError> + Send + 'static,
) -> Changed<T> {
    let (sender, answer) = oneshot::channel();
    AppState::backend(cx, |backend| {
        backend.run(what, move |client| {
            let _ = sender.send(act(client)?);
            Ok(())
        });
    });
    answer
}

/// A window's place in the store is written when it rests.
pub const REST: Duration = Duration::from_millis(400);

#[derive(Deserialize)]
pub struct WorkspaceEntry {
    #[serde(rename = "workspaceid")]
    pub workspace: String,
    #[serde(rename = "windowid", default)]
    pub window: String,
}
