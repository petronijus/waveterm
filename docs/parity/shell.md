# Windows, workspaces and tabs

What Wave does around its panes, and what is here. The state is `done`, `different` or `missing`; paths are Wave's,
from the root of its repository. Alt stands for Command in Wave's shortcuts on Linux and Windows.

## Windows

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| A window for each window object, all of them or only the last one (`window:restoreallwindows`) | `emain/emain.ts` | done | |
| Position and size restored, moved into the display when they no longer fit | `emain/emain-window.ts` | done | the display itself is remembered too, which Wave does not |
| Size of a new window (`window:dimensions`), at least 800 × 500 | `emain/emain-window.ts` | done | |
| Transparent, blurred, `window:opacity`, `window:bgcolor` | `emain/emain-window.ts` | done | through `theme::window_surface` |
| `window:nativetitlebar` | `emain/emain-window.ts` | done | Linux only, as in Wave |
| `window:showmenubar` | `emain/emain-window.ts` | done | Linux; without it the menu is a button in the title bar |
| `window:fullscreenonlaunch`, for the window in front | `emain/emain-window.ts` | done | |
| Closing asks for unsaved work, or for the tabs of a workspace without a name (`window:confirmclose`) | `emain/emain-window.ts` | done | |
| `window:savelastwindow` | `emain/emain-window.ts` | done | |
| New windows and closed ones that `wavesrv` or `wsh` asks for | `emain/emain-wavesrv.ts` | done | |
| Quitting asks (`app:confirmquit`), also for unsaved work | `emain/emain.ts` | done | |
| On macOS the app lives on without windows; a click in the Dock opens one, or shows the one that the global shortcut hid | `emain/emain.ts` | done | not while a builder window can be seen, where Wave shows its own as well |
| Quit from the Dock's menu asks | `emain/emain.ts` | different | GPUI does not let an app refuse that; nothing stored is lost, unsaved text is |
| Cmd-T and Cmd-N without a window open one | `emain/emain.ts` | done | |
| Global shortcut shows or hides one window, always the same, on the display with the pointer (`app:globalhotkey`) | `emain/emain-window.ts` | done | `summon.rs`. When nothing else of the app is left to be seen on macOS, the program used before gets the keyboard back. In a Wayland session the app runs through XWayland, where the shortcut works only as far as that passes keys on |
| Repainting after the screen was locked or the computer slept | `emain/emain.ts` | missing | a workaround for Chromium; nothing to repair here |
| `wavesrv` is told that the computer woke | `emain/emain.ts` | done | |
| Warning when an x86-64 build runs on ARM (`app:dismissarchitecturewarning`) | `emain/emain-platform.ts` | different | "Learn More" does not end the app |
| Failure of `wavesrv` is explained | `emain/emain.ts` | different | in a window instead of a system dialog |
| `window:disablehardwareacceleration`, `window:disablegraphite` | `emain/emain.ts` | missing | they configure Chromium |
| `window:zoom` | `pkg/wconfig/settingsconfig.go` | missing | nothing in Wave reads it |
| Window of the WaveApp Builder | `emain/emain-builder.ts` | done | from the File menu and the apps popup, see `web.md` |
| The menu bar acts on the builder's window when it is in front, and has no Workspace menu then | `emain/emain-menu.ts` | done | nor the Pane menu, which only this app has |
| Starting the app a second time opens a window in the one that runs | `emain/emain.ts` | done | `instance.rs`: one app for each data directory. Wave ends without a word when the first one hangs; here that is said after ten seconds |
| The click that brings the window to the front only focuses the pane, except on buttons, links and fields | `frontend/app/app.tsx` | different | macOS only. `FirstClick` in `pane.rs` for tabs, widgets, terminals, lists and cards, `FirstClicks` in `webhost.rs` for own pages, video and audio. In the text editor and the texts of Wave AI, Git and the diffs the click also puts the caret there or ends a selection, and nothing more |
| Ends orderly on SIGINT, SIGTERM and SIGHUP | `emain/emain.ts` | done | `signals.rs`, without a question. On Windows, where Wave has nothing of the kind, also when the console closes or the session ends |

