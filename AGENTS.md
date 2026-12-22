# waveterm-next — instructions for coding agents

A native replacement for Wave Terminal's Electron interface: terminals and
web pages in split panes, in Rust on GPUI, for macOS, Linux and Windows. This
file is for every coding agent (Claude Code, Cursor, Codex, …); humans start
at `README.md`.

Read `docs/PLAN.md` for the phase, the decisions and the open risks before
adding a feature or a dependency.

## Hard rules

- **Idle costs nothing.** No timers, polling or animation frames while
  nothing changes. A pane that is not drawn takes no screens: the session
  announces a change once and stays quiet until `Session::screen` is called.
- **The UI thread never waits.** PTY reads and writes, process waits and
  network calls run on their own threads or GPUI's background executor. The
  emulator's lock is held only to feed it or to read a screen.
- **Three systems.** Code outside a `cfg` must work on macOS, Linux and
  Windows. A platform-only part names what the others do instead.
- `libghostty_vt` is named only in `wave-term`'s `emulator.rs` and
  `input.rs`; `wry` only in `wave-app`'s `browser.rs`.
- Web pages are untrusted. What a page sends over IPC may move the focus and
  nothing else.
- `unsafe` needs a `SAFETY` comment (clippy enforces it). The one on
  `Emulator` must be checked again whenever the `libghostty-vt` revision moves.
- All code, comments, docs, logs, commit messages and UI strings are in
  English.
- Never commit, print or log secrets.

## Commands

`just` is the only entry point; `just` alone lists every recipe.

| Command | What it does |
|---|---|
| `just setup` | check the toolchain, install git hooks, fetch dependencies |
| `just run` | run the app (debug build) |
| `just check` | fast lane: formatting, clippy, docs check, tests |
| `just test-ui` | drive the real app in the background: typing, splits, focus, a web page; screenshots in `target/ui/` <!-- docs-check: ignore --> |
| `just ci` | full gate: `just check`, `just test-ui`, the optimised build |
| `just fmt` | format everything (`tools/dev/format.sh`) |

There is no hosted CI. `just ci` is the CI, run on each of the three systems.
A change is done when it is green on the one you have; say which you did not
run.

## Layout

```
crates/wave-term/   terminal session: emulator, PTY, screen, key encoding (no UI)
crates/wave-app/    the application
  src/layout.rs     the tree of panes and its geometry (no UI)
  src/workspace.rs  the window: panes, focus, dragging
  src/terminal.rs   draws a screen, sends keys and mouse
  src/browser.rs    address bar and the system's web view
tools/dev/          formatter, docs check, commit-msg check, doctor, UI check
```

## Conventions

- Conventional Commits (`type(scope): summary`, ≤ 72 characters), enforced by
  the commit-msg hook. Scopes: term, app, dev, deps.
- Comments say why, not what.
- `gpui-kit`, `gpui-webview` and `wry` move together: `gpui-webview` takes
  `wry`'s types, so the two versions must match.
- Git identity: `petronijus <petronijus@bastla.com>`.

Details, per-OS setup and troubleshooting: `docs/development.md`.
