"""Files: a directory and finding in it, the editor, and the previews.

Making, renaming and deleting files start in menus of the system, which are not
opened: they would appear on the desktop."""

from __future__ import annotations

import json
import sqlite3
import struct
import zlib
from pathlib import Path

from kit import MAIN_KEY, App, Kit, wait_for

SETTINGS: dict = {"editor:minimapenabled": True, "editor:stickyscrollenabled": True}

NOTES = """# A page of notes

Some *text* with `code`, a [link](more.md) and a [way down](#the-end). It costs $5 or $6.

![A picture](red%20square.png)

## A list

- one
- two
    - [x] done
    - [ ] to do

| Name | Size |
| ---- | ---: |
| one  |    1 |
| two  |    2 |

> A quote with **bold** words.

```sh
echo hello
```

<details>
<summary>What is hidden</summary>

A <b>secret</b> with a list:

- three

</details>

## A diagram

```mermaid
graph LR
  A[Start] --> B{Is it?}
  B -->|yes| C[End]
```

$$
\\int_0^1 x^2 \\, dx = \\frac{1}{3}
$$

@@@start file "carried.txt" {}
some content
@@@end file "carried.txt"

"""


def png(width: int, height: int, color: tuple[int, int, int]) -> bytes:
    def part(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    rows = (b"\0" + bytes(color) * width) * height
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + part(b"IHDR", head) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b"")


def make_files(directory: Path) -> None:
    (directory / "folder").mkdir(parents=True)
    (directory / "folder" / "inside.txt").write_text("inside\n")
    (directory / ".hidden").write_text("hidden\n")
    end = "\n".join(f"Paragraph {number}.\n" for number in range(60))
    (directory / "notes.md").write_text(f"{NOTES}{end}\n## The end\n\n{end}")
    (directory / "more.md").write_text("# More\n\nThe other page.\n")
    (directory / "red square.png").write_bytes(png(120, 60, (200, 40, 40)))
    (directory / "table.csv").write_text('name,number\nfirst,1\n"second, quoted",2\n')
    (directory / "broken.json").write_text('{\n    "a": 1,\n    "b": }\n')
    (directory / "binary.bin").write_bytes(bytes(range(256)) * 20)
    lines = [f'        println!("line {number}");' for number in range(200)]
    (directory / "code.rs").write_text("mod outer {\n    fn inner() {\n" + "\n".join(lines) + "\n    }\n}\n")
    (directory / "drawing.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">'
        '<circle cx="100" cy="50" r="40" fill="teal"/></svg>'
    )
    many = directory / "many"
    many.mkdir()
    for number in range(3000):
        (many / f"file {number}.txt").touch()


def show_file(kit: Kit, meta: dict) -> None:
    """Makes the terminal of the ended app a pane of another kind."""
    stores = list(kit.home.rglob("waveterm.db"))
    assert len(stores) == 1, f"one store was expected, not {stores}"
    store = sqlite3.connect(stores[0])
    with store:
        store.execute("UPDATE db_block SET data = json_set(data, '$.meta', json(?))", [json.dumps(meta)])
    store.close()


def visible(app: App, selector: str) -> bool:
    return bool(app.do(f"find {selector}")["elements"])


def wait_to_see(app: App, selector: str) -> None:
    wait_for(f"{selector} to be there", lambda: visible(app, selector))


def go_to(app: App, name: str) -> None:
    """Another file, by the path input."""
    app.do(f"key {MAIN_KEY}-o")
    wait_to_see(app, "id:open-file")
    app.do(f"type {name}")
    app.do("wait 300")
    app.do("key enter")
    app.do("wait 700")


def directory(kit: Kit, app: App) -> None:
    step = kit.step
    wait_to_see(app, "label:notes.md")
    app.do("wait 300")
    app.shot("files-directory")
    step("a directory is listed")

    app.do("type bin")
    app.do("wait 300")
    assert not visible(app, "label:notes.md"), "the search should hide what does not fit"
    app.shot("files-search")
    app.do("key escape")
    wait_to_see(app, "label:notes.md")
    step("typing searches, Escape ends it")

    app.do('click label:"Hide Hidden Files"')
    wait_for("the hidden file to go", lambda: not visible(app, "label:.hidden"))
    app.do('click label:"Show Hidden Files"')
    wait_to_see(app, "label:.hidden")
    step("hidden files are hidden when asked for")

    go_to(app, "many")
    wait_to_see(app, 'label:"file 0.txt"')
    app.do("key end")
    wait_to_see(app, 'label:"file 2999.txt"')
    app.do(f"key {MAIN_KEY}-up")
    wait_to_see(app, "label:notes.md")
    step("a directory of 3000 files is moved through, and left upwards")


def previews(kit: Kit, app: App) -> None:
    step = kit.step
    app.do("click label:notes.md count=2")
    wait_to_see(app, "id:markdown")
    app.do("wait 1500")
    app.shot("files-markdown")
    app.do("scroll id:markdown 0 -300")
    app.do("wait 500")
    app.do('click label:"What is hidden"')
    app.do("wait 700")
    app.shot("files-markdown-2")
    app.do('click label:"Table of Contents"')
    wait_to_see(app, "id:contents")
    app.do('click role:link label:"The end"')
    app.do("wait 500")
    app.shot("files-contents")
    step("markdown is shown with its pictures, diagram, formula and contents")

    for name, seen in [("table.csv", "id:table"), ("red square.png", "id:image"), ("drawing.svg", "id:image")]:
        go_to(app, name)
        wait_to_see(app, seen)
        app.do("wait 500")
        app.shot(f"files-{name.split('.')[-1]}")
    go_to(app, "binary.bin")
    app.shot("files-binary")
    go_to(app, "broken.json")
    wait_to_see(app, "id:editor")
    app.do("wait 800")
    app.shot("files-json")
    step("tables, pictures, binary files and broken JSON are shown")


def editor(kit: Kit, app: App, files: Path) -> None:
    step = kit.step
    go_to(app, "code.rs")
    wait_to_see(app, "id:editor")
    app.do("wait 800")
    app.do("scroll id:editor 0 -600")
    app.do("wait 500")
    app.shot("files-code")
    go_to(app, "folder/inside.txt")
    wait_to_see(app, "id:editor")
    app.do("wait 300")
    app.do("type more-")
    app.do("wait 200")
    app.shot("files-unsaved")
    assert (files / "folder" / "inside.txt").read_text() == "inside\n", "nothing was saved yet"
    app.do(f"key {MAIN_KEY}-s")
    wait_for("the file to be saved", lambda: (files / "folder" / "inside.txt").read_text() == "more-inside\n")
    app.do("type and-")
    app.do(f"key {MAIN_KEY}-r")
    app.do("wait 200")
    app.do("type x")
    app.do(f"key {MAIN_KEY}-s")
    text = (files / "folder" / "inside.txt").read_text
    wait_for("the file to be saved again", lambda: text() != "more-inside\n")
    assert "and" not in text(), f"what was typed should be reverted, but there is {text()!r}"
    step("the editor saves, and takes back what was not saved")


def scenario(kit: Kit) -> None:
    files = kit.home / "files"
    make_files(files)
    app = kit.start()
    app.do("wait 1500")
    app.quit()
    show_file(kit, {"view": "preview", "file": str(files)})
    app = kit.start()
    directory(kit, app)
    previews(kit, app)
    editor(kit, app, files)
    app.quit()

    show_file(kit, {"view": "aifilediff", "file": str(files / "code.rs")})
    app = kit.start()
    app.do("wait 1000")
    app.shot("files-diff-missing")
    app.quit()
    kit.step("a diff without its data says what is missing")
