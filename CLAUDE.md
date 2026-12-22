# Working in this fork (petronijus/waveterm)

Personal fork of [Wave Terminal](https://github.com/wavetermdev/waveterm). This top section is
the **fork operational guide** — read it before branch / merge / release / build work. Companion
docs: **[FORK.md](./FORK.md)** (what the fork adds + roadmap) and **[BUILDING.md](./BUILDING.md)**
(per-OS build detail). Wave's own engineering skill guides are kept below.

> This repo is **public**. Never commit secrets, IPs, hostnames, tokens, or internal infra.
> Machine-specific build/deploy details stay out of this repo.

## Commit identity

Personal fork → always commit as **`petronijus@bastla.com`** (name `petronijus`), never the work
email. Set per checkout before committing:

```sh
git config user.email petronijus@bastla.com
git config user.name petronijus
```

## Branches — there is one: `main`

- **`main`** holds everything: upstream plus all fork work. Work, commit, build and release from it.
- **Never create a branch** (local, remote or for a worktree) unless Petr explicitly asks for one.
  This also applies to agents and to big or risky changes.
- No `--no-verify`, no force-push to `main`. Prefer new commits over amends.

## Parallel sessions

Two sessions often work on this repo at once, in the same checkout. So:

- **`git fetch` and re-read `git status` + `git rev-parse HEAD`** before any commit, merge or push:
  `main` moves under you. Integrate with `git pull --rebase` when the tree is clean.
- **Stage only your own files.** Uncommitted changes you did not make belong to the other session.
- **Never run two `task package` builds in the same working tree** (`task package` does
  `rm -rf make` and spawns long-lived children — concurrent builds collide and orphan processes).
- A long build that must not collide with ongoing work gets a detached worktree, which needs no
  branch: `git worktree add --detach ../waveterm-<purpose> main`; remove it when done. A fresh
  worktree has no deps — run `task init` once. npm 11 skips dependency install scripts it has not
  been told to allow (`npm warn install-scripts …`), so the Electron binary is not downloaded:
  follow with `node node_modules/electron/install.js`, and `npm install` in
  `.kilocode/skills/run-desktop` for the smoke suite.

## Tasks / planning

- Roadmap & planned features: **[FORK.md](./FORK.md)** ("Planned").
- The detailed working plan and cross-machine build-handover tasks are tracked **privately,
  outside this public repo** — don't reproduce them here.

## Inline terminal images

Sixel + iTerm2 IIP render in terminal blocks (`@xterm/addon-image`, loaded in
`frontend/app/view/term/termwrap.ts`) — the addon also advertises sixel in its DA1 reply, so
tools auto-detect it. Nothing renders unless something _emits_ an image, so a producer has to
be installed: `brew install chafa libsixel timg`. Use `chafa -f sixel` — `chafa -f iterm2`
emits TIFF inside the IIP envelope, which the browser cannot decode (the original fork's
hand-rolled TIFF decoder was deliberately not carried over).

## Staying current with upstream

```sh
git fetch upstream
git checkout main && git pull --ff-only
git merge upstream/main && git push origin main
```

## Building & running

Prereqs (all OSes): **Go**, **Node**, **[Task](https://taskfile.dev)** (`go-task`), **Zig**.
Once per checkout: `task init`.

```sh
task dev               # dev app, hot reload
task electron:quickdev # faster dev (native arch, no docsite/wsh rebuild)
task package           # installer for the CURRENT OS → ./make
```

**After every bigger feature, run the regression smoke suite** (badges, background-tab
throttling, main-process notifications): build the dev app, then
`node .kilocode/skills/run-desktop/smoke.mjs` — see the run-desktop skill for details.
Extend the suite when a feature adds behavior worth guarding.

`task package` builds **only for the OS it runs on**, so a full release is built per-OS:

| OS          | how / notes                                                                                         | artifacts in `./make`                     |
| ----------- | --------------------------------------------------------------------------------------------------- | ----------------------------------------- |
| **macOS**   | `task package` on a Mac. Unsigned without a cert (right-click → Open on first run).                 | `Wave-darwin-{arm64,x64}-<ver>.{dmg,zip}` |
| **Linux**   | `task package` on Linux (+ electron-builder deps for deb/AppImage/snap).                            | `*.deb` / `*.AppImage` / `*.snap`         |
| **Windows** | `task package` on Windows (Node/Go/Zig/Task on PATH; MSVC Build Tools if a native module rebuilds). | `*.exe` (NSIS)                            |

Dev-only widgets (the `dev` shortcut, the `apps` launcher) appear only in `task dev`, not in a
packaged build (`isDev()` gating). To show the apps launcher in a packaged build, set
`"feature:waveappbuilder": true` in `settings.json`.

## Releasing

1. Ensure `main` is built and tested.
2. Bump the version — `task version -- pj` (`0.14.5-pj.10` → `-pj.11` → `-pj.12`, …). Commit it.
   **The version must change every release or auto-update is a no-op**: electron-updater
   compares `package.json` versions, never git tags, so ten releases all reading `0.14.5`
   look identical to an installed app.
3. Tag + create the GitHub release. **Not a pre-release** — GitHub only puts the "Latest"
   badge on a full release, so marking these as pre-releases left the badge stranded on an
   old version:
   `gh release create <tag> --target main --latest --title "…" --notes "…" --repo petronijus/waveterm`
4. Build on each OS, then attach every artifact:
   `gh release upload <tag> ./make/<artifact> --repo petronijus/waveterm`
5. **Attach the update manifests and blockmaps** — without them the updater 404s and every
   client reports "up to date" forever. Per OS, upload `./make/pj*.yml`, plus a copy renamed
   to the `latest*` name, plus every `*.blockmap`:

   | OS      | built manifest | also upload as     | why the copy                                                                                                                          |
   | ------- | -------------- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------- |
   | macOS   | `pj-mac.yml`   | `latest-mac.yml`   | installs still on a non-prerelease version (`0.14.5` and earlier) run with `allowPrerelease=false` and only ever fetch `latest-*.yml` |
   | Windows | `pj.yml`       | `latest.yml`       | same                                                                                                                                  |
   | Linux   | `pj-linux.yml` | `latest-linux.yml` | same                                                                                                                                  |

   electron-builder will not generate the `latest*` copies itself: `generateUpdatesFilesForAllChannels`
   is ignored for the GitHub provider (`app-builder-lib/out/publish/updateInfoBuilder.js:39`),
   so the rename is manual. The blockmaps are what make updates download a delta instead of
   the full ~200 MB.

**Upload as its own step, not chained onto the build.** A dropped SSH connection to a build VM
once killed electron-builder mid-write and produced a 474 KB "installer" instead of 158 MB.
Before uploading, compare artifact sizes against the previous release — a truncated artifact is
otherwise indistinguishable from a good one.

Fork releases keep the upstream base they were cut from and append the fork iteration:
base `0.14.5` → `0.14.5-pj.11`, `0.14.5-pj.12`, … and the tag matches (`v0.14.5-pj.11`).
The version in `package.json` now carries the `-pj.N` suffix too — before pj.11 it read a
bare `0.14.5` on every release, which is why auto-update could never work.

The counter is **global** — an upstream merge that lifts the base does _not_ reset it:
`0.14.5-pj.11` → `0.14.6-pj.12`. One always-growing number identifies a fork build regardless
of the base it sits on (ordering still works: the base is compared first). Because the merge
overwrites `package.json` with a bare upstream version, `version.cjs` recovers the last used N
from the `v*-pj.*` git tags, so bump only from a checkout that has the fork tags fetched.

The pj number is also shown in the app itself: a `pj.N` badge sits at the right end of the tab
bar (and in the vertical tab bar's macOS header) — click opens the **changelog**, the last 10
GitHub releases of this repo with their notes (`frontend/app/tab/versionbadge.tsx`,
`frontend/app/modals/changelog.tsx`, fetched and cached in `emain/emain-changelog.ts`; About is
still one click away from its footer and from Help → About). Release notes are rendered as
markdown, so a screenshot, GIF or video attachment in a release shows up in the app — which
means it is worth putting one there.

One-time caveat, already spent: semver ranks `0.14.5-pj.N` _below_ a plain `0.14.5`, so the
pj.1–pj.10 builds (all reporting `0.14.5`) cannot auto-update to pj.11 and need a manual
reinstall — which they need anyway, since they are unsigned and pj.11 onward is signed.

The `pj` prerelease identifier doubles as the **update channel**, wired in
`electron-builder.config.cjs` (`publish.channel`) — the tag's channel and the updater's
channel have to agree or `GitHubProvider` matches no release at all.

### macOS signing

Release builds are signed with the **Developer ID Application** cert (Team `ASFPR2T2DQ`) and
notarized; Squirrel.Mac refuses to install an update whose bundle isn't signed with the same
identity as the running app, so an unsigned mac build can download an update but never apply
it. Signing activates only when the env is present — `CSC_LINK`, `CSC_KEY_PASSWORD`,
`APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `APPLE_TEAM_ID` — so plain local builds are
unaffected. Credentials live in 1Password; the release skill pulls them, they are never
stored in this repo.

---

@.kilocode/rules/rules.md

---

## Skill Guides

This project uses a set of "skill" guides — focused how-to documents for common implementation tasks. When your task matches one of the descriptions below, **read the linked SKILL.md file before proceeding** and follow its instructions precisely.

| Skill        | File                                     | Description                                                                                                                                                                                                                                 |
| ------------ | ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| add-config   | `.kilocode/skills/add-config/SKILL.md`   | Guide for adding new configuration settings to Wave Terminal. Use when adding a new setting to the configuration system, implementing a new config key, or adding user-customizable settings.                                               |
| add-rpc      | `.kilocode/skills/add-rpc/SKILL.md`      | Guide for adding new RPC calls to Wave Terminal. Use when implementing new RPC commands, adding server-client communication methods, or extending the RPC interface with new functionality.                                                 |
| add-wshcmd   | `.kilocode/skills/add-wshcmd/SKILL.md`   | Guide for adding new wsh commands to Wave Terminal. Use when implementing new CLI commands, adding command-line functionality, or extending the wsh command interface.                                                                      |
| context-menu | `.kilocode/skills/context-menu/SKILL.md` | Guide for creating and displaying context menus in Wave Terminal. Use when implementing right-click menus, adding context menu items, creating submenus, or handling menu interactions with checkboxes and separators.                      |
| create-view  | `.kilocode/skills/create-view/SKILL.md`  | Guide for implementing a new view type in Wave Terminal. Use when creating a new view component, implementing the ViewModel interface, registering a new view type in BlockRegistry, or adding a new content type to display within blocks. |
| electron-api | `.kilocode/skills/electron-api/SKILL.md` | Guide for adding new Electron APIs to Wave Terminal. Use when implementing new frontend-to-electron communications via preload/IPC.                                                                                                         |
| waveenv      | `.kilocode/skills/waveenv/SKILL.md`      | Guide for creating WaveEnv narrowings in Wave Terminal. Use when writing a named subset type of WaveEnv for a component tree, documenting environmental dependencies, or enabling mock environments for preview/test server usage.          |
| wps-events   | `.kilocode/skills/wps-events/SKILL.md`   | Guide for working with Wave Terminal's WPS (Wave PubSub) event system. Use when implementing new event types, publishing events, subscribing to events, or adding asynchronous communication between components.                            |
| run-desktop  | `.kilocode/skills/run-desktop/SKILL.md`  | Build, run, and drive the Wave Terminal Electron app via a Playwright `_electron` REPL driver. Use to launch the app, screenshot it, click through its UI, or verify a change works in the real app (not just tests).                       |
