"""The text editor: its commands, its search, and what it knows about languages.

The menu of the right mouse button is one of the system and is not opened: it
would appear on the desktop."""

from __future__ import annotations

import sys
from pathlib import Path

from files import go_to, show_file, visible, wait_to_see
from kit import MAIN_KEY, App, Kit, wait_for

SETTINGS: dict = {"editor:minimapenabled": False}
MAC = sys.platform == "darwin"
MAIN = "cmd" if MAC else "ctrl"
COPY_DOWN = "ctrl-shift-alt-down" if sys.platform == "linux" else "shift-alt-down"
REPLACE = "cmd-alt-f" if MAC else "ctrl-h"
FORMAT = "shift-alt-f"

LINES = "one\ntwo\nthree\nfour\n"
SCRIPT = """const total = 1;
function add(first, second) {
  const sum = first + second;
  return sum;
}
{
  const sum = 'another';
}
add(total, 2);
"""
SCSS = """// A comment
$size: 1px;
@mixin wide($by: 2) { width: $size * $by; }
.card { &:hover { @include wide(3); color: red; } }
"""
LESS = """// A comment
@size: 1px;
.wide(@by) when (@by > 1) { width: (@size * @by); }
.card { .wide(2); &:hover { color: red } }
"""
SETTINGS_WITH_COMMENTS = """// For the compiler
{ "compilerOptions": { "strict": true, }, /* more */ }
"""


BROKEN = "a {\n  colour: red;\n  color red\n}\n"
PAGE = "<div>\n  <p></p>\n</div>\n"


def make_files(directory: Path) -> None:
    directory.mkdir()
    long = "\n".join(f"{line} " + "abcdefghi " * 400 for line in range(1, 40))
    texts = {
        "lines.py": LINES,
        "find.txt": "name: Ann\nname: Bob\nsurname: Cid\n",
        "script.js": SCRIPT,
        "sheet.scss": SCSS,
        "sheet.less": LESS,
        "tsconfig.json": SETTINGS_WITH_COMMENTS,
        "page.html": PAGE,
        "long.txt": long + "\n",
        "broken.css": BROKEN,
    }
    for name, text in texts.items():
        (directory / name).write_text(text)


def wait_to_go(app: App, selector: str) -> None:
    wait_for(f"{selector} to go", lambda: not visible(app, selector))


class Editor:
    def __init__(self, app: App, directory: Path) -> None:
        self.app, self.directory = app, directory

    def open(self, name: str) -> None:
        go_to(self.app, name)
        wait_to_see(self.app, "id:editor")
        self.name = name

    def keys(self, *keys: str) -> None:
        for key in keys:
            self.app.do(f"key {key}")

    def at(self, place: str) -> None:
        self.keys("ctrl-g")
        wait_to_see(self.app, "id:prompt")
        self.app.do(f"type {place}")
        self.keys("enter")
        wait_to_go(self.app, "id:prompt")

    def command(self, name: str) -> None:
        self.keys("f1")
        wait_to_see(self.app, "id:command-palette")
        self.app.do(f"type {name}")
        self.app.do("wait 150")
        self.keys("enter")
        self.app.do("wait 300")

    def saved(self, expected: str) -> None:
        file = self.directory / self.name
        self.keys(f"{MAIN_KEY}-s")
        try:
            wait_for("the file to be saved", lambda: file.read_text() == expected)
        except AssertionError:
            raise AssertionError(f"{self.name} should be {expected!r}, but is {file.read_text()!r}") from None


def lines(kit: Kit, app: App, editor: Editor) -> None:
    editor.open("lines.py")
    editor.at("2")
    editor.keys(f"{MAIN}-/")
    editor.saved("one\n# two\nthree\nfour\n")
    editor.keys(f"{MAIN}-/", "alt-down")
    editor.saved("one\nthree\ntwo\nfour\n")
    editor.keys("alt-up", COPY_DOWN)
    editor.saved("one\ntwo\ntwo\nthree\nfour\n")
    editor.command("Delete Line")
    editor.saved(LINES)
    editor.keys(f"{MAIN}-enter")
    app.do("type below")
    editor.keys(f"{MAIN}-shift-enter")
    app.do("type above")
    editor.at("1")
    kit.step("lines are commented, moved, copied, deleted and inserted")

    editor.command("Sort Lines Descending")
    editor.command("Transform to Uppercase")
    text = (editor.directory / "lines.py").read_text()
    assert text == LINES, "nothing was saved"
    editor.keys(f"{MAIN}-z")
    editor.saved("two\nthree\none\nfour\nbelow\nabove\n")
    editor.keys(f"{MAIN}-z")
    editor.saved("one\ntwo\nthree\nabove\nbelow\nfour\n")
    editor.keys("f1")
    wait_to_see(app, "id:command-palette")
    app.do("wait 200")
    app.shot("editor-palette")
    editor.keys("escape")
    wait_to_go(app, "id:command-palette")
    kit.step("the palette runs commands, and one undo takes one back")


