# Building & releasing the fork

This fork is built **per-platform on each OS** (no hosted CI) — macOS on a Mac,
Linux on a Linux box/VM, Windows on a Windows box/VM. Build from the `release`
branch (or whatever branch you want to ship).

## Prerequisites (all platforms)

- **Go** (1.24+)
- **Node** (22.12+) + npm — `@electron/rebuild` / `node-abi` refuse older Node with `EBADENGINE`
- **[Task](https://taskfile.dev)** (`go-task`) — the build runner
- **Zig** — used to cross-compile the `wsh` helper

The fork runs on **Electron 44** (Chromium 152 / Node 24). The Electron binary is downloaded on
the first `electron` invocation after `npm install` (Electron 42+ no longer does it in
`postinstall`), so the first `task dev` / `task package` after a fresh checkout takes a moment
longer. See [Upgrading Electron](#upgrading-electron) before bumping the version.

Then, once per checkout:

```sh
git clone https://github.com/petronijus/waveterm.git
cd waveterm
git checkout release
task init        # npm install + go mod tidy (+ docsite deps)
```

## Run the dev app (any OS)

```sh
task dev         # full dev app with hot reload
task electron:quickdev   # faster: arm64/native only, no docsite, no wsh rebuild
```

Note: dev-only widgets (the `dev` shortcut and the `apps` launcher) appear in `task dev`
but **not** in a packaged build — that's expected (`isDev()` gating). To show the apps
launcher in a packaged build, set `"feature:waveappbuilder": true` in `settings.json`.

## Package an installer

```sh
task package     # builds an installer for the CURRENT platform → ./make
```

`task package` only builds for the OS it runs on. Artifacts land in `./make`:

| OS          | toolchain notes                                                                                                                                                                                                                                            | artifacts in `./make`                          |
| ----------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------- |
| **macOS**   | Xcode CLT + an `Apple Development` cert in your keychain. **See "macOS notes" below** — sign the build (ad-hoc/unsigned silently breaks notifications), and run with network so the timestamp step succeeds.                                               | `Wave-darwin-{arm64,x64}-<ver>.{dmg,zip}`      |
| **Linux**   | system build deps for electron-builder targets (e.g. `rpm`, `fakeroot`, `snapcraft` for snap; **`libarchive-tools`** for `pacman` — fpm shells out to `bsdtar` and dies with `exit code 127` without it; AppImage/deb work out of the box on most distros) | `*.deb` / `*.AppImage` / `*.pacman` / `*.snap` |
| **Windows** | Node/Go/Zig/Task on PATH; a recent MSVC / Build Tools if any native module needs rebuild. **See "Windows notes" below — a bare `task package` can ship a broken installer.**                                                                               | `*.exe` (NSIS) + `*.zip`                       |

### macOS notes

- **Sign the build — notifications need it.** macOS delivers Electron notifications through
  `UNUserNotificationCenter`, which requires a real code signature (a Team ID). An
  **ad-hoc / unsigned** app is _silently_ dropped: no banners, and the app never even appears
  in **System Settings → Notifications**. (Linux/Windows don't have this requirement — that's
  why notifications worked there but not on a `CSC_IDENTITY_AUTO_DISCOVERY=false` macOS build.)
  So let electron-builder sign with your `Apple Development` cert (auto-discovered from the
  keychain — do **not** pass `CSC_IDENTITY_AUTO_DISCOVERY=false`):
  ```sh
  task package          # signs with the Apple Development cert in your keychain
  ```
- **The timestamp "failure" was a sandboxed build, not the cert.** `codesign --timestamp`
  contacts `timestamp.apple.com`; if the build runs with no network it aborts with
  `A timestamp was expected but was not found` (electron-builder exits 201). Run the package
  step with normal network access and it timestamps fine. (Signing every Electron component
  with a per-file timestamp request is slow — a signed package takes noticeably longer.)
- **`task package` used to fail at `go:mod:tidy` on a rebuild** (`malformed import path ...
invalid char ' '`, or `no matching versions` for `waveterm/dist/...`, exit 201): `clean` ran
  in parallel with the builds while `go mod tidy` walked the previous build's `make/` and the
  half-rewritten `dist/`. Fixed in the fork: `go.mod` `ignore`s `dist`, `make` and
  `node_modules`, and `package` runs `clean` before anything else. `rm -rf make` beforehand is
  no longer needed.
- **Gatekeeper & launch.** An `Apple Development`-signed (non-notarized) app is `spctl`-rejected
  but still runs locally because a locally-built app carries no `com.apple.quarantine`. Launch
  via Finder/`open`. If a launch flakes (app exits immediately), it's a stale process/lock —
  `pkill -9 -f WaveDev` (or `Wave`) then `open` again.
- **macOS 26/27 Command Line Tools can break every native link.** On a Mac whose CLT SDK is
  newer than Xcode's, `xcrun --show-sdk-path` hands out `/Library/Developer/CommandLineTools/
SDKs/MacOSX.sdk`, and if that SDK's `.tbd` stubs declare an architecture the installed `tapi`
  does not know (`arm64e.x1` on the 27.0 CLT), **every** cgo link and every `node-gyp` rebuild
  dies with `ld: tapi error: malformed file … unknown architecture`. It is not a Go, npm or
  electron-builder problem — `task generate`, `task package` and `electron-builder
  install-app-deps` all fail the same way. Point the build at Xcode's own SDK instead:
  ```sh
  export SDKROOT=/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk
  ```
- **Per-machine.** The cert lives only in your Mac's keychain, so only your Mac produces a
  signed (notification-capable) build. A machine without the cert yields an ad-hoc build with
  no notifications.
- **macOS 13 (Ventura) or newer to run.** Electron 44 dropped macOS 12; the DMG's
  `minimumSystemVersion` in `electron-builder.config.cjs` is set to match so the installer
  refuses older systems instead of shipping an app that cannot launch.
- **Unsigned dev builds now log why a notification never showed.** Electron 42+ posts through
  `UNUserNotificationCenter`, which reports the refusal only via the notification's `failed`
  event — both main-process call sites log it to `waveapp.log` (`[notification] failed to show`).

## Windows build

### Windows notes (hard-won)

Symptom of most of these: the installer builds fine, but the **packaged app launches
with no window**. Check `%LOCALAPPDATA%\waveterm\Data\waveapp.log` — `error running wavesrv ... ENOENT` means the
backend binary didn't make it into the package.

- **`wavesrv` silently dropped from the package** (fixed in the fork). `task package` used to
  run `clean` in parallel with `build:backend`: once Task had cached `build:server` as up to
  date it skipped it, then `clean` wiped `dist/bin`, so the installer shipped without
  `wavesrv.x64.exe`. `package` now runs `clean` first, and a cleaned `dist/bin` makes the
  fingerprinted builds stale, so they rebuild. Still check `dist\bin\wavesrv.x64.exe` exists
  before uploading an installer.
- **Count the `wsh` binaries before packaging.** `build:wsh` cross-compiles eight targets in
  parallel and the Go build cache can hit an internal compiler error on one of them
  (`internal compiler error: panic: unexpected decoding error: EOF` in
  `crypto/internal/fips140/edwards25519`, seen on `linux/mips`). In a `call`-chained script the
  failure is swallowed and electron-builder happily packages an installer with 7 of 8 helpers.
  Expect `dir dist\bin\wsh-*` to list **8** files; if not, `go clean -cache && task --force
build:wsh` and package again (`dist/` persists, only electron-builder needs to re-run).
- **`CC="zig cc"` is required.** The `generate` step does a native cgo build that
  defaults to `gcc` (absent on Windows) → `cgo: C compiler "gcc" not found`. Pointing
  `CC` at `zig cc` fixes it; the `wavesrv` cross-compile sets its own `-target` on top.
- **Skip the MSI target.** electron-builder auto-discovers a code-signing cert from the
  Windows store and signs the binaries; WiX `light.exe` then runs `-wx` (warnings =
  errors) and dies on the cert-table ICE check (`light.exe process failed 1032`). Build
  **`nsis` + `zip` only**; `CSC_IDENTITY_AUTO_DISCOVERY=false` keeps everything unsigned
  (matching the macOS build).
- **Broken global npm.** A self-installed global npm under `%APPDATA%\npm` shadows the
  Node-bundled one (the `npm.cmd` shim prefers the global prefix). If `npm install`
  throws `Class extends value undefined …minipass-sized`, remove/rename
  `%APPDATA%\npm\node_modules\npm` so the bundled npm is used.

## Upgrading Electron

Everything that had to move together for the 41 → 44 bump (2026-09-05), so the next bump is
a checklist rather than an archaeology dig:

1. **`electron`** in `package.json`, plus **`@types/node`** to the major Electron bundles
   (44 → Node 24) — check the release notes on `github.com/electron/electron/releases`.
2. **`node-abi`** (a direct devDependency) must know the new Electron's ABI or
   `electron-builder install-app-deps` aborts with `Could not detect abi for version X and
runtime electron` right in `postinstall`. Bump it to the latest before `npm install`.
   **`electron-builder`** to the latest 26.x at the same time (it pins `@electron/rebuild`).
3. **`electron.vite.config.ts`** — the `CHROME` / `NODE` bundle targets (`chrome152` / `node24`)
   follow the bundled Chromium and Node.
4. **`tsconfig.json` `lib`** — `es2022` since `@types/node` 24 no longer references it and the
   code uses `Array.prototype.at`; a lower lib surfaces as `Property 'at' does not exist`.
5. **`electron-builder.config.cjs` `mac.minimumSystemVersion`** — follow Electron's macOS floor.
6. **Read the "Planned Breaking Changes" doc** for every major in between
   (`electronjs.org/docs/latest/breaking-changes`) and grep `emain/` + `frontend/` for the
   APIs it names. 42–44 touched notifications (signing), the `clipboard` module (renderer
   access removed; the fork only uses `navigator.clipboard`), dialog defaults, and
   `select-client-certificate`.
7. **The smoke driver's `playwright-core`** (`.kilocode/skills/run-desktop/`) must support the
   new Chromium — 1.61 connected to Chromium 152's DevTools and then hung in `launch`; 1.63
   works. Run `npx tsc --noEmit` (diff against the previous baseline — the repo carries a few
   known errors) and the smoke suite before merging.

## Publish to a GitHub release

Build on each OS, then attach the artifacts to the fork's release from any machine
with `gh`:

```sh
gh release upload <tag> ./make/<artifact> --repo petronijus/waveterm
# e.g. gh release upload v0.14.5-pj.1 ./make/Wave-linux-x86_64.AppImage --repo petronijus/waveterm
```

(Create the release first with `gh release create <tag> --target release --latest --title "…" --notes "…"`.
Not a pre-release: GitHub only shows the "Latest" badge on a full release.)
