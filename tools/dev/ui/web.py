"""The browser and the panes that are pages: controls, metadata, search,
bookmarks, errors, `wsh web`."""

from __future__ import annotations

import contextlib
import http.server
import json
import socket
import threading
from urllib.parse import urlsplit

from kit import BASH, MAIN_KEY, Kit, wait_for


def unused_port() -> int:
    """Nobody listens there. WebKit on Linux says nothing about a low one, which
    it never asks."""
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


SETTINGS: dict = {
    "web:defaultsearch": f"http://localhost:{unused_port()}/find?q={{query}}",
    "term:localshellpath": BASH,
}

PAGES = {
    "/one": "<title>One</title><h1>First</h1><p>A needle, a <b>nee</b>dle and a NEEDLE.</p>"
    "<script>fetch('/ran')</script>",
    "/two": "<title>Two</title><h1>Second</h1><a href=/one>back to the first</a>",
    "/moves": "<title>Moves</title><script>history.pushState({}, '', '/moved')</script>",
    "/opens": "<title>Opens</title><h1>Opener</h1><script>window.open('/opened')</script>",
    "/opened": "<title>Opened</title><h1>Opened</h1>",
    "/storage": "<title>Storage</title><script>fetch('/stored-' + (localStorage.kept ?? 'nothing'));"
    "localStorage.kept = 'something'</script>",
    "/ipc": "<title>IPC</title><script>fetch('/ipc-' + ('ipc' in window || !!window.webkit?.messageHandlers?.ipc))"
    "</script>",
}


class Site:
    """Answers with the pages above, and remembers who asked for what."""

    def __init__(self) -> None:
        self.asked: list[tuple[str, str]] = []
        site = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                path = urlsplit(self.path).path
                site.asked.append((path, self.headers.get("user-agent", "")))
                self.send_response(200)
                self.send_header("content-type", "text/html")
                self.end_headers()
                self.wfile.write(PAGES.get(path, "<title>Other</title><h1>Other</h1>").encode())

            def log_message(self, *_: object) -> None:
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def wait(self, path: str) -> str:
        """Until somebody asks for it; gives the user agent and forgets it."""
        wait_for(f"a request for {path}", lambda: any(asked == path for asked, _ in self.asked))
        agent = next(agent for asked, agent in self.asked if asked == path)
        self.asked = [request for request in self.asked if request[0] != path]
        return agent


class Panes:
    """A shell on the left with `wsh`, and what is asked with it."""

    def __init__(self, kit: Kit, site: Site) -> None:
        self.kit, self.app, self.site, self.asked = kit, kit.app, site, 0

    def key(self, key: str) -> None:
        self.app.do(f"key {MAIN_KEY}-{key}")

    def press(self, target: str) -> None:
        """A button that works only once the page has told so."""

        def is_pressed() -> bool:
            try:
                self.app.do(f"click {target}")
            except AssertionError as error:
                if "is disabled" not in str(error):
                    raise
                return False
            return True

        wait_for(f"{target} to work", is_pressed)

    def wsh(self, arguments: str) -> str:
        """Leaves the keyboard in the shell."""
        self.asked += 1
        self.app.do("key ctrl-shift-1")
        self.app.run_in_shell(f"wsh {arguments} > ~/answer 2>&1; mv ~/answer ~/answer-{self.asked}")
        answer = self.kit.home / f"answer-{self.asked}"
        texts: list[str] = []

        def is_read() -> bool:
            # On Windows nobody can read it while it gets its name.
            with contextlib.suppress(FileNotFoundError, PermissionError):
                texts.append(answer.read_text())
            return bool(texts)

        wait_for(f"wsh {arguments}", is_read)
        return texts[0].strip()

    def blocks(self, view: str) -> list[str]:
        rows = [row.split() for row in self.wsh("blocks list").splitlines()[1:]]
        return [row[0] for row in rows if row[3] == view]

    def block(self, view: str) -> str:
        """The only block of a kind."""
        (block,) = self.blocks(view)
        return block

    def meta(self, block: str) -> dict:
        return json.loads(self.wsh(f"getmeta -b {block}"))

    def wait_for_meta(self, block: str, key: str, value: object) -> None:
        wait_for(f"{key} = {value} of {block}", lambda: self.meta(block).get(key) == value)

    def load(self, path: str) -> None:
        self.app.do("key ctrl-shift-right")
        self.key("l")
        self.app.do(f"type localhost:{self.site.port}{path}")
        self.app.do("key enter")

    def is_there(self, what: str) -> bool:
        return self.app.do(f"find {what}")["count"] > 0

    def see(self, what: str) -> None:
        wait_for(what, lambda: self.is_there(what))


