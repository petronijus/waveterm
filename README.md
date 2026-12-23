# waveterm-next

Terminals and web pages side by side in one native window: a rewrite of
[Wave Terminal](https://github.com/wavetermdev/waveterm)'s interface in Rust,
without Electron.

**Status:** 0.1.0 (2026-12-24) is the first release, for macOS on Apple silicon.
The interface of Wave is there: tabs, workspaces, terminals, files, editor, git, system graphs, web
pages, Wave AI, connections and settings. [`docs/parity/`](docs/parity/panes.md)
compares it feature by feature. All checks pass on
macOS and on Linux in a virtual display; the Windows code is only checked by the
compiler, it has not run yet. The way there is in [`docs/PLAN.md`](docs/PLAN.md).

## Quickstart

On a machine with the toolchain ([`docs/development.md`](docs/development.md)):

```sh
just setup     # checks the toolchain, installs git hooks, fetches dependencies
just run       # the app, debug build; needs wavesrv from a built checkout of Wave
just check     # formatting, clippy, docs, tests
just ci        # the same, the running app, and the optimised build
```

## Keys

They are Wave's. On macOS the main key is Cmd, elsewhere Alt.

| | |
|---|---|
| New tab, close the tab | main-T, main-Shift-W |
| New pane, split right, split down | main-N, main-D, main-Shift-D |
| Close the pane, make it large | main-W, main-M |
| Move the focus | Ctrl-Shift-arrow, Ctrl-Shift-number |
| Wave AI | main-Shift-A |
| Search | main-F |
| Copy, paste in a terminal | Cmd-C, Cmd-V; elsewhere Ctrl-Shift-C, Ctrl-Shift-V |

`keybindings.json` changes them, and the settings have an editor for it. Drag
the gap between two panes to resize them, or a header to move one.
Hold Shift to select text in a program that takes the mouse.

## How it works

`wave-term` feeds a program's output to Ghostty's emulator and hands out the screen as rows of styled text; a row that did not change is
the same `Arc`, so the view shapes only what is new. `wave-app` draws that
with GPUI, keeps the panes in a layout tree, and puts the system's web view
into browser panes. Each pane is a block in Wave's store. A pane nobody looks at gets one message at most and is
not drawn.

`wave-backend` starts Wave's own Go server (`wavesrv`), speaks its RPC with types
generated from the Go ones, and offers a block's program as a terminal session.
The app has a store of its own, so it can run beside Wave.

## Layout

```
crates/wave-term/   terminal session: emulator, PTY, screen, key encoding (no UI)
crates/wave-backend/ Wave's Go server: start it, talk to it, a block as a terminal (no UI)
crates/wave-app/    the application: windows, tabs, panes and all views
assets/web/         the app's own web pages, built from tools/web/
tools/gen-rpc/      writes the Rust side of Wave's RPC from its Go types
tools/package/      installers for the three systems
assets/icon/        the icon and its sizes
tools/dev/          formatter, docs check, commit-msg check, doctor, UI check
docs/               plan, development, releases, parity with Wave
```

## Docs

| Doc | For |
|---|---|
| [`docs/PLAN.md`](docs/PLAN.md) | decisions, phases, risks |
| [`docs/parity/`](docs/parity/panes.md) | every feature of Wave, and how it is done here |
| [`docs/development.md`](docs/development.md) | toolchain, setup per OS, checks, troubleshooting |
| [`docs/release.md`](docs/release.md) | packages, signatures, updates |
| [`AGENTS.md`](AGENTS.md) | rules for coding agents |

## Stack

Rust · GPUI (`gpui-kit`) · libghostty-vt · portable-pty · wry. Dev tooling:
just · lefthook · gitleaks · rustfmt · clippy · ruff (Python dev scripts).
