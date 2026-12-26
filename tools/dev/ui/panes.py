"""Panes: typing, splits, focus, a web page, closing, and the next start."""

from __future__ import annotations

import os

from kit import MAIN_KEY, Kit, wait_for

SETTINGS: dict = {}


def work(kit: Kit) -> None:
    app, written, port, step = kit.start(), kit.written, kit.port, kit.step

    app.do("wait 1500")
    app.run_in_shell("echo first pane> one")
    wait_for("the first shell to get what was typed", lambda: written("one") == "first pane")
    step("typing reaches the shell")

    # Keys the component library would take for itself.
    app.run_in_shell("cat -v > keys")
    for command in [
        "type a",
        "key tab",
        "key shift-tab",
        "key shift-f10",
        "key escape",
        "type b",
        "key enter",
        "key ctrl-d",
    ]:
        app.do(command)
    wait_for("keys with other meanings to reach the program", lambda: written("keys") == "a\t^[[Z^[[21;2~^[b")
    app.run_in_shell("sh -c 'echo yes > running; exec sleep 600'")
    wait_for("the program to start", lambda: written("running") == "yes")
    # On Windows it takes a while to become `sleep`, and is deaf meanwhile.
    app.do("wait 700" if os.name == "nt" else "wait 50")
    app.do("key ctrl-c")
    app.run_in_shell("echo yes > interrupted")
    wait_for("Ctrl-C to interrupt the program", lambda: written("interrupted") == "yes")
    step("Tab, Shift-Tab, Shift-F10, Escape and Ctrl-C go to the program")

    app.do(f"key {MAIN_KEY}-d")
    app.do("wait 500")
    app.run_in_shell("echo second pane> two && stty size > size")
    wait_for("the second shell to get what was typed", lambda: written("two") == "second pane")
    wait_for("the second shell's size", lambda: written("size") != "")
    columns = int(written("size").split()[1])
    assert 40 < columns < 90, f"half a window should be 40 to 90 columns, not {columns}"
    step(f"a split opens a focused shell of {columns} columns")

    app.do("key ctrl-shift-left")
    app.run_in_shell("cd / && pwd > ~/three")
    app.do("key ctrl-shift-right")
    app.run_in_shell("pwd > ~/four")
    wait_for("both shells to answer", lambda: written("three") and written("four"))
    assert written("three") == "/" and written("four") != "/", "the keys went to the wrong shell"
    step("focus moves between panes")

    app.run_in_shell(r"printf '\033[1;31mred \033[44mon blue\033[0m \033[4munder\033[0m \344\270\226 ok\n'")
    app.do("wait 300")
    app.shot("terminals")

    app.do('click role:button label:"web"')
    app.do("wait 800")
    app.do(f"type localhost:{port}/page")
    app.do("key enter")
    wait_for("the page to load", lambda: "/page" in kit.pages)
    wait_for("the page's script to run", lambda: "/ran" in kit.pages)
    step("a browser pane loads a page and runs its script")
    app.do("wait 500")
    app.shot("browser")

    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 500")
    app.run_in_shell("pwd > ~/five")
    wait_for("the shell beside the closed browser", lambda: written("five") != "")
    step("closing a pane gives the keyboard to its neighbour")

    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 700")
    app.run_in_shell("stty size > ~/wide")
    wait_for("the last shell's size", lambda: written("wide") != "")
    assert int(written("wide").split()[1]) > 1.8 * columns, "the last pane did not grow"
    step("the last pane grows when its neighbour closes")

    # Three panes for the next start: a shell above another, and a page.
    app.do('click role:button label:"web"')
    app.do("wait 500")
    app.do(f"type localhost:{port}/kept")
    app.do("key enter")
    wait_for("the second page to load", lambda: "/kept" in kit.pages)
    app.do("key ctrl-shift-left")
    app.do(f"key {MAIN_KEY}-shift-d")
    app.run_in_shell("stty size > ~/before; echo $$ > ~/shell-before")
    wait_for("the lower shell to answer", lambda: written("shell-before") != "")
    app.quit()
    step("the app quits")


def restart(kit: Kit) -> None:
    kit.pages.clear()
    app, written, step = kit.start(), kit.written, kit.step
    wait_for("the page to load again", lambda: "/kept" in kit.pages)
    app.do("wait 1000")
    app.run_in_shell("stty size > ~/after; echo $$ > ~/shell-after")
    wait_for("the active shell to answer", lambda: written("shell-after") != "")
    assert written("shell-after") != written("shell-before"), "the old shell should have ended with the app"
    assert written("after") == written("before"), f"{written('before')} was the size, now {written('after')}"
    app.do("key ctrl-shift-up")
    app.run_in_shell("echo up > ~/upper")
    wait_for("the shell above it", lambda: written("upper") == "up")
    app.do("wait 300")
    app.shot("restored")
    step("the next start has the same panes in the same places")

    for _ in range(2):
        app.do(f"key {MAIN_KEY}-w")
        app.do("wait 200")
    app.close_last(f"key {MAIN_KEY}-w")
    step("closing the last pane closes its tab and the window")


def empty(kit: Kit) -> None:
    app, written, step = kit.start(), kit.written, kit.step
    app.do("wait 1500")
    app.run_in_shell("stty size > ~/fresh")
    wait_for("a shell in the new window", lambda: written("fresh") != "")
    assert int(written("fresh").split()[1]) > 100, "it should have the window for itself"
    app.quit()
    step("after that the app starts with one new terminal")


def scenario(kit: Kit) -> None:
    work(kit)
    restart(kit)
    empty(kit)
