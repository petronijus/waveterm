# Parity: terminal

The terminal pane compared with the Electron app. Wave's files are below `frontend/app/view/term/` unless they
start with `pkg/`; here `term/` is `crates/wave-app/src/views/term/`, and `wave-term` and `wave-backend` are the
crates. The state is `done`, `different` or `missing`.

## Screen

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Emulator, 24-bit colours, styles, all underlines, wide characters, emoji | xterm.js | done | Ghostty's core; output is parsed off the UI thread |
| Box drawing, blocks and rounded corners without gaps | xterm.js (WebGL) | done | `term/boxes.rs`; diagonals come from the font |
| Font family and size: settings, connection, block, live | `term-model.ts` | done | `term/settings.rs` |
| Hack Nerd Font Mono comes with the app, icons included | `public/fonts` | done | the same files |
| Themes per block, connection and settings, live, with the theme editor's preview | `termtheme.ts` | done | follows the global colours |
| `term:transparency` | `termutil.ts` | done | what shows through is the tab's background, as in Wave |
| Block background (`bg`) | `term.tsx` | done | |
| Cursor: style, blink, hollow without the keyboard | `termwrap.ts` | done | blinks only while it can be seen and has the keyboard |
| `term:scrollback` | `termwrap.ts` | done | live; memory stays within it |
| Scrollbar | `term.scss` | done | shown while scrolling, not on hover |
| Synchronized output (mode 2026) | xterm.js | done | |
| Dark and light reports (mode 2031, `CSI ? 996 n`) | `termtheme.ts` | done | only when it really changes |
| The background's colour for a program that asks (OSC 11) | `osc-handlers.ts` | done | the pane's colour, not the theme's |
| WebGL switch and its status, `term:disablewebgl` | `term-model.ts` | missing | there is one renderer, always on the GPU |
| Stickers | `termsticker.tsx` | missing | dead code: it draws only for one block id written into the source |
| `ijson.tsx` | `ijson.tsx` | missing | dead code |

## Images

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Sixel, also offered in DA1 | `@xterm/addon-image` | done | decoder in `wave-term/src/sixel.rs` |
| iTerm2 inline images | `@xterm/addon-image` | done | also TIFF, WebP and BMP, which Wave cannot show |
| kitty graphics, animations | – | done | Wave has none |
| Size of an image without one of its own | `@xterm/addon-image` | different | a pixel is a pixel of the display, so it is sharp and half as large on a Retina display |
| Sixel images fixed at the top left (DECSDM, mode 80) | `@xterm/addon-image` | done | |
| Other OSC 1337 commands (`SetMark` …) | – | missing | Wave has none either |

## Input

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Keys, kitty keyboard protocol, input methods, dead keys | `term-model.ts` | done | |
| Text typed before the shell has started | `termwrap.ts` | done | waits for the shell, and is not echoed above its prompt |
| Shift-Enter as a new line, `term:shiftenternewline` | `term-model.ts` | done | |
| `term:macoptionismeta` | `termwrap.ts` | done | |
| Shift-End, Shift-Home, Shift-PageUp/Down, Cmd-End/Home, Cmd-Left/Right | `term-model.ts` | done | |
| Clear the scrollback (Cmd-K) | `term-model.ts` | done | |
| Ctrl-V pastes on Windows (`app:ctrlvpaste`) | `term-model.ts` | done | |
| `term:allowbracketedpaste` | `termwrap.ts` | done | |
| Aliases, `term:aliases` | `term-aliases.ts` | done | |
| Multi input over the terminals of a tab (Ctrl-Shift-I) | `term-model.ts` | different | control keys go to all terminals too, not only text |
| Alt-click moves the cursor | xterm.js | done | |
| Mouse for programs, Shift to select | xterm.js | done | |
| Typing scrolls to the cursor | xterm.js | done | |
| Typing takes the selection away | xterm.js | done | |

## Copy, paste, files

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Select cells, words, lines, a rectangle; scrolls on at the edge | xterm.js | done | |
| `term:copyonselect` | `termwrap.ts` | done | |
| `term:trimtrailingwhitespace`, `term:copyunwrap`, "Copy Raw" | `termutil.ts` | done | |
| The primary selection on Linux | xterm.js | done | |
| `term:osc52` | `osc-handlers.ts` | done | |
| Pasting images as temporary files, 5 MB at most | `termutil.ts` | done | not checked by a test: it would take the user's clipboard |
| Dropping files; to other computers 50 MB at most | `term.tsx` | done | not run against another computer |
| What is typed during an upload is dropped | `term-model.ts` | done | the panes draw the overlay |

