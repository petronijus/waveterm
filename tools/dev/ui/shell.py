"""Around the panes: tabs, their names, order and badges, workspaces, windows,
dialogs, and the next start.

Menus and notifications of the system are not opened: they would appear on the
desktop. Nor is anything stored in the keychain."""

from __future__ import annotations

import json

from kit import MAIN_KEY, App, Kit, wait_for

# The question before the app ends is part of this.
SETTINGS: dict = {"app:confirmquit": True}
NEW_WINDOW = "cmd-shift-n" if MAIN_KEY == "cmd" else "ctrl-shift-n"
# What Wave's shell integration does; the plain sh of the scenarios has none.
WSH = 'eval "$("$WAVETERM_WSHBINDIR/wsh" token "$WAVETERM_SWAPTOKEN" bash)"; PATH="$WAVETERM_WSHBINDIR:$PATH"; clear'


def tabs(app: App) -> list[str]:
    """Their names in order; the one shown in brackets."""
    found = app.do("find role:tab")["elements"]
    found.sort(key=lambda tab: (tab["bounds"]["y"], tab["bounds"]["x"]))
    return [f"[{tab['label']}]" if tab["selected"] else tab["label"] for tab in found]


def wait_for_tabs(app: App, *expected: str) -> None:
    try:
        wait_for(f"the tabs {expected}", lambda: tabs(app) == list(expected))
    except AssertionError as error:
        raise AssertionError(f"{error}; there are {tabs(app)}") from None


def is_shown(app: App, selector: str) -> bool:
    return app.do(f"find {selector}")["count"] > 0


def wait_for_element(app: App, selector: str) -> None:
    wait_for(selector, lambda: is_shown(app, selector))


def tell_shell(kit: Kit, name: str) -> None:
    """The shell with the keyboard writes its process into a file."""
    assert kit.app
    kit.app.run_in_shell(f"echo $$ > ~/{name}")
    wait_for(f"a shell to write {name}", lambda: kit.written(name) != "")


def configure(kit: Kit, **changes: object) -> None:
    path = kit.config / "settings.json"
    settings = json.loads(path.read_text()) | {key.replace("_", ":"): value for key, value in changes.items()}
    path.write_text(json.dumps({key: value for key, value in settings.items() if value is not None}))


def work_with_tabs(kit: Kit) -> None:
    app, written, step = kit.start(), kit.written, kit.step
    wait_for_tabs(app, "[T1]")
    app.do("wait 1000")
    tell_shell(kit, "first")
    app.do(f"key {MAIN_KEY}-t")
    wait_for_tabs(app, "T1", "[T2]")
    app.do("wait 700")
    tell_shell(kit, "second")
    app.do(f"key {MAIN_KEY}-1")
    wait_for_tabs(app, "[T1]", "T2")
    tell_shell(kit, "first-again")
    assert written("first") == written("first-again") != written("second"), "the keys went to another tab"
    app.do(f"key {MAIN_KEY}-]")
    wait_for_tabs(app, "T1", "[T2]")
    tell_shell(kit, "second-again")
    assert written("second") == written("second-again"), "the hidden tab's shell is another one"
    step("each tab keeps its shell, and the keyboard goes with the tab")

    app.do("click role:tab nth=1 count=2")
    app.do("wait 200")
    app.do("type a name that is too long")
    app.do("key enter")
    wait_for_tabs(app, "T1", "[a name that is]")
    app.do("key f2")
    app.do("wait 200")
    app.do("type no")
    app.do("key escape")
    wait_for_tabs(app, "T1", "[a name that is]")
    tell_shell(kit, "after-name")
    assert written("after-name") == written("second"), "the shell should have the keyboard again"
    step("a tab gets another name, or keeps it after Escape")

    app.do(f"key {MAIN_KEY}-t")
    wait_for_tabs(app, "T1", "a name that is", "[T2]")
    app.do("wait 300")
    app.do("drag role:tab label:T2 role:tab label:T1")
    wait_for_tabs(app, "[T2]", "T1", "a name that is")
    app.do("wait 500")
    app.do("drag role:tab label:T2 role:tab label:T1")
    wait_for_tabs(app, "T1", "[T2]", "a name that is")
    step("tabs are dragged into another order")

    app.do(f"key {MAIN_KEY}-shift-w")
    wait_for_tabs(app, "[T1]", "a name that is")
    app.do(f"key {MAIN_KEY}-shift-t")
    wait_for_tabs(app, "T1", "[T2]", "a name that is")
    app.do("move role:tab label:T2")
    app.do('click role:button label:"Close Tab" nth=1')
    wait_for_tabs(app, "[T1]", "a name that is")
    step("a closed tab comes back in its place")


