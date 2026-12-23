# Web pages, help, drawings, WaveApps and their builder

What Wave does with everything that lives on web technology, and what is here. Wave's files are under `frontend/`
unless they say otherwise; the state is `done`, `different` or `missing`.

## Browser: address and navigation

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Back, forward, home, each off when it would do nothing | `app/view/webview/webview.tsx` | done | |
| Reload, which is stop while the page loads | `app/view/webview/webview.tsx` | done | |
| Address bar: follows the page, Enter loads, Escape gives up, a click selects all | `app/view/webview/webview.tsx` | done | |
| A typed address, host, `localhost`, IP with port, file, or else a search | `app/view/webview/webview.tsx` | different | also takes `about:` addresses and any host with a port |
| `web:defaultsearch`, `web:defaulturl`, `pinnedurl` of the block | `app/view/webview/webview.tsx` | done | |
| The address is stored in the block and followed when `wsh` changes it | `app/view/webview/webview.tsx` | done | |
| `web:hidenav`, "Hide Navigation" | `app/view/webview/webview.tsx` | different | the header then shows the page's title; Wave shows nothing |
| Open in the external browser | `app/view/webview/webview.tsx` | done | |
| Error page with the address and the reason | `app/view/webview/webview.tsx` | done | a cancelled load is none, as in Wave |
| Links to other programs (`mailto:`, `slack:`) | `emain/emain-window.ts` | different | go to the system and only after a click; a page cannot start programs by itself |
| New windows and `target=_blank` become a pane | `app/view/webview/webview.tsx` | done | |
| A link clicked with Command (Ctrl elsewhere), Shift or the middle button becomes a pane | `app/view/webview/webview.tsx` | done | macOS and Linux: `link_for_window` in `webhost/`; WebView2 asks for a new window by itself |
| `web:openlinksinternally` for links of other panes | `app/store/global.ts` | done | `webhost::follow_link` here, for tips; each other view asks the setting itself |
| Icon of the page in the header | `app/view/webview/webview.tsx` | done | Wave shows a globe, so does this |
| Mouse buttons for back and forward | `emain/preload-webview.ts` | done | by `wry` on macOS and Linux, by WebView2 on Windows |

## Browser: the page

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Find in page with count, next, previous | `app/element/search.tsx` | different | a strip above the page, as nothing can be drawn over it; the text is marked by a script of ours, and pages in frames are not searched |
| Zoom: menu, `web:zoom` | `app/view/webview/webview.tsx` | done | |
| User agent: default, iPhone, Android, with a sign in the header | `app/view/webview/webview.tsx` | different | the web view is made again, as it cannot change its agent: the page's history is gone |
| `web:partition`: kept (`persist:`) or in memory | `app/view/webview/webview.tsx` | different | a change makes the web view again; Wave ignores it until a restart |
| Developer tools | `app/view/webview/webview.tsx` | done | WebKit's inspector on macOS and Linux |
| Sign of sound, mute | `app/view/webview/webview.tsx` | done | shown while something is heard |
| Copy URL, Set Block Homepage, Set Default Homepage | `app/view/webview/webview.tsx` | done | |
| Clear History | `app/view/webview/webview.tsx` | different | makes the web view again at the same address |
| Clear Cookies and Storage (All Web Widgets) | `app/view/webview/webview.tsx` | done | of the partition of this pane |
| Downloads | Electron's default | different | asks for the place, loads beside it and moves the whole file there |
| Context menu, "Save Image" | `emain/emain-ipc.ts` | different | the web view's own menu has it, and it asks for the place as any other download |
| Permission requests (camera, position, notifications) | Electron's default (allow) | different | macOS and Windows ask; Linux allows, as WebKitGTK has no question of its own |
| `alert`, `confirm`, `prompt` | Electron's default | done | `prompt` works here on macOS, in Electron it does not |
| Pages rest while their tab is hidden, unless they play | `app/view/webview/webview.tsx` | done | by the system once the view is hidden. A tab that is let go of ends what plays, see `shell.md` |
| Background before a page has drawn, after its colour scheme | `app/view/webview/webview.tsx` | done | the web view does it |
| `wsh web get` with `--inner`, `--all` | `emain/emain-web.ts` | done | |
| `wsh web open` | `cmd/wsh/cmd/wshcmd-web.go` | done | |
| Preview without Electron | `app/view/webview/webview.tsx` | missing | a mock for Wave's preview server only |

## Bookmarks

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Cmd-O: list, filter, marks on what matched, arrows, Tab, Enter | `app/suggestion/suggestion.tsx` | different | a strip above the page |
| Icons of the bookmarks and of their pages | `app/suggestion/suggestion.tsx` | done | the address of an icon comes from `wavesrv`, which Wave asks as well |
| Without any, and without a match: the button to the file | `app/view/webview/webview.tsx` | different | opens `bookmarks.json`, the file `wavesrv` reads; Wave opens `presets/bookmarks.json`, which nothing reads. In a pane that is not stored, as in Wave |
| Bookmarks of files and directories | `app/store/bookmarksmodel.ts` | missing | they are the file view's, nothing of the browser uses them |

