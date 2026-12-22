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
- [ ] Builds and passes `just ci` on Linux (`wave-term` type-checks for it from the Mac)
- [ ] Builds and passes `just ci` on Windows
- [ ] Measured against Wave on the same machine: memory with ten terminals, key press to pixels, idle CPU, time to the first prompt
- [ ] Decision: go on, or stop here

First numbers (2026-12-22, MacBook, debug build, machine under load; Wave
not measured beside it yet): 67 MB with one terminal, 74 MB with ten, 0 %
CPU when idle, 96 MB after 200k lines of output. Without browser panes,
whose WebKit processes come on top.

### 2. On Wave's backend

- [ ] Start `wavesrv`, authenticate, speak `wshrpc` over its websocket
- [ ] Rust types for the RPC generated from the Go ones, as Wave does for TypeScript
- [ ] A terminal pane over a block's controller instead of a local PTY (then SSH, WSL and durable sessions come with it)
- [ ] Workspaces, tabs and layouts read from and written to Wave's own store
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
| `wavesrv` was written for one Electron client | unknown until phase 2 starts |
