"""The flight recorder: a crash of the app, one of `wavesrv` and a problem that
the user describes become reports, which are shown before they are sent. The
crashes are real. GitHub is not: a script stands for `gh`."""

from __future__ import annotations

import json
import os
import signal
import subprocess

from kit import BASH, PATIENCE, Kit, wait_for

REPO = "a/b"
SETTINGS: dict = {"term:localshellpath": BASH, "debug:reports": "ask", "debug:reportrepo": REPO}

GH = """#!/bin/sh
cd {home}/github || exit 9
echo "$3 $4" >> calls
number=$(( $(ls | grep -c '^issue-') + 1 ))
case "$3 $4" in
    "POST repos/a/b/issues")
        cat > new && mv new "issue-$number"
        echo '{{"number": '$number', "state": "open", "html_url": "https://github.com/a/b/issues/'$number'"}}' ;;
    "GET repos/a/b/issues"*) echo '[]' ;;
    "GET search/"*) echo '{{"items": []}}' ;;
    *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
esac
"""


def scenario(kit: Kit) -> None:
    if os.name == "nt":
        # A script cannot stand for `gh.exe`, and there are no signals to send.
        return kit.step("skipped: it needs signals")
    github = kit.home / "github"
    github.mkdir()
    gh = kit.home / "gh"
    gh.write_text(GH.format(home=kit.home))
    gh.chmod(0o700)
    step = kit.step

    def start():
        app = kit.start(BLACKBOX_GH=str(gh))
        app.do("wait 1500")
        return app

    def find(target: str) -> list[dict]:
        return app.do(f"find {target}")["elements"]

    def appears(target: str) -> None:
        wait_for(target, lambda: find(target))

    def reports() -> list[dict]:
        files = kit.home.rglob("blackbox/reports/*/report.json")
        return sorted((json.loads(file.read_text()) for file in files), key=lambda report: report["at"])

    def issues() -> list[dict]:
        return [json.loads(file.read_text()) for file in sorted(github.glob("issue-*"))]

    app = start()
    app.run_in_shell("wsh createblock debug; echo $? > created")
    wait_for("the block", lambda: kit.written("created") == "0")
    appears('role:figure label:"Memory, MB"')
    app.do("wait 500")
    app.shot("debug-performance")
    step("the numbers of this run are there")

    app.do('click role:tab label:"Trail"')
    app.do("wait 300")
    app.do('click role:checkbox label:"Log"')
    app.do("wait 300")
    app.shot("debug-trail")
    app.do('click role:button label:"Report a Problem…"')
    app.do("wait 300")
    app.do("type The cursor is gone")
    app.shot("debug-problem")
    app.do('click role:button label:"Make Report"')
    appears('role:list-item label:"The cursor is gone"')
    app.do("wait 500")
    app.shot("debug-report")
    report = reports()[-1]
    assert report["kind"] == "asked", report["kind"]
    assert report["threads"], "nobody knows what the app did"
    assert not issues(), "it was sent without a question"
    app.do('click role:button label:"Send to GitHub"')
    wait_for("the issue", lambda: issues())
    appears('role:button label:"Open Issue"')
    assert issues()[0]["title"] == "The cursor is gone", issues()[0]["title"]
    step("a problem in the user's words is shown first, and sent on a click")

    servers = subprocess.run(
        ["pgrep", "-P", str(app.process.pid), "wavesrv"], stdout=subprocess.PIPE, text=True, check=True
    )
    os.kill(int(servers.stdout.split()[0]), signal.SIGABRT)
    wait_for("the report of wavesrv", lambda: reports()[-1]["program"].get("part") == "wavesrv")
    report = reports()[-1]
    assert report["cause"]["reason"] == "SIGABRT", report["cause"]
    assert report["threads"][0]["frames"], "without its stack"
    step("a crash of wavesrv is a report too, with its stack")

    app.do("wait 1000")
    # Rust lets a SIGSEGV pass that no bad address comes with.
    app.process.send_signal(signal.SIGABRT)
    app.process.wait(PATIENCE)
    wait_for("the report of the app", lambda: reports()[-1]["program"].get("part") is None)
    report = reports()[-1]
    assert (report["kind"], report["cause"]["reason"]) == ("crash", "SIGABRT"), report["cause"]
    known = [frame["function"] for thread in report["threads"] for frame in thread["frames"] if frame.get("function")]
    assert any("waveterm::main" in name for name in known), "the stack has no names"

    app = start()
    appears('role:dialog label:"Wave quit unexpectedly"')
    app.do("wait 500")
    app.shot("debug-offer")
    before = len(issues())
    app.do('click role:button label:"Send Report"')
    wait_for("the issue of the crash", lambda: len(issues()) > before)
    appears('role:button label:"Open Issue"')
    app.shot("debug-sent")
    issue = issues()[-1]
    assert "SIGABRT" in issue["title"] + issue["body"], issue["title"]
    assert str(kit.home) not in issue["body"], "a private path is in the issue"
    step("after a crash the next start asks, and sends the report")
    app.do("key escape")
    app.quit()
    left = [file for file in kit.home.rglob("blackbox/sessions/*/session.json")]
    wait_for("the guard to end", lambda: not [file for file in left if file.exists()])
