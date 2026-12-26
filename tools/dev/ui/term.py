"""The terminal: its look, keys, links, search, the header and what others ask."""

from __future__ import annotations

import itertools
import json
import os
import shutil
import subprocess
import time

from kit import BASH, MAIN_KEY, App, Kit, wait_for

SETTINGS: dict = {
    "term:aliases": {"AtoRun": "echo expanded"},
    # Never the clipboard of whoever runs this.
    "term:copyonselect": False,
    "web:openlinksinternally": True,
    "term:fontsize": 13,
}
OPEN_KEY = "cmd" if MAIN_KEY == "cmd" else "ctrl"

LOOK = r"""printf '\033[2J\033[H'
printf '\033[1;31mbold red\033[0m \033[3mitalic\033[0m \033[4munder\033[0m \033[4:3mwavy\033[0m'
printf ' \033[4:4mdots\033[0m \033[4:2mdouble\033[0m \033[9mstrike\033[0m \033[7mreverse\033[0m\n'
printf '┌──────┬──────┐  ╔═══╗  ╭───╮\n│ one  │ two  │  ║ x ║  │ y │\n├──────┼──────┤  ╚═══╝  ╰───╯\n'
printf '└──────┴──────┘  ▁▂▃▄▅▆▇█ ░▒▓\n'
printf 'wide 世界 and \360\237\230\200 and icons \356\202\260 \357\204\223\n'
for i in 0 1 2 3 4 5 6 7; do printf "\033[4${i}m  \033[10${i}m  "; done; printf '\033[0m\n'
printf '\033P0;1;0q"1;1;60;24#0;2;100;40;0#1;2;0;60;100#0!60~-#1!60~-#0!30~#1!30~-#1!60~\033\\\n'
"""


def there(app: App, selector: str) -> bool:
    return bool(app.do(f"find {selector}")["elements"])


def look(kit: Kit, app: App) -> None:
    # `sh` would stumble over the line ends of Windows.
    (kit.home / "look").write_bytes(LOOK.encode())
    app.run_in_shell("sh ~/look")
    app.do("wait 400")
    app.shot("term-look")
    kit.step("styles, boxes, wide characters and an image are drawn")

    app.run_in_shell("stty size > ~/before")
    wait_for("the size", lambda: kit.written("before") != "")
    settings = kit.config / "settings.json"
    values = json.loads(settings.read_text())
    settings.write_text(json.dumps(values | {"term:fontsize": 20, "app:theme": "light-plus", "term:cursor": "bar"}))
    rows = int(kit.written("before").split()[0])

    def is_smaller() -> bool:
        app.run_in_shell("stty size > ~/after")
        app.do("wait 200")
        size = kit.written("after").split()
        return bool(size) and int(size[0]) < rows

    wait_for("a bigger font to leave fewer rows", is_smaller)
    app.do("wait 200")
    app.shot("term-light")
    settings.write_text(json.dumps(values))
    wait_for("the old size", lambda: not is_smaller())
    kit.step("an open terminal follows the settings and the theme")


def keys(kit: Kit, app: App) -> None:
    app.run_in_shell("cat -v > ~/keys")
    for command in ["type a", "key shift-enter", "type b", "key alt-left", "key enter", "key ctrl-d"]:
        app.do(command)
    wait_for("the keys", lambda: kit.written("keys").startswith("a\nb^["))
    pauses = itertools.chain([100, 300, 1000], itertools.repeat(3000))

    def is_expanded() -> bool:
        # The word has to be on the screen before the space comes, and a shell
        # on a busy computer takes its time to show it.
        app.do("type AtoRun")
        app.do(f"wait {next(pauses)}")
        app.run_in_shell('" > ~/alias"')
        app.do("wait 300")
        return kit.written("alias") == "expanded"

    wait_for("an alias to be expanded", is_expanded)
    kit.step("Shift-Enter is a new line, and aliases expand")

    app.do(f"key {MAIN_KEY}-shift-d")
    app.do("wait 800")
    app.do("key ctrl-shift-i")
    app.run_in_shell("echo here >> ~/both-$$")
    wait_for("both shells to write", lambda: len(list(kit.home.glob("both-*"))) == 2)
    app.do("key ctrl-shift-i")
    app.run_in_shell("echo again > ~/one-$$")
    app.do("wait 300")
    assert len(list(kit.home.glob("one-*"))) == 1, "only one shell should have got this"
    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 300")
    kit.step("what is typed goes to all terminals, or to one")


def links(kit: Kit, app: App) -> None:
    app.run_in_shell(f"printf '\\033[2J\\033[H'; echo http://localhost:{kit.port}/linked")
    x, y = position(app, 12, 0)

    def is_told() -> bool:
        # The address has to be on the screen before the pointer comes to it.
        app.do(f"move {x} {y + 90}")
        app.do("wait 200")
        app.do(f"move {x} {y}")
        app.do("wait 800")
        return there(app, f'role:tooltip label:"{OPEN_KEY.capitalize()}-click to open link"')

    wait_for("the tip of the link", is_told)
    app.shot("term-link")
    app.do(f"click {x} {y} mods={OPEN_KEY}")
    wait_for("the link's page", lambda: "/linked" in kit.pages)
    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 300")
    kit.step("a link opens in a pane")