def search(kit: Kit, app: App, editor: Editor) -> None:
    editor.open("find.txt")
    editor.keys(f"{MAIN_KEY}-f")
    wait_to_see(app, "id:find")
    app.do('click label:"Use Regular Expression"')
    app.do('click label:"Find"')
    app.do("type ^name: (\\w+)")
    wait_to_see(app, 'label:"Results: 1 of 2"')
    editor.keys("enter")
    wait_to_see(app, 'label:"Results: 2 of 2"')
    editor.keys(REPLACE)
    app.do('click label:"Replace"')
    app.do("type $1 is my name")
    app.do("wait 200")
    app.shot("editor-find")
    app.do('click label:"Replace All"')
    app.do("wait 300")
    editor.keys("escape")
    editor.saved("Ann is my name\nBob is my name\nsurname: Cid\n")
    wait_to_go(app, "id:find")
    kit.step("regular expressions are found and replaced with their groups")


def language(kit: Kit, app: App, editor: Editor) -> None:
    editor.open("script.js")
    editor.at("4:11")
    app.do("wait 500")
    app.shot("editor-occurrences")
    editor.command("Rename Symbol")
    wait_to_see(app, "id:prompt")
    app.do("wait 200")
    app.shot("editor-rename")
    app.do("type first")
    editor.keys("enter")
    wait_to_see(app, "id:prompt-problem")
    editor.keys(f"{MAIN}-a")
    app.do("type result")
    editor.keys("enter")
    wait_to_go(app, "id:prompt")
    renamed = SCRIPT.replace("const sum = first", "const result = first").replace("return sum", "return result")
    editor.saved(renamed)
    kit.step("a name is changed where it means the same, and nowhere else")

    editor.command("Go to References")
    wait_to_see(app, "id:places")
    app.do("wait 200")
    app.shot("editor-references")
    editor.keys("escape")
    wait_to_go(app, "id:places")
    editor.at("9")
    editor.command("Go to Symbol...")
    wait_to_see(app, "id:places")
    app.do("wait 200")
    app.shot("editor-symbols")
    app.do("type result")
    app.do("wait 200")
    editor.keys("enter")
    wait_to_go(app, "id:places")
    app.do("type outcome")
    editor.saved(renamed.replace("const result", "const outcome"))
    # The first letter replaced what was selected, which is a step of its own.
    editor.keys(f"{MAIN}-z", f"{MAIN}-z")
    kit.step("a symbol is found in the list of them")

    editor.at("9:2")
    editor.keys("f12")
    app.do("wait 300")
    app.do("type my_")
    editor.saved(renamed.replace("function add", "function my_add"))
    editor.keys(f"{MAIN}-z")
    editor.at("5")
    editor.keys(f"{MAIN}-enter")
    app.do("type ad")
    app.do("wait 600")
    app.shot("editor-suggestions")
    editor.keys("tab")
    app.do("type (  1,2 )")
    app.do("wait 300")
    editor.keys(FORMAT)
    app.do("wait 700")
    editor.saved(renamed.replace("}\n{", "}\nadd(1, 2);\n{"))
    kit.step("a definition is found, a suggestion taken with Tab, and the text formatted")

    editor.at("2:29")
    app.do("wait 500")
    app.shot("editor-brackets")
    editor.command("Go to Bracket")
    app.do("type // end")
    editor.saved(renamed.replace("return result;\n}", "return result;\n// end}").replace("}\n{", "}\nadd(1, 2);\n{"))
    kit.step("the other bracket is found")


def checks(kit: Kit, app: App, editor: Editor) -> None:
    # The next problem takes the caret to it; without one it stays at the start.
    for name, text in {"sheet.scss": SCSS, "sheet.less": LESS, "tsconfig.json": SETTINGS_WITH_COMMENTS}.items():
        editor.open(name)
        app.do("wait 700")
        editor.keys("f8")
        app.do("wait 200")
        app.shot(f"editor-{name.split('.')[-1]}")
        app.do("type /")
        editor.saved(f"/{text}")
    editor.open("broken.css")
    app.do("wait 700")
    editor.keys("f8")
    app.do("wait 300")
    app.shot("editor-problems")
    editor.keys("f8")
    app.do("type :")
    editor.saved(BROKEN.replace("color red", "color :red"))
    kit.step("SCSS, Less and JSON with comments are right, a broken style sheet is not")

    editor.open("page.html")
    editor.at("2:6")
    app.do("type <a hr")
    app.do("wait 600")
    app.shot("editor-html")
    editor.keys("tab")
    app.do("type '\"#\">'")
    editor.at("1:2")
    app.do("wait 500")
    app.shot("editor-tags")
    editor.saved(PAGE.replace("<p>", '<p><a href="#">'))
    kit.step("tags and attributes are suggested")


def long_lines(kit: Kit, app: App, editor: Editor) -> None:
    editor.open("long.txt")
    editor.keys("end")
    app.do("wait 400")
    app.shot("editor-long-lines")
    kit.step("a long line is scrolled to its end")


def scenario(kit: Kit) -> None:
    files = kit.home / "files"
    make_files(files)
    app = kit.start()
    app.do("wait 1500")
    app.quit()
    show_file(kit, {"view": "preview", "file": str(files)})
    app = kit.start()
    wait_to_see(app, "label:lines.py")
    editor = Editor(app, files)
    lines(kit, app, editor)
    search(kit, app, editor)
    language(kit, app, editor)
    checks(kit, app, editor)
    long_lines(kit, app, editor)
    app.quit()
