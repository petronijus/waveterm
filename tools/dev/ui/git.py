"""The git pane, with a real repository and its remote: staging, whole files
and pieces, discarding, committing, branches, stashes, the history, diffs, and
a push over HTTP that needs a name and a token."""

from __future__ import annotations

import base64
import http.server
import json
import os
import subprocess
import threading
from pathlib import Path

from kit import BASH, Kit, wait_for

# `wsh` needs a shell that Wave knows how to set up.
SETTINGS: dict = {"term:localshellpath": BASH}

LOGIN = "Basic " + base64.b64encode(b"tester:not-a-secret").decode()


class Remote(http.server.BaseHTTPRequestHandler):
    """Git's own server for HTTP, behind a login."""

    root: str

    def serve(self) -> None:
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.headers.get("authorization") != LOGIN:
            self.send_response(401)
            self.send_header("www-authenticate", 'Basic realm="test"')
            self.end_headers()
            return
        path, _, query = self.path.partition("?")
        env = os.environ | {
            "GIT_PROJECT_ROOT": self.root,
            "GIT_HTTP_EXPORT_ALL": "1",
            "REMOTE_USER": "tester",
            "REQUEST_METHOD": self.command,
            "PATH_INFO": path,
            "QUERY_STRING": query,
            "CONTENT_TYPE": self.headers.get("content-type", ""),
            "CONTENT_LENGTH": str(len(body)),
        }
        answer = subprocess.run(["git", "http-backend"], input=body, env=env, stdout=subprocess.PIPE, check=True).stdout
        head, _, content = answer.partition(b"\r\n\r\n")
        headers = [line.split(": ", 1) for line in head.decode().split("\r\n")]
        self.send_response(int(dict(headers).get("Status", "200").split()[0]))
        for name, value in headers:
            if name != "Status":
                self.send_header(name, value)
        self.end_headers()
        self.wfile.write(content)

    do_GET = do_POST = serve

    def log_message(self, *_: object) -> None:
        pass


