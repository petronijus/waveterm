# Who gives each setting its effect

Every key of Wave's `settings.json`, by its schema
(`schema/settings.json`), and the area of this app that is
responsible for it. An empty note means: as in Wave. `done` is said only where
the settings area did the work; for the others, their own parity document says
how far they are. A test (`views/config/files.rs`) fails when the schema has a
key that is not listed here.

A key such as `term:*`, set to true, clears the defaults of its group; the
other keys of the same file still apply. `wavesrv` does that when it reads the
files.

## Application

| Key | Area | Note |
|---|---|---|
| `app:theme` | settings | done: `theme.rs`, and the gallery in the settings |
| `app:globalhotkey` | shell | shows and hides the window used last; Wave has one window for it and brings it to the display with the pointer |
| `app:dismissarchitecturewarning` | packaging | done: the warning for an x64 build that runs translated on an ARM computer, and its "do not show again" |
| `app:defaultnewblock` | panes | what the key for a new block opens |
| `app:showoverlayblocknums` | panes | the numbers over the panes; the AI panel (ai) counts as pane 0 |
| `app:ctrlvpaste` | term |  |
| `app:confirmquit` | shell |  |
| `app:hideaibutton` | shell |  |
| `app:disablectrlshiftarrows` | panes |  |
| `app:disablectrlshiftdisplay` | panes |  |
| `app:focusfollowscursor` | panes | the AI panel (ai) follows it too |
| `app:tabbar` | shell | tabs above or at the side |
| `feature:waveappbuilder` | shell | the launcher of the app builder; `tsunami:*` belongs to it |

## Wave AI

