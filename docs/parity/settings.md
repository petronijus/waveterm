# Parity: configuration, secrets, themes, first run

What Wave's interface to its configuration shows and does, and what became of
it here. `done` behaves as in Wave, `different` does the same in another way,
`missing` is not there. Wave's files are under `frontend/app/`, ours under
`crates/wave-app/src/`. Which area gives each key of `settings.json` its effect
is in [settings-keys.md](settings-keys.md).

## The view and its files

Wave: `view/waveconfig/waveconfig.tsx`, `waveconfig-model.ts`. Here:
`views/config/mod.rs`, `files.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| List of files with descriptions: General, Connections & Projects, Sidebar Widgets, Wave AI Modes, Tab Backgrounds, Themes, Keybindings, Secrets | `waveconfig-model.ts` | done | |
| "deprecated" files: AI Presets always, Presets only when the file exists | `waveconfig-model.ts` | done | |
| Mark at a file that has an error | `waveconfig.tsx` | done | |
| The list hides behind a button in a small pane | `waveconfig.tsx` | done | measured by the pane, not by the window |
| Name, path, link to the documentation | `waveconfig.tsx` | done | |
| The block remembers its file, and opens with the one in its `file` | `waveconfig-model.ts` | done | also follows when `wsh setmeta` changes it |
| "Unsaved changes", Save, its key (Cmd+S, Alt+S) | `waveconfig.tsx` | done | the key saves both texts of Connections & Projects |
| "You have unsaved changes. Discard and continue?" | `waveconfig-model.ts` | different | a dialog in the window instead of the browser's own; an edited theme counts too, which Wave drops silently |
| The pane says that it has unsaved text, for whoever closes it | – | done | `PaneView::has_unsaved`; Wave closes without a word |
| Red bar with the errors of the configuration | `waveconfig.tsx` | done | |
| Bar with what went wrong when saving, which can be dismissed | `waveconfig.tsx` | done | |
| Controls and text side by side, with a divider that can be dragged | `settingssplit.tsx` | different | the position is kept while the file is shown, not in the browser's storage; in a small pane they are above each other |
| Mark in the tab bar while there are errors, and a dialog that lists them | `tab/tabbar.tsx`, `modals` | done | `views::config_error_button`, in the tab bar and in the column of tabs |

## The text

Wave: Monaco with its JSON service. Here: GPUI Kit's editor, `text.rs` and
`json.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Colours, line numbers, folding, search, undo | `view/codeeditor/` | done | GPUI Kit's editor |
| Completion of keys and values from the schema | `monaco/schemaendpoints.ts` | done | also in the middle of a text that is not valid yet |
| Description and type under the pointer | same | done | |
| Unknown keys, wrong types and syntax errors are underlined | same | done | |
| No schema for keybindings, themes, presets and projects | same | done | their own checks run when they are saved |
| Saving checks JSON, object or array, and the rules of AI modes, AI presets and keybindings | `waveconfig-model.ts` | different | says line and column, and counts keybindings from 1 |
| Saving formats the text with two spaces; an empty text empties the file | `waveconfig-model.ts` | done | |
| Text follows the controls and other programs; unsaved text stays | `waveconfig-model.ts` | done | |
| The file changed while there is unsaved text | – | different | Wave overwrites it on saving; here the header says so and has "Reload" |

## General

Wave: `view/waveconfig/generalsettings.tsx`. Here: `views/config/general.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Font size, 4 to 64 | `generalsettings.tsx` | done | stored on Enter and when the field loses the keyboard |
| Notify when a command finishes, minimum duration in seconds | same | done | |
| Sync on and off; Cloud folder or WebDAV with their fields; interval | same | done | |
| "Browse…" for folders | same | done | the dialog of the system |
| Path roots, one row for each | same | done | |
| Sync now, "Last synced …", error | same | done | |
| Debug mode | same | done | |
| Crash reports: ask, send or keep here, and the repository | – | done | new here, see `docs/debugging.md` |
| The cloud button's menu, for settings and layouts | `tab/syncmenu.tsx` | done | see `shell.md` |

## Connections & Projects

Wave: `view/waveconfig/connectionsprojects.tsx`. Here: `views/config/projects.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Projects in their order; add a folder, open, delete | `connectionsprojects.tsx` | done | a folder is not added twice, also when one is written with `~` |
| Saved connections | same | done | |
| Both files as text beside them | same | done | |

