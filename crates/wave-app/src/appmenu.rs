//! The application's menu: the menu bar on macOS, and a button in the title
//! bar elsewhere (always on Windows; on Linux without `window:showmenubar`).

use gpui_kit::component::button::Button;
use gpui_kit::component::input;
use gpui_kit::*;
use wave_backend::Meta;

use crate::builder::{self, NewBuilder};
use crate::dialogs::{self, icon_button};
use crate::keys::{Command, RunCommand};
use crate::menu;
use crate::package::NAME as APP_NAME;
use crate::pane::Placement;
use crate::state::{AppEvent, AppState, Listener, call, listen};
use crate::window::AppWindow;
use crate::{Copy, Paste, Quit, flight, updater, windows, workspaces, zoom};

gpui_kit::actions!([
    About,
    CheckForUpdates,
    HideApp,
    HideOthers,
    NewWindow,
    CloseWindow,
    ReloadTab,
    RelaunchWindows,
    ClearTabCache,
    ResetZoom,
    ZoomIn,
    ZoomOut,
    LaunchFullScreen,
    LaunchWindowed,
    ToggleFullScreen,
    ToggleWidgets,
    CreateWorkspace,
    Minimize,
    ZoomWindow,
    BringAllToFront,
    ShowDebug,
    CycleFrameTimes,
    ReportProblem,
]);

/// To the workspace at this place of the menu.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = appmenu, no_json)]
pub struct SwitchWorkspace(usize);

