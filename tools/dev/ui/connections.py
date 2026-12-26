"""Connections: a private sshd on this computer is "another one". Choosing it,
the questions on the way, its shell, losing it, and wavesrv that ends.

Nothing of whoever runs this is touched: the server has its own host key, lets
in only a key made here, and its shells have a home inside the scenario's.
"""

from __future__ import annotations

import contextlib
import getpass
import os
import re
import shutil
import signal
import socket
import subprocess
from pathlib import Path

from kit import Kit, wait_for

HERE, THERE, LOCKED = "this computer", "testbox", "lockedbox"
# Of a key that exists for as long as this runs.
PASSPHRASE = "open sesame"
SETTINGS: dict = {"conn:localhostdisplayname": HERE, "term:durable": True}
SSHD = shutil.which("sshd", path="/usr/sbin:/usr/bin")


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Host:
    """The other computer."""

    def __init__(self, kit: Kit) -> None:
        self.directory = kit.home / "sshd"
        self.home = kit.home / "there"
        self.port, self.forwarded = free_port(), free_port()
        # As Wave writes it.
        self.name = f"{getpass.getuser()}@{THERE}:{self.port}"
        self.process: subprocess.Popen | None = None
        own = kit.home / ".ssh"
        for directory in [self.directory, self.home, own]:
            directory.mkdir(mode=0o700)
        for key, passphrase in {
            self.directory / "host_key": "",
            own / "test_key": "",
            own / "locked_key": PASSPHRASE,
        }.items():
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", passphrase, "-f", key], check=True)
        keys = [(own / f"{name}.pub").read_text() for name in ["test_key", "locked_key"]]
        (self.directory / "authorized_keys").write_text("".join(keys))
        # A shell that sshd starts would begin in the real home.
        login = self.directory / "login.sh"
        login.write_text(
            'cd "$HOME" || exit 1\n'
            'if [ -n "$SSH_ORIGINAL_COMMAND" ]; then exec /bin/bash -c "$SSH_ORIGINAL_COMMAND"; fi\n'
            "exec /bin/bash -l\n"
        )
        (self.directory / "config").write_text(
            f"""ListenAddress 127.0.0.1
Port {self.port}
HostKey {self.directory}/host_key
AuthorizedKeysFile {self.directory}/authorized_keys
PidFile none
StrictModes no
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitUserRC no
AllowAgentForwarding no
SetEnv HOME={self.home} ZDOTDIR={self.home} SHELL=/bin/bash
ForceCommand /bin/sh {login}
"""
        )
        (own / "config").write_text(
            f"""Host {THERE}
  IdentityFile {own}/test_key
  LocalForward {self.forwarded} 127.0.0.1:{kit.port}
Host {LOCKED}
  IdentityFile {own}/locked_key
Host *
  HostName 127.0.0.1
  Port {self.port}
  User {getpass.getuser()}
  IdentitiesOnly yes
  IdentityAgent {own}/no-agent
  UserKnownHostsFile {own}/known_hosts
  GlobalKnownHostsFile {own}/no-global
"""
        )

    def start(self) -> None:
        assert SSHD
        log = (self.directory / "log").open("ab")
        command = [SSHD, "-f", self.directory / "config", "-D", "-e"]
        self.process = subprocess.Popen(command, stdout=log, stderr=log, start_new_session=True)
        wait_for("sshd to listen", self.listens)

    def listens(self) -> bool:
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", self.port)) == 0

    def vanish(self) -> None:
        """Ends the server and its connections, but not the durable sessions."""
        if self.process:
            sessions = subprocess.run(
                ["pgrep", "-P", str(self.process.pid)], stdout=subprocess.PIPE, text=True, check=False
            ).stdout.split()
            # Each leads a group, as a connection is served by two processes.
            for group in [self.process.pid, *map(int, sessions)]:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(group, signal.SIGKILL)
            self.process.wait()
            self.process = None

    def clean_up(self) -> None:
        self.vanish()
        # The session managers that wsh left there; their program is in there.
        subprocess.run(["pkill", "-f", str(self.home)], check=False)

    def written(self, name: str) -> str:
        path = self.home / name
        return path.read_text().strip() if path.exists() else ""