def controls(panes: Panes) -> None:
    app, site, step = panes.app, panes.site, panes.kit.step
    button = 'role:button label:"web"'
    if panes.is_there(button):
        app.do(f"click {button}")
    else:
        panes.key("b")
    app.do("wait 500")
    app.do(f"type localhost:{site.port}/one")
    app.do("key enter")
    assert "Mobile" not in site.wait("/ran")
    app.shot("web-page")
    panes.key("l")
    app.do(f"type localhost:{site.port}/two")
    app.do("key enter")
    site.wait("/two")
    panes.press('role:button label:"Back"')
    panes.press('role:button label:"Forward"')
    app.do("wait 300")
    app.do('click role:button label:"Reload"')
    site.wait("/two")
    step("address, back, forward and reload")

    panes.load("/one")
    site.wait("/ran")
    # The app hears of a new page a moment after it runs, and then ends a search.
    app.do("wait 300")
    panes.key("f")
    app.do("type needle")
    panes.see('role:status label:"1/3"')
    app.do("key enter")
    panes.see('role:status label:"2/3"')
    app.do("key shift-enter")
    app.do("key shift-enter")
    panes.see('role:status label:"3/3"')
    app.shot("web-find")
    app.do("key escape")
    app.do("wait 100")
    assert not panes.is_there("id:find"), "Escape should have closed the search"
    step("a search in the page counts and steps")


def metadata(panes: Panes) -> None:
    app, site, step = panes.app, panes.site, panes.kit.step
    web = panes.block("web")
    here = f"http://localhost:{site.port}"
    assert panes.wsh(f"web get -b {web} h1") == "<h1>First</h1>"
    assert panes.wsh(f"web get -b {web} --all --inner b,h1") == "First\nnee"
    assert "selector" in panes.wsh(f"web get -b {web} '['")
    step("wsh reads elements of the page")

    panes.wsh(f"setmeta -b {web} url={here}/moves")
    panes.wait_for_meta(web, "url", f"{here}/moved")
    step("the page follows its metadata, and they follow the page")

    panes.wsh(f"setmeta -b {web} url={here}/two")
    site.wait("/two")
    panes.wsh(f"setmeta -b {web} web:useragenttype=mobile:iphone")
    assert "iPhone" in site.wait("/two")
    panes.see('role:image label:"Mobile User Agent: iPhone"')
    app.shot("web-mobile")
    panes.wsh(f"setmeta -b {web} web:useragenttype=null")
    assert "iPhone" not in site.wait("/two")
    panes.wsh(f"setmeta -b {web} web:hidenav=true web:zoom=1.5")
    app.do("wait 300")
    app.shot("web-hidden-navigation")
    panes.wsh(f"setmeta -b {web} web:hidenav=null web:zoom=null")
    step("mobile user agent, hidden navigation and zoom")

    panes.load("/storage")
    site.wait("/stored-nothing")
    app.do("wait 300")
    panes.key("r")
    site.wait("/stored-something")
    panes.wsh(f"setmeta -b {web} web:partition=other")
    site.wait("/stored-nothing")
    panes.wsh(f"setmeta -b {web} web:partition=null")
    site.wait("/stored-something")
    step("partitions keep their own storage")

    panes.load("/ipc")
    site.wait("/ipc-false")
    step("a page has no way to send the app anything")


def errors(panes: Panes) -> None:
    app, site, step = panes.app, panes.site, panes.kit.step
    app.do("key ctrl-shift-right")
    panes.key("l")
    app.do("type nothing here")
    app.do("key enter")
    panes.see("role:alert")
    app.do("wait 300")
    app.shot("web-error")
    panes.load("/two")
    site.wait("/two")
    step("what cannot be loaded says why, and typing words searches")


def bookmarks(panes: Panes) -> None:
    app, site, step = panes.app, panes.site, panes.kit.step
    app.do("key ctrl-shift-right")
    panes.key("o")
    app.do("wait 400")
    app.shot("web-no-bookmarks")
    app.do("key escape")
    url = f"http://localhost:{site.port}"
    marks = {
        "bookmark@one": {"url": f"{url}/one", "title": "The first page", "display:order": 1},
        "bookmark@two": {"url": f"{url}/two", "title": "Another page", "icon": "star", "iconcolor": "#fb0"},
        "bookmark@three": {"url": f"{url}/three", "display:order": 3},
    }
    (panes.kit.config / "bookmarks.json").write_text(json.dumps(marks))
    app.do("wait 700")
    panes.key("o")
    panes.see('role:listboxoption label:"Another page"')
    app.do("type first")
    app.do("wait 300")
    app.shot("web-bookmarks")
    app.do("key enter")
    site.wait("/one")
    step("bookmarks are found and opened")


def windows(panes: Panes) -> None:
    site, step = panes.site, panes.kit.step
    panes.load("/opens")
    site.wait("/opened")
    urls = {panes.meta(block)["url"] for block in panes.blocks("web")}
    assert urls == {f"http://localhost:{site.port}{path}" for path in ["/opens", "/opened"]}, urls
    step("a new window is another pane")
    panes.app.shot("web-window")


def scenario(kit: Kit) -> None:
    site = Site()
    try:
        app = kit.start()
        app.do("wait 1500")
        panes = Panes(kit, site)
        controls(panes)
        metadata(panes)
        errors(panes)
        bookmarks(panes)
        windows(panes)
        app.quit()
    finally:
        site.server.shutdown()
