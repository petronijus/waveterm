# Panes, keys, launcher and widgets bar

What Wave does with the blocks of a tab, and what is here. Wave's files are under `frontend/` unless they say
otherwise; the state is `done`, `different` or `missing`.

## Layout

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Tree of rows and columns with sizes, stored in the tab's layout state | `layout/lib/layoutTree.ts` | done | the same stored form, `leaforder` included, so both apps open each other's tabs |
| A new block goes where the tree has room (`insert`) | `layout/lib/layoutTree.ts` | done | |
| Insert at a place with a size (`insertatindex`) | `layout/lib/layoutTree.ts` | done | |
| Split to the right, left, up and down | `layout/lib/layoutTree.ts` | done | |
| Resize by dragging a divider, with a least size | `layout/lib/TileLayout.tsx` | done | |
| A divider lights up a moment after the pointer reaches it | `layout/lib/tilelayout.scss` | done | |
| Gap between panes, `window:tilegapsize` | `layout/lib/layoutModel.ts` | done | |
| Panes glide to their new places, `window:reducedmotion` | `layout/lib/tilelayout.scss` | done | no frames are drawn when nothing moves |
| Move a pane by its header: centre swaps, edges and outer edges insert | `layout/lib/utils.ts` | done | the place it would go to is drawn |
| Picture of the pane under the pointer while it is moved | `layout/lib/TileLayout.tsx` | done | its header and a large icon |
| Magnify and un-magnify, `window:magnifiedblocksize`, `window:magnifiedblockopacity` | `layout/lib/layoutModel.ts` | done | |
| Blur behind a magnified block, `window:magnifiedblockblurprimarypx` and `…secondarypx` | `app/block/blockframe.tsx` | different | GPUI cannot blur what is behind an element: the other panes are dimmed, and not when the secondary blur is 0 |
| Ephemeral blocks: over the others, closed by a click beside them, "Add to Layout" | `layout/lib/layoutModel.ts` | done | |
| Magnified and focused node are kept (`magnifiednodeid`, `focusednodeid`) | `layout/lib/layoutModel.ts` | done | |
| The last block of a tab closes the tab | `app/store/keymodel.ts` | done | asks first for `tab:confirmclose` or unsaved changes |
| With the AI panel open and in use, the last block becomes the launcher | `app/store/keymodel.ts` | done | |
| A tab that is stored without any block | `app/workspace/workspace.tsx` | different | it opens with a terminal, not empty |

## Changes that programs make

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| `insert`, `insertatindex`, `delete`, `clear`, `replace`, `splithorizontal`, `splitvertical` | `layout/lib/layoutModel.ts` | done | at once and in order; one batch is one change, so nothing flickers |
| `settree` (saved layouts), with focus and magnified block | `layout/lib/layoutModel.ts` | done | |
| `cleanuporphaned` | `layout/lib/layoutModel.ts` | done | |
| Actions that wait from before the start | `layout/lib/layoutModel.ts` | done | |
| `wsh createblock`, `deleteblock`, `setmeta`, magnified and ephemeral ones | `pkg/wcore/layout.go` | done | |
| A block whose `view` changes is shown as the new one | `app/block/block.tsx` | done | |
| `SetBlockFocus`, `GetFocusedBlockData` | `app/store/tabrpcclient.ts` | done | `tabclient.rs` |
| `CaptureBlockScreenshot` on macOS | `app/store/tabrpcclient.ts` | done | needs macOS 14.4; not verified, because the UI check's window is never on screen |
| `CaptureBlockScreenshot` on Linux and Windows | `app/store/tabrpcclient.ts` | missing | GPUI cannot read back what it drew, and there is no way for one window that all desktops share; the caller gets an error |

## Block frame

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Icon, name and text in the header | `app/block/blockframe-header.tsx` | done | |
| `frame:title`, `frame:icon`, `frame:text`, `icon:color` | `app/block/blockframe-header.tsx` | done | |
| Any Font Awesome icon by name | `util/util.ts` | different | the icons are GPUI Kit's; an unknown name is a square |
| Badge in the header of a terminal, colour and pulse included | `app/block/blockframe-header.tsx` | done | |
| `+spin` of an icon | `util/util.ts` | different | turns in eight steps a second, as Wave's stepped spinner, and stands still for reduced motion |
| `+beat`, `+fade` of an icon | `util/util.ts` | different | stands still: an endless animation would draw the window at every frame |
| Buttons and text a view adds | `app/block/blockframe-header.tsx` | done | |
| Split buttons, `term:showsplitbuttons` | `app/block/blockframe-header.tsx` | done | |
| Magnify button, "Add to Layout" when ephemeral, close | `app/block/blockframe-header.tsx` | different | a block that is alone has no magnify button; in Wave it is there but disabled |
| Menu by the gear and by a right click: magnify, Copy BlockId, the view's own part, close | `app/block/blockframe-header.tsx` | done | |
| Views without a header or without a name | `app/block/blockframe.tsx` | done | |
| A block without a view, or with an unknown one | `app/block/block.tsx` | different | says "There is no view called …"; Wave says "No View" or "No View Component" |
| No border around the only block of a tab | `app/block/blockframe.tsx` | done | beside the open AI panel it has one |
| `frame:bordercolor`, `frame:activebordercolor`, `bg:bordercolor`, `bg:activebordercolor` | `app/block/blockframe.tsx` | done | |
| Background of a block of its own | `app/block/blockframe.tsx` | done | from the view's chrome |
| Mark over a block the AI works on | `app/block/blockframe.tsx` | done | |
| "Uploading …" over a block | `app/block/uploadoverlay.tsx` | different | only terminals have it, as in Wave; it keeps the mouse from the pane, Wave's lets it through |
| An error in one block leaves the others alone | `app/element/errorboundary.tsx` | different | a view that cannot open shows why, in its pane; a panic while drawing ends the app, where Wave's boundary catches it |
| Closing a block with unsaved changes | `app/view/preview/preview-model.tsx` | different | asks first, where Wave loses them |

