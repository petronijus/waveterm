"""Updates of a packaged app: a server with releases of its own, signed with a
key made here. No network, somebody else's signature, an old release under a new
name and a file that is cut short leave the app as it is; a good one is put in
place when the app quits, or by a restart. What the user may not replace is only
told about."""

from __future__ import annotations

import base64
import contextlib
import hashlib
import http.server
import json
import os
import shutil
import sys
import threading
from pathlib import Path

from kit import ROOT, App, Kit, wait_for

sys.path.insert(0, str(ROOT / "tools" / "package"))
import linux
import macos
from common import MACHINE, SYSTEM, Package, version

SETTINGS: dict = {"autoupdate:enabled": True, "autoupdate:installonquit": True}
END = {"macos": ".zip", "linux": ".tar.gz", "windows": ".zip"}[SYSTEM]


class Key:
    """Signs as minisign does (Ed25519 of RFC 8032 over BLAKE2b), so that the
    check needs no program and no key of anybody."""

    P = 2**255 - 19
    ORDER = 2**252 + 27742317777372353535851937790883648493
    D = -121665 * pow(121666, -1, P) % P
    BASE = (
        15112221349535400772501151409588531511454012693041857206046113283949847762202,
        46316835694926478169428394003475163141307993866256225615783033603165251855960,
    )

    def __init__(self) -> None:
        digest = hashlib.sha512(os.urandom(32)).digest()
        scalar = int.from_bytes(digest[:32], "little")
        self.secret, self.prefix = scalar & (2**254 - 8) | 2**254, digest[32:]
        self.number = os.urandom(8)
        self.point = self.times(self.secret)

    def times(self, factor: int) -> bytes:
        def add(a: tuple[int, int], b: tuple[int, int]) -> tuple[int, int]:
            (x1, y1), (x2, y2), p = a, b, self.P
            both = self.D * x1 * x2 * y1 * y2 % p
            return (x1 * y2 + x2 * y1) * pow(1 + both, -1, p) % p, (y1 * y2 + x1 * x2) * pow(1 - both, -1, p) % p

        result, power = (0, 1), self.BASE
        while factor:
            if factor & 1:
                result = add(result, power)
            power, factor = add(power, power), factor >> 1
        x, y = result
        return (y | (x & 1) << 255).to_bytes(32, "little")

    def sign(self, message: bytes) -> bytes:
        def number(*parts: bytes) -> int:
            return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little") % self.ORDER

        once = number(self.prefix, message)
        point = self.times(once)
        answer = (once + number(point, self.point, message) * self.secret) % self.ORDER
        return point + answer.to_bytes(32, "little")

    def public(self) -> str:
        return base64.b64encode(b"Ed" + self.number + self.point).decode()

    def signature(self, content: bytes, comment: str) -> bytes:
        signature = self.sign(hashlib.blake2b(content).digest())
        whole = base64.b64encode(self.sign(signature + comment.encode())).decode()
        first = base64.b64encode(b"ED" + self.number + signature).decode()
        return f"untrusted comment: a test\n{first}\ntrusted comment: {comment}\n{whole}\n".encode()


class Releases:
    """Stands in for GitHub: one release at a time."""

    def __init__(self) -> None:
        self.files: dict[str, bytes] = {}
        self.listed: list[dict] = []
        releases = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                name = self.path.rsplit("/", 1)[1]
                content = json.dumps(releases.listed).encode() if name == "releases" else releases.files.get(name)
                self.send_response(200 if content else 404)
                self.send_header("content-length", str(len(content or b"")))
                self.end_headers()
                # The app may hang up on a file that it does not want.
                with contextlib.suppress(ConnectionError):
                    self.wfile.write(content or b"")

            def log_message(self, *_: object) -> None:
                pass

        # Its port is taken, but nobody answers until open().
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler, bind_and_activate=False)
        self.server.server_bind()
        self.address = f"http://127.0.0.1:{self.server.server_address[1]}"

    def open(self) -> None:
        self.server.server_activate()
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self) -> None:
        if self.listed:
            self.server.shutdown()
        self.server.server_close()

    def offer(self, version: str, content: bytes, signature: bytes, size: int | None = None) -> None:
        name = Package(version, SYSTEM, MACHINE).file(END).name
        self.files = {name: content, f"{name}.minisig": signature}
        sizes = {name: size or len(content), f"{name}.minisig": len(signature)}
        self.listed = [
            {
                "tag_name": f"v{version}",
                "name": f"Wave {version}",
                "html_url": f"{self.address}/page",
                "draft": False,
                "prerelease": False,
                "assets": [
                    {"name": name, "size": size, "browser_download_url": f"{self.address}/{name}"}
                    for name, size in sizes.items()
                ],
            }
        ]