| Key | Area | Note |
|---|---|---|
| `ai:preset` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:apitype` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:baseurl` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:apitoken` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:name` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:model` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:orgid` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:apiversion` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:maxtokens` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:timeoutms` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:proxyurl` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:fontsize` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `ai:fixedfontsize` | ai | nothing in Wave reads it: the settings of the AI block of old, replaced by `waveai.json` |
| `waveai:defaultmode` | ai |  |

## Terminal

| Key | Area | Note |
|---|---|---|
| `term:fontsize` | term | the settings have a field for it |
| `term:fontfamily` | term |  |
| `term:theme` | term | `theme::terminal` mixes it with the interface theme |
| `term:disablewebgl` | term | xterm.js only; GPUI always draws with the GPU, so without effect |
| `term:localshellpath` | term | `wavesrv` reads it itself |
| `term:localshellopts` | term | `wavesrv` reads it itself |
| `term:gitbashpath` | term | `wavesrv` reads it itself |
| `term:scrollback` | term | |
| `term:copyonselect` | term |  |
| `term:transparency` | term | `theme::terminal_surface` has the colours for it |
| `term:allowbracketedpaste` | term |  |
| `term:shiftenternewline` | term |  |
| `term:macoptionismeta` | term |  |
| `term:cursor` | term |  |
| `term:cursorblink` | term |  |
| `term:bellsound` | term |  |
| `term:bellindicator` | term | a badge; shell draws it on the tab |
| `term:osc52` | term |  |
| `term:durable` | connections | `wavesrv` reads it itself; the interface shows the shield |
| `term:showsplitbuttons` | panes | buttons in the header |
| `term:trimtrailingwhitespace` | term |  |
| `term:copyunwrap` | term |  |
| `term:activitydebug` | term | `wavesrv` reads it itself for its log; the settings have a switch for it |
| `term:aliases` | term |  |

## System graphs

| Key | Area | Note |
|---|---|---|
| `sysinfo:trackpath` | monitor |  |
| `sysinfo:dockerproject` | monitor |  |

## Files, editor, markdown

| Key | Area | Note |
|---|---|---|
| `editor:minimapenabled` | files |  |
| `editor:stickyscrollenabled` | files |  |
| `editor:wordwrap` | files |  |
| `editor:fontsize` | files |  |
| `editor:inlinediff` | files |  |
| `markdown:fontsize` | files |  |
| `markdown:fixedfontsize` | files |  |
| `preview:showhiddenfiles` | files |  |
| `preview:defaultsort` | files |  |
| `preview:openfileinnewblock` | files |  |

## Web

| Key | Area | Note |
|---|---|---|
| `web:openlinksinternally` | web | for links of every pane |
| `web:defaulturl` | web |  |
| `web:defaultsearch` | web |  |

## Updates

| Key | Area | Note |
|---|---|---|
| `autoupdate:enabled` | packaging |  |
| `autoupdate:intervalms` | packaging |  |
| `autoupdate:installonquit` | packaging |  |
| `autoupdate:channel` | packaging | different: the channel of the running version counts always, the one in the settings besides it. In Wave's fork the built app's channel corrects the setting; here a stable version can still ask for a channel |

## Tabs and widgets

| Key | Area | Note |
|---|---|---|
| `tab:preset` | shell | `wavesrv` reads it itself for new tabs; the form of old of `tab:background` |
| `tab:confirmclose` | shell |  |
| `tab:background` | shell | `wavesrv` reads it itself for new tabs; panes draws the background |
| `widget:showhelp` | shell | nothing in Wave reads it |

## Window

| Key | Area | Note |
|---|---|---|
| `window:fullscreenonlaunch` | shell |  |
| `window:transparent` | shell | `theme::window_surface` |
| `window:blur` | shell | `theme::window_surface` |
| `window:opacity` | shell | `theme::window_surface` |
| `window:bgcolor` | shell | `theme::window_surface` |
| `window:reducedmotion` | settings | done: `theme::configure` tells it to GPUI Kit, whose animations then stop; whoever animates by hand asks `cx.reduce_motion()` |
| `window:tilegapsize` | panes |  |
| `window:showmenubar` | shell |  |
| `window:nativetitlebar` | shell |  |
| `window:disablehardwareacceleration` | shell | for Electron and Chromium only; there is nothing here to switch |
| `window:disablegraphite` | shell | for Electron and Chromium only; there is nothing here to switch |
| `window:maxtabcachesize` | shell | how many tabs of a window keep their panes, 10 unless it is set |
| `window:tabcacheidlemins` | shell | |
| `window:magnifiedblockopacity` | panes |  |
| `window:magnifiedblocksize` | panes |  |
| `window:magnifiedblockblurprimarypx` | panes | without effect: GPUI cannot blur what lies below a pane |
| `window:magnifiedblockblursecondarypx` | panes | 0 switches the dimming behind the pane off, any other value on: GPUI cannot blur |
| `window:confirmclose` | shell |  |
| `window:savelastwindow` | shell |  |
| `window:restoreallwindows` | shell |  |
| `window:dimensions` | shell |  |
| `window:zoom` | shell | nothing in Wave reads it; its zoom is per window and not stored |

## Telemetry

| Key | Area | Note |
|---|---|---|
| `telemetry:enabled` | settings | `wavesrv` reads it itself. Off unless somebody turns it on, where 0.14 had it on; then `wavesrv` sends no events, and no daily ping either. The interface sends nothing |

## Notifications

| Key | Area | Note |
|---|---|---|
| `notify:commanddone` | shell | the settings have a switch for it |
| `notify:commanddonethresholdms` | shell | the settings have a field for it, in seconds |

## Sync

| Key | Area | Note |
|---|---|---|
| `sync:enabled` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:folderpath` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:webdavurl` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:webdavuser` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:folder` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:intervalms` | settings | done: `wavesrv` reads it itself; the settings have a control for it |
| `sync:pathroots` | settings | done: `wavesrv` reads it itself; the settings have a control for it |

## Connections

| Key | Area | Note |
|---|---|---|
| `conn:askbeforewshinstall` | connections | `wavesrv` reads it itself, and asks the interface |
| `conn:wshenabled` | connections | `wavesrv` reads it itself; the interface says when `wsh` is off |
| `conn:localhostdisplayname` | connections | when empty, the tooltip ends with an empty "()", which Wave leaves out |

## Debugging

| Key | Area | Note |
|---|---|---|
| `debug:pprofport` | settings | done: `wavesrv` reads it itself |
| `debug:pprofmemprofilerate` | settings | done: `wavesrv` reads it itself |
| `debug:webglstatus` | term | tells whether xterm.js draws with WebGL; without effect here |
| `debug:reports` | settings | new here: `ask`, `always` or `never` send a report of a crash or a hang, see `docs/debugging.md` |
| `debug:reportrepo` | settings | new here: the repository on GitHub that gets the issue, as `owner/name` |

## Wave's app builder

| Key | Area | Note |
|---|---|---|
| `tsunami:scaffoldpath` | shell | `wavesrv` reads it itself |
| `tsunami:sdkreplacepath` | shell | `wavesrv` reads it itself |
| `tsunami:sdkversion` | shell | `wavesrv` reads it itself |
| `tsunami:gopath` | shell | `wavesrv` reads it itself |
