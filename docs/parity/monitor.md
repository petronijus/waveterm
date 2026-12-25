# Parity: git, processes, system graphs

What Wave's three monitoring panes show and do, and what became of it here.
`done` behaves as in Wave, `different` does the same in another way, `missing`
is not there. Wave's files are under `frontend/app/view/`, ours under
`crates/wave-app/src/views/`.

## Git

Wave: `git/git-model.tsx`, `git/git-view.tsx`; the server side is
`pkg/wshrpc/wshremote/`. Here: `git/`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Folder from `cmd:cwd`, `file`, `git:root`, then `~`; the repository around it is found | `git-model.tsx` | done | |
| "Waiting for connection…", "Loading…", "No git repository found" with git's own words and "Retry" | `git-view.tsx` | done | |
| Path in the header opens a picker; a folder outside a repository keeps it open to browse on | `git-model.tsx` | done | |
| Star that makes the folder a project bookmark, or removes it | `git-model.tsx` | different | paths are compared with the home folder written as `~`, so a bookmark is also recognised in its long form |
| Refresh button | `git-model.tsx` | done | |
| Repository on another machine, switched with the button in the header | `git-model.tsx` | done | connections without wsh are not offered, as in Wave; the same holds for processes and system graphs |
| Status every 2 s, only in sight, never two at once; without a repository it looks for one again | `git-model.tsx` | done | also stops while the window is hidden or minimised |
| Branches and history load again only when the status says that something moved | `git-model.tsx` | done | |
| Time limits of 20 s (read), 40 s (act), 120 s (push, pull, fetch) | `git-model.tsx` | done | |
| Triangle when refreshing fails and what is shown may be old | `git-view.tsx` | done | |
| Branch, commits ahead and behind | `git-view.tsx` | done | |
| Switch to a branch, or create the one that was typed | `git-view.tsx` | different | arrow keys and Enter work in the list too |
| Delete a branch | – | missing | Wave has neither a button nor a server command for it |
| Fetch, pull, push; the buttons are grey while git works | `git-view.tsx` | done | no icon turns meanwhile, in Wave neither |
| Push that needs a login asks for name and token, says when they are wrong, and can save them for the host | `git-model.tsx` | done | what is saved is tried before the dialog appears; the app encrypts it for the server (`vault.rs`) |
| Login for pull and fetch, setting an upstream | – | missing | Wave shows git's message, and so does this; its `setUpstream` is never passed |
| Stash, pop with the number of stashes | `git-view.tsx` | done | |
| Stash list, apply and drop | – | missing | nothing in Wave's interface calls them |
| Staged and changed files with counts, letters and their colours, `old → new` for renames, added and removed lines, `bin` | `git-view.tsx` | different | a file in both sections has the letter of the section it is in; the line counts are the server's, which are for the whole file |
| Stage, unstage, discard one file; stage or unstage all | `git-view.tsx` | done | buttons appear under the pointer |
| Discarding asks first | `git-view.tsx` | different | a dialog in the pane instead of the browser's own |
| Commit message, amend, number of files on the button | `git-view.tsx` | done | |
| Commit with Cmd+Enter or Ctrl+Enter | `git-view.tsx` | done | |
| "… succeeded" for 3 s; an error stays until it is dismissed | `git-view.tsx` | done | |
| History of all or only of this branch, 50 at a time, "Load more" | `git-view.tsx` | different | commits older than a month carry a date such as "Sep 13, 2020" instead of one in the system's format |
| Double click opens the diff; Escape closes it | `git-model.tsx` | different | a file that is in both sections opens with the changes of the section it was clicked in; Wave always shows the unstaged ones |
| Stage or unstage a single hunk | `git-view.tsx` | done | |
| Diff colours, line numbers, binary and empty files | `git-view.tsx` | done | changed words and syntax are highlighted too, by GPUI Kit |
| Diff side by side | – | different | Wave's git shows diffs only inline. The button here remembers the choice as `editor:inlinediff` of the block; the global setting cannot be used, since its `false` arrives like an unset one |
| Review: all files of a section one after the other, F7 and Shift+F7 | `git-view.tsx` | done | |
| Open a file from the list | – | missing | not in Wave either |

