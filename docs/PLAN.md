# Plan

The goal: what people use Wave Terminal for — terminals, web pages, files,
git and system panes side by side — in a native app that starts fast, types
fast and costs nothing while idle. Dates are Europe/Prague.

## Decisions

| Date | Decision | Why |
|---|---|---|
| 2026-12-22 | GPUI through `gpui-kit`, on macOS, Linux and Windows | one Rust UI for all three systems with its own GPU renderer; `gpui-kit` brings text inputs, menus, lists and an editor |
| 2026-12-22 | `libghostty-vt` as the terminal core | a real library (MIT) with a complete emulator. kitty is an application under the GPL, not a library. Measured in Kanso-term: 99 MiB per 100k lines against Alacritty's 318 MiB |
| 2026-12-22 | `portable-pty` for the PTY | ConPTY on Windows behind the same interface; Kanso-term's own PTY code is Unix only |
| 2026-12-22 | The system's web view (`wry`) for browser panes | bundling Chromium is what this project leaves behind |
| 2026-12-22 | Keep Wave's Go backend (`wavesrv`, `wsh`) and replace only Electron and React | about 96k lines that already do SSH, WSL, remote files, durable sessions and settings, behind some 150 RPC commands |
| 2026-12-23 | Test on macOS; Windows waits | the Mac is where the app is used. Windows code stays, checked by `just check-windows` only, and there is no release for Windows until somebody has run it there. Done on 2026-12-26 |
| 2026-12-25 | One product: this app takes the place of the Electron one in petronijus/waveterm, is called Wave, and uses its data, settings and bundle identifier. The repository waveterm-next ends | nobody wants to maintain two. The Electron app stays under the tag `v0.14.6-pj.35` |
| 2026-12-25 | From upstream only chosen fixes for the Go part, no more merges | the interface has nothing in common any more |
| 2026-12-25 | Versions: `1.0.0-pj.36` once, then `1.0.1`, `1.1.0` and so on | an installed 0.14.6-pj.35 updates itself only to the channel `pj` |
| 2026-12-25 | A recorder of our own, `crates/blackbox`, instead of a service such as Sentry; reports become issues through `gh` | it works for every project and language, costs nothing, and private data stays on the computer (`docs/debugging.md`) |
| 2026-12-26 | On Windows a web view is made in a message of its own, outside of GPUI's work, and its pane is there before it | `wry` runs the window's messages while WebView2 starts. Inside of a click that was a crash, inside of a task everything stood still (`webhost/turns.rs`) |

## Phases

### 1. Prototype — can GPUI carry it?

- [x] A terminal pane: Ghostty's emulator, a PTY, colours, selection, mouse, history, input methods
- [x] Panes in rows and columns: split, close, resize by dragging, move the focus
- [x] A browser pane beside them
- [x] Builds on Linux, and passes the unit, terminal and UI checks there (X11, virtual display)
- [ ] Judged by hand on the Linux desktop: Hyprland through XWayland, scaling, input methods
- [x] Builds on Windows 11, and passes the unit, terminal and UI checks there. Not tried there: signals, other computers, WSL
- [x] Measured against Wave on the same machine: memory with ten terminals, idle CPU, time to the first prompt
- [ ] The same for the time from a key press to pixels
- [x] Decision: go on (2026-12-22), and to feature parity with the fork of Wave

Numbers of 2026-12-22, same MacBook, same steps, windows of the same size
(Wave 0.14.6-pj.33 with terminals only; this app as a debug build, whose
dependencies are optimised):

| | Wave | waveterm-next |
|---|---|---|
| 1 terminal | 475 MB in 6 processes | 44 MB in 1 |
| 10 terminals | 517 MB | 53 MB |
| idle CPU, 10 terminals | 5.6 % | 0.0 % |
| `seq 1 200000`, until the program ended | 0.43 s | 0.41 s |

Since the panes run on `wavesrv` (measured the same day, the same way): 62 MB
and 17 MB for `wavesrv` with one terminal, 71 MB and 25 MB with ten; idle CPU
0.0 % and 0.3 %. The screen now follows bulk output at `wavesrv`'s speed, see
phase 2.