def scenario(kit: Kit) -> None:
    work, remote, step = kit.home / "work", kit.home / "remote.git", kit.step
    work.mkdir()
    env = os.environ | {"HOME": str(kit.home), "GIT_CONFIG_NOSYSTEM": "1"}

    def git(*args: str, at=work) -> str:
        return subprocess.run(
            ["git", *args], cwd=at, env=env, check=True, capture_output=True, text=True
        ).stdout.strip()

    def stashes() -> str:
        # `git stash list` fails while the app is just dropping the last one.
        return git("for-each-ref", "refs/stash")

    lines = [f"line {number}" for number in range(1, 41)]
    git("init", "--bare", "-b", "main", str(remote))
    git("config", "http.receivepack", "true", at=remote)
    git("init", "-b", "main")
    git("config", "user.name", "Tester")
    git("config", "user.email", "tester@example.com")
    # Without the helpers of whoever runs this: no keychain is asked.
    git("config", "credential.helper", "")
    git("remote", "add", "origin", str(remote))
    (work / "lines.rs").write_text("\n".join(lines) + "\n")
    (work / "gone.txt").write_text("to be deleted\n")
    git("add", ".")
    git("commit", "-m", "First commit")
    git("push", "-u", "origin", "main")

    app = kit.start()
    app.do("wait 1500")
    app.run_in_shell("cd ~ && mkdir empty && wsh setmeta view=git cmd:cwd='~/empty' && echo yes > turned")
    wait_for("the block to become a git pane", lambda: kit.written("turned") == "yes")
    app.quit()
    app = kit.start()

    def button(label: str) -> None:
        app.do(f'click role:button label:"{label}"')

    def has(target: str) -> bool:
        return app.do(f"find {target}")["count"] > 0

    def appears(target: str) -> None:
        wait_for(target, lambda: has(target))

    appears('label:"Retry"')
    app.shot("git-none")
    step("a folder without a repository says so")

    app.do('click role:button label:"Repository ~/empty"')
    app.do("wait 300")
    app.do("type ~/wo")
    appears("role:list-box-option")
    app.shot("git-path")
    app.do("key enter")
    appears('role:button label:"Branch main"')
    app.do("key escape")
    step("the path picker moves to a repository")

    projects = kit.config / "projects.json"
    button("Bookmark folder as project")
    appears('role:button label:"Remove project bookmark"')

    def folders() -> list[str]:
        return [Path(project["path"]).name for project in json.loads(projects.read_text()).values()]

    assert "work" in folders(), "the folder is not among the projects"
    button("Remove project bookmark")
    appears('role:button label:"Bookmark folder as project"')
    assert "work" not in folders(), "the folder is still among the projects"
    step("the star adds the folder to the projects, and takes it out again")

    lines[1], lines[30] = "line two", "line thirty-one"
    (work / "lines.rs").write_text("\n".join(lines) + "\n")
    (work / "gone.txt").unlink()
    (work / "new.txt").write_text("new\n")
    appears('role:row label:"Modified lines.rs"')
    appears('role:row label:"Deleted gone.txt"')
    appears('role:row label:"Untracked new.txt"')
    step("changes appear by themselves")

    app.do('move role:row label:"Untracked new.txt"')
    app.do("wait 200")
    app.shot("git-changes")
    button("Stage new.txt")
    wait_for("new.txt to be staged", lambda: git("diff", "--cached", "--name-only") == "new.txt")
    appears('role:row label:"Added new.txt"')
    button("Unstage new.txt")
    wait_for("new.txt to be unstaged", lambda: git("diff", "--cached", "--name-only") == "")

    appears('role:row label:"Untracked new.txt"')
    app.do('move role:row label:"Deleted gone.txt"')
    button("Discard changes gone.txt")
    appears('role:dialog label:"Discard changes"')
    app.shot("git-discard")
    button("Cancel")
    assert not (work / "gone.txt").exists(), "a cancelled discard did something"
    app.do('move role:row label:"Deleted gone.txt"')
    button("Discard changes gone.txt")
    button("Discard")
    wait_for("gone.txt to come back", lambda: (work / "gone.txt").exists())
    step("files are staged, unstaged and discarded")

    app.do('click role:row label:"Modified lines.rs" count=2')
    appears('role:button label:"Stage hunk 2"')
    app.do("wait 300")
    app.shot("git-diff")
    button("Show side by side")
    app.do("wait 300")
    app.shot("git-diff-split")
    button("Show inline")
    button("Stage hunk 2")
    wait_for("the second piece to be staged", lambda: "+line thirty-one" in git("diff", "--cached"))
    assert "+line two" not in git("diff", "--cached"), "the first piece was staged too"
    app.do("wait 500")
    app.do("key escape")
    app.do("wait 300")
    app.shot("git-partly")
    step("a diff shows both ways, and a piece of it can be staged")

    button("Review staged")
    appears('role:status label:"File 1/1"')
    app.do("key escape")
    app.do("wait 200")
    button("Review changes")
    appears('role:status label:"File 1/2"')
    app.do("key f7")
    appears('role:status label:"File 2/2"')
    app.do("wait 500")
    app.shot("git-review")
    app.do("key shift-f7")
    appears('role:status label:"File 1/2"')
    app.do("key escape")
    step("a review steps through the files")

    app.do('click label:"Commit message"')
    app.do("type Second commit")
    app.do("wait 200")
    app.do("key secondary-enter")
    wait_for("the commit", lambda: git("log", "-1", "--format=%s") == "Second commit")
    appears('role:row label:"Second commit"')
    appears('role:status label:"↑1"')
    button("Stage all")
    wait_for("everything to be staged", lambda: git("diff", "--name-only") == "")
    app.do('click label:"Commit message"')
    app.do("type Second, amended")
    app.do('click label:"Amend"')
    app.do("wait 200")
    app.do('click role:button label:"Commit (2)"')
    wait_for("the amended commit", lambda: git("log", "-1", "--format=%s") == "Second, amended")
    assert git("rev-list", "--count", "HEAD") == "2", "amending made another commit"
    appears('role:row label:"Second, amended"')
    step("commits, and amends the last one")

    button("Push")
    wait_for("the push", lambda: git("rev-parse", "main", at=remote) == git("rev-parse", "HEAD"))
    other = kit.home / "other"
    git("clone", str(remote), str(other), at=kit.home)
    git(
        "-c",
        "user.name=Other",
        "-c",
        "user.email=o@example.com",
        "commit",
        "--allow-empty",
        "-m",
        "From afar",
        at=other,
    )
    git("push", at=other)
    app.do("wait 300")
    button("Fetch")
    appears('role:status label:"↓1"')
    button("Pull")
    appears('role:row label:"From afar"')
    step("pushes, fetches and pulls")

    button("Branch main")
    app.do("wait 300")
    app.do("type topic")
    app.do("wait 200")
    app.shot("git-branches")
    app.do("key enter")
    appears('role:button label:"Branch topic"')
    assert git("branch", "--show-current") == "topic"
    git("commit", "--allow-empty", "-m", "Only here")
    appears('role:row label:"Only here"')
    app.do('click label:"Branch" role:radio-button')
    wait_for("the history of the branch alone", lambda: not has('role:row label:"First commit"'))
    app.do('click label:"All" role:radio-button')
    appears('role:row label:"First commit"')
    button("Branch topic")
    app.do("wait 300")
    app.do("type mai")
    app.do("wait 200")
    app.do("key enter")
    appears('role:button label:"Branch main"')
    step("branches are created and switched, and have a history of their own")

    (work / "lines.rs").write_text("stashed\n")
    appears('role:row label:"Modified lines.rs"')
    button("Stash changes")
    wait_for("the stash", lambda: stashes() != "")
    appears('role:button label:"Pop stash (1)"')
    button("Pop stash (1)")
    wait_for("the stash to be empty", lambda: stashes() == "")
    assert (work / "lines.rs").read_text() == "stashed\n"
    step("changes are stashed and popped")

    class Here(Remote):
        root = str(kit.home)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Here)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    git("remote", "set-url", "origin", f"http://127.0.0.1:{server.server_port}/remote.git")
    git("commit", "-am", "Needs a login")
    appears('role:row label:"Needs a login"')
    button("Push")
    appears('role:dialog label:"Authenticate"')
    app.do("wait 200")
    app.do("type tester")
    app.do('click label:"Personal access token"')
    app.do("type wrong")
    # Storing it would need the keychain of whoever runs this.
    app.do('click label:"Save for 127.0.0.1"')
    app.do("key enter")
    appears("role:alert")
    app.shot("git-login")
    app.do('click label:"Personal access token" count=2')
    app.do("type not-a-secret")
    app.do("key enter")
    wait_for("the push with a login", lambda: git("rev-parse", "main", at=remote) == git("rev-parse", "HEAD"))
    wait_for("the dialog to close", lambda: not has('role:dialog label:"Authenticate"'))
    server.shutdown()
    step("a push asks for a name and a token")

    git("remote", "set-url", "origin", str(kit.home / "nowhere"))
    button("Fetch")
    app.do("wait 700")
    app.do("resize 420 700")
    app.do("wait 500")
    app.shot("git-narrow")
    button("Dismiss")
    app.quit()
    step("an error stays until it is dismissed")
