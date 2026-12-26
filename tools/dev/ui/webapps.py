"""Panes and windows on own pages: the tips, drawings, a program's virtual DOM,
Tsunami apps and the builder of them. What these pages show is not in the
pictures, as they are native views: how they look was seen in a browser."""

from __future__ import annotations

import json
import os
import platform
import sys
from pathlib import Path

from kit import BASH, EDIT_KEY, MAIN_KEY, Kit, wait_for
from web import Panes, Site

SETTINGS: dict = {
    # So that nothing is built, which would need the internet.
    "tsunami:gopath": "/nowhere/go",
    "term:localshellpath": BASH,
}


# Speaks with `wavesrv` as Wave's Go library for such programs does.
PROGRAM = r"""
import base64, json, os, socket, subprocess, sys, threading, time, uuid

token = os.environ["WAVETERM_JWT"]
claims = token.split(".")[1]
claims = json.loads(base64.urlsafe_b64decode(claims + "=" * (-len(claims) % 4)))
link = socket.socket(socket.AF_UNIX)
link.connect(os.path.expanduser(claims["sock"]))
lines = link.makefile("r")
seen = open("seen", "a", buffering=1)


def send(**message):
    link.sendall(json.dumps(message).encode() + b"\n")


def ask(command, data, route=""):
    asked = str(uuid.uuid4())
    send(command=command, reqid=asked, route=route, data=data, timeout=5000)
    while True:
        message = json.loads(lines.readline())
        if message.get("resid") == asked:
            assert not message.get("error"), message["error"]
            return message.get("data")
        answer(message)


drawn = 0


def answer(message):
    global drawn
    command, asked = message.get("command"), message.get("reqid")
    if command == "vdomrender":
        drawn += 1
        print("render", drawn, message["data"]["rendercontext"]["width"] > 100, file=seen)
        parts = [
            {"waveid": "root", "tag": "div", "props": {"style": {"padding": 16}}, "children": ["title", "picture"]},
            {"waveid": "title", "tag": "h1", "children": ["text"]},
            {"waveid": "text", "tag": "#text", "text": f"Drawn {drawn} times"},
            {"waveid": "picture", "tag": "img", "props": {"src": "vdom:///picture.svg"}},
        ]
        update = {"type": "backendupdate", "ts": 1, "blockid": message["data"]["blockid"]}
        root = [{"updatetype": "root", "vdomwaveid": "root"}]
        send(resid=asked, cont=True, data=update | {"renderupdates": root, "transferelems": parts[:2]})
        send(resid=asked, data=update | {"transferelems": parts[2:]})
    elif command == "vdomurlrequest":
        print("asked", message["data"]["url"], file=seen)
        picture = b'<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><circle r="9"/></svg>'
        headers = {"Content-Type": "image/svg+xml"}
        send(resid=asked, cont=True, data={"statuscode": 200, "headers": headers})
        send(resid=asked, data={"body": base64.b64encode(picture).decode()})


route = ask("authenticate", token, "$control")["routeid"]
made = subprocess.run(["wsh", "createblock", "vdom", f"vdom:route={route}"], capture_output=True, text=True)
pane = "feblock:" + made.stdout.split()[-1]
while drawn < 1:
    answer(json.loads(lines.readline()))
assert ask("waitforroute", {"routeid": pane, "waitms": 4000})
ask("vdomasyncinitiation", {"type": "asyncinitiationrequest", "ts": 1}, pane)


def end():
    while not os.path.exists("enough"):
        time.sleep(0.1)
    os._exit(0)


threading.Thread(target=end, daemon=True).start()
while True:
    answer(json.loads(lines.readline()))
"""