## Keyboard and focus

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Cmd-L, Cmd-R, Cmd-Left, Cmd-Right, Cmd-O, Cmd-F | `app/view/webview/webview.tsx`, `app/store/keymodel.ts` | done | Alt on Linux and Windows |
| Wave's shortcuts from inside a page | `app/store/keymodel.ts`, `emain/emain.ts` | done | what is bound in GPUI's keymap is taken before the page gets it; found by key and by place, so it works on a Czech keyboard. Editing keys stay with the page. Not yet tried by hand in a real page |
| Shortcuts of two keys | `app/store/keymodel.ts` | done | |
| Escape | `app/view/webview/webview.tsx` | different | is the page's unless the search or the bookmarks are open |
| A click into a page focuses its pane | `app/view/webview/webview.tsx` | done | |

## Security

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Pages from the network cannot reach the app | `emain/preload-webview.ts` | done | they have no message handler at all; keys and focus come from the web view |
| The key of `wavesrv` stays outside | `emain/emain-window.ts` | done | files for our own pages are read by the app and handed over |
| A WaveApp's page stays at its own address | `app/view/tsunami/tsunami.tsx` | different | Wave lets it go anywhere; here other addresses open in the system's browser |

## Help and tips

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Documentation with back, forward, home; developer tools and zoom in the menu | `app/view/helpview/helpview.tsx` | done | |
| Quick tips with keys of this system, links, `wsh` commands | `app/element/quicktips.tsx` | done | |
| Table of contents of the tips | `app/view/quicktipsview/quicktipsview.tsx` | missing | dead in Wave: the switch does nothing |

## Excalidraw

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Draw; load from and save to the block's file | `app/view/excalidraw/excalidraw-model.ts` | done | Wave's own component, bundled once by `just build-pages`. What was drawn in the last fifth of a second before a pane closes may be lost |
| `wsh excalidraw`: scenes and Mermaid, `excalidraw:pushscene` | `app/view/excalidraw/excalidraw-model.ts` | done | |
| Light or dark | `app/view/excalidraw/excalidraw.tsx` | different | follows the app's theme while it runs; Wave is always dark |
| Links in a drawing | `app/view/excalidraw/excalidraw.tsx` | done | open in the system's browser |
| Fonts | `emain/emain.ts` | done | in the binary, never from the network |

## Virtual DOM

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Elements, styles, classes, references, events, canvas operations, Markdown | `app/view/vdom/vdom.tsx`, `vdom-model.tsx` | done | drawn with React in a page of our own from the same rules |
| Style sheets and pictures from the program (`vdom://`) | `app/view/vdom/vdom-utils.tsx` | done | the app asks for them and hands them over |
| Global keys, focus, initialization again after a restart | `app/view/vdom/vdom-model.tsx` | done | |
| The pane ends with its program | `app/view/vdom/vdom-model.tsx` | done | |
| Over a terminal or as its toolbar | `app/view/term/term-wsh.tsx` | done | `views/term/subblock.rs` |

## Tsunami (WaveApps)

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Title and icon from the app's manifest | `app/view/tsunami/tsunami.tsx` | done | |
| Starts by itself; Start when it ended; what is wrong with the block | `app/view/tsunami/tsunami.tsx` | done | |
| Stop, Restart, Restart and Force Rebuild, Remix in the builder | `app/view/tsunami/tsunami.tsx` | done | |
| A store of its own per block, forgotten at the end | `app/view/tsunami/tsunami.tsx` | done | |
| The browser's menu without homepage and navigation | `app/view/tsunami/tsunami.tsx` | done | |

## Builder

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Window of its own, several at once, title with the app, closed app is released | `emain/emain-builder.ts`, `builder/builder-app.tsx` | done | |
| Menu item "New WaveApp Builder Window", `feature:waveappbuilder` | `emain/emain-menu.ts` | done | in the File menu and in the apps popup |
| Select, create, open apps; a local one becomes a draft | `builder/app-selection-modal.tsx` | done | |
| Tabs, their state, publish, switch app, errors that can be closed | `builder/builder-apppanel.tsx` | done | errors of publishing are shown in its dialog |
| Sizes of the parts | `builder/builder-workspace.tsx` | different | kept while the window is open; Wave stores them for a window that never opens again |
| Preview with building, stopped, failed and missing secrets | `builder/tabs/builder-previewtab.tsx` | done | |
| Code editor for `app.go`, save, unsaved state | `builder/tabs/builder-codetab.tsx` | different | GPUI Kit's editor with Go colours instead of Monaco; stays visible with an error |
| Config and data of the running app | `builder/tabs/builder-configdatatab.tsx` | done | |
| Static files: list, add, drop, rename, delete, 5 MB limit | `builder/tabs/builder-filestab.tsx` | done | |
| Secrets: list, state, map, set and map | `builder/tabs/builder-secrettab.tsx` | done | a value is never logged or kept |
| Build output, debug lines, copy, add to the AI's context | `builder/builder-buildpanel.tsx` | done | |
| Wave AI at the left, "Send Output to AI", "Ask AI to Fix" | `builder/builder-workspace.tsx` | done | `aipanel::open_builder`, `ask` and `add_context` |
| Hiding the AI buttons while an answer comes | `builder/tabs/builder-previewtab.tsx` | done | |
| Environment variables (`builder:env`) | `builder/store/builder-apppanel-model.ts` | missing | dead in Wave: nothing shows or sets them |
| Question before quitting with a builder open | `emain/emain.ts` | done | `windows::quit`; like Wave's it does not know of unsaved code in the builder |
