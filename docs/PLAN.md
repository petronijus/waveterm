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

## Phases

### 1. Prototype — can GPUI carry it?

- [x] A terminal pane: Ghostty's emulator, a PTY, colours, selection, mouse, history, input methods
- [x] Panes in rows and columns: split, close, resize by dragging, move the focus
- [x] A browser pane beside them
- [x] Builds on Linux, and passes the unit, terminal and UI checks there (X11, virtual display)
- [ ] Judged by hand on the Linux desktop: Hyprland through XWayland, scaling, input methods
- [ ] Builds and passes `just ci` on Windows
- [ ] Measured against Wave on the same machine: memory with ten terminals, key press to pixels, idle CPU, time to the first prompt
- [ ] Decision: go on, or stop here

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

Not in them: browser panes with their WebKit processes, and the time from a key press
to pixels, which is not measured yet.

### 2. On Wave's backend

- [x] Start `wavesrv`, authenticate, speak `wshrpc` over its websocket, connect again after a loss (`wave-backend`)
- [x] Rust types and commands for the RPC generated from the Go ones (`just gen-rpc`)
- [x] A terminal session over a block's controller (`wave_backend::open_terminal`), tested against the real `wavesrv`
- [x] The app's panes are blocks of `wavesrv`, and the next start brings them back: programs start again, their output stays
- [ ] Terminals on other computers: choosing a connection, its state, SSH's questions, WSL, durable sessions
- [ ] `wavesrv` ends by itself: say so and start it again
- [ ] In `wavesrv`: long output arrives at about 5,000 lines a second. Each line is an event of its own, and the router sleeps 50 ms after every 256 or so (`processBacklog` in `pkg/wshutil/wshrouter.go`). Wave has the same limit
- [ ] In `wavesrv`: deleting the last block of a tab over RPC fails with a nil pointer (`DeleteBlockCommand`). The app is not affected, it uses the object service
- [x] The layout of a tab read from and written to the store, in Wave's own form
- [ ] Workspaces and tabs
- [ ] Blocks that a program opens (`wsh view`, `wsh web`) appear while the app runs, not at its next start
- [ ] Settings and themes from Wave's configuration files

### 3. The other panes

- [ ] Files and previews, git, processes, system graphs, AI, the editor
- [ ] Images in the terminal (Ghostty's core has the kitty protocol; sixel and iTerm2 need work)
- [ ] Excalidraw and Tsunami widgets in a web view

### 4. A product

- [ ] Signed installers and updates on three systems

## Risks

| Risk | State |
|---|---|
| A web view is a native child window: menus and dialogs cannot be drawn over it | `gpui-fast` (feature of `gpui-kit`) solves it on macOS and Linux, not on Windows. Until then popovers must not overlap a browser pane |
| On Linux the web view needs X11, so the app runs on XWayland under Wayland | affects scaling and input methods on Hyprland; to be judged on the Linux machine. The alternative is a native Wayland app without browser panes |
| Shortcuts while a web page has the keyboard | macOS delivers them through the menu; Linux and Windows still need a way |
| `libghostty-vt` is before 1.0 and pinned to a git revision | its types stay inside `wave-term`'s `emulator.rs` |
| `wavesrv` was written for one Electron client | it serves a second kind of client without a change. Found so far: it may reorder input that is sent without waiting (`wave-backend` waits), and output is slow in bulk |