# In place of what a build makes of `app.go`.
BUILT = """#!{python}
import http.server, sys, threading

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        print(self.path, file=open("{seen}", "a"))
        self.send_response(200)
        self.send_header("content-type", "text/html")
        self.end_headers()
        self.wfile.write(b"<title>Built</title><h1>Built</h1>")

    def log_message(self, *_):
        pass

server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(f"[tsunami] listening at http://localhost:{{server.server_port}}", flush=True)
threading.Thread(target=server.serve_forever, daemon=True).start()
sys.stdin.read()
"""


def tips(panes: Panes) -> None:
    panes.wsh("createblock tips")
    panes.see("id:tips")
    panes.app.do("wait 300")
    panes.app.shot("webapps-tips")
    panes.wsh(f"deleteblock -b {panes.block('tips')}")
    panes.kit.step("the tips")


def drawings(panes: Panes) -> None:
    app, step, home = panes.app, panes.kit.step, panes.kit.home
    box = {"type": "rectangle", "id": "box", "x": 10, "y": 10, "width": 90, "height": 50}
    pushed = home / "pushed.json"
    pushed.write_text(json.dumps({"type": "excalidraw", "version": 2, "elements": [box]}))
    drawing = home / "drawing.excalidraw"
    panes.wsh("excalidraw ~/drawing.excalidraw")
    block = panes.block("excalidraw")
    said = panes.wsh(f"excalidraw push {block} ~/pushed.json")
    assert not said, said

    def stored() -> list:
        return json.loads(drawing.read_text())["elements"] if drawing.exists() else []

    wait_for("the pushed drawing to be stored", lambda: any(part["type"] == "rectangle" for part in stored()))
    app.do("wait 300")
    app.shot("webapps-excalidraw")
    step("what wsh draws is stored in the file")

    app.do("key ctrl-shift-right")
    (home / "graph.mmd").write_text("graph TD; A[Begin] --> B[End];\n")
    said = panes.wsh(f"excalidraw mermaid {block} ~/graph.mmd")
    assert not said, said
    wait_for("the Mermaid graph to be stored", lambda: any(part["type"] == "arrow" for part in stored()))
    step("a Mermaid graph becomes a drawing")
    panes.wsh(f"deleteblock -b {block}")


def virtual_dom(panes: Panes) -> None:
    if os.name == "nt":
        # Python has no such sockets there.
        return
    kit, app = panes.kit, panes.app
    (kit.home / "program.py").write_text(PROGRAM)
    app.run_in_shell(f"{sys.executable} program.py 2> trouble; echo done > over")
    wait_for("the program to draw again when it has news", lambda: "render 2 True" in kit.written("seen"))
    wait_for("its picture", lambda: "asked /picture.svg" in kit.written("seen"))
    app.do("wait 300")
    app.shot("webapps-vdom")
    (kit.home / "enough").touch()
    wait_for("the program to end", lambda: kit.written("over") == "done")
    assert not kit.written("trouble"), kit.written("trouble")
    wait_for("its pane to go", lambda: " vdom " not in panes.wsh("blocks list"))
    kit.step("a program draws with the virtual DOM, and its pane ends with it")


def cached(home: Path, app: str) -> Path:
    """Where `wavesrv` looks for the built program."""
    caches = home / ("Library/Caches" if sys.platform == "darwin" else ".cache")
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(platform.machine(), platform.machine())
    return caches / "waveterm" / "tsunami-build-cache" / "local" / f"{app}.{sys.platform}-{arch}"