def position(app: App, column: int, row: int) -> tuple[int, int]:
    bounds = app.do("find role:terminal")["elements"][0]["bounds"]
    return round(bounds["x"] + 4 + 7.8 * column + 4), round(bounds["y"] + 5 + 15.5 * row + 8)


def search(kit: Kit, app: App) -> None:
    app.run_in_shell("printf '\\033[2J\\033[H'; seq 1 1500; echo yes > ~/counted")
    wait_for("the numbers", lambda: kit.written("counted") == "yes")
    app.do("wait 500")
    app.do(f"key {MAIN_KEY}-f")
    app.do("type 299")
    wait_for("the matches", lambda: there(app, 'role:status label:"Search results: 2/2"'))
    app.do("key enter")
    wait_for("the first match after the last", lambda: there(app, 'role:status label:"Search results: 1/2"'))
    app.do('click role:button label:"Whole Word"')
    wait_for("whole words only", lambda: there(app, 'role:status label:"Search results: 1/1"'))
    app.do("wait 300")
    app.shot("term-search")
    app.do("key escape")
    app.do("wait 200")
    assert not there(app, 'role:button label:"Whole Word"'), "Escape should close the search"
    app.run_in_shell("echo back > ~/searched")
    wait_for("the keyboard to be back in the terminal", lambda: kit.written("searched") == "back")
    kit.step("the search finds, counts and gives the keyboard back")


def header(kit: Kit, app: App) -> None:
    if os.name == "nt":
        return kit.step("skipped: Git Bash names folders in its own way, `/c/Users/…`")
    (kit.home / "a folder").mkdir()
    folder = 'role:button label:"Change folder: ~"'
    wait_for("the shell to say where it is", lambda: there(app, folder))
    app.do(f"click {folder}")
    app.do("type a f")
    app.do("wait 400")
    app.shot("term-folder")
    app.do("key enter")
    wait_for("the folder", lambda: there(app, 'role:button label:"Change folder: ~/a folder"'))
    app.do("key escape")
    projects = kit.config / "projects.json"
    app.do('click role:button label:"Bookmark folder as project"')
    wait_for("the bookmark", lambda: projects.exists() and "~/a folder" in projects.read_text())
    remove = 'role:button label:"Remove project bookmark"'
    wait_for("the star to be filled", lambda: there(app, remove))
    app.do(f"click {remove}")
    wait_for("no bookmark", lambda: "~/a folder" not in projects.read_text())
    kit.step("the header changes the folder and keeps it as a project")


def others(kit: Kit, app: App) -> None:
    app.run_in_shell("cd; echo what others read")
    app.run_in_shell("wsh termscrollback > ~/read")
    wait_for("wsh to read the terminal", lambda: "what others read" in kit.written("read"))
    app.run_in_shell("wsh setmeta claude:sessionid=12345678-aaaa claude:cwd=/")
    wait_for("the button to resume a session", lambda: there(app, 'role:button label:"Resume session"'))
    app.run_in_shell("wsh setmeta term:theme=onedarkpro term:transparency=0")
    app.do("wait 300")
    app.shot("term-header")
    app.run_in_shell("wsh setmeta cmd:cwd=/usr")

    def is_there() -> bool:
        app.run_in_shell("pwd > ~/moved")
        app.do("wait 200")
        return kit.written("moved") == "/usr"

    wait_for("the shell to follow its block", is_there)
    kit.step("others read the terminal and change it")


def inside(kit: Kit, app: App) -> None:
    app.run_in_shell("wsh run -- echo inside | sed 's/.*block://' > ~/inside")
    wait_for("a block for the inside", lambda: kit.written("inside") != "")
    # The new block has the keyboard now.
    app.do("wait 500")
    app.do("key ctrl-shift-1")
    app.run_in_shell("clear; wsh setmeta term:vdomblockid=$(cat ~/inside)")
    switch = 'role:button label:"Switch to Wave App"'
    wait_for("the button for it", lambda: there(app, switch))
    app.do(f"click {switch}")
    back = 'role:button label:"Switch back to Terminal"'
    wait_for("the way back", lambda: there(app, back))
    app.do("wait 700")
    app.shot("term-inside")
    # The keyboard is in the other block now, and comes back with the terminal.
    app.do(f"key {MAIN_KEY}-escape")
    wait_for("the terminal", lambda: there(app, switch))
    app.run_in_shell("wsh setmeta term:vdomtoolbarblockid=$(cat ~/inside) term:vdomblockid=")
    wait_for("no button", lambda: not there(app, switch))
    app.do("wait 700")
    app.shot("term-toolbar")
    app.run_in_shell("wsh deleteblock -b $(cat ~/inside)")
    app.do("wait 300")
    kit.step("another block shows instead of the terminal, or above it")