## Workspaces

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Switcher with the icons, the current one marked, the ones open in other windows marked | `frontend/app/tab/workspaceswitcher.tsx` | done | |
| Editor: name, colours, icons, delete | `frontend/app/tab/workspaceeditor.tsx` | done | |
| Save a workspace without a name; create a new one | `frontend/app/tab/workspaceswitcher.tsx` | done | |
| One that is open elsewhere comes to the front | `emain/emain-window.ts` | done | |
| Leaving one without a name but with several tabs opens a window beside it | `emain/emain-window.ts` | done | |
| Deleting asks first | `emain/emain-window.ts` | done | |
| Workspace menu, Ctrl-Cmd-1 to 9 (Ctrl-Alt elsewhere) | `emain/emain-menu.ts` | done | |

## Tabs

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Panes of a tab stay while another one is shown | `emain/emain-tabview.ts` | done | views are told through `set_visible` |
| `window:maxtabcachesize`, `window:tabcacheidlemins`; never one with unsaved work | `emain/emain-tabview.ts` | different | their programs go on. The number counts for each window, Wave's for all of them |
| A tab that plays sound is kept | `emain/emain-tabview.ts` | done | web pages, films and sounds; it is asked again every five minutes |
| A spare tab made ahead | `emain/emain-tabview.ts` | missing | hides how long a browser page takes to start; a tab here is there at once |
| New, close, next, previous, by number | `frontend/app/store/keymodel.ts` | done | |
| Undo close tab, and Reopen Closed Tab by name | `frontend/app/tab/tabcontextmenu.ts` | done | |
| Closing asks (`tab:confirmclose`), also for unsaved work | `emain/emain-window.ts` | done | |
| Closing the last pane closes the tab, and the last tab the window | `frontend/app/store/keymodel.ts` | done | |
| It stays, with the launcher, when its chat has something in it | `frontend/app/store/keymodel.ts` | done | through `AiPanel::has_content` |
| Rename with a double click or from the menu, Escape keeps the name, at most 14 letters in the title bar | `frontend/app/tab/tab.tsx` | done | |
| Order by dragging; the bar scrolls near its edges | `frontend/app/tab/tabbar.tsx` | done | |
| Menu: rename, duplicate, copy the id, flag, background, position of the bar, close, reopen | `frontend/app/tab/tabcontextmenu.ts` | done | |
| Named flags, and a colour of the tab's own | `frontend/app/tab/tabbadges.tsx` | done | |
| Badges by priority: activity, agent waiting, `wsh badge` | `frontend/app/tab/tabbadges.tsx` | done | a spinner turns in eight steps a second, so that it does not draw the window all the time |
| Badges go 0.5 s after the tab is looked at, 3 s when it is in front | `frontend/app/store/badge.ts` | done | one that belongs to a running program stays |
| Tab bar at the top | `frontend/app/tab/tabbar.tsx` | done | |
| Tab bar at the left (`app:tabbar`), its width stored, over the whole height on macOS | `frontend/app/tab/vtabbar.tsx` | done | |
| Background of a tab: preset or own; colours, gradients, pictures, blend modes, opacity | `frontend/app/app-bg.tsx` | different | an animated picture stands still |
| Wave AI button (`app:hideaibutton`) | `frontend/app/tab/tabbar.tsx` | done | |
| Button for errors in the configuration | `frontend/app/tab/tabbar.tsx` | done | the views of the settings draw it |
| Update banner | `frontend/app/tab/updatebanner.tsx` | done | see `packaging.md` |
| Lost connections are tried again when the tab is shown | `frontend/app/tab/visibilityreconnect.tsx` | done | `look` in `connections/prompts.rs`; also after a sleep and when the window gets the focus |

