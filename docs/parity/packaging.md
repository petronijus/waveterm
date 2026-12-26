# Parity: packages, updates, logs

What Wave's installers and its updater do, and what became of it here. `done`
behaves as in Wave, `different` does the same in another way, `missing` is not
there. How to build and release: `docs/release.md`.

## Packages

Wave: `electron-builder.config.cjs`, `build/`, `Taskfile.yml`. Here:
`tools/package/`, `crates/wave-app/build.rs`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| macOS: `.app` as dmg and zip, for ARM and Intel | `electron-builder.config.cjs` | done | one processor per run, `--arch x64` for the other |
| macOS: category, lowest system 13, pages without TLS | `electron-builder.config.cjs` | done | |
| macOS: programs in a terminal may ask for contacts, calendar, camera, microphone, location, reminders, AppleScript | `electron-builder.config.cjs` | done | the prompts name this app. Also for photos, Bluetooth, the sound of the system and the local network, which macOS wants a text for |
| macOS: hardened runtime and its exceptions | `build/entitlements.mac.plist` | different | without the three that only Electron needs (JIT, unsigned memory, library validation), and with AppleScript, which Wave's text promises but its entitlements leave out |
| macOS: signed and notarized when the environment has the credentials | `electron-builder.config.cjs` | done | any identity by name; also a stored profile or an API key for the notary |
| macOS: opens folders, files and web addresses from other apps | – | different | Wave registers nothing. A folder becomes a terminal, a file a preview, an address a page; the app never makes itself the default |
| Linux: deb, rpm, pacman | `electron-builder.config.cjs` | done | dependencies are read from the program; in `/usr/lib/waveterm` instead of `/opt`. They update an installed 0.14 |
| Linux: AppImage | `electron-builder.config.cjs` | different | uses the WebKitGTK of the system, whose helper programs do not work from another place, and says which package is missing |
| Linux: archive to unpack | `electron-builder.config.cjs` | different | tar.gz instead of zip, which loses who may run a file |
| Linux: snap | `electron-builder.config.cjs` | missing | not one of the formats asked for; a classic snap needs Canonical's approval and brings nothing that the others lack |
| Linux: desktop entry, icons, keywords | `electron-builder.config.cjs` | done | |
| Linux: link in `/usr/bin`, sandbox and AppArmor set up after the install | `build/deb-postinstall.tpl` | different | the link is part of the package, with pacman a script makes it as in Wave: a file that belonged to nobody would stop the update. Wave uses `update-alternatives`. The rest is for Chromium's sandbox |
| Windows: installer for the user, shortcuts, uninstall | `electron-builder.config.cjs` | done | NSIS; also checks for WebView2 and fetches it, and takes the place of an installed 0.14 |
| Windows: msi | `electron-builder.config.cjs` | missing | one installer is enough for the updater; msi is for managed computers, which nobody has here |
| Windows: zip to unpack | `electron-builder.config.cjs` | done | |
| Windows: signature | `electron-builder.config.cjs` | done | by the certificate's fingerprint |
| Windows: icon, version, scaling, long paths | – | done | scaling comes with GPUI, long paths are added when packing |
| `wavesrv` for one processor, `wsh` for all eight systems, schemas, scaffold for widgets | `electron-builder.config.cjs`, `Taskfile.yml` | done | the versions must fit together, or it stops |
| Tailwind for widgets in the package for the other processor | `Taskfile.yml` | different | Wave packs the one of the computer that builds; here the right one is fetched |
| Environment of `wavesrv` | `emain/emain-wavesrv.ts` | done | |
| Node for building widgets | `emain/emain-util.ts` | different | Wave uses Electron as Node; here Node has to be installed, as Go has to be in both. Without it the widget says which file is missing |
| `WAVETERM_ENVFILE` | `Taskfile.yml` | missing | only Wave's development tasks set it, for its cloud |
| Licenses of what is inside | `ACKNOWLEDGEMENTS.md` | different | the texts of all libraries and Wave's own are in the package |

## Updates

Wave: `emain/updater.ts`, `frontend/app/tab/updatebanner.tsx`. Here:
`crates/wave-app/src/updater.rs` and the files in `updater/`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Looks at the start and by `autoupdate:intervalms` | `updater.ts` | different | one timer for the next look instead of one every ten minutes, and again when the window gets the focus after a sleep; at least a minute apart |
| `autoupdate:enabled`, `autoupdate:installonquit` | `updater.ts` | different | a change counts at once, not after a restart. A signal that ends the app installs the update too |
| `autoupdate:channel` | `updater.ts` | different | without the setting it follows the channel of its own version, and does not write it into the settings |
| Never an older version | `updater.ts` | done | the signature covers the version too |
| Downloads by itself | `updater.ts` | different | the whole package; electron-updater fetches only what changed, from 200 MB. Ours have about 110 MB. Only in a build with a key, see the next line |
| The key that updates are signed with | – | done | ours, made with minisign; its public half is in `tools/package/update.pub`. Wave relies on the signature of the system instead |
| "Downloading", "Update", "Installing" in the tab bar, with a hint | `updatebanner.tsx` | done | `UpdateBanner`, in the tab bar at the top and at the left |
| System notification that opens the question | `updater.ts` | done | |
| "Restart" or "Later" | `updater.ts` | done | Wave shows the notes instead of the name on Windows; here it is the name everywhere |
| Restart into the new version | `updater.ts` | done | it waits for the old one. Wave goes through systemd on Linux, as Chromium takes away the right to use `sudo`; this app does not |
| Check on request, "There are currently no updates available." | `updater.ts`, `emain/emain-menu.ts` | different | a problem is told too, Wave only logs it |
| No network is not an error | `updater.ts` | done | |
| What is installed is ours | electron-updater | different | a minisign signature on every system, and the same team on macOS. Wave checks only the code signature, and nothing on Linux |
| deb, rpm, pacman | electron-updater | different | only told about, with a link to the release. Wave runs the package manager as administrator |
| Not in a development build | `updater.ts` | done | |

## Logs and activity

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| `waveapp.log` in the data directory, with the output of `wavesrv` | `emain/emain-log.ts` | done | `wsh wavepath log` finds it |
| At 10 MB it moves to `logs/`, five are kept | `emain/emain-log.ts` | different | also while the app runs, not only at its start |
| Crashes in the log | `emain/emain.ts` | different | a panic with its backtrace |
| Settings read before the server runs | `emain/launchsettings.ts` | missing | they configure Chromium: `window:disablehardwareacceleration`, `window:disablegraphite`. The native title bar is read once the server runs, before the first window |
| Counts of commands and active minutes | `emain/emain-activity.ts` | missing | they are for Wave's telemetry, which is off here |