def is_there(kit: Kit, selector: str) -> bool:
    assert kit.app
    return kit.app.do(f"find {selector}")["count"] > 0


def uses_our_home(wavesrv: str) -> bool:
    """Whether wavesrv looks for .ssh in $HOME. It asks the system who runs it:
    only if it was built without the C library, and that somebody is not in
    /etc/passwd (true on macOS), does $HOME decide."""
    is_plain_go = re.search(rb"-tags=[\w,]*\bosusergo\b", Path(wavesrv).read_bytes()) is not None
    listed = [line.split(":")[2:3] for line in Path("/etc/passwd").read_text().splitlines()]
    return is_plain_go and [str(os.getuid())] not in listed


def choose(kit: Kit, text: str) -> None:
    assert kit.app
    kit.app.do("click id:connection")
    kit.app.do("wait 400")
    kit.app.do(f"type {text}")
    kit.app.do("wait 200")


def connect(kit: Kit, host: Host) -> None:
    app, step = kit.start(), kit.step
    app.do("wait 1200")
    assert is_there(kit, f'label:"Connected to Local Machine ({HERE})"')
    app.do("click id:connection")
    wait_for("the hosts of the SSH configuration", lambda: is_there(kit, f'label:"{host.name}"'))
    app.do("wait 200")
    app.shot("connections-choose")
    app.do("key escape")
    app.do("wait 200")
    app.run_in_shell("echo here > ~/here")
    wait_for("the keyboard to return to the shell", lambda: kit.written("here") == "here")
    step("the dialog lists the hosts and gives the keyboard back")

    choose(kit, THERE)
    app.shot("connections-typed")
    app.do("key enter")
    wait_for("the question about the host key", lambda: is_there(kit, 'label:"Known Hosts File Missing"'))
    app.do("wait 200")
    app.shot("connections-host-key")
    app.do("click id:prompt-ok")
    wait_for("the question about wsh", lambda: is_there(kit, 'role:button label:"Install wsh"'))
    app.do("wait 200")
    app.shot("connections-wsh")
    app.do("key enter")
    wait_for("the connection", lambda: is_there(kit, f'label:"Connected to {host.name}"'))
    app.do("wait 1500")
    app.run_in_shell("pwd > ~/pwd; stty size > ~/size; echo $$ > ~/shell")
    wait_for("a shell on the other side", lambda: host.written("shell") != "")
    assert host.written("pwd") == str(host.home), host.written("pwd")
    assert int(host.written("size").split()[1]) > 100, "the shell does not have the size of the pane"
    step("questions are answered, and the shell runs on the other side")


def cards(kit: Kit, host: Host) -> None:
    app = kit.app
    assert app
    with socket.create_connection(("127.0.0.1", host.forwarded), 5) as page:
        page.sendall(b"GET /forwarded HTTP/1.0\r\n\r\n")
        page.recv(1000)
    assert "/forwarded" in kit.pages
    app.do("move id:port-forwarding")
    app.do("wait 700")
    app.shot("connections-forwarding")
    wait_for("a durable session", lambda: is_there(kit, 'label:"Durable Session (Attached)"'))
    app.do("move 600 500")
    app.do("wait 500")
    app.do("move id:durable-session")
    app.do("wait 700")
    app.shot("connections-durable")
    app.do("move 600 500")
    kit.step("a forwarded port works, and the shell is a durable session")


