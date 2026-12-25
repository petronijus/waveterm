"""Work that is not saved: its tab keeps its panes, however few tabs may."""

from __future__ import annotations

from files import show_file, wait_to_see
from kit import MAIN_KEY, Kit, wait_for

SETTINGS: dict = {"window:maxtabcachesize": 1}


def scenario(kit: Kit) -> None:
    note = kit.home / "note.txt"
    note.write_text("old\n")
    app = kit.start()
    app.do("wait 1500")
    app.quit()
    show_file(kit, {"view": "preview", "file": str(note)})

    app = kit.start()
    wait_to_see(app, "id:editor")
    app.do("wait 800")
    app.do(f"key {MAIN_KEY}-e")
    app.do("wait 300")
    app.do("click id:editor")
    app.do("type new-")
    for _ in range(2):
        app.do(f"key {MAIN_KEY}-t")
        app.do("wait 1200")
    assert note.read_text() == "old\n", "nothing was saved yet"
    app.do(f"key {MAIN_KEY}-1")
    wait_to_see(app, "id:editor")
    app.do("wait 500")
    app.do(f"key {MAIN_KEY}-s")
    wait_for("the text typed before to be saved", lambda: "new-" in note.read_text())
    app.quit()
    kit.step("a tab with unsaved text keeps it while others are shown")
