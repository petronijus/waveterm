# Wave AI

What Wave's AI panel does, and what is here. Wave's files are under `frontend/app/` unless they say otherwise; the
state is `done`, `different` or `missing`.

## The panel

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Open or hidden per tab, stored in `waveai:panelopen` | `workspace/workspace-layout-model.ts` | done | |
| Width per tab in `waveai:panelwidth`, 33 % at first, at least 300 px, at most 66 % | `workspace/workspace-layout-model.ts` | done | stored 300 ms after the drag rests |
| Slides in 200 ms | `workspace/workspace-layout-model.ts` | done | |
| Accent border while it has the keyboard | `aipanel/aipanel.tsx` | done | |
| Border in the colours of the tab's background (`bg:bordercolor`, `bg:activebordercolor`) | `aipanel/aipanel.tsx` | done | |
| Cmd-Shift-A toggles, Ctrl-Shift-0 (Alt-0 on Windows) focuses, Cmd-K starts a new chat, Cmd-W hides | `store/keymodel.ts` | done | Alt instead of Cmd on Linux and Windows; in a terminal Cmd-K stays the terminal's |
| Ctrl-Shift-Left from the leftmost block, Ctrl-Shift-Right back | `store/keymodel.ts` | done | |
| `0` over the panel while Ctrl-Shift is held | `aipanel/aipanel.tsx` | done | |
| `app:focusfollowscursor` | `aipanel/aipanel.tsx` | done | |
| A click beside the controls focuses the input, unless text is selected | `aipanel/aipanel.tsx` | done | |
| Widget Context switch, stored in `waveai:widgetcontext` | `aipanel/aipanelheader.tsx` | done | |
| Menu: New Chat, Max Output Tokens, Configure Modes, Hide; Copy for a selection | `aipanel/aipanel-contextmenu.ts` | done | |
| Configure Modes opens `waveai.json` over the other blocks | `aipanel/waveai-model.tsx` | done | |
| `1k (Dev Testing)` in that menu | `aipanel/aipanel-contextmenu.ts` | done | in development builds, as in Wave |
| Closing the last block keeps a tab whose chat has something in it | `store/keymodel.ts` | done | the launcher takes the block's place and the panel gets the keyboard |
| Asking before a tab with an answer or a draft is closed | `aipanel/waveai-model.tsx` | done | |
| Rate limit strip | | missing | gone from the fork with Wave's cloud |
| The panel in the app builder: its own welcome and hint, 24k or 64k tokens, no switch for Widget Context, never hidden | `aipanel/aipanel.tsx` | done | what it opens goes to another window, as the builder has no blocks |

## Before a chat

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Without modes: what to do, the button to configure, the link to the documentation | `aipanel/nomodesconfigured.tsx` | done | the button opens `waveai.json` in the settings view |
| Welcome text with hints and shortcuts | `aipanel/aipanel.tsx` | done | |
| Modes follow `waveai.json` as it changes | `aipanel/waveai-model.tsx` | done | |
| Mode menu with descriptions, compatible and incompatible modes in a chat | `aipanel/aimode.tsx` | done | |
| "No Tools Support" for a mode without tools | `aipanel/aimode.tsx` | done | |
| The chosen mode, `waveai:defaultmode`, a mode that is gone | `aipanel/waveai-model.tsx` | done | |

## Messages

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Answers arrive as they are written; an answer goes on while another tab is shown | `aipanel/aipanel.tsx` | done | |
| Pulsing dots, "AI is thinking..." with the last paragraph of the thoughts | `aipanel/aimessage.tsx` | different | the dots are there from the moment of sending, as `wavesrv` answers only after the model does |
| Markdown: headings, lists, tables, quotes, links | `element/streamdown.tsx` | done | |
| Code blocks with colours, their language and a copy button | `element/streamdown.tsx` | done | |
| Unfinished Markdown while it streams | `element/streamdown.tsx` | done | |
| Formulas | `element/streamdown.tsx` | done | drawn natively, see `files.md` |
| Run a code block in a terminal | `element/streamdown.tsx` | missing | the panel does not offer it in Wave either |
| Good and bad response, copy message | `aipanel/aifeedbackbuttons.tsx` | different | good and bad are only marked; in Wave they are telemetry |
| Follows the end of the answer unless scrolled up | `aipanel/aipanelmessages.tsx` | different | also has a button that goes to the end |
| Stop | `aipanel/waveai-model.tsx` | different | also before the first word; then shows what `wavesrv` kept, as Wave does |
| Errors, with New Chat and a button to close them | `aipanel/aipanel.tsx` | done | |
| `/clear` and `/new` | `aipanel/aipanel.tsx` | done | |
| The chat of a tab is there again when its window is | `aipanel/waveai-model.tsx` | done | until the app ends, as `wavesrv` keeps chats in memory |

## Tools

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Cards with state, description and coloured line counts | `aipanel/aitooluse.tsx` | done | |
| Progress of a call that is still being written | `aipanel/aitooluse.tsx` | done | |
| Approve and Deny; one answer for files read together | `aipanel/aitooluse.tsx` | done | |
| "Not approved" when the answer ended without an approval | `aipanel/aitooluse.tsx` | done | |
| The wait for an approval is kept alive | `pkg/aiusechat/toolapproval.go` | done | by the open connection |
| Show Diff | `aipanel/aitooluse.tsx` | done | the view itself is in `files.md` |
| Revert File with its dialog, for five days | `aipanel/restorebackupmodal.tsx` | done | |
| The block a tool is about lights up under the pointer | `aipanel/aitooluse.tsx` | done | |

## Input and files

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Two to seven lines, Enter sends, Shift-Enter breaks the line | `aipanel/aipanelinput.tsx` | done | |
| Files from a dialog or dropped from the desktop, with a hint while they are over the panel | `aipanel/aipanel.tsx` | done | |
| Files and pictures from the clipboard | | different | Wave's panel takes only text |
| Send button for files without text | `aipanel/aipanelinput.tsx` | different | it can be clicked here; in Wave only Enter sends them |
| Files of the file browser | `aipanel/waveai-model.tsx` | done | dragged onto the panel |
| Types and sizes that are taken, and what is said about the others | `aipanel/ai-utils.ts` | done | |
| Pictures shrink to 4096 px and WebP, with a preview | `aipanel/ai-utils.ts` | done | |
| Cards with preview, name, size and a button to remove | `aipanel/aidroppedfiles.tsx` | different | the name is the end of the path; all of it is in the tooltip |
| `wsh ai` with files, text, `-s` and `-n` | `store/tabrpcclient.ts` | done | |
| "Send to Wave AI" in a terminal | `view/term/term-model.ts` | done | also opens the panel and gives it the keyboard |

## The old `waveai` block

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Says that it is retired and opens the panel | `view/waveai/waveai.tsx` | done | |
| `ai:` presets | | missing | documented by Wave, but nothing there reads them any more |
