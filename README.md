# Wave

Terminals, web pages, files, git and AI side by side in one native window.

This is a fork of [Wave Terminal](https://github.com/wavetermdev/waveterm) that became
a product of its own. Up to 0.14.6 it was Wave with additions. From 1.0 the
interface is new, written in Rust on [GPUI](https://www.gpui.rs) with
[Ghostty](https://ghostty.org)'s terminal core, without Electron. Wave's Go server, which
does SSH, WSL, remote files, durable sessions and settings, stayed and is developed
here too. The data and the settings are the same: 1.0 opens the windows and tabs of
0.14.

**Status:** 1.0 is released for macOS, Linux and Windows. All of Wave's interface is there;
[`docs/parity/`](docs/parity/panes.md) compares it feature by feature. It is used every day on
macOS; on Linux it was tried in a virtual display, on Windows 11 in a virtual machine.
Decisions and what is left are in [`docs/PLAN.md`](docs/PLAN.md).

## Install

From the [latest release](https://github.com/petronijus/waveterm/releases/latest):

| System | File | Updates itself |
|---|---|---|
| macOS 13 or later | `.dmg`, `arm64` for Apple silicon, `x64` for Intel. Needs Metal, which a virtual machine may not have | yes |
| Windows 10 or later | `-setup.exe`, for one user, no administrator. It is not signed: Windows asks whether you trust it | yes |
| Linux, any | `.AppImage`, or `.tar.gz` to unpack. Needs WebKitGTK 4.1 | yes |
| Debian, Ubuntu; Fedora; Arch | `.deb`; `.rpm`; `.pkg.tar.zst` | no, it tells you that there is a new version |

Wave 0.14.6-pj.35 finds 1.0 by itself. From 1.0 on, only updates that carry our signature are
installed.

## Build

On a machine with the toolchain ([`docs/development.md`](docs/development.md)):

```sh
just setup     # checks the toolchain, installs git hooks, fetches dependencies
just run       # the server and the app, debug build, with data of its own
just check     # formatting, clippy, vet, docs, tests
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

## Performance

Measured on 2026-12-24 on a MacBook Pro (M3 Pro, 18 GB, macOS 27.4), against the
app this one replaces, which is "Wave" here. Ghostty and kitty are there to show what a plain
terminal needs; they have no server, files, web pages or AI in them.

| One terminal, about 190 × 57 cells | Wave 0.14.6-pj.35 | the new app | Ghostty 1.3.1 | kitty 0.49.2 |
|---|---|---|---|---|
| Start until a program runs in the terminal | 1.21 s | **0.79 s** | 0.54 s | 0.82 s |
| Memory after the start | 474 MB | **93 MB** | 219 MB | 274 MB |
| Memory half a minute after 40 MB of output | 621 MB | **154 MB** | 256 MB | 162 MB |
| CPU while nothing happens | 0.7 % | **0.2 %** | 1.7 % | 0.3 % |
| CPU while a coding agent shows its progress | 27 % | **6 %**, 11 % in 0.1.0 | 4 % | 3 % |
| The terminal answers a program | 18.9 ms | **0.9 ms** | 0.2 ms | 0.3 ms |
| From a program's output to the display | 20.2 ms | 17.6 ms | 17.8 ms | 11.5 ms |
| 10 MB of plain text, until all is handled | 2.8 s | **0.11 s** | 0.11 s | 0.10 s |
| 10 MB with a colour for each character | 3.7 s | **0.12 s** | 0.12 s | 0.08 s |
| `seq 1 200000`, until the program ends | 0.21 s | 0.21 s | 0.21 s | 0.22 s |
| `seq 1 200000`, until all is handled | 25 s | **0.21 s** | 0.21 s | 0.22 s |
| Size on disk | 611 MB | 290 MB | 62 MB | 241 MB |

| Eight terminals in one tab | Wave 0.14.6-pj.35 | the new app |
|---|---|---|
| Memory | 560 MB | **110 MB** |
| CPU while an agent works in each | 47 % | **21 %** |

What to know when reading them:

- **Slow output in Wave is mostly the server's fault, not Electron's.** This app
  ships a `wavesrv` with that repaired. With the same server, Wave handles the
  plain text in 0.29 s, the coloured one in 0.88 s and `seq` in 0.30 s. Memory,
  the answer to a program and the CPU for an agent do not get better with it;
  that part is the rewrite.
- An agent's output costs about twice the CPU of Ghostty or kitty.
- Output reaches the display hardly sooner than in Wave: 17.6 to 17.9 ms
  against 19.7 to 21.3 ms.
- Memory rises to about 300 MB during heavy output and falls again within half a
  minute. It does not grow with more output.

The numbers are medians: of 14 starts (6 for Ghostty and kitty), 5 to 10 runs of
`seq`, 3 runs for the rest, 2 for eight terminals, and 1 or 2 for the memory after output.
The apps took turns in a random order, on a computer in normal use with more than half
of its CPU free. Starts vary most: 0.69 to 1.37 s here, 1.09 to 1.85 s
in Wave. 100 % CPU is one core. Memory is the footprint of all processes of the
app with the server, without the shell. "Handled" means that the terminal
answered a question sent after the output. Not measured: a real key press until
its letter is on the display, web pages in panes, and the work macOS does to draw the windows.

## How it works

`wave-term` feeds a program's output to Ghostty's emulator and hands out the screen as rows of styled text; a row that did not change is
the same `Arc`, so the view shapes only what is new. `wave-app` draws that
with GPUI, keeps the panes in a layout tree, and puts the system's web view
into browser panes. Each pane is a block in Wave's store. A pane nobody looks at gets one message at most and is
not drawn.

`wave-backend` starts the Go server (`wavesrv`, in `cmd/` and `pkg/`), speaks its RPC with types
generated from the Go ones, and offers a block's program as a terminal session. `wsh` is
the server's hand in every shell, also on other computers.

## Layout

```
crates/wave-term/   terminal session: emulator, PTY, screen, key encoding (no UI)
crates/wave-backend/ the Go server: start it, talk to it, a block as a terminal (no UI)
crates/blackbox/    the recorder: crashes, hangs and vital signs, for any project
crates/wave-app/    the application: windows, tabs, panes and all views
assets/web/         the app's own web pages, built from tools/web/
cmd/, pkg/, db/     the Go server `wavesrv`, the command `wsh`, and their generators
tsunami/            widgets written in Go
tools/backend/      builds the Go part, and what is generated from it
tools/package/      installers for the three systems
assets/icon/        the icon and its sizes
tools/dev/          formatter, docs check, docs review, commit-msg check, doctor, UI check
docs/               plan, development, releases, parity with Wave
```

## Docs

| Doc | For |
|---|---|
| [`docs/PLAN.md`](docs/PLAN.md) | decisions, phases, risks |
| [`docs/parity/`](docs/parity/panes.md) | every feature of Wave, and how it is done here |
| [`docs/development.md`](docs/development.md) | toolchain, setup per OS, checks, troubleshooting |
| [`docs/debugging.md`](docs/debugging.md) | crashes, hangs and slowness: how Wave tells of them, and how to read it |
| [`crates/blackbox/`](crates/blackbox/README.md) | the recorder behind that, for other projects |
| [`docs/release.md`](docs/release.md) | packages, signatures, updates |
| [`docs/backend/`](docs/backend/connections.md) | how the server makes connections, the escape sequence of the shells |
| [`AGENTS.md`](AGENTS.md) | rules for coding agents |

## Stack

Rust · GPUI (`gpui-kit`) · libghostty-vt · portable-pty · wry · Go. Dev tooling:
just · lefthook · gitleaks · rustfmt · clippy · ruff (Python dev scripts).

## License

Apache-2.0, as Wave Terminal: © Command Line Inc. and the contributors of
[wavetermdev/waveterm](https://github.com/wavetermdev/waveterm), © petronijus. See `LICENSE` and `NOTICE`.