/// A new window by the keys of a new tab and a new block, which is what they do
/// while no window is there to have either.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = appmenu, no_json)]
struct FirstWindow(&'static str);

const FIRST_WINDOW_KEYS: [&str; 2] = if cfg!(target_os = "macos") { ["cmd-n", "cmd-t"] } else { ["alt-n", "alt-t"] };

#[derive(Default)]
struct Known {
    /// Their identity and name, in the order of the menu.
    workspaces: Vec<(String, String)>,
    launches_fullscreen: bool,
    has_builder: bool,
    /// The window in front is one of the builder.
    is_builder: bool,
    has_windows: bool,
    _events: Vec<Subscription>,
    _changes: Option<Listener>,
}

struct Shared(Entity<Known>);

impl Global for Shared {}

pub fn key_bindings() -> Vec<KeyBinding> {
    let mac = cfg!(target_os = "macos");
    let of = |on_mac: &'static str, elsewhere: &'static str| if mac { on_mac } else { elsewhere };
    let mut keys = vec![
        KeyBinding::new(of("cmd-shift-n", "ctrl-shift-n"), NewWindow, None),
        KeyBinding::new(of("cmd-shift-b", "alt-shift-b"), NewBuilder, None),
        KeyBinding::new(of("cmd-shift-r", "ctrl-shift-r"), ReloadTab, None),
        KeyBinding::new(of("cmd-0", "ctrl-0"), ResetZoom, None),
        KeyBinding::new(of("cmd-=", "ctrl-="), ZoomIn, None),
        KeyBinding::new(of("cmd-+", "ctrl-+"), ZoomIn, None),
        KeyBinding::new(of("cmd--", "ctrl--"), ZoomOut, None),
        KeyBinding::new(of("cmd-_", "ctrl-_"), ZoomOut, None),
        KeyBinding::new(of("ctrl-cmd-f", "f11"), ToggleFullScreen, None),
    ];
    keys.extend(FIRST_WINDOW_KEYS.map(|key| KeyBinding::new(key, FirstWindow(key), None)));
    if mac {
        keys.push(KeyBinding::new("cmd-h", HideApp, None));
        keys.push(KeyBinding::new("alt-cmd-h", HideOthers, None));
    }
    let workspaces = match mac {
        true => [
            "ctrl-cmd-1",
            "ctrl-cmd-2",
            "ctrl-cmd-3",
            "ctrl-cmd-4",
            "ctrl-cmd-5",
            "ctrl-cmd-6",
            "ctrl-cmd-7",
            "ctrl-cmd-8",
            "ctrl-cmd-9",
        ],
        false => [
            "ctrl-alt-1",
            "ctrl-alt-2",
            "ctrl-alt-3",
            "ctrl-alt-4",
            "ctrl-alt-5",
            "ctrl-alt-6",
            "ctrl-alt-7",
            "ctrl-alt-8",
            "ctrl-alt-9",
        ],
    };
    keys.extend(workspaces.iter().enumerate().map(|(at, key)| KeyBinding::new(key, SwitchWorkspace(at), None)));
    keys
}

pub fn init(cx: &mut App) {
    cx.on_action(|_: &About, cx| windows::in_front(|_, window, cx| dialogs::about(window, cx), cx));
    cx.on_action(|_: &CheckForUpdates, cx| updater::check_now(cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &NewWindow, cx| windows::new_window(cx));
    cx.on_action(|_: &FirstWindow, cx| match windows::count(cx) {
        0 => windows::new_window(cx),
        _ => cx.propagate(),
    });
    cx.on_action(|_: &CloseWindow, cx| {
        let close = |view: Option<Entity<AppWindow>>, window: &mut Window, cx: &mut App| match view {
            Some(view) => view.update(cx, |view, cx| view.close(window, cx)),
            None => window.remove_window(),
        };
        windows::in_front(close, cx);
    });
    cx.on_action(|_: &ReloadTab, cx| {
        let reload = |view: Option<Entity<AppWindow>>, window: &mut Window, cx: &mut App| match view {
            Some(view) => view.update(cx, |view, cx| view.reload_tab(window, cx)),
            None => builder::reload(window, cx),
        };
        windows::in_front(reload, cx);
    });
    cx.on_action(|_: &RelaunchWindows, cx| cx.defer(windows::relaunch));
    cx.on_action(|_: &ClearTabCache, cx| {
        for (handle, view) in windows::all(cx) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, _, cx| view.update(cx, |view, cx| view.clear_tab_cache(cx)));
            });
        }
    });
    cx.on_action(|_: &ResetZoom, cx| zoom::reset(cx));
    cx.on_action(|_: &ZoomIn, cx| zoom::step(1.0, cx));
    cx.on_action(|_: &ZoomOut, cx| zoom::step(-1.0, cx));
    cx.on_action(|_: &LaunchFullScreen, cx| launch_fullscreen(true, cx));
    cx.on_action(|_: &LaunchWindowed, cx| launch_fullscreen(false, cx));
    cx.on_action(|_: &ToggleFullScreen, cx| windows::in_front(|_, window, _| window.toggle_fullscreen(), cx));
    cx.on_action(|_: &ToggleWidgets, cx| windows::in_front_tabs(|view, _, cx| view.toggle_widgets(cx), cx));
    cx.on_action(|_: &ShowDebug, cx| flight::open_pane(&[("view", "debug")], Placement::Auto, cx));
    cx.on_action(|_: &CycleFrameTimes, cx| flight::cycle_overlay(cx));
    cx.on_action(|_: &ReportProblem, cx| windows::in_front(|_, window, cx| flight::describe_problem(window, cx), cx));
    cx.on_action(|_: &CreateWorkspace, cx| {
        windows::in_front_tabs(|view, window, cx| view.create_workspace(window, cx), cx);
    });
    cx.on_action(|switch: &SwitchWorkspace, cx| {
        let known = cx.global::<Shared>().0.read(cx);
        let Some((workspace, _)) = known.workspaces.get(switch.0).cloned() else { return };
        windows::in_front_tabs(move |view, window, cx| view.switch_workspace(&workspace, window, cx), cx);
    });
    cx.on_action(|_: &Minimize, cx| windows::in_front(|_, window, _| window.minimize_window(), cx));
    cx.on_action(|_: &ZoomWindow, cx| windows::in_front(|_, window, _| window.zoom_window(), cx));
    cx.on_action(|_: &BringAllToFront, cx| {
        for (handle, _) in windows::all(cx).into_iter().rev() {
            cx.defer(move |cx| drop(handle.update(cx, |_, window, _| window.activate_window())));
        }
    });
    let known = cx.new(|cx: &mut Context<Known>| {
        let state = AppState::entity(cx);
        let events = vec![cx.subscribe(&state, |this: &mut Known, _, event, cx| match event {
            AppEvent::Status => this.follow_workspaces(cx),
            AppEvent::Reconnected => this.read_workspaces(cx),
            AppEvent::Config => {
                let launches = AppState::config(cx).settings.window_fullscreenonlaunch;
                let has_builder = builder::is_wanted(cx);
                if (this.launches_fullscreen, this.has_builder) != (launches, has_builder) {
                    (this.launches_fullscreen, this.has_builder) = (launches, has_builder);
                    this.show(cx);
                }
            }
            _ => {}
        })];
        Known { _events: events, ..Default::default() }
    });
    known.update(cx, |known, cx| known.show(cx));
    cx.set_global(Shared(known));
    cx.set_dock_menu(vec![MenuItem::action("New Window", NewWindow)]);
}