def pack(kit: Kit, version: str) -> tuple[Path, Path]:
    """The debug build as a package that says it is `version`: the program to
    start, and the file of the release."""
    package = Package(version, SYSTEM, MACHINE, kit.home / "packages" / version, is_debug=True)
    package.out.mkdir(parents=True)
    program = ROOT / "target" / "debug" / package.program
    server = Path(kit.wavesrv)
    own = {"macos": "darwin", "linux": "linux", "windows": "windows"}[SYSTEM]

    def collect(resources: Path, kind: str) -> None:
        (resources / "bin").mkdir(parents=True)
        for file in [server, *server.parent.glob(f"wsh-*-{own}.{MACHINE}*")]:
            shutil.copy2(file, resources / "bin")
        (resources / "package").write_text(kind)
        (resources / "version").write_text(version)

    if SYSTEM == "macos":
        app = macos.bundle(package, program, collect)
        macos.archive(app, package.file(END))
        return app / "Contents" / "MacOS" / package.program, package.file(END)
    tree = package.out / "waveterm"
    tree.mkdir()
    shutil.copy2(program, tree)
    collect(tree, "tar" if SYSTEM == "linux" else "zip")
    return tree / package.program, linux.tarball(package, tree) if SYSTEM == "linux" else tree / "version"


def scenario(kit: Kit) -> None:
    os.environ.pop(macos.IDENTITY, None)
    releases, key = Releases(), Key()
    try:
        check(kit, releases, key)
    finally:
        # One that started itself again is nobody's child; it ends with its input.
        if kit.app and kit.app.process.stdin and kit.app.process.poll() is not None:
            kit.app.process.stdin.close()
        releases.close()


