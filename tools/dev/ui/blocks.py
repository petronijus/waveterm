"""Blocks in a tab: the launcher, magnifying, moving and sizing panes, keys from
the configuration, what `wsh` does to a layout, and how panes look."""

from __future__ import annotations

import contextlib
import json
import os
import sqlite3
import uuid

from kit import MAIN_KEY, Kit, wait_for

# `wsh` needs a shell that Wave knows how to set up.
SETTINGS: dict = {
    "window:magnifiedblockopacity": 0.8,
    **({} if os.name == "nt" else {"term:localshellpath": "/bin/bash"}),
}
BACKGROUNDS = {
    "bg@test": {
        "display:name": "Test",
        "bg": "radial-gradient(circle at 80% 10%, #ff9b01, transparent 60%), linear-gradient(120deg, #713ffe, #018dfe)",
        "bg:opacity": 0.4,
        "bg:bordercolor": "#ffffff30",
    }
}
WIDGETS = {
    "defwidget@git": None,
    "widget@last": {
        "display:order": 9,
        "icon": "star",
        "color": "#58c142",
        "label": "a long name",
        "blockdef": {"meta": {"view": "term", "controller": "shell"}},
    },
}


class Panes:
    """The panes that are drawn, by the first word of their title."""

    def __init__(self, kit: Kit) -> None:
        self.kit = kit

    def find(self, selector: str) -> list[dict]:
        return [found for found in self.kit.app.do(f"find {selector}")["elements"] if found["visible"]]

    def all(self) -> list[dict]:
        return [pane["bounds"] for pane in self.find("role:group") if "pane" in str(pane)]

    def wait(self, count: int) -> list[dict]:
        wait_for(f"{count} panes", lambda: len(self.all()) == count)
        self.kit.app.do("wait 250")
        return self.all()

    def press(self, selector: str) -> None:
        wait_for(selector, lambda: self.find(selector))
        self.kit.app.do(f"click {selector}")
        self.kit.app.do("wait 300")

    def shell(self, line: str, proof: str) -> None:
        """Runs a line in the shell that has the keyboard, and waits for it."""
        self.kit.app.run_in_shell(f"{line}; echo $? > ~/{proof}")
        wait_for(f"`{line}` to end", lambda: self.kit.written(proof) != "")
        assert self.kit.written(proof) == "0", f"`{line}` ended with {self.kit.written(proof)}"


def launcher(kit: Kit, panes: Panes) -> None:
    app = kit.app
    app.do("wait 1500")
    app.do("key ctrl-shift-x")
    wait_for("the launcher", lambda: panes.find('role:button label:"files" within=launcher'))
    app.do("key right")
    app.do("wait 200")
    app.shot("launcher")
    app.do("type TERM")
    wait_for("the others to go", lambda: not panes.find('role:button label:"files" within=launcher'))
    app.do("key escape")
    wait_for("the others to come back", lambda: panes.find('role:button label:"files" within=launcher'))
    app.do("type term")
    app.do("key enter")
    app.do("wait 1200")
    panes.shell("true", "launched")
    assert len(panes.all()) == 1, "the launcher should have become the terminal"
    kit.step("the launcher finds a widget by its name, and becomes it")


def magnify(kit: Kit, panes: Panes) -> None:
    app = kit.app
    app.do(f"key {MAIN_KEY}-d")
    small = panes.wait(2)[1]
    panes.press('role:button label:"Magnify" nth=1')
    large = max(panes.all(), key=lambda pane: pane["width"])
    assert large["width"] > 1.5 * small["width"], f"{small} did not grow: {large}"
    app.shot("magnified")
    panes.press('role:button label:"Minimize"')
    app.do(f"key {MAIN_KEY}-m")
    wait_for("the key to magnify", lambda: panes.find('role:button label:"Minimize"'))
    app.do(f"key {MAIN_KEY}-m")
    app.do("wait 300")
    assert panes.all()[1]["width"] == small["width"], "it should be as before"
    kit.step("a pane is magnified and back, by its button and by the key")

    panes.press('role:button label:"settings"')
    app.shot("settings-popup")
    panes.press('role:menuitem label:"Secrets"')
    panes.wait(3)
    app.shot("ephemeral")
    panes.press('role:button label:"Add to Layout"')
    columns = panes.wait(3)
    assert len({pane["x"] for pane in columns}) == 3, f"three panes beside each other: {columns}"
    app.do(f"key {MAIN_KEY}-w")
    panes.wait(2)
    panes.press('role:button label:"settings"')
    panes.press('role:menuitem label:"Secrets"')
    panes.wait(3)
    app.do("click 15 400")
    panes.wait(2)
    kit.step("settings open above the others, move into the layout, or go with a click beside them")


def move(kit: Kit, panes: Panes) -> None:
    app = kit.app
    left, right = panes.wait(2)
    start = (left["x"] + 200, left["y"] + 15)
    onto = (right["x"] + right["width"] / 2, right["y"] + right["height"] * 0.8)
    app.do(f"down {start[0]} {start[1]}")
    app.do(f"move {start[0] + 20} {start[1] + 20}")
    app.do(f"move {onto[0]} {onto[1]}")
    app.do("wait 200")
    app.shot("dragging")
    app.do(f"up {onto[0]} {onto[1]}")
    app.do("wait 400")
    one, other = panes.all()
    assert one["x"] == other["x"] and one["width"] > 1.8 * left["width"], f"one above the other: {one}, {other}"
    kit.step("a pane that is dragged by its header goes below another")

    upper = min((one, other), key=lambda pane: pane["y"])
    edge = upper["y"] + upper["height"]
    app.do(f"drag 400 {edge + 1} to 400 {edge + 121} steps=6")
    app.do("wait 300")
    upper = min(panes.all(), key=lambda pane: pane["y"])
    grown = upper["y"] + upper["height"] - edge
    assert 110 < grown < 130, f"the divider moved by {grown}"
    kit.step("the line between two panes moves with the mouse")

    app.do("key ctrl-shift-s")
    app.do("key left")
    three = panes.wait(3)
    assert len({pane["x"] for pane in three}) == 2, f"the new one is beside: {three}"
    app.do("wait 800")
    panes.shell("true", "chord")
    app.do("key ctrl-shift-1")
    panes.shell("wsh getmeta view", "first")
    kit.step("a chord splits, and numbers move the keyboard")


