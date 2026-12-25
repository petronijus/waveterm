# Parity: connections

What Wave does about connections to other computers, and what this app does. Wave's files are paths in its
repository. States: **done**, **different** (with the reason), **missing** (with the reason).

## The button in the header

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Name, icon and colour of the connection; a colour for each connected one | `frontend/app/block/connectionbutton.tsx` | done | `connections/status.rs` |
| Crossed-out icon when it is down, a turning one while connecting | same | different | a turning ring instead of Wave's four dots |
| Name of this computer muted, and only in terminals | same | done | |
| `conn:localhostdisplayname` | same | done | |
| Tooltip that says the state | same | done | also the accessible name |
| Sign that wsh is not installed there | `frontend/app/block/blockframe-header.tsx` | done | |
| Click opens the dialog | same | done | |

## Choosing a connection

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Local, Git Bash (Windows), WSL, remote hosts, projects, filter while typing, a new `user@host` | `frontend/app/modals/conntypeahead.tsx` | done | `connections/suggestions.rs`. WSL and Git Bash not tried yet: they need Windows |
| Order and hiding from `connections.json` (`display:order`, `display:hidden`) | same | done | |
| Reconnect, Disconnect | same | done | |
| Edit Connections & Projects | same | done | |
| Hides connections without wsh for views that need it | same | done | |
| Resets `file` and `cmd:cwd` of the block | same | done | |
| Arrows, Enter, Escape, click beside it | `frontend/app/modals/typeaheadmodal.tsx` | done | |
| tmux sessions | `frontend/app/view/term/term-model.ts` | done | in the terminal's context menu, as in Wave: `views/term/menu.rs` |

## The notice over a pane

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Disconnected, connecting, error; Reconnect, Disconnect | `frontend/app/block/connstatusoverlay.tsx` | done | |
| Connection that stalls, with hysteresis | same, `pkg/remote/conncontroller` | done | `wavesrv` decides when |
| Automatic retries with a countdown, Stop Retrying, gave up | same | done | the countdown is the only clock, and only while it is seen |
| Durable session that does not come back | same | done | |
| wsh failed: message, disable wsh, dismiss | same | done | |
| "Waiting to sign in" while another sign-in goes first | same | done | |
| Changed host key, broken known_hosts file: says what to do, and does not retry | same | done | |
| "Catching up on output" after a lost connection | same | done | |
| A connection that comes and goes | same | different | "Network unstable" also stands there during the countdown, when Wave shows nothing |
| Copy the error | same | done | |
| Icons instead of labels in narrow panes, no text in very narrow ones | same | done | |

## Questions

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Password, passphrase, keyboard-interactive, host key, wsh install | `frontend/app/modals/userinputprompt.tsx` | done | tried for real: passphrase, host key, wsh |
| Question that no pane's connection has | | different | shown in every window. Wave shows none, and waits in vain when there is no file of known hosts |
| One per connection, also when several panes wait | `frontend/app/tab/tabuserinputpromptoverlay.tsx` | done | |
| Place in the queue, markdown, checkbox, own labels of the buttons | `frontend/app/modals/userinputprompt.tsx` | done | |
| Goes away when it is answered elsewhere, too late or not needed | same | done | |
| Over web pages | same | different | web pages are native views above everything GPUI draws, so they are hidden while a question is open |

## Durable sessions and forwarded ports

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Shield and its card in every state, with its actions | `frontend/app/block/durable-session-flyover.tsx` | done | `connections/session.rs` |
| Forwarded ports, and those that failed | `frontend/app/block/port-forward-status.tsx` | done | |

## Coming back

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Reconnect when a tab is shown, a window gets the focus or becomes visible | `frontend/app/tab/visibilityreconnect.tsx` | done | nothing runs while the window is hidden |
| Reconnect when the network is back | same | done | the system tells when an address appears |
| A visible pane whose connection is down asks again every 5, 10 or 30 s | same | done | not while a question is open |
| Reconnect after the computer wakes | `emain/emain.ts` | done | the system tells it to `connections::system_resumed` |
| The shell starts again when its connection is there | `frontend/app/view/term` | done | |
| `wavesrv` ends by itself | `emain/emain-wavesrv.ts` | different | Wave quits. This app says so, starts it again, and its views go on |

## Telemetry

Left out, as everywhere in this app.
