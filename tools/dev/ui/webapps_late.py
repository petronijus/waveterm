"""`webapps` as on Windows, where the pane is there before its web view."""

import webapps
from kit import Kit

SETTINGS = webapps.SETTINGS


def scenario(kit: Kit) -> None:
    kit.variables["WAVETERM_LATE_PAGES"] = "1"
    webapps.scenario(kit)