def show_badges(kit: Kit) -> None:
    app, written, step = kit.app, kit.written, kit.step
    assert app
    app.do(f"key {MAIN_KEY}-2")
    app.do("wait 300")
    app.run_in_shell(WSH)
    app.run_in_shell(
        "wsh setmeta -b tab tab:background=bg@ocean-depths tab:flagcolor=#50fa7b && echo yes > ~/described"
    )
    wait_for("wsh to describe the tab", lambda: written("described") == "yes")
    # It is painted beside the interface, slowly in a build without optimization.
    app.do("wait 1500")
    app.shot("shell-background")
    app.run_in_shell("(sleep 1; wsh badge bell --color '#ff5555' --priority 5; echo yes > ~/badge) &")
    app.do(f"key {MAIN_KEY}-1")
    wait_for("wsh to set a badge", lambda: written("badge") == "yes")
    app.do("wait 300")
    app.shot("shell-badge")
    # With Wave AI beside it even a pane that is alone shows who has the
    # keyboard, and a tool's work turns in the tab.
    app.run_in_shell(WSH)
    app.run_in_shell("wsh badge spinner+spin --color 'var(--success-color)' --priority 9; echo yes > ~/spinner")
    wait_for("wsh to set another badge", lambda: written("spinner") == "yes")
    app.do(f"key {MAIN_KEY}-shift-a")
    app.do("wait 600")
    app.do("key ctrl-shift-1")
    app.do("wait 300")
    app.shot("shell-beside-ai")
    app.do(f"key {MAIN_KEY}-shift-a")
    app.do("wait 400")
    step("a tab has a background, a flag and a badge from wsh")

    # `wsh focusblock` is answered by the tab itself, at its own address.
    app.do(f"key {MAIN_KEY}-2")
    app.do("wait 300")
    app.run_in_shell(
        "echo $WAVETERM_BLOCKID > ~/block; (sleep 2; wsh focusblock -b $WAVETERM_BLOCKID; echo $? > ~/asked) &"
    )
    app.do(f"key {MAIN_KEY}-d")
    wait_for("wsh to ask the tab", lambda: written("asked") != "")
    assert written("asked") == "0", "the tab did not answer wsh"
    tell_shell(kit, "asked-shell")
    assert written("asked-shell") == written("second"), "wsh should have moved the keyboard to its own pane"
    step("a tab answers what wsh asks it")
    app.do("key ctrl-shift-right")
    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 300")


def work_with_workspaces(kit: Kit) -> None:
    app, step = kit.app, kit.step
    assert app
    switcher = 'role:button label:"Workspace Switcher"'
    app.do(f"click {switcher}")
    wait_for_element(app, 'role:button label:"Starter workspace"')
    app.do('move role:button label:"Starter workspace"')
    app.do('click role:button label:"Edit workspace"')
    app.do("wait 300")
    app.do("type Work")
    app.do("click role:button label:rocket")
    app.do("wait 300")
    app.shot("shell-workspaces")
    app.do('click role:button label:"Create new workspace"')
    wait_for_tabs(app, "[T1]")
    app.do("wait 500")
    app.do(f"click {switcher}")
    wait_for_element(app, "role:button label:Work")
    app.do("click role:button label:Work")
    wait_for_tabs(app, "T1", "[a name that is]")
    step("a workspace gets a name, and another one is made and left")

    app.do('click role:button label:"Sync settings & layouts"')
    wait_for_element(app, 'role:button label:"Save layout…"')
    app.do('click role:button label:"Save layout…"')
    app.do("wait 200")
    app.do("type mine")
    app.do("key enter")
    wait_for_element(app, "role:button label:mine")
    app.shot("shell-layouts")
    app.do("key escape")
    wait_for("the menu to close", lambda: not is_shown(app, "role:button label:mine"))
    step("the layout of a tab is saved")