## Links

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Addresses, also over broken lines | `linkprovider.ts` | done | |
| OSC 8 | `term-links.ts` | done | the tooltip says where they really lead |
| Cmd-click, Ctrl-click; `web:openlinksinternally` | `term-links.ts` | done | |
| Tooltip | `term-tooltip.tsx` | done | |
| File paths as links | – | missing | Wave has none |

## Search

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Search with count, case, word, regular expression, next and previous | `term.tsx`, `element/search.tsx` | done | off the UI thread |
| The search keeps the keyboard when its pane gets the focus again | `term-model.ts` | done | |

## Header

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Folder of the shell; a click changes it, with suggestions | `term-model.ts`, `term.tsx` | done | |
| A folder as a project (star) | `term-model.ts` | done | |
| Title that the program sets | `osc-handlers.ts` | done | not shown in the header, as in Wave; it names the pane in the drag picture and for screen readers. The branch for it in `tab/frame.rs` is never reached |
| "Resume session" of Claude Code | `term-model.ts` | done | |
| Shell integration for Wave AI | `term-model.ts` | done | shown while the AI panel is open |
| Command, its result, start and restart | `term-model.ts` | different | the button also shows without a connection to the other computer; Wave hides it then |
| Split buttons, `term:showsplitbuttons` | `term-model.ts` | done | drawn by the pane's frame |

## Context menu

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Copy, Copy Raw, Paste, Open URL (inside, outside) | `term-model.ts` | done | |
| Send to Wave AI | `term-model.ts` | done | |
| Magnify | `term-model.ts` | done | |
| tmux sessions, by a right click in the terminal | `tmux-session.ts` | done | not run against another computer |
| tmux sessions, in the menu of the gear and the header | `term-model.ts` | done | the menu opens when the other computer has answered |
| Split, File Browser, Save Session As | `term-model.ts` | done | |
| Terminal theme, UI theme, font size, cursor, transparency | `term-model.ts` | done | |
| Bracketed paste, force restart, clear on restart, run on startup, debug connection | `term-model.ts` | done | |
| Session durability | `term-model.ts` | done | not run against another computer |
| Close toolbar | `term-model.ts` | done | |

## Shell and program

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Controllers `shell` and `cmd`: states, restart, Enter restarts | `term-model.ts`, `pkg/blockcontroller` | done | |
| `cmd:closeonexit` | `pkg/blockcontroller` | done | `wavesrv` closes the block; a shell that ends stays, as in Wave |
| Shell integration (OSC 16162, OSC 7) | `osc-handlers.ts` | done | kept for others with `SetRTInfo` |
| The shell follows `cmd:cwd` | `term-model.ts` | done | |
| No lost or doubled output | `ptysequencer.ts` | done | by offset; with a server that sends none, by comparing with the file |
| The shell starts again when its connection is back or another one | `term.tsx` | done | `connections/pane.rs` |
| History at the next start, with only the safe modes (mouse, bracketed paste) for a session that lived on | `termwrap.ts` | done | |
| Bell: `term:bellsound`, `term:bellindicator` | `termwrap.ts` | done | |
| Activity, waiting agents, notifications | `pkg/blockcontroller` | done | `wavesrv` finds them; tabs and notifications are with the window |
| `term:durable`, `term:conndebug`, `term:localshellpath`, `term:localshellopts`, `term:gitbashpath`, `term:activitydebug` | `pkg/` | done | read by `wavesrv` |
| Usage telemetry of commands | `osc-handlers.ts` | missing | telemetry |

## Asked by others

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| `termgetscrollbacklines` (`wsh termscrollback`, Wave AI) | `term-wsh.tsx` | done | |
| `vdomcreatecontext`: in the terminal, as a toolbar, as a block | `term-wsh.tsx` | done | the request itself has no test: only Wave apps send it; showing such blocks has one |
| Switching between terminal and app (`term:mode`, Cmd-Escape) | `term-model.ts` | done | the view of the app is in the web part |