def flood(kit: Kit, app: App) -> None:
    """Prints how the app fares, and fails only when it is far off."""

    def slowest(times: int) -> float:
        def answer() -> float:
            start = time.monotonic()
            app.do("find role:terminal")
            return time.monotonic() - start

        return max(answer() for _ in range(times)) * 1000

    # The console of Windows paints for Git Bash about a thousand lines a second.
    lines = 20_000 if os.name == "nt" else 200_000
    app.run_in_shell(f"clear; seq 1 {lines}; echo done > ~/counted")
    during = slowest(100)
    wait_for("the numbers", lambda: kit.written("counted") == "done")
    app.do("wait 300")
    app.shot("term-counted")
    app.do(f"key {MAIN_KEY}-d")
    app.do("wait 800")
    app.do("key ctrl-shift-left")
    app.run_in_shell("yes 'a flood of output that does not end by itself'")
    app.do("wait 500")
    app.do("key ctrl-shift-right")
    waits = []
    for number in range(5):
        start = time.monotonic()
        app.run_in_shell(f"echo {number} > ~/beside")
        wait_for("the shell beside the flood", lambda wanted=str(number): kit.written("beside") == wanted)
        waits.append((time.monotonic() - start) * 1000)
    flooded = slowest(100)
    memory = resident(app)
    app.do("key ctrl-shift-left")
    app.do("key ctrl-c")
    app.run_in_shell("echo stopped > ~/stopped")
    wait_for("Ctrl-C to end the flood", lambda: kit.written("stopped") == "stopped")
    app.do("key ctrl-shift-right")
    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 300")
    kit.step(
        f"output holds nobody up: the window answers in {during:.0f} and {flooded:.0f} ms at worst, "
        f"a shell beside it in {max(waits):.0f} ms, with {memory:.0f} MB"
    )
    assert max(during, flooded) < 1000 and max(waits) < 3000, "the app is held up"


def resident(app: App) -> float:
    """Megabytes."""
    if os.name == "nt":
        return int(ask_windows(app, "WorkingSet64")) / 2**20
    size = subprocess.run(["ps", "-o", "rss=", "-p", str(app.process.pid)], capture_output=True, text=True)
    return int(size.stdout) / 1024


def idle(kit: Kit, app: App) -> None:
    app.do("wait 500")
    limit = 0.1
    # Without a GPU the last frames of what was before take a moment.
    for _ in range(3):
        before = cpu(app)
        time.sleep(3)
        used = cpu(app) - before
        if used < limit:
            break
    assert used < limit, f"{used:.2f} s of work in 3 s without anything to do"
    kit.step(f"a terminal that waits costs nothing: {used:.2f} s of work in 3 s")


def cpu(app: App) -> float:
    """Seconds of work so far."""
    if os.name == "nt":
        return int(ask_windows(app, "TotalProcessorTime.Ticks")) / 10**7
    # `ps` writes [[days-]hours:]minutes:seconds.
    time_used = subprocess.run(["ps", "-o", "time=", "-p", str(app.process.pid)], capture_output=True, text=True)
    seconds = 0.0
    for part in time_used.stdout.strip().replace("-", ":").split(":"):
        seconds = seconds * 60 + float(part)
    return seconds


def ask_windows(app: App, what: str) -> str:
    command = ["powershell", "-NoProfile", "-Command", f"(Get-Process -Id {app.process.pid}).{what}"]
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout


def ended(kit: Kit, app: App) -> None:
    app.run_in_shell("echo $$ > ~/first; exit")
    restart = 'role:button label:"Shell Exited. Click to Restart"'
    wait_for("the shell to end", lambda: there(app, restart))
    app.shot("term-ended")
    app.do("key enter")
    wait_for("another shell", lambda: not there(app, restart))
    app.run_in_shell("echo $$ > ~/second")
    wait_for("the new shell", lambda: kit.written("second") not in ("", kit.written("first")))
    app.run_in_shell("wsh setmeta controller=cmd cmd:shell=true 'cmd=echo ran >> ~/ran; exit 3'")
    running = 'role:button label:"Command Running. Click to Restart"'
    wait_for("the block to be a command", lambda: there(app, running))
    app.do(f"click {running}")
    failed = 'role:status label:"Exit Code: 3"'
    wait_for("the command to end", lambda: there(app, failed))
    app.do("wait 300")
    app.shot("term-command")
    app.do('click role:button label:"Command Exited. Click to Restart"')
    wait_for("the command to run again", lambda: kit.written("ran").split() == ["ran", "ran"])
    kit.step("a shell that ended stays until it is started again, and so does a command")


def scenario(kit: Kit) -> None:
    settings = kit.config / "settings.json"
    if bash := BASH if os.name == "nt" else shutil.which("bash"):
        # Wave's shell integration knows this one, and not `sh`.
        settings.write_text(json.dumps(json.loads(settings.read_text()) | {"term:localshellpath": bash}))
    app = kit.start()
    app.do("wait 1500")
    look(kit, app)
    keys(kit, app)
    links(kit, app)
    search(kit, app)
    if bash:
        header(kit, app)
        others(kit, app)
        inside(kit, app)
        flood(kit, app)
        idle(kit, app)
        ended(kit, app)
    app.quit()