## Sync menu

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Save and load the settings | `frontend/app/tab/syncmenu.tsx` | done | |
| Save, load, overwrite and delete layouts | `frontend/app/tab/syncmenu.tsx` | done | |
| Sync settings… | `frontend/app/tab/syncmenu.tsx` | done | |

## Notifications and what others ask

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| A long command finished (`notify:commanddone`, `notify:commanddonethresholdms`), several within 5 s together | `emain/emain-term-notify.ts` | done | |
| An agent waits for an answer | `emain/emain-term-notify.ts` | done | |
| Only while the window is not in front; a click shows the window and the tab | `emain/emain-term-notify.ts` | done | |
| `wsh notify`, `wsh focusblock`, focused block data, `networkonline`, system bell, update channel | `emain/emain-wsh.ts` | done | |
| `wsh notify --silent` | `emain/emain-wsh.ts` | done | the others make a sound, which GPUI's never do: `notify.rs` plays it on Windows and posts them itself on macOS. On Linux the desktop decides, as with Wave |
| Update channel for `wsh version -v` | `emain/updater.ts` | done | the one that the updater and About name too; `dev` in a development build |
| `wsh web get` | `emain/emain-wsh.ts` | done | passed to the view, which answers |
| Secrets in the system's keychain | `emain/emain-wsh.ts` | done | `vault.rs` of the settings |
| Picture of a block (`captureblockscreenshot`) | `frontend/app/store/tabrpcclient.ts` | different | `capture.rs`, on macOS 14.4 and later and while the window is on the screen. Linux, Windows and older systems answer with an error, so Wave AI cannot see a pane there |

## Menus, dialogs and zoom

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Menu bar on macOS and Linux, a button on Windows; menu of the Dock | `emain/emain-menu.ts` | done | with a menu for panes, which Wave does not have |
| Check for Updates | `emain/emain-menu.ts` | done | see `packaging.md` |
| Toggle DevTools, Paste and Match Style | `emain/emain-menu.ts` | missing | of a browser |
| Reload Tab, Relaunch All Windows, Clear Tab Cache | `emain/emain-menu.ts` | done | Relaunch closes builder windows too, Wave leaves them |
| Zoom from 0.4 to 2.6 in steps of 0.2, for all windows, kept for the next start | `emain/emain-util.ts` | done | a view with sizes in pixels multiplies them by `zoom::factor`. Chromium keeps Wave's in its profile; here it is in the metadata of the client object |
| Full screen, Toggle Widgets Bar | `emain/emain-menu.ts` | done | |
| Right click where no view has a menu: copy, paste, Open Clipboard URL | `frontend/app/app.tsx` | different | Copy only for selected text, and no Paste, as there is nothing to paste into: text fields have a menu of their own |
| Web pages are hidden while a dialog or a popover is open | `frontend/app/modals/modalsrenderer.tsx` | done | native views would lie above it |
| Questions of the main process | `emain/emain-window.ts` | different | drawn in the window instead of by the system |
| About | `frontend/app/modals/about.tsx` | done | |
| Badge with the version, and What's New from GitHub with a cache | `frontend/app/tab/versionbadge.tsx`, `emain/emain-changelog.ts` | done | |
| Pictures in the notes; videos | `emain/changelog-media.ts` | different | a video is a link that opens in the browser |
| Welcome of a new user | `frontend/app/onboarding/onboarding.tsx` | done | `onboarding.rs` of the settings; the window offers it |
| News of a version at the first start after an update, by `onboarding:lastversion` | `frontend/app/onboarding/onboarding-upgrade.tsx` | missing | they tell of Wave's versions; What's New has the notes, and "Release Notes" in the widgets bar opens it instead of them |
| Page about telemetry, and the request for a star on GitHub | `frontend/app/onboarding/onboarding.tsx`, `onboarding-starask.tsx` | missing | for Wave's makers; telemetry is off here |
