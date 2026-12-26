"""`web` as on Windows, where the pane is there before its web view."""

import web
from kit import Kit

SETTINGS = web.SETTINGS


def scenario(kit: Kit) -> None:
    kit.variables["WAVETERM_LATE_PAGES"] = "1"
    web.scenario(kit)
