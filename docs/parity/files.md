# Parity: files

File panes, the editor, markdown and the AI's file diff, compared with the Electron app. Paths are below
`frontend/app/` in Wave and `crates/wave-app/src/` here; `preview/` is `views/preview/`.

## The pane

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Views by file: directory, markdown, code, CSV, picture, streamed media | `view/preview/preview.tsx`, `preview-model.tsx` | done | `preview/kind.rs`; files over 10 MB, and tables over 1 MB, are refused with Wave's texts |
| Pane icon by kind of file, own icon from metadata | `preview-model.tsx` | done | |
| Path in the header, click opens the path input | `preview-model.tsx` | done | `~` for the home directory |
| Path input with suggestions (Cmd-O) | `suggestion/suggestion.tsx` | done | `preview/open.rs`; from within a file, names are looked for beside it, where Wave finds nothing |
| Go to parent (Cmd-Up, header button) | `preview-model.tsx`, `preview-edit.tsx` | different | in the editor on macOS Cmd-Up moves the cursor to the start of the text; in Wave it goes to the parent there too. The button does the same as in Wave |
| Back and forward (Cmd-Left, Cmd-Right) | `util/historyutil.ts` | different | in the editor these keys move the cursor, as everywhere on macOS |
| Edit and Preview buttons, Cmd-E | `preview-model.tsx` | done | |
| Save, Revert (Cmd-S, Cmd-R), Save turns green | `preview-model.tsx` | done | |
| Marker for unsaved text, closing asks | `preview-model.tsx` | done | through `has_unsaved` |
| Leaving a file with unsaved text | `preview-model.tsx` | different | Wave throws the text away; here it asks first |
| Check for changes on disk before saving | – | missing | Wave has none: it writes over the file. Same here |
| Text that is not UTF-8 | `preview-model.tsx` | different | opened read only; Wave would destroy it on save |
| Read-only badge | `preview-model.tsx` | done | |
| Refresh | `preview-model.tsx` | done | |
| Errors with close and choices over the pane | `preview-error-overlay.tsx` | done | `preview/problem.rs` |
| Connection button, files over a connection, reload when it connects | `preview-model.tsx` | done | every request is a `wsh://` address |
| Context menu: copy path and name, open, font size, save, revert, word wrap | `preview-model.tsx`, `util/previewutil.ts` | done | |
| Open Preview in New Block, Open Terminal Here, Open Git Here, native open, reveal | `util/previewutil.ts` | done | `files.rs` |
| Download File | `util/previewutil.ts` | different | asks where to; Electron puts it into Downloads. Only for files; Wave has the entry for remote folders too |
| A connection that drops while a file is open | `view/preview/preview.tsx` | different | the file stays in sight; Wave empties the pane until the connection is back |
| Default settings: sort order, hidden files | `preview-directory-utils.tsx` | done | |
| Bookmarks menu, with a place in the text | `bookmarks-menu.ts` | done | `preview/bookmarks.rs` |
| Bookmarks menu on a long press of the pane's icon | `preview-model.tsx` | different | the button in the header has the same menu |
| Editor of the bookmarks | `bookmarks-edit-modal.tsx` | done | |
| Folder as a project (star) | `util/projectutil.ts` | done | |

## Directories

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Columns, their sorting and widths | `view/preview/preview-directory.tsx` | done | |
| Formats of size and time, icon and colour by mimetype | `preview-directory-utils.tsx` | done | brand marks (Rust, Go, …) are plain file icons: the icon set has no brands |
| Hidden files on and off | `preview-directory.tsx` | done | |
| Arrows, Page Up/Down, Home, End, Enter, double click | `preview-directory.tsx` | done | Home and End are new |
| Search by typing, Escape ends it | `preview-directory.tsx` | done | |
| `preview:openfileinnewblock` | `preview-directory.tsx` | done | |
| Quick Look with the space bar | `preview-directory.tsx` | done | macOS only, as in Wave |
| New file, new folder, rename | `entry-manager.tsx` | done | when it fails the pane says why; Wave says nothing for a new file or folder |
| Delete | `preview-directory.tsx` | different | always asks first; Wave asks only for directories that are not empty |
| Copy names, also quoted for a shell, add to bookmarks | `preview-directory.tsx` | done | |
| Copy by dragging between panes, with a question about overwriting | `preview-directory.tsx` | done | it copies and never moves, like Wave |
| Drop from the desktop (upload) | `preview-directory.tsx` | done | |
| Long lists | `preview-directory.tsx` | done | only visible rows are built |
| Marking files git ignores | – | missing | Wave has no such mark |