With everything in (2026-12-23, same MacBook with other work on it, so the
last digits mean nothing). waveterm-next is the optimised build; Wave is
0.14.6-pj.35 unpacked in Electron with its built frontend, and its numbers
have the shells in them. Both include `wavesrv`:

| | Wave | waveterm-next |
|---|---|---|
| Memory (footprint), 1 terminal | 789 MB in 8 processes | 74 MB, 24 of it `wavesrv` |
| 10 terminals | 839 MB | 87 MB, 27 of it `wavesrv` |
| idle CPU, 10 terminals | 4.1 % | up to 0.2 % |
| Start until a terminal is there | 0.8 s | 0.33 to 0.37 s |
| Start until a first command has ended | 0.83 s | 0.68 to 0.75 s |
| The very first start, which sets everything up | 4.3 s | 2.1 to 2.9 s |
| `seq 1 200000`, until the program ended | 0.42 s | 0.57 s |

Not in them: browser panes with their WebKit processes, and the time from a key press
to pixels, which is not measured yet.

Measured again on 2026-12-24 with the released builds, see
[Performance](../README.md#performance). Those numbers replace the ones above.
The difference in `seq` did not come back: the program ends after 0.21 s in both, and
Wave needs 25 s more until its terminal has handled the output.

### 2. On Wave's backend

- [x] Start `wavesrv`, authenticate, speak `wshrpc` over its websocket, connect again after a loss (`wave-backend`)
- [x] Rust types and commands for the RPC generated from the Go ones (`just gen`)
- [x] A terminal session over a block's controller (`wave_backend::open_terminal`), tested against the real `wavesrv`
- [x] The app's panes are blocks of `wavesrv`, and the next start brings them back: programs start again, their output stays
- [x] Terminals on other computers: choosing a connection, its state, SSH's questions, WSL, durable sessions (see [parity](parity/connections.md))
- [x] `wavesrv` ends by itself: say so and start it again
- [ ] Later: WSL tried on a real Windows computer
- [ ] On Windows Git Bash tells its folder as `/c/Users/…` (`bash_bashrc.sh`, as in Wave 0.14): the header of its terminal shows that, and the server cannot open such a path. `cygpath -m` knows the other name
- [ ] A client that is dropped while it connects to `wavesrv` again stays connected until the server's deadline of 15 s: `Shared::open` in `client.rs` has to ask `is_closed` before it puts the writer in place
- [ ] The writer to `wavesrv` holds its lock while it sends, without a time limit. When the server stops reading, closing a client waits for it, on the UI thread too
- [x] In `wavesrv`: the question about a missing file of known hosts carries the address of the host instead of the name of the connection (`createMissingKnownHostsVerifier` in `pkg/remote/sshclient.go`), so Wave never shows it. This app does
- [x] In `wavesrv`: a connection without wsh counts as degraded for a moment after each key, because its output is not activity for `connmonitor.go`
- [x] In `wavesrv`: long output arrives at about 5,000 lines a second. Each line is an event of its own, and the router sleeps 50 ms after every 256 or so (`processBacklog` in `pkg/wshutil/wshrouter.go`). Wave has the same limit
- [x] In `wavesrv`: deleting the last block of a tab over RPC fails with a nil pointer (`DeleteBlockCommand`). The app is not affected, it uses the object service
- [x] The layout of a tab read from and written to the store, in Wave's own form
- [x] Workspaces, tabs and windows (see [parity](parity/shell.md))
- [x] Blocks that a program opens (`wsh view`, `wsh web`) appear while the app runs
- [x] Settings and themes from Wave's configuration files, with their editors (see [parity](parity/settings.md))

### 3. The other panes

- [x] Files and previews, git, processes, system graphs, AI, the editor
- [x] Images in the terminal: kitty's protocol in Ghostty's core, sixel and iTerm2's in `wave-term`
- [x] Excalidraw, Tsunami apps, their builder and Wave's virtual DOM in a web view

### 4. Parity

`docs/parity/` compares every feature with Wave's source.

- [x] First pass: ten areas written and merged
- [x] Second pass: the tables checked against Wave's source by somebody who did not write the code, and the gaps closed

### 5. A product

- [x] Installers and updates: scripts for three systems, a signature on every update; proven on macOS (`docs/release.md`)
- [x] The same proven on Linux: deb, AppImage and tar.gz on a clean Ubuntu 26.04, rpm on a clean Fedora 44, each with a terminal, `wsh` and a web page (arm64, virtual display). The pacman package is only built
- [x] The same proven on Windows 11: the installer, and the app's own update to a signed next version
- [x] The key for updates, and a first signed and notarized release: 0.1.0, 2026-12-24, macOS on Apple silicon

### 6. One product

- [x] The history of both repositories in one; Electron, React and their builds gone
- [x] Server and app built, generated and tested from one checkout, with one version
- [x] The app is Wave: name, bundle identifier, data and settings in place
- [x] Crashes, hangs and slowness are recorded, seen in the app and sent as GitHub issues; proven on macOS
- [x] The recorder alone proven on Linux: its tests with real crashes and hangs on Debian 13 (arm64)
- [x] The recorder proven inside the app on Linux
- [x] The recorder proven on Windows: crashes, a full stack, panics and hangs, in its tests and in the app
- [ ] On Windows the recorder does not see `abort`: Rust ends the program with `__fastfail`, which no handler inside of it sees. The guard can read the exit code (`0xC0000409`) and say at least that; a module for Windows Error Reporting would have the stack too
- [ ] On Windows the recorder's groups compare paths by case, so a program found as `PING.EXE` is not `ping`. The names that Wave uses match
- [x] Tested in daily use on the Mac, as `1.0.0-pj.35.N`, before anything is released
- [x] Secrets sealed by the Electron app can be read (its `safeStorage`: Keychain, DPAPI, Secret Service), proven with one that 0.14 stored on each system
- [x] 0.14.6-pj.35 updates itself to `1.0.0-pj.36`: proven on macOS (Intel), Windows 11 and with the AppImage; deb, rpm and pacman packages install over it
- [x] On Windows the installer replaces the Electron app instead of standing beside it
- [x] `docs/parity/` read again: rows that compare two installed apps
- [x] Released as `1.0.0-pj.36`, 2026-12-26, for macOS, Linux and Windows
- [x] `1.0.0-pj.36` updates itself to the first real `1.0.1` on all three systems, with the data and a secret kept: macOS (Apple silicon), Windows 11, and on Linux the AppImage and the `.tar.gz`
- [x] Released as `1.0.1`, 2026-12-31, for macOS, Linux and Windows
- [ ] On a Mac without Metal, which only a virtual machine is, the app runs but no window opens, and only the log says why
- [ ] Started in the few seconds in which the Windows installer still writes, the new app may not find `wavesrv` yet
- [ ] When something holds `waveterm.exe` while the Windows installer writes, it gives up half way: `wsh` is new, the app old. Seen on 2026-12-31, when a test asked the program for its version every second. The next quit finished the update; the installer has to write the program first, or wait for it again
- [x] waveterm-next archived

## Ideas

- System graphs: count a tree of processes or a container by hand, which the working directory does not reveal (`abuild`, `fakeroot`, `chroot`)
- `wsh` is sometimes not recognised on computers whose `/bin/sh` is dash: the order of output and errors in the first command (`pkg/remote/conncontroller`)

## Risks

| Risk | State |
|---|---|
| A web view is a native child window: menus and dialogs cannot be drawn over it | `gpui-fast` (feature of `gpui-kit`) solves it on macOS and Linux, not on Windows. Until then a page hides itself under a dialog or a sheet, a pane that covers it hides it, and what belongs to the browser makes room beside the page. Popovers must not overlap a page |
| On Linux the web view needs X11, so the app runs on XWayland under Wayland | affects scaling and input methods on Hyprland; to be judged on the Linux machine. The alternative is a native Wayland app without browser panes |
| Shortcuts while a web page has the keyboard | the system's web view hands every key over first, and what is bound goes to GPUI (`webhost/chords.rs`). The choice of keys has tests; pressing them in a real page has still to be tried on all three systems, as the UI check cannot |
| `libghostty-vt` is before 1.0 and pinned to a git revision | its types stay inside `wave-term`'s `emulator.rs` |
| `wavesrv` was written for one Electron client | it serves a second kind of client without a change. Found so far: it may reorder input that is sent without waiting (`wave-backend` waits), and output is slow in bulk |