/// Another window is in front, or there are more or fewer of them.
pub fn on_windows_changed(cx: &mut App) {
    // Later: a window that tells this cannot be asked what it shows.
    cx.defer(|cx| {
        let front = windows::front(cx);
        let is_builder =
            front.and_then(|front| front.update(cx, |_, window, cx| builder::is_one(window, cx)).ok()).unwrap_or(false);
        let has_windows = windows::count(cx) > 0;
        let Some(known) = cx.try_global::<Shared>().map(|shared| shared.0.clone()) else { return };
        known.update(cx, |known, cx| {
            if (known.is_builder, known.has_windows) != (is_builder, has_windows) {
                (known.is_builder, known.has_windows) = (is_builder, has_windows);
                known.show(cx);
            }
        });
    });
}

fn launch_fullscreen(is_wanted: bool, cx: &mut App) {
    let changes: Meta = [("window:fullscreenonlaunch".to_string(), is_wanted.into())].into_iter().collect();
    AppState::backend(cx, |backend| {
        backend.run("set how the app starts", move |client| client.rpc().set_config(&changes));
    });
}

impl Known {
    fn follow_workspaces(&mut self, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        self._changes = Some(listen(cx, &client, wave_backend::rpc::event::WORKSPACE_UPDATE, None, |this, _, cx| {
            this.read_workspaces(cx);
        }));
        self.read_workspaces(cx);
    }

    fn read_workspaces(&self, cx: &mut Context<Self>) {
        let Some(client) = AppState::client(cx) else { return };
        let found = call(&client, workspaces::read);
        cx.spawn(async move |this, cx| {
            let found = found.await?;
            this.update(cx, |this, cx| {
                let found = found.into_iter().map(|(workspace, _)| (workspace.oid, workspace.name)).collect();
                if this.workspaces != found {
                    this.workspaces = found;
                    this.show(cx);
                }
            })
        })
        .detach_and_log_err(cx);
    }

    fn show(&self, cx: &mut Context<Self>) {
        let mac = cfg!(target_os = "macos");
        let shown = AppState::config(cx).settings.window_showmenubar;
        if mac || (cfg!(target_os = "linux") && shown) {
            cx.set_menus(self.menus());
            #[cfg(target_os = "macos")]
            hide_first_window();
        }
    }

