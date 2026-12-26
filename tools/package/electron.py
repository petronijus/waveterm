"""What Wave 0.14 reads to find this release. That was an Electron app; its
updater, electron-updater, takes only versions of its channel and looks for a
file in the release that names the packages: `pj-mac.yml`, `pj.yml` for Windows,
`pj-linux.yml`. The app that came after it has its own way (updater.rs).

From there: on macOS it takes a zip, on Windows an exe, on Linux the kind of
package it came from itself, and pacman's is whatever is none of the others. So a
tar.gz must not be in there.
"""

from __future__ import annotations

import base64
import hashlib
import json
from datetime import datetime, timezone
from pathlib import Path

from common import NAME, say

CHANNEL = "pj"
# The file, and the ends of the packages in it; the first is for whoever asks for none.
FEEDS = {
    f"{CHANNEL}-mac.yml": ["-macos-x64.zip", "-macos-arm64.zip"],
    f"{CHANNEL}.yml": ["-windows-x64-setup.exe"],
    f"{CHANNEL}-linux.yml": [
        "-linux-x64.AppImage",
        "-linux-x64.deb",
        "-linux-x64.rpm",
        "-linux-x64.pkg.tar.zst",
    ],
}


def is_for(version: str) -> bool:
    return f"-{CHANNEL}." in version


def entry(file: Path) -> dict:
    digest = hashlib.sha512()
    with file.open("rb") as content:
        while block := content.read(1 << 20):
            digest.update(block)
    return {"url": file.name, "sha512": base64.b64encode(digest.digest()).decode(), "size": file.stat().st_size}


def write(version: str, directory: Path) -> None:
    """One for each system that has all of its packages in the directory."""
    now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    for name, ends in FEEDS.items():
        packages = [directory / f"{NAME}-{version}{end}" for end in ends]
        missing = [package.name for package in packages if not package.is_file()]
        if missing:
            say(f"no {name}: {', '.join(missing)} is not here")
            continue
        files = [entry(package) for package in packages]
        feed = {
            "version": version,
            "files": files,
            "path": files[0]["url"],
            "sha512": files[0]["sha512"],
            "releaseDate": now,
        }
        # Every JSON file is a YAML file.
        (directory / name).write_text(json.dumps(feed, indent=2) + "\n", encoding="utf-8")
        say(name)