## Backgrounds

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| `tab:background` with a preset of `backgrounds.json`, `bg:*` of the tab | `app/app-bg.tsx` | done | |
| Colours, linear, radial and conic gradients, repeating ones, several layers | `app/app-bg.tsx` | done | drawn once into an image for each size |
| Pictures from files and from `http(s)` addresses, `bg:opacity`, `bg:blendmode` | `util/waveutil.ts` | done | an address is kept in the cache directory and loaded again after a day |

## Focus

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| By click, direction and number | `app/store/keymodel.ts` | done | |
| `app:focusfollowscursor` (`on`, `term`) | `app/block/block.tsx` | different | not over a web page: it is a native view, which keeps the pointer's movements to itself |
| Numbers while Ctrl-Shift is held, `app:showoverlayblocknums`, `app:disablectrlshiftdisplay` | `app/block/blockframe.tsx` | different | not while a web page has the keyboard, which keeps modifiers to itself |
| `app:disablectrlshiftarrows` | `app/store/keymodel.ts` | done | |
| From the leftmost block to the AI panel and back | `app/store/keymodel.ts` | done | |
| The active frame is dimmed while the AI panel has the keyboard | `app/store/focusManager.ts` | done | |

## Key bindings

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| `keybindings.json` over the defaults, changed while the app runs | `app/store/keymodel.ts` | done | |
| `Cmd`, `Alt`, `Shift`, `Ctrl`, `Option`, `Meta`, and what they are on Linux and Windows | `util/keyutil.ts` | done | |
| Chords (Ctrl-Shift-S, then an arrow), given up after a while | `app/store/keymodel.ts` | done | |
| `c{Digit1}`: the key by its place on the keyboard | `util/keyutil.ts` | different | exact on macOS; elsewhere GPUI gives only the character, so digits are found by the layouts that shift them |
| All commands for blocks, search, connection and escape | `app/store/keymodel.ts` | done | they work from the AI panel too |
| All commands for tabs and the AI panel | `app/store/keymodel.ts` | done | |
| `block:rename` (F2) | `app/store/keymodel.ts` | done | renames the tab, as in Wave |
| `app:defaultnewblock`, a new terminal in the directory and connection of the active one | `app/store/keymodel.ts` | done | |
| `block:replace-launcher` | `app/store/keymodel.ts` | done | |
| `term:multi-input` types into all terminals of the tab | `app/store/keymodel.ts` | different | a keyboard icon in the header instead of the yellow "Multi Input ON" |

## Launcher

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Logo, tiles, filter by typing, arrows, Enter, Escape clears | `app/view/launcher/launcher.tsx` | done | |
| Tiles as large as they fit | `app/view/launcher/launcher.tsx` | different | in a low pane the logo goes before the labels; in Wave the last line is cut off |
| The chosen widget takes the launcher's place | `app/view/launcher/launcher.tsx` | done | |

## Widgets bar

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Widgets of `widgets.json` with icon, colour, label, description, order, `display:hidden`, workspaces | `app/workspace/widgets.tsx` | done | |
| `magnified` widgets | `app/workspace/widgets.tsx` | done | |
| Labels go, then a second column comes, when there is no room | `app/workspace/widgets.tsx` | done | |
| Menu "Edit widgets.json" | `app/workspace/widgets.tsx` | done | |
| Settings popup: Settings, Tips, Secrets, Release Notes, Help | `app/workspace/widgets.tsx` | done | |
| Mark for errors in the configuration | `app/workspace/widgets.tsx` | done | |
| Apps popup with the local WaveApps, `feature:waveappbuilder` | `app/workspace/widgets.tsx` | done | |
| "DEV" mark of a development build | `app/workspace/widgets.tsx` | missing | says nothing to somebody who uses the app |

## Suggestions

| Feature | Wave's file | State | Note |
| --- | --- | --- | --- |
| Popup with matches marked, icons, arrows, Tab, Enter, Escape | `app/suggestion/suggestion.tsx` | done | `suggestions.rs` for the folder of a terminal; files and web pages have their own, see their tables |
| Icons of web pages | `app/suggestion/suggestion.tsx` | done | |