## Secrets

Wave: `view/waveconfig/secretscontent.tsx`, `emain` (Electron's `safeStorage`).
Here: `views/config/secrets.rs`, `vault.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| "No Secrets", list, "CLI Access" | `secretscontent.tsx` | done | |
| Add with a checked name; Escape and Cancel go back | same | done | |
| Value hidden until "Show Secret"; replace, delete | same | different | an untouched value cannot be saved; in Wave that replaces the secret with nothing |
| Notice when Linux has no secret manager | same | done | |
| Encryption | `emain/emain-wsh.ts` | different | AES-256-GCM with a random key in the keychain of the system (Secret Service on Linux). On Linux without one it fails instead of writing with a known key. Those that Wave sealed are opened too (`vault/electron.rs`) and get the new key when one of them changes; only a key in KWallet is out of reach |
| WebDAV password as the secret `sync_webdavpassword` | `generalsettings.tsx` | missing | to do: the fork's committed `wavesrv` still reads `sync:webdavpassword`, a name its own store refuses, so WebDAV cannot sign in. The new name is only in an uncommitted change (`pkg/wsync/scheduler.go`) |

## Themes and tab flags

Wave: `view/themeeditor/themeeditor.tsx`, `uitheme.ts`, `view/term/termutil.ts`.
Here: `views/themes.rs`, `theme.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Gallery; a click makes a theme the active one | `themeeditor.tsx` | done | |
| Twelve colours in three groups, by picker and as text | same | different | GPUI Kit's picker: a palette and sliders |
| Every change shows in the whole app at once and is not stored | same | done | terminals too |
| Reset, Save, Save as New… | same | different | a new theme never replaces another of the same name |
| Delete an own theme, restore one of Wave's | – | done | Wave has no button for it |
| Visual and Raw JSON | `waveconfig.tsx` | done | |
| Flags: colour, label, add, delete | `themeeditor.tsx` | different | Wave's four flags have "Restore" instead of "Delete", which in Wave does nothing but that |
| An own pane (`themeeditor`) | `block/blockregistry.ts` | done | |
| All of the interface's colours from a theme | `uitheme.ts` | done | |
| The last theme at the next start, before the configuration is there | `uitheme.ts` | done | a file in the app's data directory |
| Light themes | `uitheme.ts` | done | |
| Following the system's light or dark mode | – | missing | Wave does not do it either |
| Colours of terminals from the terminal theme and the interface theme | `termutil.ts` | done | `theme::terminal`, `theme::terminal_surface` |
| Transparent and blurred windows | `app.tsx` | done | `theme::window_surface`; an open window follows a change |
| Less motion | `store/global-atoms.ts` | different | `window:reducedmotion` stops the animations of GPUI Kit |

## First run

Wave: `onboarding/`. Here: `onboarding.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Welcome when nobody agreed yet; then Wave's starter layout | `onboarding.tsx` | done | the tab follows what `wavesrv` asks of its layout (`tab/live.rs`) |
| Switch for telemetry, the page about switching it off | `onboarding.tsx` | different | it is off from the start, also for who comes from 0.14 without a choice of their own, and the welcome says so |
| Request for a star on GitHub | `onboarding.tsx`, `onboarding-starask.tsx` | different | left out: it is about Wave's own repository, and counted by telemetry |
| Tour of Wave AI, durable sessions, magnified blocks, files; Prev, Next, Skip | `onboarding-features.tsx` | done | |
| Animated examples, "fire" button | `fakechat.tsx`, `onboarding-command.tsx`, `onboarding-layout*.tsx` | different | drawings that stand still; the button only counts for telemetry |
| The store remembers the tour | `onboarding-features.tsx` | done | |
| Notes about each version since the last start | `onboarding-upgrade*.tsx` | different | they tell the history of Wave; what is new in this app is in its changelog |

Left out as dead code in Wave: `view/waveconfig/waveaivisual.tsx`, an editor
for AI modes that no file uses.
