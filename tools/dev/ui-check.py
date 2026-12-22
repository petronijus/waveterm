#!/usr/bin/env python3
"""Drive the real application and check what it does.

Runs the debug build with GPUI Kit's driver (`GPUI_KIT_DRIVER=stdin`): the
app stays in the background and gets its input in-process, so nothing on the
desktop is touched, and it gets a home of its own, with its own `wavesrv` and
store. What is typed goes to real shells, which prove what they
received by writing files; the browser pane loads a page from a server in
this script. Screenshots land in target/ui/ (without web pages: those are
native views GPUI does not paint).

    tools/dev/ui-check.py      (`just test-ui`)

Python >= 3.9, standard library only.
"""

from __future__ import annotations

import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SHOTS = ROOT / "target" / "ui"
MAIN_KEY = "cmd" if sys.platform == "darwin" else "alt"
PATIENCE = 15.0


class App:
    def __init__(self, home: Path, wavesrv: str) -> None:
        name = "waveterm-next.exe" if os.name == "nt" else "waveterm-next"
        env = os.environ | {
            "GPUI_KIT_DRIVER": "stdin",
            "GPUI_KIT_DRIVER_SIZE": "1200x760",
            "HOME": str(home),
            "USERPROFILE": str(home),
            "LOCALAPPDATA": str(home / "AppData" / "Local"),
            "WAVESRV": wavesrv,
            "PS1": "$ ",
        }
        for name_of_real_directory in ["XDG_DATA_HOME", "XDG_CONFIG_HOME"]:
            env.pop(name_of_real_directory, None)
        self.process = subprocess.Popen(
            [ROOT / "target" / "debug" / name], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )

    def do(self, command: str) -> dict:
        assert self.process.stdin and self.process.stdout
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise AssertionError(f"the app is gone (exit {self.process.wait()}) after {command!r}")
        reply = json.loads(line)
        if not reply.get("ok"):
            raise AssertionError(f"{command!r} failed: {reply}")
        return reply

    def run_in_shell(self, line: str) -> None:
        self.do(f"type {line}")
        self.do("key enter")

    def quit(self) -> None:
        self.press_last(f"key {MAIN_KEY}-q")

    def press_last(self, command: str) -> None:
        """Something that ends the app, maybe before it answers."""
        assert self.process.stdin
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        try:
            code = self.process.wait(PATIENCE)
        except subprocess.TimeoutExpired:
            raise AssertionError("the app does not end") from None
        assert code == 0, f"the app ended with {code}"

    def shot(self, name: str) -> None:
        try:
            self.do(f"screenshot {SHOTS / name}.png")
        except AssertionError as error:
            # GPUI draws into an image only on macOS so far.
            if "not implemented for this platform" not in str(error):
                raise


def wait_for(what: str, condition) -> None:
    deadline = time.monotonic() + PATIENCE
    while not condition():
        if time.monotonic() > deadline:
            raise AssertionError(f"waited {PATIENCE:.0f} s in vain: {what}")
        time.sleep(0.05)


class Pages(http.server.BaseHTTPRequestHandler):
    """A page that proves its script ran by asking for /ran."""

    seen: set[str] = set()  # noqa: RUF012 (one server per run)

    def do_GET(self) -> None:
        self.seen.add(self.path)
        self.send_response(200)
        self.send_header("content-type", "text/html")
        self.end_headers()
        self.wfile.write(b"<title>Test page</title><h1>Hello</h1><script>fetch('/ran')</script>")

    def log_message(self, *_: object) -> None:
        pass


def step(text: str) -> None:
    print(f"  ok  {text}", flush=True)


def reader(home: Path):
    def written(name: str) -> str:
        path = home / name
        return path.read_text().strip() if path.exists() else ""

    return written


