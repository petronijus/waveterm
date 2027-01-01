# Development

How to set up a machine, what the checks are, and how the repo is wired for
humans and coding agents. The rules themselves are in `AGENTS.md`.

## Machines

There is deliberately no hosted CI: `just ci` is the CI, run once on each
system, and the pre-push hook runs the fast lane on every push.

| System | State |
|---|---|
| macOS (Apple silicon) | builds, for Intel too; `just check`, `just test-backend` and `just test-ui` pass (2026-12-26) |
| Linux | builds; clippy, the tests of both parts and `just test-ui` pass on Debian 12 (x86-64, a container) in a virtual X11 display (2026-12-26). Not covered there: a real desktop |
| Windows | builds; the unit tests of the app, the terminal and the backend, and the UI scenarios pass on Windows 11 in a virtual machine without a graphics card (2026-12-26). Not covered there: signals and other computers (the scenarios skip them), WSL |

## Toolchain

| Tool | Version | Why |
|---|---|---|
| Go | ≥ the `go` line of `go.mod` | the server and `wsh` |
| Rust | `rust-toolchain.toml` | pinned so that all machines get the same clippy |
| Zig | 0.17.x | `libghostty-vt` compiles Ghostty's sources, which need exactly this; also the C compiler of the server on Linux and Windows; another Zig can be named with `ZIG=/path/to/zig` |
| Xcode with the Metal toolchain | current | GPUI compiles its shaders (macOS) |
| just, lefthook, gitleaks | current | task runner, git hooks, secret scan |
| uv | current | runs ruff for the Python dev scripts |
| Node | ≥ 20 | only for `just package` (the widgets' scaffold) and `just build-pages` |
| python3 | ≥ 3.9 | hooks, docs check, UI check (standard library only) |

`just doctor` checks it and prints the fix for anything missing.

### macOS

```sh
brew install go rustup zig just lefthook gitleaks uv
xcodebuild -downloadComponent MetalToolchain
```

### Linux

The browser pane is WebKitGTK, and the app runs on X11 or
XWayland because that web view needs it.

```sh
# Arch
sudo pacman -S go rustup zig just lefthook gitleaks uv webkit2gtk-4.1 gtk3 libxkbcommon-x11 fontconfig
# Ubuntu: the libraries only
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev
```

Without a display the UI check runs in a virtual one:
`xvfb-run -a -s "-screen 0 1600x1000x24" just test-ui`. It takes no screenshots
on Linux, because GPUI cannot draw into an image there.

In a container run it as a normal user with a `XDG_RUNTIME_DIR` and `openssh-client`. As
`root` the step fails that checks a copy nobody may replace: `root` may write anywhere.
`tools/package/linux/Dockerfile` describes the container for releases; it has
all that a build needs.

### Windows

Visual Studio Build Tools with the Windows SDK (GPUI compiles its shaders
with the SDK's `fxc.exe`, so it cannot be cross-compiled from Linux), Git
Bash for the recipes, and:

```sh
winget install GoLang.Go Rustlang.Rustup zig.zig Casey.Just evilmartians.lefthook Gitleaks.Gitleaks astral-sh.uv
```

### Then, in every clone

```sh
just setup
```

## Checks

| Recipe | Runs | When |
|---|---|---|
| `just check` | formatting, clippy with warnings as errors, `go vet`, `just lint-docs`, `just test`, `just test-go` | pre-push hook; Claude Code Stop hook |
| `just test` | unit tests and `wave-term` against real programs on a real PTY | part of `just check` |
| `just test-go` | the tests of the Go part; Go repeats only what changed | part of `just check` |
| `just gen --check` | that schemas, the Go client and the Rust side of the RPC fit the Go types | part of `just ci` |
| `just test-backend` | `wave-backend` against the real `wavesrv`: typing, output in order, a restart. Builds it first, unless `WAVESRV` names one | part of `just ci` |
| `just test-ui` | `tools/dev/ui-check.py`: the real app, driven in the background, with a home directory of its own | part of `just ci` |
| `just check-windows` | clippy on the Windows code from macOS or Linux, with zig as its C compiler (`rustup target add x86_64-pc-windows-gnu`) | by hand, after changes behind `cfg` or to dependencies |
| `just docs-review` | the docs-writer agent (`claude -p`, Markdown files only) on everything changed since its last review, then the docs check; the reviewed state goes to `.claude/docs-reviewed` | before a commit that is meant to be pushed; the pre-push hook refuses without it |
| `just ci` | `just check`, `just gen --check`, `just test-backend`, `just test-ui` and the optimised build; neither the docs review nor `just check-windows` | before a commit that is meant to be pushed |

What the tests cover: PTY to screen and back (typing, Ctrl, Alt, resize,
colours, wide characters, selection, history, titles, clipboard requests,
synchronized output), the RPC client against a scripted server, the layout
tree's geometry and its stored form, what the address bar makes of typed text,
and in the running app typing, splits, focus, a page with a script, closing,
and the same panes after a restart. Every view has a scenario of its own in
`tools/dev/ui`, from tabs and settings to git, files, Wave AI and updates. The
PTY tests run almost only on macOS and Linux; on Windows there are two. Not covered: the look of the page itself, input
methods, and shortcuts while a page has the keyboard: only which keys are
taken is tested, not that a system delivers them.

## wavesrv and its directories

The app runs the `wavesrv` that `WAVESRV` names, or the one in `bin` beside its
own program. `just run` and `just test-ui` build it into `dist` and set the
variable (`tools/backend/build.py`). Its version is that of the app, from `Cargo.toml`.

| | Data | Settings |
|---|---|---|
| macOS | `~/Library/Application Support/waveterm` | `~/.config/waveterm` |
| Linux | `~/.local/share/waveterm` (`XDG_DATA_HOME`) | `~/.config/waveterm` (`XDG_CONFIG_HOME`) |
| Windows | `%LOCALAPPDATA%\waveterm\Data` | `%USERPROFILE%\.config\waveterm` |

A build from `cargo` has `waveterm-dev` instead of `waveterm`, and so never touches the
data of the installed app. `WAVETERM_DATA_HOME` and `WAVETERM_CONFIG_HOME` name others, and
who still has the `~/.waveterm` of Wave 0.8 keeps it.

The app's own log, with what `wavesrv` says, is `waveapp.log` in the data
directory.

A start waits up to five seconds for an earlier `wavesrv` to let go of the data,
then says that another copy is running. To start with an empty window, quit the app and move the data directory away.

## Web pages

`webhost.rs` puts one face on WebKit (macOS), WebKitGTK (Linux) and WebView2
(Windows). A page is a native view above everything GPUI draws, so it is hidden
whenever something of ours should cover it, and it is not in the pictures of
the UI check.

On Windows a pane is there before its web view. `wry` waits for WebView2 in a
message loop of its own, in which GPUI goes on working, and that panics while
somebody holds the app; inside of a task it would stand still instead. So views
are made in a window message of their own (`webhost/turns.rs`), and
`webhost/host.rs` keeps what is asked of a view until it is there. A debug build
does the latter on macOS too, with `WAVETERM_LATE_PAGES=1`.

The app's own pages (Excalidraw, Wave's virtual DOM) are written in
JavaScript in `tools/web`. `just build-pages` bundles them into `assets/web`,
together with the licenses of what is in them; the result is committed and ends
up in the binary, so building the app needs no Node. A debug build reads them
from the directory: a page that was built again is there after a restart.

Two scenarios of the UI check belong to them: `web` (the browser pane against a
small server of its own) and `webapps` (tips, drawings, virtual DOM, Tsunami,
the builder). `web_late` and `webapps_late` are the same with the views made as
on Windows.

## The RPC types

`crates/wave-backend/src/generated.rs` comes from the Go types: `just gen` runs
`cmd/generaters`. It also writes `schema/`, with which the settings check and
complete the JSON files, and the Go client of `wsh`. Run it after a change to
`pkg/wshrpc/wshrpctypes.go`, `pkg/wconfig` or `pkg/waveobj`; `just ci` fails when
something is out of date.

## What the editor knows about CSS and HTML

`crates/wave-app/web-data/` has the properties, tags and attributes the editor
suggests and explains, from Microsoft's `@vscode/web-custom-data`, which Monaco
uses too. `tools/dev/gen-web-data.py` downloads the version it names and writes
the files; they are not edited by hand.

## Secrets

`wavesrv` keeps them sealed in its configuration directory. The key is in the
system's keychain under `https://waveterm.local/secrets`; on Linux that
needs a Secret Service such as GNOME Keyring or KWallet. Under the UI check the
key is a random one for each run, so that no dialog of the keychain appears.

## Git hooks (lefthook)

| Hook | Does |
|---|---|
| pre-commit | formats staged files and re-stages them; gitleaks scans the staged diff; the docs check |
| commit-msg | Conventional Commits, subject ≤ 72 characters |
| pre-push | the docs review covers the pushed commit (`tools/dev/docs-review.py`; an autosync and a machine without `claude` pass with a note), then `just check` |

Personal overrides go into `lefthook-local.yml` (gitignored).

## Coding agents

- `AGENTS.md` holds the rules for every agent; Claude Code reads
  `CLAUDE.md`, which imports it.
- `.claude/` (committed): `settings.json` (permissions and hooks), `hooks/`,
  `agents/` (test-runner, test-writer, responsiveness-reviewer, docs-writer)
  and `harness-version`, the version of Petr's harness standard this repo
  follows (`/project-setup upgrade` brings it up to date).
- Personal Claude settings: `.claude/settings.local.json`, `CLAUDE.local.md`
  (gitignored).

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| Terminal output is about 100 times slower than it should be | Ghostty was built in Zig's Debug mode. Its build script follows cargo's `debug` setting: keep `debug = false` for `libghostty-vt-sys` in `Cargo.toml` |
| Cargo cannot choose a version of `gpui-pre-macros` | something depends on `gpui-wry`, the old name of `gpui-webview`; it pins an older GPUI |
| `WebViewBuilder` "expected `wry::…`, found `wry::…`" | two versions of `wry`; ours must match the one `gpui-webview` uses |
| A key does nothing in a terminal pane | GPUI Kit binds some keys for every window (Tab, Shift-Tab, Shift-F10, Ctrl-C on Linux and Windows). `key_bindings` in `crates/wave-app/src/main.rs` gives them back with `NoAction`; look for new ones in `gpui-base`'s `root.rs` after an update |
| The first letter typed in Git Bash is missing, on Windows | Cygwin's: the first new size of its console eats the next key, in 12 of 30 shells that were asked without Wave. PowerShell and `cmd` lose nothing. `run_in_shell` in `tools/dev/ui/kit.py` types a space first |
| A build crawls, and the disk works more than the processor | too little memory: one `rustc` for the app takes more than a gigabyte. `CARGO_BUILD_JOBS=2` and `GOMAXPROCS=3` in the environment |
| The first build takes ten minutes and more | dependencies are optimised in debug builds too (`opt-level = 2`), so that the app is usable; it happens once |
| The push is refused: "has not reviewed" | `just docs-review`, commit its changes and `.claude/docs-reviewed`, push again. Only when Claude cannot run: `tools/dev/docs-review.py by-hand "<reason>"` |
| `docs-check` names a path or recipe that is right in context | write the reference so it cannot be misread, or put `<!-- docs-check: ignore -->` on that line |