def tsunami(panes: Panes) -> None:
    app, home, step = panes.app, panes.kit.home, panes.kit.step
    panes.wsh("createblock tsunami")
    app.do("wait 300")
    app.shot("webapps-tsunami-problem")
    panes.wsh(f"deleteblock -b {panes.block('tsunami')}")

    source = home / "waveapps" / "local" / "clock"
    source.mkdir(parents=True)
    (source / "app.go").write_text("package main\n")
    manifest = {"appmeta": {"title": "The Clock", "shortdesc": "Shows the time", "icon": "clock"}}
    (source / "manifest.json").write_text(json.dumps(manifest))
    if os.name == "nt":
        # What stands in for the built program is a script, and has to be an `.exe`.
        return
    program = cached(home, "clock")
    program.parent.mkdir(parents=True)
    program.write_text(BUILT.format(python=sys.executable, seen=home / "asked"))
    program.chmod(0o755)
    panes.wsh("createblock tsunami controller=tsunami tsunami:appid=local/clock")
    wait_for("the page of the app", lambda: "/?clientid=wave:" in panes.kit.written("asked"))
    app.do("wait 300")
    app.shot("webapps-tsunami")
    step("a Tsunami app runs in its pane")


def builder(panes: Panes) -> None:
    app, home, step = panes.app, panes.kit.home, panes.kit.step
    draft = home / "waveapps" / "draft" / "timer"
    published = home / "waveapps" / "local" / "timer" / "app.go"
    # By number: GPUI does not know the titles on X11.
    known = {window["id"] for window in app.do("windows")["windows"]}
    app.do(f"key {MAIN_KEY}-shift-b")
    wait_for("the builder", lambda: len(app.do("windows")["windows"]) > len(known))
    opened = next(window["id"] for window in app.do("windows")["windows"] if window["id"] not in known)
    app.do(f"target {opened}")
    panes.see('role:button label:"Create"')
    panes.see('role:button label:"clock"')
    app.do("type my timer")
    app.do("wait 200")
    app.shot("webapps-builder-apps")
    app.do(f"key {EDIT_KEY}-a")
    app.do("type timer")
    app.do("key enter")
    panes.see('role:status label:"No App to Preview"')
    app.do("wait 200")
    app.shot("webapps-builder-new")

    app.do('click role:tab label:"Code"')
    app.do("wait 300")
    app.do("type package main // mine")
    app.do("wait 200")
    app.shot("webapps-builder-code")
    app.do(f"key {MAIN_KEY}-s")
    wait_for(
        "the code to be stored", lambda: (draft / "app.go").exists() and "// mine" in (draft / "app.go").read_text()
    )
    app.do('click role:tab label:"Preview"')
    panes.see('role:status label:"Build Error"')
    app.do("wait 300")
    app.shot("webapps-builder-error")
    step("the builder makes an app, stores its code and says why it does not build")

    app.do('click role:tab label:"Config/Data"')
    app.do("wait 300")
    app.shot("webapps-builder-data")
    (draft / "static").mkdir(exist_ok=True)
    (draft / "static" / "picture.png").write_text("x")
    (draft / "static" / "tw.css").write_text("")
    app.do('click role:tab label:"Files"')
    panes.see('role:listitem label:"picture.png"')
    app.shot("webapps-builder-files")
    app.do('click role:button label:"Publish App"')
    panes.see('role:button label:"Publish"')
    app.do("wait 300")
    app.shot("webapps-builder-publish")
    app.do('click role:button label:"Publish"')
    wait_for("the published app", lambda: published.exists() and "// mine" in published.read_text())
    app.do("wait 300")
    app.shot("webapps-builder-published")
    step("its files are listed, and it is published")

    if sys.platform != "darwin":
        # Elsewhere the driver leaves no window in front.
        return
    # The menu is for the window in front, and not for the one behind it.
    app.do("key cmd-shift-r" if MAIN_KEY == "cmd" else "key ctrl-shift-r")
    wait_for("the builder to begin again", lambda: app.do('find role:listitem label:"picture.png"')["count"] == 0)
    panes.see('role:status label:"Build Error"')
    step("Reload reaches the builder")


def scenario(kit: Kit) -> None:
    site = Site()
    try:
        app = kit.start()
        app.do("wait 1500")
        panes = Panes(kit, site)
        tips(panes)
        drawings(panes)
        virtual_dom(panes)
        tsunami(panes)
        builder(panes)
        app.quit()
    finally:
        site.server.shutdown()