def lose(kit: Kit, host: Host) -> None:
    app = kit.app
    assert app
    host.vanish()
    wait_for("a notice", lambda: is_there(kit, "id:connection-notice"))
    app.shot("connections-lost")
    host.start()
    if is_there(kit, 'role:button label:"Reconnect now"'):
        app.do('click role:button label:"Reconnect now"')
    wait_for("the connection to come back", lambda: is_there(kit, f'label:"Connected to {host.name}"'))
    wait_for("the notice to go", lambda: not is_there(kit, "id:connection-notice"))

    def answers() -> bool:
        # Until wavesrv has noticed the loss, the connection still counts as there and no
        # notice shows for a moment. What is typed then is lost, maybe half of a line.
        app.do("key ctrl-c")
        app.run_in_shell("echo $$ > ~/kept")
        app.do("wait 300")
        return host.written("kept") != ""

    wait_for("a shell", answers)
    assert host.written("kept") == host.written("shell"), "it is another shell"
    kit.step("a lost connection comes back with its shell")

    app.do("click id:connection")
    wait_for("the offer to disconnect", lambda: is_there(kit, f'label:"Disconnect {host.name}"'))
    app.do("type Disc")
    app.do("wait 200")
    app.do(f'click label:"Disconnect {host.name}"')
    wait_for("the notice", lambda: is_there(kit, 'role:button label:"Reconnect"'))
    app.do("wait 200")
    app.shot("connections-disconnected")
    app.do('click role:button label:"Reconnect"')
    wait_for("the connection to come back", lambda: is_there(kit, f'label:"Connected to {host.name}"'))
    kit.step("disconnecting says so, and Reconnect connects")


def unlock(kit: Kit, host: Host) -> None:
    app = kit.app
    assert app
    name = host.name.replace(THERE, LOCKED)
    question = 'label:"Key passphrase" role:dialog'
    choose(kit, LOCKED)
    app.do("key enter")
    wait_for("the question for the passphrase", lambda: is_there(kit, question))
    app.do("key escape")
    wait_for("the question to go", lambda: not is_there(kit, question))
    wait_for("the notice", lambda: is_there(kit, 'role:button label:"Reconnect"'))
    app.do("wait 300")
    assert not is_there(kit, question), "it asks again although it was refused"
    app.do('click role:button label:"Reconnect"')
    wait_for("the question again", lambda: is_there(kit, question))
    app.do(f"type {PASSPHRASE}")
    app.do("wait 200")
    app.shot("connections-passphrase")
    app.do("key enter")
    wait_for("the question about wsh", lambda: is_there(kit, 'role:button label:"No wsh"'))
    app.do("click id:prompt-cancel")
    wait_for("the connection", lambda: is_there(kit, f'label:"Connected to {name}"'))
    wait_for("the sign that there is no wsh", lambda: is_there(kit, "id:no-wsh"))
    app.do("wait 1000")
    app.run_in_shell("echo yes > ~/unlocked")
    wait_for("a shell without wsh", lambda: host.written("unlocked") == "yes")
    app.shot("connections-no-wsh")
    kit.step("a passphrase can be refused, and given; it works without wsh")


def end_wavesrv(kit: Kit, host: Host) -> None:
    app = kit.app
    assert app
    choose(kit, HERE)
    app.do("key enter")
    wait_for("this computer", lambda: is_there(kit, f'label:"Connected to Local Machine ({HERE})"'))
    app.do("wait 1000")
    app.run_in_shell("echo $PPID > ~/wavesrv")
    wait_for("a shell here", lambda: kit.written("wavesrv") != "")
    app.run_in_shell("kill -KILL $PPID")
    wait_for("the notice", lambda: is_there(kit, 'role:button label:"Dismiss"'))
    app.do("wait 800")
    app.shot("connections-wavesrv")
    app.run_in_shell("echo $PPID > ~/wavesrv-after")
    wait_for("a shell of the next wavesrv", lambda: kit.written("wavesrv-after") != "")
    assert kit.written("wavesrv-after") != kit.written("wavesrv")
    app.do('click role:button label:"Dismiss"')
    app.do("wait 200")
    assert not is_there(kit, "id:backend-notice")
    kit.step("wavesrv that is killed is started again, and the panes go on")

    choose(kit, THERE)
    app.do("key enter")
    wait_for("the connection of the next wavesrv", lambda: is_there(kit, f'label:"Connected to {host.name}"'))
    kit.step("and it connects as the one before")
    app.quit()


def scenario(kit: Kit) -> None:
    if not SSHD or os.name == "nt":
        return kit.step("skipped: there is no sshd here")
    if not uses_our_home(kit.wavesrv):
        return kit.step("skipped: wavesrv would read the real ~/.ssh")
    host = Host(kit)
    host.start()
    try:
        connect(kit, host)
        cards(kit, host)
        lose(kit, host)
        unlock(kit, host)
        end_wavesrv(kit, host)
    finally:
        host.clean_up()
