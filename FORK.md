# Fork notes — petronijus/waveterm

Status and plans for this personal fork of [Wave Terminal](https://github.com/wavetermdev/waveterm).
See [README](./README.md) for what the fork is and how to build it; upstream's own roadmap lives
in [ROADMAP.md](https://github.com/wavetermdev/waveterm/blob/v0.14.5/ROADMAP.md)
(removed upstream in 0.14.6).

## Branch model

- `main` — mirrors `wavetermdev/waveterm`, never carries fork features (only `git merge --ff-only upstream/main`).
- Topic branches — `feat/wave-theme`, `backport/ssh`, `feat/theme-picker`, etc. Each kept as a clean, rebaseable patch series.
- `release` — integration branch (`main` + merged topic branches); this is what gets built and released.

Staying current = rebase topic branches onto `main`, not merge.

## Development workflow (per task)

One branch per task, branched off `release`, merged back when the task is done:

```sh
# start a task
git checkout release
git pull            # if release is on the remote
git checkout -b feat/<task>      # e.g. feat/tab-notifications

# … work, committing as you go …

# finish a task → fold it into the integration branch
git checkout release
git merge feat/<task>            # fast-forward if release didn't move
git push origin release feat/<task>
```

- Build & release always from `release` (see [BUILDING.md](./BUILDING.md)).
- Never commit on `main` — it only mirrors upstream. If you accidentally push fork
  commits to `main`, reset it: `git push origin --force-with-lease <upstream-commit>:main`.
- Keep each `feat/*` branch focused on one task so it stays a clean, rebaseable series.
- Set your commit identity per machine before committing (this is a personal fork):
  `git config user.email <your-personal-email>`.

## Syncing with upstream

```sh
git fetch upstream
git checkout main && git merge --ff-only upstream/main && git push origin main
# then rebase each topic branch and rebuild release
git checkout feat/<task> && git rebase main
```

## Dependency security maintenance

When upstream stalls, the fork clears advisories itself (`npm audit`, and `govulncheck ./...`
from `golang.org/x/vuln/cmd/govulncheck`). As of 2026-12-22 `npm audit --omit=dev` and
govulncheck are clean. Things that are not obvious from `package.json`:

- **`overrides`** exist only because the newest release of the parent still pins a vulnerable
  version. Drop an entry once its parent ships the fix (an upstream merge that bumps the parent
  is the usual moment):
  - `@excalidraw/excalidraw` / `@excalidraw/mermaid-to-excalidraw` → `nanoid` (exact pins)
  - `katex`, `lodash-es` (via mermaid, chevrotain, `@streamdown/math`)
  - `glob`, `minimatch` (electron-builder, remark/eslint-mdx tooling)
  - `monaco-editor` → `dompurify`
  - `semver` (`electron-updater` and `app-builder-lib` hold it at `~7.7.x`)
  - `parse5` 7 → 8 (docs `cheerio`), `css-what` (docs `css-select`, `svgo`)
  - docs only: `serialize-javascript`, `tinypool`, `websocket-driver`, `sockjs` → `uuid`,
    `@waveterm/docusaurus-og` → `satori`, `sharp`
- **Do not run a bare `npm audit fix`**: it "fixes" `electron-updater` by downgrading it to an
  older release outside the advisory's range, and the fork's auto-update depends on the current
  one. Use an override plus `npm update <package>` (an override alone does not move a version the
  lockfile already holds).
- **Go standard library advisories** are cleared by the `go` line in `go.mod` and
  `tsunami/go.mod`; keep the two equal. Go downloads that toolchain by itself.
- **`ai` and `@ai-sdk/react` are pinned exactly** (5.0.222 / 2.0.224): later 5.x / 2.x pull in
  `undici` 5.x through `@ai-sdk/provider-utils`, and undici 5 has high advisories with no fix.
- **`monaco-editor` stays on 0.55**: 0.58 changed its `exports` map and `monaco-yaml` (through
  `monaco-worker-manager`) can no longer resolve its worker import.
- **Do not override `tar` to 8**: tar 8 dropped `tar.extract()` as an input-less stream, which
  node-gyp uses for the Electron headers, so `electron-builder install-app-deps` fails (macOS
  shows it; Linux had nothing to rebuild).
- **Remaining `npm audit` findings are build tooling only**: that `tar`, and `plist` 3 under
  `electron-builder` (recursion in the binary plist parser, which only ever reads our own
  files). `plist` 5+ is ESM-only and sits in the macOS signing path, so it waits for
  electron-builder to move.

## Done

- **Terminal aliases (text expansion)** — `term:aliases` maps a trigger word to the text it
  stands for (`{"AtoRun": "docker compose up -d"}`); typing the word followed by a space or a
  tab replaces it. The substitution happens on the way from the keyboard to the pty, not in the
  shell, so it works at a prompt, inside a TUI that reads its own keystrokes (Claude Code) and
  over a remote connection alike — where a shell `alias` only ever works at a prompt. The word
  is matched against what is actually on screen in front of the cursor (wrapped rows joined),
  so history, arrow keys and edits can't desync it, and an expansion never presses Enter: a
  trailing newline in the value is dropped, the triggering space is kept so typing carries on,
  a triggering tab is swallowed (it would otherwise reach the shell as a completion request).
  The erase, the bracketed paste and the trailing space go out as **separate writes** — Claude
  Code drops a paste whose read carries anything after the end marker, which made the first
  version expand to nothing inside it — and anything typed meanwhile queues behind them, so a
  fast next keystroke can't land in the middle of the expansion.
- **In-app changelog** — the `pj.N` badge in the tab bar opens a _What's New_ dialog listing the
  last 10 releases of this repo, each with the release notes as they are written on GitHub
  (newest expanded, older ones one click away). The notes are fetched in the main process from
  the GitHub releases API — no CORS, a proper user agent, an `If-None-Match` conditional request
  so repeated opens cost nothing against the 60/hour unauthenticated budget — and cached in the
  Wave data dir (`changelog-cache.json`, 30 min fresh), so the dialog opens instantly and still
  works offline, saying so when what it shows is the cached copy. Media in a release body is
  rendered: images and GIFs as images, and a video attachment (GitHub leaves those as a bare,
  extensionless URL) is probed with a `HEAD` request and turned into a real player — code fences
  and link definitions are left alone. `Markdown` gained `<video>` support and now renders
  absolute `http(s)` image sources without a resolver, which is what makes the above work.

- **Undo close tab** (<kbd>Cmd/Ctrl+Shift+T</kbd>) — upstream's `DeleteTab` drops the tab, its
  blocks and its layout straight out of SQLite, so a mis-click was unrecoverable. Closing now
  writes a full snapshot (tab + layout tree + every block, subblocks included) to a `db_tab_trash`
  table and deletes the rows with the filestore zones **left in place**, so a reopened tab comes
  back at its old position with its layout and its terminal scrollback intact. Right-clicking a tab
  offers **Reopen Closed Tab** with the recent ones by name. The trash keeps 10 tabs per workspace
  for 7 days; eviction is what finally releases the blockfiles. Processes are not resurrected — the
  block controllers still stop on close — but a reopened terminal starts in the same directory, and
  the fork's per-block Claude session id comes back with the block, so `claude --resume` still works.
- **Hard-wrap aware copy & links** — TUI programs (Claude Code, tmux, less, ...) re-wrap
  their output themselves and print real newlines at the terminal width, so copied text came
  out shredded into width-sized lines and URLs split across lines weren't clickable. The
  terminal link detector now follows a URL across such hard wraps (a line running through its
  last column joins the next one), and every copy path (Cmd+C, Ctrl+Shift+C, copy-on-select,
  context menu) re-joins hard-wrapped lines via the same heuristic. Governed by
  `term:copyunwrap` (default true); the context menu gains **Copy Raw** as an exact-selection
  escape hatch.
- **Claude session resume per terminal** — a terminal block remembers the Claude Code session
  it ran, and after a Wave restart shows a small history button in the block header that types
  `claude --resume <id>` at the prompt (without pressing Enter, so you can edit or back out).
  The id is bound **per block**, because several terminals in one tab routinely run separate
  sessions in the same directory. Works out of the box — no Claude-side configuration. See
  [Claude session resume](#claude-session-resume).
- **SSH backport** — curated cherry-picks from `whoisjeremylam/waveterm-remote`: hardened SSH
  reconnect, **SSH port forwarding** (Local/RemoteForward, which upstream lacks), and related
  crash / CPU-spin fixes. The x/crypto drain-loop fix is taken via the tagged `v0.53.0` bump
  rather than vendoring a patched copy. The SSH/auth area is now **fork-first**: we track their
  implementation instead of maintaining a parallel one. Every pick, every deliberate skip, and
  the few places where our version deliberately wins are recorded in **[BACKPORT.md](./BACKPORT.md)**
  — read it before starting another backport round.
- **Remote sessions survive sleep** (Round 4) — closing the lid used to _freeze the remote
  process_: it blocked inside `write()` until TCP recovered or a server-side keepalive expired,
  which can take hours. A 5s send timeout breaks that backpressure chain, bounding the freeze to
  ~5 seconds, and output produced while disconnected is buffered **to disk** instead of being
  dropped past the 2 MB in-memory window, then replayed on reconnect. Note their 5s timeout still
  leaks a goroutine per timed-out send — acknowledged in their own spec, not yet mitigated.
- **Reconnect UX** (Round 4) — reconnect on tab switch and app focus for all view types; overlay
  hysteresis so brief blips stop flashing a disconnect banner; a "gave up" overlay with stop-retry
  and an attention heartbeat; sticky suppress after an explicit Disconnect / Stop / password
  cancel; permanent failures (host key changed, credentials rejected) stop retrying instead of
  hammering; per-connection retry jitter; Linux/Windows resume parity. Password prompts are
  serialized one-per-window, the cached password survives network flaps but is cleared when the
  server actually rejects it, and a wrong password now says so instead of silently re-prompting.
- **UI theme picker** — app-wide color themes (Dracula, Dark+/Light+, One Dark, Monokai, Nord,
  Solarized), live-switchable; a dedicated Themes editor (also a tab in Wave Config) with GUI
  color pickers and live preview; no flash-of-default-theme on launch. The terminal background /
  foreground follow the active theme.
- **Named tab flags** — Finder-tags-style labeled, colored flags managed in the Themes editor;
  assign one per tab (shown as a colored dot). Editing a flag's color updates flagged tabs live.
- **Light-mode polish** — themed the tab bar, tab close button, sidebar/widget icons, AI panel,
  popovers, workspace accent, and CPU/Mem graphs.
- **Tab activity indicator** — shows in the tab when a terminal is _working_ (a long-running
  foreground command) vs _done_, generically — not tied to one specific tool. Built on the
  existing tab badge system; detection via shell-integration / command lifecycle. Long-running
  dev servers (`shopify theme dev`, `vite`, `rails server`, `npm run dev`, Django/Laravel, … —
  matched by command, seeing through `npx` / `bundle exec` / `poetry run` wrappers) leave the tab
  clean instead of spinning forever: a running server is its normal state, not "work in progress".
  AI agents still spin while working, and ordinary commands still spin until they finish.
- **Native OS notifications** — fire a system notification when a long command (≥ a configurable
  threshold, default 30 s) finishes while the window is unfocused; clicking it focuses the window
  and switches to that tab. Bursts of finishes coalesce into one summary notification. Opt-in
  (`notify:commanddone`), toggled from a visual settings panel in Wave Config → General (shown
  side-by-side with the raw `settings.json`, kept in sync live). Built on the activity detection
  above. Inherits its shell-integration limitation: the very first command in a fresh terminal
  isn't detected (bash-preexec doesn't fire `preexec` for it), so it doesn't notify — every command
  after the first does.
- **Agent-waiting notification** — a distinct "waiting for you" tab state + OS notification when
  an AI agent needs input, generalized across Claude, Gemini & Codex via an OSC 9 signal. Always
  on (no toggle).
- **Background tabs don't burn CPU** — background tab renderers used to be kept unthrottled so
  they could badge their tab and fire notifications, which meant every cached tab (and its
  webview guests — a backgrounded Jira tab, say) kept painting, animating and polling at full
  speed forever; with many tabs open that was ~90 % CPU across renderers even at idle. Both
  responsibilities moved off the renderers — badges were already backend-driven, and the
  command-done / agent-waiting notifications now fire from the electron main process off the
  backend activity stream (events carry tab/workspace routing; the focus gate uses the OS-truth
  `BaseWindow.isFocused`) — so background tabs are now actually hidden and Chromium-throttled.
  Measured: a terminal flooding output drops from ~17 % renderer CPU to under 1 % the moment its
  tab goes to the background. Notifications now also work for tabs whose renderer was evicted
  from the cache or whose workspace isn't shown in any window — cases the old renderer-side
  path silently missed. A regression smoke suite guards the pipeline
  (`node .kilocode/skills/run-desktop/smoke.mjs` — badges, throttling, notification gate).
  **Round 2 (pj.15)** closed what the first pass couldn't reach. Webview guest processes
  escaped the throttling entirely — Electron has no way to hide a guest's render widget
  (its guest delegate lacks Chrome's visibility plumbing), so a Jira board in a hidden tab
  kept running at ~19 % CPU forever. Fixed in layers: guests are made throttleable before
  they exist (`will-attach-webview`), tab switches now emit Electron's internal
  window-visibility event so guests get a correct `document.visibilityState`, and a
  main-world polyfill parks `requestAnimationFrame` and clamps sub-second timers while
  hidden — emulating native background throttling exactly (measured: guest rAF 120/s → 0/s,
  clean resume, audible pages exempt so background music keeps playing). Since
  `document.visibilityState` never flips on tab switches (Electron shims it per-window),
  a new `tab-visibility-change` IPC drives `atoms.tabVisibleAtom`; the git view's 2 s
  status poll and the sysinfo plot rebuilds pause on it in background tabs and catch up
  on re-show. The tab-bar working spinner — which a long-running agent session keeps
  alive for hours — now animates at 6 steps/s instead of 60 (it was the main feeder of a
  ~20 % GPU-process load), and the derived tab-badge atom got an equality check so badge
  events stop re-rendering tab chips in every renderer. The smoke suite grew
  webview-throttle + webview-resume checks, runs fully sandboxed (throwaway data dirs),
  and defaults to a background mode that never steals focus.
  **Round 3 (pj.17)** removed the last remnant of the old always-unthrottled design, which
  had been quietly causing a grey window. Tab views were still constructed with
  `backgroundThrottling: false`, which sets Chromium's `disable_hidden_` flag and makes
  `RenderWidgetHostImpl::WasHidden()` a no-op — and a widget that never recorded a hide also
  early-returns out of `WasShown()`. The browser side still evicts the compositor surface
  whenever the OS unmaps the window (minimize, workspace switch, screen blank/lock, occlusion
  by a fullscreen window), so on the way back the renderer was never asked for a new frame and
  the tab showed nothing but its `#222222` background until something forced a repaint —
  which is why switching tabs, the only path that changes a view's bounds, brought the UI back.
  The flag is only needed while a hot-spare tab boots detached, so throttling is now enabled for
  real the moment a tab goes on screen (a visible tab is never throttled anyway). Belt and
  braces on top: window `show`/`restore` and `powerMonitor`'s `unlock-screen`/`resume` drive a
  `forceRepaint()` that cycles `setVisible` — chosen over nudging the bounds, which would reflow
  every block and resize every terminal for a purely visual repair. The smoke suite guards it
  with a check that has to run before any tab switch, since backgrounding a tab enables
  throttling on its own and would mask the bug.
  **Round 4 (pj.34)** came from profiling the running app. Round 2 stepped only the tab-bar spinner,
  but the block header shows the same working badge, and one smooth spinner is enough to
  composite the whole window at the display's refresh rate: with a working agent session on
  screen the GPU process sat at 25 % of a core and dropped to 10 % once every spinner stepped.
  The process viewer sampled every process on the machine each second, even in a background
  tab, and spent two thirds of that on per-pid checks whose result it threw away. It now lists
  bare pids, samples only when a view asks for data, and stops asking while hidden.
- **Idle tabs give their memory back** — every cached tab is a whole renderer: measured on a
  sandboxed build, a tab with a single terminal costs ~235 MB (93 MB of it JS heap), while each
  extra terminal adds ~3 MB and a full 2000-line scrollback ~3 MB. The cache only shrank when it
  overflowed `window:maxtabcachesize`, so a tab visited once stayed resident for the rest of the
  session. `window:tabcacheidlemins` (default 60, `0` disables) now drops a background tab nobody
  has looked at for that long; it is rebuilt from the backend on the next switch (9 blocks in
  ~650 ms), terminals keep running in wavesrv meanwhile. Idle time counts from when the tab was
  left, not from when it was opened. Before destroying a renderer the main process asks it
  (`query-tab-evictable`) whether it holds state that exists nowhere else — an unsaved editor
  buffer (preview, config editor), a dirty Excalidraw scene, an unsent or still-streaming AI
  message (`ViewModel.hasUnsavedState`); such a tab, one that does not answer within 2 s, and one
  playing audio stay cached. The same guard now covers over-capacity eviction too, which used to
  drop unsaved edits silently, and that path no longer evicts one tab too few (active tabs were
  sorted first and wasted a slot). Both settings are re-read every minute, so
  `window:maxtabcachesize` no longer needs a restart either. Measured: 4 idle tabs → 1 kept,
  6 → 3 renderers, 1.6 GB → 0.7 GB. Smoke check: `tab-evict-guard`.
  While a tab is still cached, its terminals stop holding GPU memory: each WebGL context keeps
  its glyph atlas and framebuffers resident in the GPU process although a hidden tab draws
  nothing, so after 60 s in the background a terminal falls back to the DOM renderer and gets
  WebGL back when the tab is shown (160 ms for four terminals). The grace period rides out quick
  back-and-forth switches; a terminal the user switched to DOM by hand stays on DOM. Measured
  with four terminals in a background tab: GPU process 534 → 249 MB. Smoke check:
  `webgl-hidden-release`.
  Most of a tab's fixed cost was code it never ran: every renderer loaded Monaco, streamdown
  (with shiki, mermaid, katex and cytoscape) and Excalidraw up front — ~28 MB of JS — even if it
  only showed terminals. All three now sit behind dynamic imports and load on first use:
  `monaco-react-lazy.tsx` and `streamdown-lazy.tsx` keep the upstream component names and props
  (so upstream code only changed its import lines), the eager `loadMonaco()` at startup is gone
  (the editor wrapper already calls it), and the Excalidraw model loads its library through
  `excalidraw-lib.ts` instead of importing it. Upstream's `manualChunks` had to go: a manual
  chunk absorbs every dependency nobody else claimed — React and jotai had landed in
  "excalidraw", d3 in "mermaid" — so the entry imported all of them statically, and
  `onlyExplicitManualChunks` instead produced a chunk cycle (shiki ↔ streamdown's code-block)
  that crashed on an uninitialized binding. Rollup's automatic chunking keeps execution order
  correct and now splits shiki per language as well. The entry chunk has no static imports left.
  Measured: a new tab 239 → 104 MB (JS heap 93 → 18 MB), the starter tab 268 → 137 MB, the whole
  six-tab scenario 1.6 GB → 0.96 GB before any eviction. Rebuilding an evicted tab did not get
  measurably faster (~0.65–0.8 s): the hot-spare renderer already parses the bundle in the
  background, so the wait is block loading, not code.
- **Git view** — a first-class Git block: branch switcher, file change list, inline diff,
  double-click a file for the full file with `+`/`-` markers, and an "Open Git Here" context-menu
  entry. Backed by `RemoteGit*` RPC over `wshremote`, so it works locally and over remote SSH
  connections. Backend git RPC test coverage included. The 2s status auto-refresh is wedge-proof:
  git RPCs carry explicit per-class timeouts (read/action/sync — so pushes get their full 90s
  budget instead of a silent 5s default), a client-side settle timer catches responses lost to
  sleep/wake or a ws reconnect, and a toolbar ⚠ shows when refresh is failing instead of silently
  serving stale data. The History list has an All | Branch switch — "Branch" shows only commits
  unique to the current branch (what it adds on top of wherever it was cut from).
- **Config sync** — a per-install last-writer-wins merge engine (`wsync`) with tombstones that
  converges settings across machines. Transports: WebDAV (mtime-stamped change detection) or a
  credential-free local-folder mode (Nextcloud / Drive desktop client). Background scheduler wired
  into `wavesrv` startup, a "Sync now" RPC, status UI, and a native folder picker. An empty or
  invalid config file no longer breaks Save settings with a cryptic marshal error (empty files
  are skipped, invalid JSON reports the file by name), and the settings bundle + layout files on
  the share are written indented — readable, unlike the byte-compared merge-engine state files.
- **Folder bookmarks ("projects")** — bookmark folders, surfaced across the Files view, the
  connection dropdown, and a two-pane Connections & Projects settings panel.
- **System monitor — project resource attribution** — the sysinfo (CPU/Mem) block can show how
  much of the system load is _the project you're building_, not just global totals. It attributes
  the tracked project's **host processes** (those whose cwd is under the project path) **and its
  containers** (Docker **and** Podman, spoken to directly over the engine unix socket — no CLI/SDK
  dep — matched by the `com.docker.compose.project` label _or_ an image/container-name token, so
  plain `docker run` builds are caught too) into dedicated series (`cpu/mem:proj:host` in accent,
  `cpu/mem:proj:docker` in docker-blue). Per-process and per-container CPU% is normalized to a
  share of _total_ capacity, so it overlays/stacks under the system line. New plot views: "CPU +
  Project", "Mem + Project", and a combined **"CPU & Mem + Project"** dual-chart view. A crosshairs
  button in the block header opens a folder picker that sets the tracked project
  (`sysinfo:trackpath` / `sysinfo:dockerproject`) — no hand-editing `settings.json`.
- **UI & robustness polish** — renderer-crash **auto-recovery** (a crashed tab reloads its
  renderer in place, with a loop guard, while the backend/shells survive) + logging; autoupdate
  feed pointed at the fork's **own GitHub Releases** (otherwise the fork silently reverts to stock
  Wave); the top tab bar themed to match the widgets sidebar; the cloud-sync button restyled to the
  accent style, flush to the window edge, with a per-layout save action and a "Sync settings…"
  link; the terminal header cwd shown as `~/…` for local connections (matching the files/git
  panels); synced config files pretty-printed instead of one long line; and a Wave Config
  **Debug-mode** toggle for the tab-activity logging.
- **Session sync — manual Save/Load** — cloud Save (☁↑) / Load (☁↓) actions in the tab bar
  snapshot every workspace's windows, tabs, blocks and window geometry to the sync transport
  (WebDAV / local folder) and restore them on another machine: windows reopen at their saved
  positions (clamped to the local display), surplus windows close (never the last one), and saved
  layouts restore losslessly via a single `settree` layout action — nested splits, sizes, focus
  and magnify survive exactly.
- **Auto-update from the fork's own releases** — the full electron-updater flow runs against this
  repo's GitHub Releases on a dedicated **`pj` channel**: fork versions are real semver
  prereleases (`0.14.5-pj.11`), the counter is **global** across upstream rebases
  (`0.14.5-pj.11` → `0.14.6-pj.12`, recovered from the `v*-pj.*` tags), a **`pj.N` badge** in
  the tab bar shows the running build (click → About), and on Linux the post-update restart is
  owned by the fork end to end: it waits for the old instance to fully exit before relaunching
  (fixes the silent single-instance-lock death) and starts the new instance as a transient
  `systemd --user` service. That second half is what makes `sudo` work inside Wave. Electron's
  own relauncher starts the replacement through Chromium's `base::LaunchProcess`, which sets
  `PR_SET_NO_NEW_PRIVS` on the child — a bit that can never be cleared in a running process and
  is inherited by wavesrv, by every terminal under it and by everything those terminals run, so
  every setuid binary broke from the first auto-update onward and stayed broken across later
  ones. Only having the service manager fork the new process escapes it; a detached spawn
  inherits the bit, and so does `systemd-run --scope`. Applies to deb/rpm/pacman as well as
  AppImage. Windows ships a signed NSIS build, macOS a Developer-ID-signed and notarized build;
  per-OS `pj*.yml` + `latest*.yml` manifests are attached to every release.
- **Portable layout paths** — saved layouts store block locations (terminal cwd, preview file)
  machine-neutrally so a layout saved on one OS restores on another: paths under a named root
  from the machine-local `sync:pathroots` setting save as `${name}/rest` (e.g.
  `{"dev": "~/Documents/Dev"}` on Linux vs `{"dev": "D:/Dev"}` on Windows), other home paths
  save as `~/rest`, and an unknown root falls back to `~` on load instead of erroring. Remote
  blocks keep their paths verbatim — they're valid from any machine that reaches the host.
- **Agent waiting detection** — the tab activity badge now reliably flips to "waiting for you"
  (💬) when an interactive AI agent needs input, through three layers: the agent's bell/OSC 9
  "your turn" signal is honored even when the shell-integration command marker was never seen
  (a durable session that outlived wavesrv, broken preexec) by identifying the agent from the
  pty's process tree (foreground-process matching, the technique agent multiplexers use); and
  `wsh agentstate waiting|done` lets agent lifecycle hooks (Claude Code `Notification`/`Stop`,
  codex `notify`) push exact states in-band — precise turn semantics, no false "waiting" while
  the agent runs subagents or long tools. Silence is deliberately _not_ treated as waiting, and
  waiting is sticky against output (an idle agent TUI repaints continuously — no volume
  threshold separates that dribble from real work): only a deliberate keypress (text/Enter,
  not arrow-browsing or the terminal's automatic escape replies) releases it. Safety net for
  setups where neither signal ever arrives (agent has no notif channel configured, no hooks
  wired): a _running agent_ whose output stops entirely resolves to a ✓ "done" after the long
  idle window instead of parking in "thinking" — agent TUIs repaint continuously while they
  actually work, so prolonged true silence means the turn is over. Previously such an agent
  pinned the tab spinner for the life of the process. Architecture doc:
  `aiprompts/tab-activity-badges-notifications.md`.
- **Terminal write batching** — streaming pty output (an agent thinking, a build log) coalesces
  into at most ~30 xterm flushes/s instead of a parse+repaint per chunk; a visible streaming
  terminal dropped from 36–40% renderer CPU (+ ~40% GPU) to ~13–15% (+ ~12%). The first chunk
  after a quiet period flushes immediately, so keystroke echo is unaffected.
- **Terminal color-scheme report hygiene** — programs that subscribe to dark/light change
  notifications (`DECSET 2031`, e.g. Claude Code's theme detection) no longer get spammed with
  `CSI ?997;n` reports on every window/focus switch: the terminal theme is reapplied only when
  its colors actually changed (xterm.js treats every `options.theme` assignment as a change),
  and the shell-termination reset sequence now clears mode 2031, so a dead program's
  subscription can't leak literal `997;1n` garbage into the next shell's prompt.
- **Releases** — built per-platform and published on the fork's GitHub Releases (macOS on the
  MacBook, Windows & Linux on the homelab build VMs — no hosted CI).
- **Git branch field & switcher** — the git toolbar's branch button used to be capped at 40% of
  the toolbar width, ellipsising long branch names even with free space next to them; it now
  sizes to its content and shrinks only when the toolbar actually runs out of room (full name
  in the tooltip). The branch switcher bolds the checked-out branch instead of only marking it
  with a trailing check.
- **Linux dock icon** — the window is matched to its `waveterm.desktop` entry again, instead of
  showing up as a blank icon beside the launcher it was started from. Electron derives
  `CHROME_DESKTOP` from the app name, and Chromium names both the systemd scope it relocates
  itself into (`app-wave-<pid>.scope`) and its XDG app id after it; GNOME resolves a window's
  desktop entry from that scope, so it looked for a `wave.desktop` that does not exist. The fork
  pins the desktop name to the packaged executable's basename — the same value electron-builder
  names the entry after, so the dev-channel build stays correct too. Regressed with the Electron
  41.1.0 → 41.10.3 bump in pj.20.
- **GPU-process crash fallback** — Chromium's Skia Graphite raster backend (Metal via Dawn on
  macOS) terminates the whole GPU process with a `CHECK` when an async shader compile fails,
  instead of falling back; every WebGL context — so every terminal — goes with it, and the
  process only logged to the OS crash reporter. New opt-in `window:disablegraphite` launch
  setting passes `--disable-features=SkiaGraphite`, keeping hardware acceleration on Ganesh
  (a much lighter hammer than `window:disablehardwareacceleration`). The main process now
  also logs every non-clean child-process exit (`[child-process-gone] type=GPU …`) to
  `waveapp.log`, so a GPU crash lines up with the `.ips` report instead of being invisible.
  Diagnosed on macOS 27 beta 6 / M3 Pro with Electron 41 (Chromium 146); the same `CHECK`
  is still present through Chromium 152 (Electron 44), so an Electron bump alone does not
  fix it.
- **Electron 44** (`^44.2.0`, Chromium 152 / Node 24) — upstream sits on Electron 41, which
  went end-of-life on 2026-08-25 (Electron supports the latest three majors). Chromium 152
  also adds the `graphite-insert-error` crash key that names the exact Metal failure behind
  the GPU crash above. What moved with it: `@types/node` 24, `node-abi` 4.35 (the older one
  does not know Electron 44's ABI, so `install-app-deps` aborted), `electron-builder`
  26.15, the Vite bundle targets (`chrome152` / `node24`), and `tsconfig` `lib` to `es2022`
  (the new `@types/node` no longer drags it in and the code uses `Array.prototype.at`).
  Behavior changes worth knowing from the 42–44 notes: the macOS minimum is now 13
  (Ventura; the DMG's `minimumSystemVersion` was raised to match), 32-bit Windows/Linux
  ARMv7 builds are gone (never built here), and macOS notifications go through
  `UNUserNotificationCenter`, which refuses to show them from an **unsigned** bundle —
  release builds are signed, but a `task dev` / dev-channel build silently shows nothing.
  Both notification call sites now log the `failed` event so that case is visible in
  `waveapp.log`. The Playwright driver behind the smoke suite needed `playwright-core`
  1.63 to launch Chromium 152 (1.61 hung after the DevTools handshake).
- **Upstream 0.14.6 merge** (pj.33, 2026-12-22) — the 41 commits up to `0.14.6-beta.5`. Upstream
  removed the hosted Wave AI provider (BYOK only, with a setup screen when no mode is
  configured) and added GPT-6 models. Known issue: that screen's _Configure AI Modes_ button does
  nothing in the builder window, because `openWaveAIConfig` creates a block and the builder has
  no active tab.
- **Tab context menu fix** (pj.34) — with a web address in the clipboard, _Duplicate Tab_ and every
  other item in a tab's menu could silently do nothing. The tab's handler awaited a clipboard check
  before stopping propagation, so the tab bar opened a second menu, and `ContextMenuModel` keeps one
  handler map: the second request cleared the first menu's handlers. Propagation now stops before
  the await; the `tab-menu` smoke check guards it.
- **No more lost terminal output** — a full-screen TUI such as Claude Code only repaints the cells
  that changed, so one lost chunk leaves pieces of old text on screen until something forces a full
  repaint. Chunks got lost in three places: when a tab's websocket dropped (background tabs under
  load), while a tab was loading (output was held back and then never written, also upstream), and
  when `/wave/file` was read while the file was still growing (the response was cut short). The cached
  snapshot then recorded a wrong offset, so every later reload replayed old output over a newer
  screen. Append events now carry their file offset, and `PtySequencer` reads a gap back from the
  term file and trims overlaps. Guarded by unit tests and the `term-output-gap` smoke check.
- **Windows pj.33 shipped a stale interface** — the frontend build ran out of memory on the build VM,
  the script carried on and packaged an older `dist/frontend`. pj.34 replaces it. A package's version,
  size and exit code do not reveal this, so compare the packed frontend with a known good build
  before uploading.
- **Ported upstream PRs** — merged from `wavetermdev/waveterm` pull requests that are open but
  unmerged upstream. See
  [Ported upstream PRs](#ported-upstream-prs).

## Ported upstream PRs

Upstream had gone quiet — `main` did not move from 2026-07-29 until October 2026, while ~40 community
PRs sat open. These were cherry-picked into `release` (2026-08-28). Each keeps its original author; a fork-side
deviation is noted where the patch had to change.

| PR                                                         | What it adds                                                                                                                                                                | Fork notes                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ---------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| [#3406](https://github.com/wavetermdev/waveterm/pull/3406) | `Ctrl+[ \ ] /` send their ASCII control codes on non-US keyboard layouts (the browser reports the wrong `event.key` while Ctrl is held, so xterm.js sent GS instead of ESC) | Reimplemented: upstream derived a byte for _any_ `Ctrl+char` via `charCode & 0x1f` (making Ctrl+1 send DC1) and routed every Ctrl+letter around xterm's own encoding. The fork maps only the four keys that have a real ASCII control equivalent, resolved from `event.code`.                                                                                                                                                                                                        |
| [#3413](https://github.com/wavetermdev/waveterm/pull/3413) | Web blocks respect the system color scheme (`nativeTheme.themeSource = "system"`)                                                                                           | Wave's own CSS never uses `prefers-color-scheme`, so only webview content and native dialogs follow the system.                                                                                                                                                                                                                                                                                                                                                                      |
| [#3429](https://github.com/wavetermdev/waveterm/pull/3429) | A block losing focus no longer re-grabs it (two web blocks could flap forever)                                                                                              | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| [#3407](https://github.com/wavetermdev/waveterm/pull/3407) | `window:restoreallwindows` — every window is restored on next launch, not just the last one (default `true`)                                                                | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| [#3440](https://github.com/wavetermdev/waveterm/pull/3440) | `preview:openfileinnewblock` — Enter / double-click in the directory preview opens the file in a new block (default `false`)                                                | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| [#3467](https://github.com/wavetermdev/waveterm/pull/3467) | Electron 41.1.0 → 41.10.3                                                                                                                                                   | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| [#3421](https://github.com/wavetermdev/waveterm/pull/3421) | SSH agent forwarding (`ForwardAgent` / `ssh:forwardagent`), dialing the agent per channel so it survives an agent restart (1Password relock)                                | `ConnectToClient` gained the fork's `AuthTracker` + resolved `ConnKeywords` returns; the merged signature carries both.                                                                                                                                                                                                                                                                                                                                                              |
| [#3480](https://github.com/wavetermdev/waveterm/pull/3480) | Configurable keybindings via `keybindings.json`, editable in the config view                                                                                                | The fork's Escape chain (pop modal → dismiss the focused connection's password prompt → close search) was re-applied inside the new `generic:escape` command.                                                                                                                                                                                                                                                                                                                        |
| [#3484](https://github.com/wavetermdev/waveterm/pull/3484) | Auto-attach a tmux session on remote blocks (`term:tmux:session`) and list/switch sessions from the remote block's context menu                                             | Test file merged with the fork's own `blockcontroller_test.go`; rpc bindings regenerated.                                                                                                                                                                                                                                                                                                                                                                                            |
| [#3479](https://github.com/wavetermdev/waveterm/pull/3479) | Excalidraw diagram widget (`view: "excalidraw"`, `wsh excalidraw`)                                                                                                          | —                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| [#3443](https://github.com/wavetermdev/waveterm/pull/3443) | File/document bookmarks: `filebookmarks.json`, a star dropdown in the preview toolbar, an edit modal, and document-position restore for markdown/code                       | Squashed (12 commits, all touching the generated rpc bindings). Independent of the fork's own `projects.json` folder bookmarks — both are kept.                                                                                                                                                                                                                                                                                                                                      |
| [#3486](https://github.com/wavetermdev/waveterm/pull/3486) | OSC 8 hyperlinks open again — xterm's built-in handler calls `window.open()` with no URL, which Wave's window-open policy denies, so clicking one did nothing               | **Superseded upstream** by [#3528](https://github.com/wavetermdev/waveterm/pull/3528) (2026-10), which landed the same modifier-click gesture as `makeTermLinkHandlers` (`term-links.ts`); the fork's `isLinkActivationEvent` was dropped for it. The fork only keeps feeding those handlers into its hard-wrap-aware `WaveLinkProvider` instead of upstream's `WebLinksAddon`. Only http(s) links reach the handler, so `file://` hyperlinks from `ls --hyperlink` are still inert. |
| [#3498](https://github.com/wavetermdev/waveterm/pull/3498) | PowerShell env vars are emitted as `${env:NAME}`, so Windows-standard names like `ProgramFiles(x86)` survive the token swap                                                 | Upstream's replacement check rejects only ``} ` =`` and the empty name; the fork also rejects control characters, since a newline in a name would otherwise inject a line into the generated script. Covered by `pkg/util/shellutil/tokenswap_test.go`.                                                                                                                                                                                                                              |

Upstream `main` itself is fully merged — last on 2026-10-20, up to upstream's 2026-10-05
commit (Go 1.26.8, OSC 8 via `term-links.ts`, `ListAllWorkspaces` for `wsh workspace list`,
Linux quickdev task, DeepSeek `reasoning_content`, dependabot bumps).

The first ten rows shipped in **v0.14.5-pj.21**. A second sweep (2026-09-15) picked up #3486 and
#3498 — everything else opened upstream since is dependabot, already-fixed fork-side
([#3485](https://github.com/wavetermdev/waveterm/pull/3485), per-job reconnect deadlines), or
[#3507](https://github.com/wavetermdev/waveterm/pull/3507), whose GPU metrics rewrite the two
files the fork's system monitor owns and needs a hand-merge rather than a cherry-pick.

> **Linux build note (pj.21).** The Excalidraw port grows the renderer bundle enough that
> `vite build:prod` on the 4 GB Linux VM now trips **`systemd-oomd`**, which kills on PSI memory
> _pressure_ rather than actual exhaustion — the build died at "rendering chunks" with `exit=137`
> while 17 GB of swap sat 94% unused, so adding RAM would not necessarily have helped. Run the
> build inside a scope oomd will not pick as a victim:
> `systemd-run --user --scope -p ManagedOOMPreference=avoid bash -lc '… task package …'`
> (no root needed). `journalctl -u systemd-oomd` names the killed cgroup and the pressure that
> triggered it.

## Claude session resume

A terminal block remembers the Claude Code session started in it and, once that session is no
longer running, shows a **Resume session** button in the block header. One click resumes it —
the command is sent with its newline and focus returns to the terminal.

**How the binding works.** Shell integration already reports every command line to the backend
(OSC 16162 `C`), which is how the activity indicator spots an agent. When that command is
`claude`, `pkg/blockcontroller/claudesession.go` locates the claude process under the block's
shell (the same process walk the agent probe uses) and reads claude's own session registry at
`<config>/sessions/<pid>.json`, which holds the pid, session id and cwd. Claude writes it about
a second after launch and removes it on exit, so the mapping is exact — no guessing which file
in a directory changed.

The watch keeps running for as long as claude does, because resuming _from inside_ claude (the
session picker, `/resume`) swaps the session id on the same process; the block follows it and
ends up pointing at whatever was actually used. An explicit `--resume <id>` on the command line
is taken straight from the command — it _seeds_ the binding and the watch keeps going, since
claude can still move off that session from inside.

**Surviving a wavesrv restart.** The watch is armed from the shell-integration `C` marker, which
a durable claude that outlives the wavesrv it started under never emits again — so the block used
to keep the session id it held before the restart and the button handed back the wrong
conversation, which is precisely when it matters most. A claude discovered any other way — the
process probe that already recovers the agent kind on a bell, or an `wsh agentstate` report —
now reconciles the recorded id against the live process through the same pid registry.
Reconciliation is throttled (bells arrive every turn and resolving the pid walks the process
tree) and stands down while a watch owns the block, so the two paths never race on the meta write.

**Why not the obvious alternatives.** The id is not in claude's environment and claude does not
hold its transcript open, so a pid alone tells you nothing. Watching transcripts is worse still:
one is only written on the first _user message_, so a session sitting at the prompt is invisible,
and claude's startup touches an unrelated transcript in the same directory, which looks exactly
like activity. Both cost real debugging before the registry turned up. Transcript watching
survives only as a fallback for builds with no registry, and it requires the file to _grow_, not
merely change mtime.

**Limits.** Remote blocks are skipped — the registry lives on the remote host. A session id whose
transcript was later deleted still offers a button, and the resume fails at the prompt; checking
would need a new RPC. The fallback path cannot follow an in-session resume. Reconciliation after
a restart needs _something_ to happen in the block (a bell or an agentstate report) before it
fires — a claude sitting idle since the restart is still shown with its pre-restart id.

Meta keys: `claude:sessionid`, `claude:cwd` (`pkg/waveobj/metaconsts.go`), stored with the block
row so they survive a restart. The button is `TermViewModel.getClaudeResumeHeaderElem`
(`frontend/app/view/term/term-model.ts`), rendered last in `viewText` so it sits left of the
end-icon strip; it hides while claude is running in that block, and prepends a `cd` when the
recorded cwd differs from the terminal's current one.

Set `term:activitydebug` to log the binding (`[claudesession]` in `waveapp.log`) and the button's
gate conditions (`[tabactivity][fe] claude-resume`).

## Planned

- **System monitor — manual tracker** — an escape-hatch to also count a process tree / container /
  cgroup that the cwd + container heuristics miss (e.g. `abuild`/`fakeroot`/`chroot` sandboxes,
  whose cwd is inside the sandbox and which aren't Docker). Remaining out-of-scope blind spots:
  remote/VM builds, short-lived compiler swarms (1 s sampling undercounts them), and
  kernel-IO/GPU/network load (not captured by CPU + mem).

## Known upstream bug to fix / report

- `wsh` install detection can misparse on hosts where `/bin/sh` is dash, due to stdout/stderr
  buffering order in the bootstrap command (`pkg/remote/conncontroller`). The logic is
  byte-identical in upstream and `waveterm-remote` — a clean upstream bug; candidate for our own
  patch plus an upstream report.
