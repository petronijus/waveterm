# Wave — instructions for coding agents

Terminals and web pages in split panes: an app in Rust on GPUI and a server in
Go, for macOS, Linux and Windows. It grew out of Wave Terminal, whose Electron
interface it replaced. This file is for every coding agent (Claude Code, Cursor,
Codex, …); humans start at `README.md`.

Read `docs/PLAN.md` for the phase, the decisions and the open risks before
adding a feature or a dependency. `docs/parity/` compares each feature with the
Electron app and changes with the code; that app's source is under the tag
`v0.14.6-pj.35` (`git show v0.14.6-pj.35:frontend/…`).

The repo is public: no secrets, addresses, host names or notes about anybody's
machines in it.

## Hard rules

- **Idle costs nothing.** No timers, polling or animation frames while
  nothing changes. A pane that is not drawn takes no screens: the session
  announces a change once and stays quiet until `Session::screen` is called.
  The exceptions are the recorder's (`docs/debugging.md`): its guard looks once a
  second, Linux and Windows ask the main loop every two, and the Debug pane reads the
  numbers every ten while it is seen.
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
- An installed app uses the data and configuration that Wave always had, so the
  store has to stay readable: change it only by a migration in `db/`. A build
  from `cargo` uses `waveterm-dev`; never point one at the installed app's data.
- Web pages are untrusted and cannot send the app anything. The shortcuts that
  work inside of them come from the system's web view, and only keys that are
  bound (`webhost/chords.rs`). Only the app's own pages (`assets/web`) send
  messages; they load nothing from the network and never see `wavesrv`'s key.
- `unsafe` needs a `SAFETY` comment (clippy enforces it). The one on
  `Emulator` must be checked again whenever the `libghostty-vt` revision moves.
- What `flight::note` and `blackbox::set` get can end in a public issue: kinds and
  numbers, never a path, an address, a title or what somebody typed.
- All code, comments, docs, logs, commit messages and UI strings are in
  English.
- Never commit, print or log secrets.

## Commands

`just` is the only entry point; `just` alone lists every recipe.

| Command | What it does |
|---|---|
| `just setup` | check the toolchain, install git hooks, fetch dependencies |
| `just run` | build the server and run the app (debug build) |
| `just check` | fast lane: formatting, clippy, vet, docs check, tests of both parts |
| `just check-windows` | clippy on the Windows code from macOS or Linux; run it after changes behind `cfg` or to dependencies |
| `just test-ui` | drive the real app in the background: typing, splits, focus, a web page; screenshots in `target/ui/` <!-- docs-check: ignore --> |
| `just test-backend` | `wave-backend` against the real `wavesrv` |
| `just gen` | write the schemas, the Go client and the Rust side of the RPC again after Go types changed |
| `just build-backend` | `wavesrv` and `wsh` in `dist`; the recipes that need them do it themselves |
| `just ci` | full gate: `just check`, the generated files, `just test-backend`, `just test-ui`, the optimised build |
| `just docs-review` | the docs agent corrects the docs for everything changed since its last review; before a commit that will be pushed (the pre-push hook refuses without it) |
| `just package` | installers for this system in `target/package/` (`docs/release.md`) <!-- docs-check: ignore --> |
| `just build-pages` | bundle `tools/web` into `assets/web` after a change there |
| `just fmt` | format everything (`tools/dev/format.sh`) |

There is no hosted CI. `just ci` is the CI, run on each of the three systems.
A change is done when it is green on the one you have; say which you did not
run.

## Layout

```
crates/wave-term/   terminal session: emulator, PTY, screen, key encoding (no UI)
crates/wave-backend/ the Go server: start it, talk to it, a block as a terminal (no UI)
  src/store.rs      a tab, its blocks and their layout in Wave's store
  src/generated.rs  the RPC, written by `just gen`; never edited by hand
crates/blackbox/    the recorder: crashes, hangs, vital signs, GitHub issues; knows
                    nothing about Wave, other projects use it too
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
  src/flight/       Wave's side of the recorder: what it notes, measures and asks
  src/updater.rs    new versions: find, check, put in place
  src/package.rs    how this copy was packaged; name and version
  src/vault.rs      seals Wave's secrets with a key from the system's keychain
  src/webhost.rs    the system's web view: pages, keys, downloads, stores
  src/builder.rs    the window that makes WaveApps
assets/web/         the app's own pages, written by `just build-pages`
tools/web/          their sources (JavaScript; needs Node only to build them)
cmd/server, cmd/wsh the Go programs; cmd/generate* write code from the Go types
pkg/                the Go server; `pkg/wshrpc/wshrpctypes.go` defines the RPC,
                    `pkg/wconfig` the settings
db/                 migrations of the store
schema/             schemas of the configuration, by `just gen`; the app has them too
tsunami/            widgets written in Go: library, builder, React runtime
tools/backend/      builds the Go part into dist/, and generates
tools/package/      installers for the three systems, and their signatures
tools/dev/          formatter, docs check, docs review, commit-msg check, doctor, UI check
```

## The Go part

- It came from Wave, and fixes are still taken from upstream by hand, one at a time
  (`git cherry-pick -x` from `wavetermdev/waveterm`): keep its structure and
  names where there is no reason to change them.
- A new RPC command goes into `pkg/wshrpc/wshrpctypes.go` and
  `pkg/wshrpc/wshserver/wshserver.go`, then `just gen`. A new setting goes into
  `pkg/wconfig/settingsconfig.go`, its default beside it, then `just gen`.
- String constants instead of enum types; `Make…` instead of `New…`; `lock.Lock();
  defer lock.Unlock()` in small helpers; JSON names in lower case without underscores.
- `wsh` runs on other computers in older versions too: an RPC only gains fields.

## Conventions

- Conventional Commits (`type(scope): summary`, ≤ 72 characters), enforced by
  the commit-msg hook. Scopes: term, backend, app, dev, deps; for the Go part
  the name of its package (`conn`, `ai`, `sync`, …).
- Comments say why, not what.
- `gpui-kit`, `gpui-webview` and `wry` move together: `gpui-webview` takes
  `wry`'s types, so the two versions must match.
- One branch, `main`; no others unless somebody asks for one.
- Git identity: `petronijus <petronijus@bastla.com>`.

Details, per-OS setup and troubleshooting: `docs/development.md`. Releases:
`docs/release.md`. Crashes and slowness: `docs/debugging.md`.
