"""What the scenarios beside this file share: the running application, a page
server and waiting. See `tools/dev/ui-check.py`."""

from __future__ import annotations

import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SHOTS = ROOT / "target" / "ui"
MAIN_KEY = "cmd" if sys.platform == "darwin" else "alt"
# Of the system: copy, select all.
EDIT_KEY = "cmd" if sys.platform == "darwin" else "ctrl"
PATIENCE = 15.0
# Milliseconds that a button is held.
PRESS = 80


def git_bash(name: str) -> str:
    """Git's own: `bash` alone can be the one of WSL."""
    git = shutil.which("git")
    assert git, "Git for Windows is missing"
    return str(Path(git).parents[1] / "bin" / f"{name}.exe")


# What is typed is written for these. Wave gives `wsh` to the first one only.
BASH = git_bash("bash") if os.name == "nt" else "/bin/bash"
SH = git_bash("sh") if os.name == "nt" else "/bin/sh"


class App:
    def __init__(self, home: Path, wavesrv: str, program: Path | None, variables: dict[str, str]) -> None:
        name = "waveterm.exe" if os.name == "nt" else "waveterm"
        env = os.environ | {
            "GPUI_KIT_DRIVER": "stdin",
            "GPUI_KIT_DRIVER_SIZE": "1200x760",
            "HOME": str(home),
            "USERPROFILE": str(home),
            "LOCALAPPDATA": str(home / "AppData" / "Local"),
            "WAVESRV": wavesrv,
            "PS1": "$ ",
        }
        # Directories and SSH keys of whoever runs this.
        for real in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "SSH_AUTH_SOCK"]:
            env.pop(real, None)
        if program:
            # A packaged one, which has a server of its own.
            env.pop("WAVESRV")
        self.process = subprocess.Popen(
            [program or ROOT / "target" / "debug" / name],
            env=env | variables,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def do(self, command: str) -> dict:
        """Sends one command of the driver. Its own `click` presses and lets go
        at once; ours takes as long as a hand, so that what closes or moves on
        the press shows."""
        name, _, target = command.partition(" ")
        if name != "click" or " count=" in target:
            return self.ask(command)
        pressed = self.ask(f"down {target}")
        self.ask(f"wait {PRESS}")
        # Where it was pressed: the element may have another name by now.
        options = [word for word in target.split() if word in ("right", "middle") or word.startswith("mods=")]
        return pressed | self.ask(" ".join([f"up {pressed['x']} {pressed['y']}", *options]))

    def ask(self, command: str) -> dict:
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
        # Git Bash may lose the first key after its console got another size for
        # the first time, in any terminal: here that is a space.
        if os.name == "nt":
            self.do("key space")
        self.do(f"type {line}")
        self.do("key enter")

    def quit(self) -> None:
        self.press_last(f"key {MAIN_KEY}-q")

    def close_last(self, command: str) -> None:
        """Closes the last window, which ends the app everywhere but on macOS."""
        if sys.platform != "darwin":
            return self.press_last(command)
        self.do(command)
        wait_for("the last window to close", lambda: not self.do("windows")["windows"])
        self.press_last("quit")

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

    seen: set[str]

    def do_GET(self) -> None:
        self.seen.add(self.path)
        self.send_response(200)
        self.send_header("content-type", "text/html")
        self.end_headers()
        self.wfile.write(b"<title>Test page</title><h1>Hello</h1><script>fetch('/ran')</script>")

    def log_message(self, *_: object) -> None:
        pass


class Kit:
    """One scenario's home, and the app in it."""

    def __init__(self, name: str, home: Path, wavesrv: str, port: int) -> None:
        self.name, self.home, self.wavesrv, self.port = name, home, wavesrv, port
        self.config = home / ".config" / "waveterm-dev"
        self.app: App | None = None
        data = {
            "darwin": "Library/Application Support/waveterm-dev",
            "win32": "AppData/Local/waveterm-dev/Data",
        }.get(sys.platform, ".local/share/waveterm-dev")
        # Wave's store, there once the app has started. A search for it would
        # stumble over what an app that has just ended is still clearing up.
        self.store = home / data / "db" / "waveterm.db"
        # For every start of the app.
        self.variables: dict[str, str] = {}

    def start(self, program: Path | None = None, **variables: str) -> App:
        """Starts the app, again after it ended; `program` is not the one that
        cargo just built."""
        assert self.app is None or self.app.process.poll() is not None, "the app still runs"
        self.app = App(self.home, self.wavesrv, program, self.variables | variables)
        return self.app

    def written(self, name: str) -> str:
        """What a shell wrote into a file in the home."""
        path = self.home / name
        return path.read_text().strip() if path.exists() else ""

    def step(self, text: str) -> None:
        print(f"  ok  {self.name}: {text}", flush=True)


def run(name: str, settings: dict, scenario, wavesrv: str) -> str:
    """Runs one scenario in a home of its own. Returns what failed, if anything."""

    class OwnPages(Pages):
        seen: set[str] = set()  # noqa: RUF012 (one server per scenario)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), OwnPages)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    # wavesrv's socket is in there, and its path must stay under 104 characters.
    short = None if os.name == "nt" else "/tmp"
    with tempfile.TemporaryDirectory(prefix="wn-ui-", dir=short, ignore_cleanup_errors=True) as directory:
        kit = Kit(name, Path(directory).resolve(), wavesrv, server.server_port)
        kit.pages = OwnPages.seen
        kit.config.mkdir(parents=True)
        # A shell without the settings of whoever runs this.
        shell = {"term:localshellpath": SH}
        # Wave's homepage is on the internet.
        # The debug build on a busy computer can be slow enough for a report, and
        # its dialog would lie over what a scenario looks at.
        common = {
            "debug:reports": "never",
            "telemetry:enabled": False,
            "app:confirmquit": False,
            "web:defaulturl": "about:blank",
        }
        (kit.config / "settings.json").write_text(json.dumps(common | shell | settings))
        try:
            scenario(kit)
        except (AssertionError, OSError, subprocess.CalledProcessError) as error:
            # Another kind is a mistake in the scenario, and ends the whole check.
            if kit.app and kit.app.process.poll() is None:
                kit.app.shot(f"{name}-failed")
            for log in kit.home.rglob("waveapp.log"):
                shutil.copy2(log, SHOTS / f"{name}-failed.log")
            return str(error) or "an assertion without a message"
        finally:
            if kit.app and kit.app.process.poll() is None:
                kit.app.process.kill()
                kit.app.process.wait()
            server.shutdown()
    return ""
