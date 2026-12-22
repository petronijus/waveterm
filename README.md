# waveterm-next

Terminals and web pages side by side in one native window: a rewrite of
[Wave Terminal](https://github.com/wavetermdev/waveterm)'s interface in Rust,
without Electron.

**Status:** prototype (2026-12-22). It opens terminals and browser panes in a
split window on macOS and Linux, on Wave's own backend, and brings them back at
the next start. Windows is not built yet. The way there is in [`docs/PLAN.md`](docs/PLAN.md).

## Quickstart

On a machine with the toolchain ([`docs/development.md`](docs/development.md)):

```sh
just setup     # checks the toolchain, installs git hooks, fetches dependencies
just run       # the app, debug build; needs wavesrv from a built checkout of Wave
just check     # formatting, clippy, docs, tests
just ci        # the same, the running app, and the optimised build
```

## Keys

| | macOS | Linux, Windows |
|---|---|---|
| Split right, down | Cmd-D, Cmd-Shift-D | Alt-D, Alt-Shift-D |
| New browser pane | Cmd-B | Alt-B |
| Close the pane | Cmd-W | Alt-W |
| Move the focus | Ctrl-Shift-arrow | Ctrl-Shift-arrow |
| Copy, paste in a terminal | Cmd-C, Cmd-V | Ctrl-Shift-C, Ctrl-Shift-V |

Drag the gap between two panes to resize them. Hold Shift to select text in
a program that takes the mouse.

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
crates/wave-app/    the application: window, panes, terminal view, browser view
tools/gen-rpc/      writes the Rust side of Wave's RPC from its Go types
tools/dev/          formatter, docs check, commit-msg check, doctor, UI check
docs/               plan, development
```

## Docs

| Doc | For |
|---|---|
| [`docs/PLAN.md`](docs/PLAN.md) | decisions, phases, risks |
| [`docs/development.md`](docs/development.md) | toolchain, setup per OS, checks, troubleshooting |
| [`AGENTS.md`](AGENTS.md) | rules for coding agents |

## Stack

Rust · GPUI (`gpui-kit`) · libghostty-vt · portable-pty · wry. Dev tooling:
just · lefthook · gitleaks · rustfmt · clippy · ruff (Python dev scripts).