## Previews

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Markdown (GFM) with Wave's sizes and `markdown:*` settings | `element/markdown.tsx` | done | `markdown.rs` |
| Pictures beside the file, from the net, `data:`, `<picture>` | `element/markdown-util.ts` | done | of a `srcset` the first address is taken |
| Links: to headings, to other files, to pages | `element/markdown.tsx` | different | a link to another file opens it in the pane; Wave hands every link that is not a heading to the browser |
| Contents panel | `element/markdown.tsx` | done | |
| Place kept on refresh, current heading for bookmarks | `element/markdown.tsx`, `markdown-anchor.ts` | done | |
| Copy and run buttons on code | `element/markdown.tsx` | different | the copy button is always there instead of while the pointer is over the code. Nothing in Wave offers the run button |
| Mermaid | `element/markdown.tsx` | different | drawn by a Rust renderer; layouts differ in detail |
| Carried files (`@@@start`) | `element/markdown-contentblock-plugin.ts` | done | |
| Raw HTML | `element/markdown.tsx` | different | the usual text, table and picture tags; no styles, no inline SVG |
| `<video>` in markdown | `element/markdown.tsx` | different | a button that opens the film: a native view cannot scroll within text |
| Chat markdown: half-written text, `$$` formulas, details | `element/streamdown.tsx` | done | option `is_chat`; formulas are drawn natively, also in files |
| CSV as a table that sorts | `view/preview/csvview.tsx` | done | |
| Pictures with zoom and pan | `view/preview/preview-streaming.tsx` | done | SVG stays sharp; kinds the app cannot decode go to a web view |
| PDF, audio, video | `preview-streaming.tsx` | done | a web view that gets the one file from a local server with a secret address; it never sees Wave's key |