def check(app: App, home: Path, port: int) -> None:
    written = reader(home)

    app.do("wait 1500")
    app.run_in_shell("echo first pane> one")
    wait_for("the first shell to get what was typed", lambda: written("one") == "first pane")
    step("typing reaches the shell")

    # Keys the component library would take for itself.
    app.run_in_shell("cat -v > keys")
    for command in ["type a", "key tab", "key shift-tab", "key shift-f10", "type b", "key enter", "key ctrl-d"]:
        app.do(command)
    wait_for("Tab, Shift-Tab and Shift-F10 to reach the program", lambda: written("keys") == "a\t^[[Z^[[21;2~b")
    app.run_in_shell("sh -c 'echo yes > running; exec sleep 600'")
    wait_for("the program to start", lambda: written("running") == "yes")
    app.do("key ctrl-c")
    app.run_in_shell("echo yes > interrupted")
    wait_for("Ctrl-C to interrupt the program", lambda: written("interrupted") == "yes")
    step("Tab, Shift-Tab, Shift-F10 and Ctrl-C go to the program")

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

    app.do(f"key {MAIN_KEY}-b")
    app.do("wait 800")
    app.do(f"type localhost:{port}/page")
    app.do("key enter")
    wait_for("the page to load", lambda: "/page" in Pages.seen)
    wait_for("the page's script to run", lambda: "/ran" in Pages.seen)
    step("a browser pane loads a page and runs its script")
    app.do("wait 500")
    app.shot("browser")

    app.do(f"key {MAIN_KEY}-w")
    app.do("wait 500")
    app.run_in_shell("pwd > ~/five")
    wait_for("the shell beside the closed browser", lambda: written("five") != "")
    step("closing a pane gives the keyboard to its neighbour")

    app.run_in_shell("exit")
    app.do("wait 700")
    app.run_in_shell("stty size > ~/wide")
    wait_for("the last shell's size", lambda: written("wide") != "")
    assert int(written("wide").split()[1]) > 1.8 * columns, "the last pane did not grow"
    step("a shell that ends closes its pane, and the other grows")

    # Three panes for the next start: a shell above another, and a page.
    app.do(f"key {MAIN_KEY}-b")
    app.do("wait 500")
    app.do(f"type localhost:{port}/kept")
    app.do("key enter")
    wait_for("the second page to load", lambda: "/kept" in Pages.seen)
    app.do("key ctrl-shift-left")
    app.do(f"key {MAIN_KEY}-shift-d")
    app.run_in_shell("stty size > ~/before; echo $$ > ~/shell-before")
    wait_for("the lower shell to answer", lambda: written("shell-before") != "")
    app.quit()
    step("the app quits")


def check_restart(app: App, home: Path) -> None:
    written = reader(home)
    wait_for("the page to load again", lambda: "/kept" in Pages.seen)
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
    app.press_last(f"key {MAIN_KEY}-w")
    step("closing the last pane ends the app")


def check_empty(app: App, home: Path) -> None:
    written = reader(home)
    app.do("wait 1500")
    app.run_in_shell("stty size > ~/fresh")
    wait_for("a shell in the new window", lambda: written("fresh") != "")
    assert int(written("fresh").split()[1]) > 100, "it should have the window for itself"
    app.quit()
    step("after that the app starts with one new terminal")


def main() -> int:
    subprocess.run(["cargo", "build", "--locked", "--features", "driver"], cwd=ROOT, check=True)
    wavesrv = subprocess.run(
        ["bash", ROOT / "tools" / "dev" / "wavesrv-path.sh"], check=True, stdout=subprocess.PIPE, text=True
    ).stdout.strip()
    SHOTS.mkdir(parents=True, exist_ok=True)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # wavesrv's socket is in there, and its path must stay under 104 characters.
    short = None if os.name == "nt" else "/tmp"
    with tempfile.TemporaryDirectory(prefix="wn-ui-", dir=short) as directory:
        home = Path(directory).resolve()
        settings = home / ".config" / "waveterm-next" / "settings.json"
        settings.parent.mkdir(parents=True)
        # A shell without the settings of whoever runs this.
        shell = {} if os.name == "nt" else {"term:localshellpath": "/bin/sh"}
        settings.write_text(json.dumps({"telemetry:enabled": False} | shell))
        steps = [
            lambda app: check(app, home, server.server_port),
            lambda app: check_restart(app, home),
            lambda app: check_empty(app, home),
        ]
        for run in steps:
            Pages.seen.clear()
            app = App(home, wavesrv)
            try:
                run(app)
            except AssertionError as error:
                print(f"  FAILED  {error}", file=sys.stderr)
                if app.process.poll() is None:
                    app.shot("failed")
                return 1
            finally:
                if app.process.poll() is None:
                    app.process.kill()
                app.process.wait()
    return 0


if __name__ == "__main__":
    sys.exit(main())