    fn menus(&self) -> Vec<Menu> {
        let mac = cfg!(target_os = "macos");
        let mut app = vec![
            MenuItem::action(format!("About {APP_NAME}"), About),
            MenuItem::action("Check for Updates", CheckForUpdates),
            MenuItem::separator(),
        ];
        if mac {
            app.extend([
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action(format!("Hide {APP_NAME}"), HideApp),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::separator(),
            ]);
        }
        app.push(MenuItem::action(format!("Quit {APP_NAME}"), Quit));
        let workspaces = self.workspaces.iter().enumerate();
        let workspaces = workspaces.map(|(at, (_, name))| MenuItem::action(name.clone(), SwitchWorkspace(at)));
        let has_some = !self.workspaces.is_empty();
        // Without a window, macOS gives a key only to an entry of the menu.
        let first = FIRST_WINDOW_KEYS.map(|key| MenuItem::action(FIRST_WINDOW, FirstWindow(key)));
        let first = first.into_iter().filter(|_| mac && !self.has_windows);
        let mut menus = vec![
            Menu::new(APP_NAME).items(app),
            Menu::new("File").items(
                [MenuItem::action("New Window", NewWindow)]
                    .into_iter()
                    .chain(first)
                    .chain(self.has_builder.then(|| MenuItem::action("New WaveApp Builder Window", NewBuilder)))
                    .chain([MenuItem::action("Close Window", CloseWindow)]),
            ),
            Menu::new("Edit").items([
                MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::action("Delete", input::Delete),
                MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
            ]),
            Menu::new("View").items([
                MenuItem::action(if self.is_builder { "Reload Window" } else { "Reload Tab" }, ReloadTab),
                MenuItem::action("Relaunch All Windows", RelaunchWindows),
                MenuItem::action("Clear Tab Cache", ClearTabCache),
                MenuItem::separator(),
                MenuItem::action("Reset Zoom", ResetZoom),
                MenuItem::action("Zoom In", ZoomIn),
                MenuItem::action("Zoom Out", ZoomOut),
                MenuItem::submenu(Menu::new("Launch On Full Screen").items([
                    MenuItem::action("On", LaunchFullScreen).checked(self.launches_fullscreen),
                    MenuItem::action("Off", LaunchWindowed).checked(!self.launches_fullscreen),
                ])),
                MenuItem::separator(),
                MenuItem::action("Toggle Full Screen", ToggleFullScreen),
                MenuItem::separator(),
                MenuItem::action("Toggle Widgets Bar", ToggleWidgets),
                MenuItem::separator(),
                MenuItem::submenu(Menu::new("Debug").items([
                    MenuItem::action("Performance and Reports", ShowDebug),
                    MenuItem::action("Frame Times", CycleFrameTimes),
                    MenuItem::separator(),
                    MenuItem::action("Report a Problem…", ReportProblem),
                ])),
            ]),
            Menu::new("Window").items([
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", ZoomWindow),
                MenuItem::separator(),
                MenuItem::action("Bring All to Front", BringAllToFront),
            ]),
        ];
        // The builder has neither.
        if !self.is_builder {
            let at = menus.len() - 1;
            menus.splice(
                at..at,
                [
                    Menu::new("Pane").items([
                        MenuItem::action("Split Right", RunCommand(Command::SplitRight)),
                        MenuItem::action("Split Down", RunCommand(Command::SplitDown)),
                        MenuItem::separator(),
                        MenuItem::action("Close Pane", RunCommand(Command::CloseBlock)),
                    ]),
                    Menu::new("Workspace").items(
                        [MenuItem::action("Create Workspace", CreateWorkspace)]
                            .into_iter()
                            .chain(has_some.then(MenuItem::separator))
                            .chain(workspaces),
                    ),
                ],
            );
        }
        menus
    }
}

/// The title of [`FirstWindow`], which nobody sees.
const FIRST_WINDOW: &str = "New First Window";

/// The entries are there for their keys only, and GPUI has none that are hidden.
#[cfg(target_os = "macos")]
fn hide_first_window() {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;
    let Some(main_thread) = objc2::MainThreadMarker::new() else { return };
    let Some(bar) = NSApplication::sharedApplication(main_thread).mainMenu() else { return };
    let title = NSString::from_str(FIRST_WINDOW);
    for item in bar.itemArray().iter().filter_map(|menu| menu.submenu()).flat_map(|menu| menu.itemArray()) {
        if item.title() == title {
            item.setAllowsKeyEquivalentWhenHidden(true);
            item.setHidden(true);
        }
    }
}

/// Where there is no menu bar.
pub fn button(cx: &App) -> Option<Button> {
    let has_bar = AppState::config(cx).settings.window_showmenubar;
    let is_shown = cfg!(target_os = "windows") || (cfg!(target_os = "linux") && !has_bar);
    is_shown.then(|| {
        icon_button("app-menu", "ellipsis", "Application Menu").on_click(|event, window, cx| {
            let menus = cx.global::<Shared>().0.read(cx).menus();
            to_popup(menus).show(event.position(), window, cx);
        })
    })
}

/// The same menus as submenus of one.
fn to_popup(menus: Vec<Menu>) -> menu::Menu {
    menus.into_iter().fold(menu::Menu::new(), |popup, Menu { name, items, .. }| popup.submenu(name, submenu(items)))
}

fn submenu(items: Vec<MenuItem>) -> menu::Menu {
    items.into_iter().fold(menu::Menu::new(), |menu, item| match item {
        MenuItem::Separator => menu.separator(),
        MenuItem::Submenu(Menu { name, items, .. }) => menu.submenu(name, submenu(items)),
        MenuItem::SystemMenu(_) => menu,
        MenuItem::Action { name, action, checked, disabled, .. } => {
            menu.entry(name, checked, disabled, move |window, cx| window.dispatch_action(action.boxed_clone(), cx))
        }
    })
}