## Processes

Wave: `processviewer/processviewer.tsx`. Here: `processes/`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Columns by system: PID, Command, Status (Linux), User, NT, CPU%, Memory | `processviewer.tsx` | done | a narrow pane scrolls sideways |
| Sort by a click on a column, again to turn it around; CPU use first | `processviewer.tsx` | done | |
| Filter with Cmd+F (Alt+F elsewhere) or the button, Escape ends it | `processviewer.tsx` | done | |
| Refresh every 1, 2 or 5 s, chosen in the menu | `processviewer.tsx` | done | only in sight |
| Another try after 1 s when the answer has no CPU use yet, keeping the old list | `processviewer.tsx` | done | |
| Pause with Space or the dot; the order is kept on the server every 10 s | `processviewer.tsx` | done | goes on in a hidden pane, as in Wave, or the order would be lost |
| Dot for updating, stalled, error, paused | `processviewer.tsx` | done | "stalled" comes from one timer of 5 s per answer |
| Load, memory, CPU with the number of cores, number of processes (found/all) | `processviewer.tsx` | done | also the short form in a narrow pane |
| Only the rows around the visible ones are fetched | `processviewer.tsx` | different | asks when scrolling leaves what is loaded, not for every row |
| Selected row; a process that ended is "(gone)" | `processviewer.tsx` | done | |
| Menu of a process: Copy PID, Signal ▸, Kill Process, Refresh Interval ▸ | `processviewer.tsx` | done | the result shows in the pane's notice line |
| Question before a signal | – | missing | Wave sends it without one, and so does this |
| Tree of processes | – | missing | Wave has only the flat list |
| `BadgeWatchPid` | – | missing | belongs to `wsh badge`; no part of Wave's interface calls it |

## System graphs

Wave: `sysinfo/sysinfo.tsx`. Here: `sysinfo/`.

| Feature | Wave's file | State here | Note |
|---|---|---|---|
| Plot types CPU, Mem, CPU + Mem, All CPU, CPU + Project, Mem + Project, CPU & Mem + Project, in the menu "Plot Type" | `sysinfo.tsx` | done | kept as `sysinfo:type` and `graph:metrics` |
| History when the pane opens, then every sample as it comes | `sysinfo.tsx` | done | the server keeps samples only while it runs |
| Number of points from `graph:numpoints`, 120 by default | `sysinfo.tsx` | different | at most 1024, which is all the server keeps |
| Gap in the line where samples are missing | `sysinfo.tsx` | done | |
| Ranges: percent to 100, memory to the machine's total | `sysinfo.tsx` | done | |
| Axes, grid, unit, name of each graph, the total filled, the project's lines over it | `sysinfo.tsx` | done | |
| Two columns when there are more than two graphs, scrolling when they get too low | `sysinfo.tsx` | done | |
| Values, time and cross lines under the pointer | `sysinfo.tsx` | done | |
| Colours of the theme | `sysinfo.tsx` | different | the project's own processes have the theme's success colour; Wave gives them the accent, which its default theme also uses for the total |
| Project whose share is shown, picked with the crosshairs button (`sysinfo:trackpath`; `sysinfo:dockerproject` is cleared) and named in the header | `sysinfo.tsx` | done | |
| Graphs of another machine; nothing is drawn without a connection | `sysinfo.tsx` | different | says "Waiting for connection…" or "Waiting for data…" instead of staying empty |
| Drawn only when a sample comes, not at all in a hidden tab | `sysinfo.tsx` | done | no timer; also not in a hidden window |

## Needed from other areas

Nothing is open. The app encrypts the saved token (`vault.rs`), and the shell
calls `Pane::menu` and `Pane::set_visible` (`tab/frame.rs`, `tab.rs`).
