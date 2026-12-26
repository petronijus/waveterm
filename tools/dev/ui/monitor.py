"""The process list and the graphs of the system, beside each other: sorting,
filtering and pausing with a real process; every kind of plot, and the values
under the pointer. The system draws the menus, so nothing here picks from them:
the plots change through `wsh`, and signals are not sent."""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

from kit import BASH, Kit, wait_for

# `wsh` needs a shell that Wave knows how to set up.
SETTINGS: dict = {"term:localshellpath": BASH}

KINDS = {
    "Mem": ["Memory Used"],
    "CPU + Mem": ["CPU %", "Memory Used"],
    "CPU + Project": ["CPU %  ·  Project CPU %  ·  Project CPU (Docker) %"],
    "Mem + Project": ["Memory Used  ·  Project Memory  ·  Project Memory (Docker)"],
    "CPU & Mem + Project": [
        "CPU %  ·  Project CPU %  ·  Project CPU (Docker) %",
        "Memory Used  ·  Project Memory  ·  Project Memory (Docker)",
    ],
    "All CPU": ["Core 0", "Core 1"],
}


def scenario(kit: Kit) -> None:
    app, step = kit.start(), kit.step
    app.do("wait 1500")
    app.run_in_shell("cd ~; wsh createblock processviewer && wsh createblock sysinfo > made; echo $? > created")
    wait_for("the blocks", lambda: kit.written("created") != "")
    assert kit.written("created") == "0", "wsh could not create the blocks"
    app.quit()
    app = kit.start()

    def find(target: str) -> list[dict]:
        return app.do(f"find {target}")["elements"]

    def appears(target: str) -> None:
        wait_for(target, lambda: find(target))

    def pids() -> list[int]:
        return [int(row["label"].split()[0]) for row in find("role:row")]

    appears("role:row")
    appears('role:column-header label:"CPU% ↓"')
    app.do("wait 2500")
    app.shot("monitor")
    step("processes come sorted by their CPU use")

    app.do("click role:column-header label:PID")
    appears('role:column-header label:"PID ↑"')
    wait_for("the lowest numbers first", lambda: len(pids()) > 5 and pids() == sorted(pids()))
    app.do('click role:column-header label:"PID ↑"')
    wait_for("the highest numbers first", lambda: len(pids()) > 5 and pids() == sorted(pids(), reverse=True))
    step("a click on a column sorts by it, another one turns it around")

    app.do("scroll role:row nth=5 0 -400")
    app.do("wait 1000")
    assert find("role:row"), "nothing is there after scrolling"
    app.shot("monitor-scrolled")

    sleep = Path(BASH).parents[1] / "usr" / "bin" / "sleep.exe" if os.name == "nt" else Path("sleep")
    sleeper = subprocess.Popen([sleep, "86400"])
    number = str(sleeper.pid)
    try:
        app.do('click role:button label:"Search"')
        app.do(f"type {number}")
        wait_for("only the sleeping process", lambda: pids() == [sleeper.pid])
        app.shot("monitor-filter")
        app.do("key escape")
        wait_for("all of them again", lambda: len(pids()) > 5)
        app.do('click role:button label:"Search"')
        app.do(f"type {number}")
        wait_for("the sleeping process again", lambda: pids() == [sleeper.pid])
        step("the filter finds a process, and Escape ends it")

        app.do(f'click role:row label:"{number} {sleep.name}"')
        app.do('click role:button label:"Updating. Click to pause"')
        appears('role:button label:"Paused. Click to resume"')
        sleeper.terminate()
        sleeper.wait()
        app.do("wait 2500")
        assert pids() == [sleeper.pid], "the paused list changed"
        app.shot("monitor-paused")
        app.do('click role:button label:"Paused. Click to resume"')
        wait_for("the process to go", lambda: pids() == [])
        step("a paused list stands still")
    finally:
        sleeper.kill()
        sleeper.wait()
    app.do('click role:button label:"Close search"')

    graph = kit.written("made").split()[-1]
    app.do("click 200 400")
    for index, (kind, charts) in enumerate(KINDS.items()):
        app.run_in_shell(f"wsh setmeta -b {graph} 'sysinfo:type={kind}'")
        for chart in charts:
            appears(f'role:figure label:"{chart}"')
        app.do("wait 1200")
        app.shot(f"monitor-plot-{index}")
    step("every kind of plot is drawn")

    app.run_in_shell(f"wsh setmeta -b {graph} 'sysinfo:type=CPU + Mem' graph:numpoints=20")
    appears('role:figure label:"CPU %"')
    app.do("wait 2500")
    area = find('role:figure label:"CPU %"')[0]["bounds"]
    app.do(f"move {area['x'] + area['width'] - 40} {area['y'] + area['height'] / 2}")
    app.do("wait 300")
    app.shot("monitor-hover")

    app.do('click role:button label:"Track a project\'s CPU/mem in this graph"')
    app.do("wait 500")
    app.do("type ~")
    app.do("wait 300")
    app.shot("monitor-track")
    app.do("key escape")
    app.do("wait 200")
    app.do('click role:button label:"Track a project\'s CPU/mem in this graph"')
    app.do(f"type {kit.home}")
    app.do("wait 500")
    app.do("key enter")
    settings = kit.config / "settings.json"
    wait_for("the tracked folder in the settings", lambda: "sysinfo:trackpath" in settings.read_text())
    appears('role:button label:"Change tracked project"')
    app.shot("monitor-tracked")
    app.quit()
    step("the pointer shows values, and a folder can be tracked")