## Editor

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Highlighting, folding, undo, indentation as in the file | `view/codeeditor/codeeditor.tsx` | done | GPUI Kit's editor with tree-sitter |
| Search and replace | `view/codeeditor/codeeditor.tsx` | done | the app's own (`preview/find.rs`): regular expressions with look-around, groups in the replacement (`$1`, `$&`, `\u$1`), case, whole words, in the selection, Preserve Case. Cmd-F, replace with Cmd-Alt-F (Ctrl-H elsewhere), F3; Cmd-G is Wave's key for connections |
| Languages | `view/codeeditor/codeeditor.tsx` | different | about 35 grammars, SCSS and Less with their own; Monaco has more. INI files, Dockerfiles, PowerShell, Perl and R are plain text here |
| `editor:minimapenabled`, `stickyscrollenabled`, `wordwrap`, `fontsize`, also per block | `codeeditor.tsx` | done | sticky lines go by indentation, Monaco's also by symbols |
| Checks of JSON, YAML, JavaScript, TypeScript, CSS, SCSS and Less | `monaco/monaco-env.ts` | done | syntax, as Wave turns off the checks of types; style sheets also for unknown properties and rules, wrong colours and empty rules, JSON for repeated keys. Comments are right in `.jsonc`, `.json5`, `tsconfig.json`, `.vscode/*.json` and the like. F8 goes to the next problem |
| Suggestions while typing | `monaco/monaco-env.ts` | different | JSON by its schema or its other entries, CSS, SCSS and Less with properties, values and the file's own names, HTML with tags, attributes and values, JavaScript and TypeScript with the names that can be seen at the caret, elsewhere the words of the text. Without a type checker nothing is known about values that the file does not write out; there is no finished one as a Rust library, the original needs a JavaScript engine, and its port to Go would be a second program beside the app. No snippets: a suggestion of GPUI Kit cannot say where the caret goes |
| Help under the pointer, go to definition | `monaco/monaco-env.ts` | different | names of JavaScript and TypeScript by their scopes, variables, mixins, classes and custom properties of style sheets, classes and ids of HTML, all within the file; properties of CSS and tags with their description. Types are not known, see above |
| Rename, other places of a name | `monaco/monaco-env.ts` | different | by the same scopes; a new name that would change the meaning is refused, properties of values stay, as only types tell whose they are. F2 is Wave's key for the name of a block, so that Rename Symbol is in the menu and the palette |
| Format document and selection | `monaco/monaco-env.ts` | different | JSON with its comments, JavaScript and TypeScript (dprint), CSS, SCSS and Less (malva), HTML (markup_fmt), YAML (pretty_yaml). Quotes, semicolons and last commas stay as the file has them; Monaco only moves spaces, these also break long lines at 120 characters |
| Parameter hints, code actions | `monaco/monaco-env.ts` | missing | nearly all of them come from the types, see above |
| References in a list, go to a symbol of the file (outline) | `monaco/monaco-env.ts` | done | Shift-F12 and Cmd-Shift-O (Ctrl-Shift-O), a list that shows each place while it is chosen; Monaco has the references in a small editor inside of the text. The symbols also of YAML, Rust, Python and others whose grammar names them |
| Limit for all of this | `monaco/monaco-env.ts` | different | none of it above 1 MiB, so that typing stays quick; Monaco has other limits for each service |
| Commands for lines: comment, move, copy, delete, insert, join, sort, indent; case, spaces at line ends | `view/codeeditor/codeeditor.tsx` | done | `preview/commands.rs`, under Monaco's keys for each system. Wave's keys win: Delete Line and Select All Occurrences (Ctrl-Shift-K and L) on Windows and Linux are in the palette, unless `keybindings.json` gives the keys back |
| Go to a line, to a bracket, brackets and tags in pairs, larger and smaller selection | `view/codeeditor/codeeditor.tsx` | done | |
| Next same word, all of them | `view/codeeditor/codeeditor.tsx` | different | Ctrl-D and the palette; on macOS Cmd-D splits the block, as in Wave |
| Cmd-Up, Cmd-Left and Cmd-Right in the text | `view/preview/preview-model.tsx` | different | they move the caret, as everywhere on macOS; in Wave they leave the file. The same is true for Alt-Up on Windows and Linux, which moves the line |
| Wave's configuration against its schemas | `monaco/schemaendpoints.ts` | done | warnings, suggestions and help, shared with the settings |
| Multiple cursors | `monaco/monaco-react.tsx` | done | Alt-click, Cmd-Alt-Up and Down (Ctrl-Alt on Windows, Alt-Shift on Linux), columns with Alt-Shift-drag, at line ends with Alt-Shift-I |
| Monaco's command palette (F1) | `monaco/monaco-react.tsx` | done | with the editor's commands and the keys that reach them |
| Context menu in the text | `monaco/monaco-react.tsx` | done | Go to Definition, References and Symbol, Rename Symbol, Change All Occurrences, Format Document or Selection, Cut, Copy, Paste, Command Palette |

## The AI's file diff

| Feature | Wave's file | State here | Note |
| --- | --- | --- | --- |
| Data, title, file name, messages | `view/aifilediff/aifilediff.tsx` | done | `views/aidiff.rs` |
| Side by side, `editor:inlinediff`, inline when narrow | `view/codeeditor/diffviewer.tsx` | done | |
| `editor:fontsize`, `editor:minimapenabled` | `diffviewer.tsx` | done | |

Dead code in Wave, left out: `treeview/` (only its test and the preview server use it), `element/ansiline.tsx`, `element/emojipalette.tsx`.
`element/emojibutton.tsx` belongs to the onboarding, `element/search.tsx` to the terminal and the web view. `util/fontutil.ts` only loads web fonts.