def configure(kit: Kit, panes: Panes) -> None:
    app = kit.app
    own = [{"command": "block:split-right", "keys": ["Ctrl:Alt:p"]}]
    (kit.config / "keybindings.json").write_text(json.dumps(own))
    app.do("wait 1200")
    app.do("key ctrl-alt-p")
    panes.wait(4)
    app.do(f"key {MAIN_KEY}-w")
    panes.wait(3)
    kit.step("a key from keybindings.json works at once")


def programs(kit: Kit, panes: Panes) -> None:
    app = kit.app
    app.do("wait 500")
    panes.shell("wsh createblock term controller=shell > ~/made", "created")
    panes.wait(4)
    made = kit.written("made").split()[-1].removeprefix("block:")
    # The new one has the keyboard.
    app.do("wait 1200")
    panes.shell(f"[ $WAVETERM_BLOCKID = {made} ]", "focused")
    panes.shell(
        "wsh setmeta frame:title='Build log' frame:icon=star icon:color=#58c142 frame:text='since noon'", "named"
    )
    panes.shell("wsh badge bell --color '#ff9b01'", "badge")
    wait_for("the new title", lambda: panes.find('role:banner label:"Build log"'))
    panes.shell("wsh setmeta frame:activebordercolor=#58c142", "border")
    panes.shell("wsh setmeta -b tab tab:background=bg@test", "background")
    app.do("wait 300")
    app.shot("blocks")
    app.run_in_shell("wsh deleteblock")
    panes.wait(3)
    kit.step("`wsh` opens, names, marks and closes a block, all seen at once")


def turn(kit: Kit, panes: Panes) -> None:
    """The view of a block that is shown already."""
    app = kit.app
    app.do("wait 300")
    panes.shell("sleep 0.2; wsh setmeta view=launcher", "turned")
    wait_for("the block to be a launcher", lambda: panes.find('role:button label:"files" within=launcher'))
    app.do("type term")
    app.do("key enter")
    wait_for("a terminal in its place", lambda: not panes.find('role:button label:"files" within=launcher'))
    app.do("wait 1200")
    panes.shell("true", "returned")
    assert len(panes.all()) == 3, "it should have stayed in its place"
    kit.step("a block whose view changes is shown as the new one at once")


def starter(kit: Kit, panes: Panes) -> None:
    """What `wavesrv` queues after the welcome: its first layout, here for a
    tab with three panes, between two runs."""
    database = next(path for path in kit.home.rglob("waveterm.db"))
    term = {"view": "term", "controller": "shell"}
    blocks = [term, {"view": "launcher"}, term, {"view": "launcher"}]
    places = [[0], [1], [1, 1], [1, 2]]
    with contextlib.closing(sqlite3.connect(database)) as store, store:
        tab_id, tab = store.execute("SELECT oid, data FROM db_tab").fetchone()
        tab = json.loads(tab)
        actions: list[dict] = [{"actiontype": "clear", "actionid": str(uuid.uuid4()), "blockid": ""}]
        for meta, place in zip(blocks, places):
            name = str(uuid.uuid4())
            block = {
                "otype": "block",
                "oid": name,
                "version": 1,
                "parentoref": f"tab:{tab_id}",
                "runtimeopts": {},
                "meta": meta,
            }
            store.execute("INSERT INTO db_block (oid, version, data) VALUES (?, 1, ?)", (name, json.dumps(block)))
            tab["blockids"].append(name)
            action = {"actiontype": "insertatindex", "actionid": str(uuid.uuid4()), "blockid": name, "indexarr": place}
            actions.append(action | {"focused": place == [0]})
        store.execute("UPDATE db_tab SET data = ? WHERE oid = ?", (json.dumps(tab), tab_id))
        (layout,) = store.execute("SELECT data FROM db_layout WHERE oid = ?", (tab["layoutstate"],)).fetchone()
        layout = json.loads(layout) | {"pendingbackendactions": actions}
        store.execute("UPDATE db_layout SET data = ? WHERE oid = ?", (json.dumps(layout), tab["layoutstate"]))
    kit.start()
    four = panes.wait(4)
    assert len({pane["x"] for pane in four}) == 2, f"a terminal beside a column of three: {four}"
    kit.app.do("wait 1000")
    panes.shell("true", "starter")
    kit.app.shot("starter")
    kit.app.quit()
    kit.step("the starter layout is a terminal beside a column of three")


def scenario(kit: Kit) -> None:
    (kit.config / "backgrounds.json").write_text(json.dumps(BACKGROUNDS))
    (kit.config / "widgets.json").write_text(json.dumps(WIDGETS))
    kit.start()
    panes = Panes(kit)
    launcher(kit, panes)
    magnify(kit, panes)
    move(kit, panes)
    configure(kit, panes)
    programs(kit, panes)
    turn(kit, panes)
    kit.app.quit()
    kit.start()
    wait_for("the same panes at the next start", lambda: len(panes.all()) == 3)
    kit.app.quit()
    kit.step("the layout is there at the next start")
    starter(kit, panes)