def check(kit: Kit, releases: Releases, key: Key) -> None:
    step, current = kit.step, version()
    directory = kit.home / "Applications"
    packed, _ = pack(kit, current)
    # The bundle, or the directory.
    whole = packed.parents[2] if SYSTEM == "macos" else packed.parent
    directory.mkdir()
    whole.rename(directory / whole.name)
    installed = directory / whole.name
    program = installed / packed.relative_to(whole)
    # A package has the directories of Wave itself.
    kit.config = kit.config.rename(kit.config.with_name("waveterm"))
    data = (
        kit.home
        / {
            "macos": "Library/Application Support/waveterm",
            "linux": ".local/share/waveterm",
            "windows": "AppData/Local/waveterm/Data",
        }[SYSTEM]
    )
    log = data / "waveapp.log"
    channels = iter(range(100))

    def start() -> App:
        return kit.start(program, WAVETERM_UPDATES=f"{releases.address}/releases", WAVETERM_UPDATE_KEY=key.public())

    def look_again() -> None:
        """Another channel is looked at right away, and a release without a
        prerelease is in every one."""
        file = kit.config / "settings.json"
        settings = json.loads(file.read_text()) | {"autoupdate:channel": f"test{next(channels)}"}
        file.write_text(json.dumps(settings))

    def installed_version() -> str:
        return (installed / ("Contents/Resources" if SYSTEM == "macos" else "") / "version").read_text()

    def banner(app: App, label: str) -> bool:
        return bool(app.do(f'find role:button label:"{label}"')["elements"])

    def refused(what: str, why: str) -> None:
        seen = log.read_text().count("no update:")
        look_again()
        wait_for(what, lambda: log.read_text().count("no update:") > seen)
        last = [line for line in log.read_text().splitlines() if "no update:" in line][-1]
        assert why in last, f"{what} gave the wrong reason: {last}"
        assert not banner(app, "Update"), f"{what} is offered"
        assert not list((data / "updates").glob(f"*{END}")), f"{what} left its file"

    app = start()
    wait_for("the log of a failed look", lambda: log.exists() and "no answer from" in log.read_text())
    app.do("wait 500")
    app.run_in_shell("echo works > offline")
    wait_for("the shell", lambda: kit.written("offline") == "works")
    assert not banner(app, "Update"), "an update without a network"
    step("without a network the app works and says nothing")

    if SYSTEM == "windows":
        content = b"a file that is not fetched"
        releases.offer("9.9.9", content, key.signature(content, "x"))
        releases.open()
        look_again()
        wait_for("the banner", lambda: banner(app, "Update"))
        app.shot("update-news")
        app.quit()
        return step("a copy that somebody unpacked is only told about the release")

    _, file = pack(kit, "9.9.9")
    content, name = file.read_bytes(), file.name
    releases.offer("9.9.9", content, Key().signature(content, name))
    releases.open()
    refused("an update signed by somebody else", "is not signed by us")
    changed = content[:-1] + bytes([content[-1] ^ 1])
    releases.offer("9.9.9", changed, key.signature(content, name))
    refused("an update that was changed", "is not signed by us")
    releases.offer("9.9.9", content, key.signature(content, name.replace("9.9.9", current)))
    refused("an old release under a new name", "the signature is for")
    releases.offer("9.9.9", content[: len(content) // 2], key.signature(content, name), len(content))
    refused("a file that is cut short", "the download has only")
    step("a wrong signature, a changed, renamed or short file are refused")

    releases.offer("9.9.9", content, key.signature(content, name))
    look_again()
    wait_for("the banner", lambda: banner(app, "Update"))
    app.do("wait 300")
    app.shot("update-ready")
    app.do('click role:button label:"Update"')
    wait_for("the question", lambda: banner(app, "Later"))
    app.do("wait 400")
    app.shot("update-question")
    app.do('click role:button label:"Later"')
    assert installed_version() == current, "it was installed while the app runs"
    app.quit()
    assert installed_version() == "9.9.9", "quitting did not install it"
    step("a good one is offered, and installed when the app quits")

    _, file = pack(kit, "9.9.10")
    content = file.read_bytes()
    releases.offer("9.9.10", content, key.signature(content, file.name))
    app = start()
    wait_for("the next update", lambda: banner(app, "Update"))
    app.do('click role:button label:"Update"')
    wait_for("the question", lambda: banner(app, "Restart"))
    app.do("wait 400")
    app.press_last('click role:button label:"Restart"')
    # What was not read of the old program's answers.
    wait_for("the new program", lambda: '"windows"' in ask(app, "windows"))
    assert installed_version() == "9.9.10", "the restart did not install it"
    app.do("wait 1000")
    app.run_in_shell("echo again > restarted")
    wait_for("a shell in the new program", lambda: kit.written("restarted") == "again")
    ask(app, "quit")
    assert app.process.stdout
    app.process.stdout.read()
    step("a restart puts the next one in place and starts it")

    releases.offer("9.9.11", content, key.signature(content, "x"))
    directory.chmod(0o555)
    try:
        app = start()
        wait_for("the news", lambda: banner(app, "Update"))
        app.quit()
    finally:
        directory.chmod(0o755)
    assert installed_version() == "9.9.10", "it was replaced without the right to"
    step("a copy that the user may not replace is only told about the release")


def ask(app: App, command: str) -> str:
    assert app.process.stdin and app.process.stdout
    app.process.stdin.write(command + "\n")
    app.process.stdin.flush()
    return app.process.stdout.readline()
