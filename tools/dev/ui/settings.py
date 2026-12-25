"""Settings: the welcome, the files of the configuration as text and as
controls, secrets, themes, and errors."""

from __future__ import annotations

import json
import sqlite3
from contextlib import closing

from kit import EDIT_KEY, MAIN_KEY, Kit, wait_for

SETTINGS: dict = {"window:reducedmotion": True}


def read(kit: Kit, name: str) -> dict:
    path = kit.config / name
    try:
        return json.loads(path.read_text()) if path.exists() else {}
    except json.JSONDecodeError:
        return {}  # half written


def leave_only_settings(kit: Kit) -> None:
    """In the store, while the app is not there: one pane, with the settings."""
    (store,) = kit.home.rglob("waveterm.db")
    with closing(sqlite3.connect(store)) as database, database:

        def change(table: str, name: str, changes: dict) -> None:
            row = database.execute(f"SELECT data FROM db_{table} WHERE oid = ?", (name,)).fetchone()
            data = json.dumps(json.loads(row[0]) | changes)
            database.execute(f"UPDATE db_{table} SET data = ? WHERE oid = ?", (data, name))

        ((tab, data),) = database.execute("SELECT oid, data FROM db_tab").fetchall()
        data = json.loads(data)
        change("tab", tab, {"blockids": data["blockids"][:1]})
        change("layout", data["layoutstate"], {"rootnode": None, "pendingbackendactions": None})
        change("block", data["blockids"][0], {"meta": {"view": "waveconfig", "file": "settings.json"}})


def welcome(kit: Kit) -> None:
    app = kit.start(WAVETERM_WELCOME="1")
    app.do("wait 1500")
    app.shot("welcome")
    app.do('click role:button label:"Continue"')
    for page in range(1, 5):
        app.do("wait 100")
        app.shot(f"tour-{page}")
        app.do(f'click role:button label:"{"Next" if page < 4 else "Get Started"}"')
    app.do("wait 300")
    app.quit()
    kit.step("a new user is welcomed and shown around")


def in_general(kit: Kit) -> None:
    app = kit.app
    app.shot("settings-general")
    app.do('click label:"Font size"')
    app.do(f"key {EDIT_KEY}-a")
    app.do("type 14")
    app.do("key enter")
    wait_for("the font size in the file", lambda: read(kit, "settings.json").get("term:fontsize") == 14)
    app.do('click label:"Sync settings & workspaces between machines"')
    wait_for("the sync to be on in the file", lambda: read(kit, "settings.json").get("sync:enabled") is True)
    app.do('scroll label:"Font size" 0 -2000')
    app.do("wait 200")
    app.do('click role:tab label:"Ask"')
    wait_for("reports to be asked about", lambda: read(kit, "settings.json").get("debug:reports") == "ask")
    app.do("wait 300")
    app.shot("settings-general-changed")
    kit.step("controls change the file")

    settings = read(kit, "settings.json") | {"term:fontsize": 17, "sync:enabled": False}
    (kit.config / "settings.json").write_text(json.dumps(settings, indent=2))
    app.do("wait 800")
    app.do('click label:"settings.json as JSON"')
    app.do(f"key {EDIT_KEY}-a")
    app.do("type " + json.dumps(settings | {"term:fontsize": 15}))
    app.do("wait 100")
    app.shot("settings-edited")
    app.do(f"key {MAIN_KEY}-s")
    wait_for("the text to be saved", lambda: read(kit, "settings.json").get("term:fontsize") == 15)
    app.do("wait 500")
    app.shot("settings-saved")
    kit.step("the text changes the file")


def show(kit: Kit, name: str, picture: str = "") -> None:
    kit.app.do(f'click role:button label:"{name}"')
    kit.app.do("wait 400")
    if picture:
        kit.app.shot(picture)


def is_there(kit: Kit, element: str) -> bool:
    return any(found["visible"] for found in kit.app.do(f"find {element}")["elements"])


def press(kit: Kit, name: str) -> None:
    kit.app.do(f'click role:button label:"{name}"')
    kit.app.do("wait 200")


def in_text(kit: Kit) -> None:
    """Help while writing, what cannot be saved, and what would be lost."""
    app = kit.app
    app.do('click label:"settings.json as JSON"')
    app.do(f"key {EDIT_KEY}-a")
    app.do('type {"term:fontsi')
    app.do("wait 400")
    app.shot("settings-completion")
    app.do("key escape")
    app.do(f"key {MAIN_KEY}-s")
    app.do("wait 200")
    app.shot("settings-not-saved")
    assert read(kit, "settings.json").get("term:fontsize") == 15, "a broken text was saved"
    press(kit, "Dismiss")
    show(kit, "Tab Backgrounds", "settings-discard")
    press(kit, "Cancel")
    assert is_there(kit, 'label:"settings.json as JSON"'), "the unsaved text is gone"
    show(kit, "Tab Backgrounds")
    press(kit, "Discard")
    assert is_there(kit, 'label:"backgrounds.json as JSON"'), "the other file is not shown"
    kit.step("a broken text is not saved, and unsaved text is not lost unasked")


