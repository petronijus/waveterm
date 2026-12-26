"""One app for each data directory: a second start, a crash, an app that does
not answer, and the signals that end it."""

from __future__ import annotations

import os
import signal
import tempfile
import time
from pathlib import Path

from kit import App, Kit, wait_for

# A signal ends the app without the question.
SETTINGS: dict = {"app:confirmquit": True}
# How long a second start waits for the first one, and then some.
SILENCE = 25.0


def windows(app: App) -> int:
    return len(app.do("windows")["windows"])


def again(kit: Kit) -> App:
    """Starts the app once more, in the home of the one that runs."""
    return App(kit.home, kit.wavesrv, None, {})


def is_running(process: int) -> bool:
    try:
        os.kill(process, 0)
    except ProcessLookupError:
        return False
    return True


def ready(kit: Kit) -> App:
    app = kit.start()
    wait_for("the window", lambda: app.do("find role:terminal")["count"] == 1)
    app.do("wait 1000")
    return app


def hand_over(kit: Kit) -> None:
    app = ready(kit)
    started = time.monotonic()
    code = again(kit).process.wait(SILENCE)
    assert code == 0, f"the second start ended with {code}"
    assert time.monotonic() - started < 5, "the second start took too long"
    wait_for("another window", lambda: windows(app) == 2)
    kit.step("a second start opens a window in the first one, and ends")

    # The server may still hold its files for a moment after the app has ended.
    with tempfile.TemporaryDirectory(
        prefix="wn-ui-", dir=None if os.name == "nt" else "/tmp", ignore_cleanup_errors=True
    ) as directory:
        home = Path(directory).resolve()
        config = home / ".config" / "waveterm-dev"
        config.mkdir(parents=True)
        (config / "settings.json").write_text('{"telemetry:enabled": false, "app:confirmquit": false}')
        other = App(home, kit.wavesrv, None, {})
        try:
            wait_for("the other app's window", lambda: windows(other) == 1)
            assert windows(app) == 2, "the other app opened its window here"
            other.quit()
        finally:
            if other.process.poll() is None:
                other.process.kill()
                other.process.wait()
    kit.step("another data directory has an app of its own")


def end_by_signal(kit: Kit) -> None:
    app = kit.app
    assert app
    for name in ["SIGTERM", "SIGINT", "SIGHUP"]:
        app.do("click role:terminal")
        app.run_in_shell(f"echo $PPID > ~/server-{name}")
        wait_for("the server's process", lambda name=name: kit.written(f"server-{name}") != "")
        server = int(kit.written(f"server-{name}"))
        assert is_running(server)
        app.process.send_signal(getattr(signal, name))
        code = app.process.wait(SILENCE)
        assert code == 0, f"{name} ended the app with {code}"
        wait_for("the server to end", lambda server=server: not is_running(server))
        assert not list(kit.home.rglob("app.sock")), "the socket is still there"
        app = ready(kit)
    kit.step("SIGTERM, SIGINT and SIGHUP end the app and its server in order")


def recover(kit: Kit) -> None:
    app = kit.app
    assert app
    app.process.kill()
    app.process.wait()
    assert list(kit.home.rglob("app.sock")), "a crash leaves the socket"
    app = ready(kit)
    before = windows(app)
    assert again(kit).process.wait(SILENCE) == 0
    wait_for("another window", lambda: windows(app) == before + 1)
    kit.step("after a crash the next start takes over")


def not_answered(kit: Kit) -> None:
    app = kit.app
    assert app
    app.process.send_signal(signal.SIGSTOP)
    second = again(kit)
    try:
        # It answers the driver once it has given up on the first one.
        found = second.do("find role:alert")
        assert found["count"] == 1, "nothing says that the first one does not answer"
        second.shot("instance-silent")
    finally:
        app.process.send_signal(signal.SIGCONT)
        second.process.kill()
        second.process.wait()
    kit.step("who does not answer is not replaced, and that is said")


def scenario(kit: Kit) -> None:
    hand_over(kit)
    if os.name != "nt":
        end_by_signal(kit)
    recover(kit)
    if os.name != "nt":
        not_answered(kit)
