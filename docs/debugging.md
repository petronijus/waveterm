# Performance and reliability

How Wave sees that something is wrong with it, how that becomes a GitHub issue,
and how somebody finds the cause. The recorder is a crate that knows nothing about
Wave, `crates/blackbox`; its `README.md` tells how other projects use it.

## In the app

*View → Debug* (also in the menu of the gear, and `wsh createblock debug`):

- **Performance**: memory, processor, frames, late frames and the time from a key press
  to the screen, for the app, `wavesrv` and the web pages apart, over the last
  minutes. Below that is what held up the main thread for longer than 100 ms in this run, by
  name: a view, an action, or the line that started the task.
- **Reports**: every crash, hang, panic and crash of `wavesrv` on this computer, exactly
  as it would be sent.
- **Trail**: what happened last. White lines go into a report, grey ones are the log and
  stay here.
- *Frame Times* draws GPUI's own graph over the window.
- *Report a Problem…* takes the stacks and numbers of this moment, for faults that
  are no crash. It opens the report, and nothing is sent before you press a button.

After a crash the next start asks once. While Wave runs, a report is a
notification that opens the pane. *Settings → General → Crash reports* has both settings:

| Setting | Value |
|---|---|
| `debug:reports` | `ask` (default), `always`: a crash becomes an issue at once, `never`: reports are kept here only |
| `debug:reportrepo` | the repository for issues, `petronijus/waveterm` |

Sending uses `gh` when it is installed and signed in, and otherwise opens the issue
filled in in the browser. The repository has to have issues turned on.

Reports are in `blackbox/` in Wave's data directory. The command reads them too:

```sh
cargo install --path crates/blackbox --features cli
blackbox --folder "$HOME/Library/Application Support/waveterm/blackbox" list
```

## What is private

A report has functions of Wave, numbers, the version, the system, and the kinds of
commands that came before ("a pane opens: term"). It has no text of a terminal, path,
address, title or log line. Two rules in the code keep it so:

- `flight::note` and `blackbox::set` get kinds and numbers only. What can have a
  name in it goes to the log, which is private in the trail.
- The memory dump holds what was on the stacks. It stays in `reports/<id>/memory.dmp`,
  readable by the user only, and is never sent.

## Reading a report

1. **Symbols.** A packaged app has none, so a stack may show only the outermost of
   functions that were built into each other. `tools/package` leaves them in
   `target/package/symbols/`, and in a release they are `…-symbols.zip`. Put the `.dSYM` into
   `blackbox/symbols/` before a crash, and new reports have files and lines; afterwards
   use `blackbox resolve <report> --symbols <file>`. For an issue:
   `gh issue view 12 | blackbox resolve - --symbols <file>`.
2. **The dump** opens in a debugger: `lldb -c memory.dmp`.
3. **`a stall of 324 ms: a task of …/window.rs:413`** in the trail is the place where the
   task was started that kept the main thread. `the main loop was busy for …` is everything
   between two waits.
4. **Numbers before the fault** are in *The last minutes*: memory that climbs, `on disk`
   (swap) of the whole computer, `load` for each processor above 1. A slow Wave on a
   computer without free memory is not a fault of Wave.

`target/debug/blackbox demo crash` (or `hang`, `overflow`, `panic`, …) shows that the
way works, and `just test-ui debug` does it with the app: a real crash, a crash of
`wavesrv`, the dialog and the issue, with a script in the place of `gh`.

## Design

What others do, and what became of it here:

| Practice | From | Here |
|---|---|---|
| The crashing process does as little as possible; another one looks at it | [Mozilla's rewrite](https://wiki.mozilla.org/Crash_reporting_overhaul), [Zed](https://zed.dev/docs/development/debugging-crashes), [Sentry](https://docs.sentry.io/platforms/rust/native-crash-reporting/) | the guard: the same executable a second time, started before anything else |
| Minidumps, the one format for three systems | the same, [Electron](https://electronjs.org/docs/latest/tutorial/crash-reporting) | `minidump-writer`; read on the same computer, so no server for symbols is needed |
| A hang is a fault too, with the stack while it lasts | [App hangs](https://docs.sentry.io/platforms/apple/configuration/app-hangs), [Apple on hangs](https://developer.apple.com/videos/play/wwdc2021/10258/) | two dumps a second apart: what both share is what it was doing all the time |
| Breadcrumbs, the state, the last measurements | [Sentry](https://docs.sentry.io/platforms/apple/responsiveness/) | in memory that both processes share, so it survives the crash |
| One issue for each cause | [BugSplat](https://docs.bugsplat.com/guides/integrating-with-tools/issue-trackers/github-issues) | the fingerprint in the last line of the issue |
| Consent, and the text before it is sent | Mozilla, Zed | the dialog, *See Report*, `debug:reports` |

Decided against:

- **A service** (Sentry, BugSplat, an own server): an account, a cost, and private data
  somewhere else. GitHub is where the work is anyway.
- **A token or a [GitHub App](https://docs.github.com/en/apps/creating-github-apps/writing-code-for-a-github-app/building-a-cli-with-a-github-app)
  inside the app**: whoever has the app could take it out. `gh` has the user's own.
- **`libc` signal handlers that write the report themselves**: after a fault of memory
  neither the heap nor the stack can be trusted.

What it costs while Wave does nothing: the guard wakes once a second to see whether the
main loop answers and every ten seconds for a sample. On Linux and Windows the app
itself is asked every two seconds; on macOS the main loop is observed and nothing wakes it.
The Debug pane reads the numbers every ten seconds, only while it is seen. `AGENTS.md` names
these as the exceptions to "idle costs nothing".