def in_connections(kit: Kit) -> None:
    app = kit.app
    projects = {
        "waves": {"path": "~/code/waves", "display:order": 2},
        "server": {"path": "/srv/app", "connection": "me@example.org", "display:order": 1},
    }
    (kit.config / "projects.json").write_text(json.dumps(projects, indent=2))
    (kit.config / "connections.json").write_text(json.dumps({"me@example.org": {"ssh:port": "2222"}}, indent=2))
    show(kit, "Connections & Projects")
    app.do("wait 500")
    app.shot("settings-connections")
    press(kit, "Delete project waves")
    wait_for("the project to be deleted", lambda: list(read(kit, "projects.json")) == ["server"])
    kit.step("projects are listed and deleted")


def in_secrets(kit: Kit) -> None:
    app = kit.app
    show(kit, "Secrets", "settings-no-secrets")
    press(kit, "Add New Secret")
    app.do("type 1_WRONG")
    app.do("wait 100")
    app.shot("settings-secret-wrong")
    app.do(f"key {EDIT_KEY}-a")
    app.do("type UI_CHECK")
    app.do('click label:"Secret Value"')
    app.do("type not a real one")
    app.do("wait 100")
    press(kit, "Add Secret")
    app.do("wait 600")
    app.shot("settings-secrets")
    kept = "".join(path.read_text(errors="ignore") for path in kit.config.rglob("*") if path.is_file())
    assert "not a real one" not in kept, "a secret is readable in the configuration"
    press(kit, "Secret UI_CHECK")
    app.shot("settings-secret")
    app.do('click role:link label:"Show Secret"')
    app.do("wait 300")
    app.shot("settings-secret-shown")
    press(kit, "Delete")
    app.do("wait 500")
    assert not is_there(kit, 'label:"Secret UI_CHECK"'), "the secret is still there"
    kit.step("a secret is stored sealed, shown and deleted")


def in_themes(kit: Kit) -> None:
    app = kit.app
    show(kit, "Themes")
    app.do('click label:"Background value"')
    app.do(f"key {EDIT_KEY}-a")
    app.do("type #123b2a")
    app.do("wait 300")
    app.shot("settings-theme-draft")
    assert not (kit.config / "uithemes.json").exists(), "a draft was stored"
    press(kit, "Save as New…")
    app.do(f"key {EDIT_KEY}-a")
    app.do("type Deep Forest")
    app.do("wait 100")
    app.shot("settings-theme-name")
    press(kit, "Create")
    wait_for("the new theme to be active", lambda: read(kit, "settings.json").get("app:theme") == "deep-forest")
    assert read(kit, "uithemes.json")["deep-forest"]["background"] == "#123b2a"
    app.do("wait 600")
    app.shot("settings-theme-own")
    press(kit, "Delete")
    wait_for("the theme to be deleted", lambda: "deep-forest" not in read(kit, "uithemes.json"))
    app.do("wait 500")
    show(kit, "Theme Light+ (VS Code)")
    wait_for("the light theme", lambda: read(kit, "settings.json").get("app:theme") == "light-plus")
    app.do("wait 500")
    # The picker's swatch is left of its text.
    (accent,) = app.do('find label:"Accent value"')["elements"]
    app.do(f"click {accent['bounds']['x'] - 18} {accent['bounds']['y'] + 12}")
    app.do("wait 300")
    app.shot("settings-theme-light")
    app.do("key escape")
    press(kit, "Add Flag")
    wait_for("the new flag", lambda: "New Flag" in str(read(kit, "flags.json")))
    app.do("wait 400")
    app.shot("settings-flags")
    press(kit, "Delete flag New Flag")
    wait_for("the flag to be deleted", lambda: "New Flag" not in str(read(kit, "flags.json")))
    kit.step("themes and flags are edited, made and deleted")


def in_errors(kit: Kit) -> None:
    app = kit.app
    (kit.config / "widgets.json").write_text("{ broken")
    app.do("wait 800")
    show(kit, "Sidebar Widgets, has an error", "settings-error")
    press(kit, "Config Errors")
    app.do("wait 200")
    app.shot("settings-error-dialog")
    app.do("key escape")
    (kit.config / "widgets.json").write_text("{}")
    app.do("wait 800")
    assert not is_there(kit, 'label:"Config Errors"'), "the mark of the errors stays after they are gone"
    kit.step("errors of the configuration are told while there are some")


def when_small(kit: Kit) -> None:
    app = kit.app
    show(kit, "General")
    app.do("resize 460 760")
    app.do("wait 300")
    if app.do("windows")["windows"][0]["width"] > 460:
        return kit.step("skipped: the window manager keeps to the smallest size of the window")
    app.shot("settings-small")
    press(kit, "Config Files")
    app.shot("settings-small-files")
    show(kit, "Themes", "settings-small-themes")
    press(kit, "Config Files")
    show(kit, "Keybindings", "settings-keybindings")
    kit.step("everything is there in a small pane")


def scenario(kit: Kit) -> None:
    welcome(kit)
    leave_only_settings(kit)
    app = kit.start(WAVETERM_WELCOME="1")
    app.do("wait 1500")
    in_general(kit)
    in_text(kit)
    in_connections(kit)
    in_secrets(kit)
    in_themes(kit)
    in_errors(kit)
    when_small(kit)
    app.quit()
