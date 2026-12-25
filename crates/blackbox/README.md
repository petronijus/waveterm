# blackbox

A flight recorder for programs. When one crashes, stops to answer, panics or is
killed, it leaves a report: the stacks of all threads, the last minutes of memory
and processor use, and what the program did before. With consent the report
becomes a GitHub issue, one for each cause, without anything private in it.

There are two ways to use it: a command for a program in any language, and a
library for a program in Rust that wants to be seen from inside too.

## Any program

```sh
cargo install --git https://github.com/petronijus/waveterm blackbox --features cli
blackbox run -- python3 app.py
```

The program runs as before: same output, keys and exit status. If it ends with a
fault, the report is made from what it said last (Python, JavaScript, Go, Rust, Java
and Dart tracebacks) or from the crash report of the system (macOS, systemd).

What the project always wants goes into `blackbox.toml` in its folder:

```toml
name = "My tool"      # otherwise the command's name
version = "1.4.0"     # otherwise what `git describe` says
repo = "owner/name"   # where issues go
when = "ask"          # ask, always, never
```

| Command | What it does |
|---|---|
| `blackbox list` | the reports on this computer |
| `blackbox show <report>` | one of them, private part included; `--issue` shows exactly what would be sent |
| `blackbox send <report> --repo owner/name` | makes the issue, or adds to the one with the same cause; `--link` prints the address of a filled in page instead |
| `blackbox dismiss <report>` | nothing to send |
| `blackbox resolve <report> --symbols <file>` | fills in functions, files and lines from symbols; with `-` it reads the text of somebody's issue |
| `blackbox watch <pid>` | memory and processor of a running program |
| `blackbox demo <how>` | breaks on purpose, to see that all of this works here |

Standard error goes through `blackbox`, so a program that colours it only on a
terminal stops doing so.

## A program in Rust

```toml
blackbox = { git = "https://github.com/petronijus/waveterm" }   # features = ["tracing"]
```

```rust
fn main() -> anyhow::Result<()> {
    // The guard is this program a second time, so this comes first.
    blackbox::guard_if_asked();
    blackbox::Recorder::new("Tool", env!("CARGO_PKG_VERSION"), data_folder)
        .own(&["tool", "tool_core"])                       // whose code is to blame
        .sending(blackbox::Sending { repo: Some("owner/name".into()), when: blackbox::When::Ask })
        .on_event(|event| /* a report is there, was sent, could not be sent */ ())
        .start()?;
    // …
    blackbox::goodbye();   // an end that is meant, where `main` does not return
    Ok(())
}
```

| To tell it something | |
|---|---|
| `note("opened a tab")` | a step before the fault. **It goes into the issue**: kinds and numbers, no names |
| `note_private(…)`, `tracing::Trail` | the same for the log; it never leaves the computer |
| `set("tabs", 4)` | the state of the program; it goes into the issue |
| `gauge("frames", GaugeKind::Count).put(1.0)` | something the program measures itself |
| `error("the store", &text)` | a fault that the program survived |
| `part_failed("server", …)` | a process of it that crashed, in any language |
| `report_now("the cursor is gone")` | what the user sees at this moment |
| `watch_main_loop(…)` (macOS), `watch_loop(post)` | without one of them there are no reports of hangs |

A complete example is `src/bin/blackbox/demo.rs`; `crates/wave-app/src/flight/` is a
desktop app with a dialog.

## What becomes a report

| Kind | When |
|---|---|
| crash | a fault of memory, an abort, a full stack, a panic that ended the program |
| panic | a panic that the program survived |
| hang | the main loop took longer than two seconds. The two stacks it takes a second apart say what it was doing all the time. `watch_loop` asks every two seconds, so there a hang may be five seconds long before it is seen |
| busy | more than 90 % of a processor for five minutes |
| memory | more than the limit that the program gave |
| killed | gone without a word: `kill -9`, or the system had no memory left |
| error, asked | the program or its user said so |

## Symbols

A program that people get should not carry its symbols, but without them a report has
only what is left of the names. Keep them, and put them into the folder `symbols`
beside `reports`: `.dSYM`, `.debug` or `.pdb`, any number of versions. A report finds
the ones that fit by their build id. For a report from somebody else:

```sh
gh issue view 12 | blackbox resolve - --symbols Tool.dSYM
```

## What is sent

`blackbox show <report> --issue` is exactly it. Before that, paths in the home folder,
names of the user and the computer, addresses, numbers of the network, long quotes and
everything that looks like a key are taken out. The message of an exception stays, and
some languages put data into it: `KeyError: 'alice'`. So `always` is for a private
repository, or a program whose messages you know.

- The memory dump, private notes and the log are never sent.
- Issues go through `gh`, which is signed in already. The program has no token
  that somebody could take out of it.
- The same cause is one issue: a fingerprint of the functions, without lines and
  versions, is in its last line. Another version, or another day, adds a comment. An
  issue that was closed as completed opens again when a version built after that has
  the fault. More than ten new issues a day are not made.
- A report is kept for 90 days, the last 60 of them, with the last ten dumps.

## What it costs

Nothing in the program itself but a page of shared memory; a note is a write into
it. The guard is a process of about 10 MB that wakes once a second while there is a
main loop to watch, and otherwise every ten seconds, for a sample.