def work_with_windows(kit: Kit) -> None:
    app, step = kit.app, kit.step
    assert app
    first = app.do("windows")["windows"][0]["id"]
    app.do(f"key {NEW_WINDOW}")
    wait_for("a second window", lambda: len(app.do("windows")["windows"]) == 2)
    second = next(window["id"] for window in app.do("windows")["windows"] if window["id"] != first)
    app.do(f"target {second}")
    wait_for_tabs(app, "[T1]")
    app.do("wait 700")
    app.do(f"key {MAIN_KEY}-t")
    wait_for_tabs(app, "T1", "[T2]")
    app.do(f"key {MAIN_KEY}-shift-w")
    wait_for_tabs(app, "[T1]")
    app.do(f"key {MAIN_KEY}-shift-w")
    wait_for("its last tab to close the window", lambda: len(app.do("windows")["windows"]) == 1)
    app.do(f"target {first}")
    step("another window opens, and goes with its last tab")


def tab_width(app: App) -> float:
    return app.do("find role:tab")["elements"][0]["bounds"]["width"]


def look_around(kit: Kit) -> tuple[float, float]:
    app, step = kit.app, kit.step
    assert app
    configure(kit, app_tabbar="left")
    wait_for_element(app, 'role:button label:"New Tab"')
    app.do("wait 300")
    app.shot("shell-left")
    app.do('drag role:tab label:T1 role:button label:"New Tab"')
    wait_for_tabs(app, "[a name that is]", "T1")
    configure(kit, app_tabbar=None)
    wait_for_element(app, 'role:button label:"Add Tab"')
    step("the tab bar moves to the left and back")

    zoom_in, reset = ("cmd-=", "cmd-0") if MAIN_KEY == "cmd" else ("ctrl-=", "ctrl-0")
    for _ in range(3):
        app.do(f"key {zoom_in}")
    app.do("wait 300")
    app.shot("shell-zoom")
    app.do(f"key {reset}")
    app.do("click id:version")
    wait_for_element(app, "role:dialog")
    app.do("wait 300")
    app.do('click label:"About Wave"')
    wait_for_element(app, "label:Github")
    app.do("wait 300")
    app.shot("shell-about")
    app.do("key escape")
    app.do("wait 400")

    step("zoom, the changelog and About come and go")

    app.do(f"key {MAIN_KEY}-q")
    wait_for_element(app, "role:button label:Quit")
    app.do("wait 300")
    app.shot("shell-quit")
    app.do("key escape")
    wait_for("the question to go", lambda: not is_shown(app, "role:button label:Quit"))
    app.do("wait 300")
    tell_shell(kit, "not-quit")
    normal = tab_width(app)
    app.do(f"key {zoom_in}")
    app.do(f"key {zoom_in}")
    wait_for("the larger window", lambda: tab_width(app) > normal)
    zoomed = tab_width(app)
    app.do(f"key {MAIN_KEY}-q")
    wait_for_element(app, "role:button label:Quit")
    app.press_last("click role:button label:Quit")
    step("the app asks before it ends")
    return normal, zoomed


def restart(kit: Kit, normal: float, zoomed: float) -> None:
    app, step = kit.start(), kit.step
    wait_for("the window", lambda: len(app.do("windows")["windows"]) == 1)
    wait_for_tabs(app, "[a name that is]", "T1")
    app.do("wait 700")
    tell_shell(kit, "restored")
    app.shot("shell-restored")
    step("the next start has the same tabs in the same order")
    assert tab_width(app) == zoomed, "the zoom is not kept"
    app.do("key cmd-0" if MAIN_KEY == "cmd" else "key ctrl-0")
    wait_for("the normal size", lambda: tab_width(app) == normal)
    step("the zoom is kept")


def scenario(kit: Kit) -> None:
    work_with_tabs(kit)
    show_badges(kit)
    work_with_workspaces(kit)
    work_with_windows(kit)
    sizes = look_around(kit)
    restart(kit, *sizes)
