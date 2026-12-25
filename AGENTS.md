# waveterm-next — instructions for coding agents

A native replacement for Wave Terminal's Electron interface: terminals and
web pages in split panes, in Rust on GPUI, for macOS, Linux and Windows. This
file is for every coding agent (Claude Code, Cursor, Codex, …); humans start
at `README.md`.

Read `docs/PLAN.md` for the phase, the decisions and the open risks before
adding a feature or a dependency. What a feature has to do is in Wave's source;
`docs/parity/` says how each one is done here, and changes with the code.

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
  `input.rs`; `wry` and the systems' web views only in `wave-app`'s
  `webhost.rs`, `webhost/` and `views/preview/media.rs`.
- Input to a block goes one message at a time, each after the answer to the
  last: `wavesrv` may reorder messages that are on their way together.
- Everything that changes the store goes through the app's `Backend`, in order: a
  layout must not be stored before the blocks it names.
- The app has its own data and configuration directories, never Wave's: two
  `wavesrv` cannot share one.
- Web pages are untrusted and cannot send the app anything. The shortcuts that
  work inside of them come from the system's web view, and only keys that are
  bound (`webhost/chords.rs`). Only the app's own pages (`assets/web`) send
  messages; they load nothing from the network and never see `wavesrv`'s key.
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
| `just check-windows` | clippy on the Windows code from macOS or Linux; run it after changes behind `cfg` or to dependencies |
| `just test-ui` | drive the real app in the background: typing, splits, focus, a web page; screenshots in `target/ui/` <!-- docs-check: ignore --> |
| `just test-backend` | `wave-backend` against the real `wavesrv` from a checkout of Wave |
| `just gen-rpc` | write the RPC types again after Wave's Go types changed |
| `just ci` | full gate: `just check`, `just test-backend`, `just test-ui`, the optimised build |
| `just package` | installers for this system in `target/package/` (`docs/release.md`) <!-- docs-check: ignore --> |
| `just build-pages` | bundle `tools/web` into `assets/web` after a change there |
| `just fmt` | format everything (`tools/dev/format.sh`) |

There is no hosted CI. `just ci` is the CI, run on each of the three systems.
A change is done when it is green on the one you have; say which you did not
run.

## Layout

```
crates/wave-term/   terminal session: emulator, PTY, screen, key encoding (no UI)
crates/wave-backend/ Wave's Go server: start it, talk to it, a block as a terminal (no UI)
  src/store.rs      a tab, its blocks and their layout in Wave's store
  src/generated.rs  the RPC, written by `just gen-rpc`; never edited by hand
crates/wave-app/    the application
  src/state.rs      what all windows share: `wavesrv`'s state, configuration, events
  src/backend.rs    the thread that starts `wavesrv` and writes to its store
  src/windows.rs    which windows there are; what `wavesrv` asks of the app
  src/instance.rs   one app for each data directory; a second start asks it
  src/signals.rs    ends the app in order when the system asks for that
  src/summon.rs     hides the window of the global hotkey and brings it back
  src/window.rs     one window: a workspace, its tabs, the panels around them
  src/tab.rs, tab/  the panes of a tab: focus, dragging, frames
  src/layout.rs     the tree of panes, its geometry, Wave's form of it (no UI)
  src/pane.rs       `PaneView`: what a view has to do to be in a pane
  src/views/        the views; `views/mod.rs` names them all
  src/keys.rs       Wave's key bindings and commands
  src/connections/  other computers: state, questions, the button in a header
  src/aipanel/      Wave AI
  src/updater.rs    new versions: find, check, put in place
  src/package.rs    how this copy was packaged; name and version
  src/vault.rs      seals Wave's secrets with a key from the system's keychain
  schema/           copies of Wave's schemas and defaults, by `just gen-rpc`
  src/webhost.rs    the system's web view: pages, keys, downloads, stores
  src/builder.rs    the window that makes WaveApps
assets/web/         the app's own pages, written by `just build-pages`
tools/web/          their sources (JavaScript; needs Node only to build them)
tools/gen-rpc/      the generator (Go; runs inside a checkout of Wave)
tools/package/      installers for the three systems, and their signatures
tools/dev/          formatter, docs check, commit-msg check, doctor, UI check
```

## Conventions

- Conventional Commits (`type(scope): summary`, ≤ 72 characters), enforced by
  the commit-msg hook. Scopes: term, backend, app, dev, deps.
- Comments say why, not what.
- `gpui-kit`, `gpui-webview` and `wry` move together: `gpui-webview` takes
  `wry`'s types, so the two versions must match.
- Git identity: `petronijus <petronijus@bastla.com>`.

Details, per-OS setup and troubleshooting: `docs/development.md`. Releases:
`docs/release.md`.
