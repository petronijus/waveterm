"""What every part of packaging shares: names, the version, running programs,
and the tools that are fetched once with a known checksum."""

from __future__ import annotations

import hashlib
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
OUT = ROOT / "target" / "package"
TOOLS = ROOT / "target" / "tools"
ICONS = ROOT / "assets" / "icon"

NAME = "Wave"
# The program, the Linux package and what belongs to them.
PROGRAM = "waveterm"
ID = "dev.commandline.waveterm"
SUMMARY = "Terminals, web pages, files and git side by side in one native window"
HOMEPAGE = "https://github.com/petronijus/waveterm"
MAINTAINER = "petronijus <petronijus@bastla.com>"
LICENSE = "Apache-2.0"

SYSTEM = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(platform.system(), "")
MACHINE = "arm64" if platform.machine().lower() in ("arm64", "aarch64") else "x64"
TARGETS = {
    ("macos", "arm64"): "aarch64-apple-darwin",
    ("macos", "x64"): "x86_64-apple-darwin",
    ("linux", "arm64"): "aarch64-unknown-linux-gnu",
    ("linux", "x64"): "x86_64-unknown-linux-gnu",
    ("windows", "arm64"): "aarch64-pc-windows-msvc",
    ("windows", "x64"): "x86_64-pc-windows-msvc",
}


class Problem(Exception):
    """Something the person who runs this has to know; no stack trace."""


@dataclass(frozen=True)
class Package:
    """What is being made: one version for one system and processor."""

    version: str
    system: str
    arch: str
    out: Path = OUT
    # Nobody gets it, so it keeps its symbols.
    is_debug: bool = False

    @property
    def target(self) -> str:
        return TARGETS[self.system, self.arch]

    @property
    def built(self) -> str:
        """The program as cargo leaves it."""
        return f"{PROGRAM}.exe" if self.system == "windows" else PROGRAM

    @property
    def program(self) -> str:
        """The program in the package."""
        # On macOS it is called as in Wave 0.14. The updater of that one names the
        # app after its program when an update brings another one, and Wave.app
        # would become waveterm.app, which no icon in the Dock finds.
        return NAME if self.system == "macos" else self.built

    def file(self, end: str) -> Path:
        """A result. The app looks for updates under the same names, see
        crates/wave-app/src/package.rs."""
        return self.out / f"{NAME}-{self.version}-{self.system}-{self.arch}{end}"


def version() -> str:
    text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^\[workspace\.package\]$[^\[]*?^version = "([^"]+)"$', text, re.MULTILINE)
    if not match:
        raise Problem("Cargo.toml has no version in [workspace.package]")
    return match[1]


def say(text: str) -> None:
    print(f"  {text}", flush=True)


def run(*command: str | Path, **options) -> subprocess.CompletedProcess:
    try:
        return subprocess.run([str(part) for part in command], check=True, **options)
    except FileNotFoundError:
        raise Problem(f"{command[0]} is not installed") from None
    except subprocess.CalledProcessError as error:
        for output in (error.stdout, error.stderr):
            if output:
                print(output if isinstance(output, str) else output.decode(errors="replace"), file=sys.stderr)
        raise Problem(f"{Path(str(command[0])).name} failed with {error.returncode}") from None


def answer(*command: str | Path, **options) -> str:
    return run(*command, stdout=subprocess.PIPE, encoding="utf-8", **options).stdout.strip()


def fresh(directory: Path) -> Path:
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    return directory


def fetch(address: str, checksum: str) -> Path:
    """A file from the web, kept in target/tools."""
    file = TOOLS / checksum[:12] / address.rsplit("/", 1)[1]
    if not file.exists():
        say(f"fetching {address}")
        with urllib.request.urlopen(address, timeout=60) as response:
            content = response.read()
        found = hashlib.sha256(content).hexdigest()
        if found != checksum:
            raise Problem(f"{address} has the checksum {found}, not {checksum}")
        file.parent.mkdir(parents=True, exist_ok=True)
        part = file.with_suffix(".part")
        part.write_bytes(content)
        os.replace(part, file)
    return file


NFPM = "2.49.2"
NFPM_FILES = {
    ("macos", "arm64"): ("Darwin_arm64", "fefbb37d38ab236eb467d01ae231354e87bdeca49556fab0a3799d75de1900c5"),
    ("macos", "x64"): ("Darwin_x86_64", "9d1da4552d61985a234904fb09323b0df334392e439f5957e3bff85408e71d1e"),
    ("linux", "arm64"): ("Linux_arm64", "c8fbda66464c76d0dff238ac6edbca5d818c14b333a10611f7dd9a492b7cefde"),
    ("linux", "x64"): ("Linux_x86_64", "494554fc9105c0bcea5c5e8e6cb9b4ac155ff5b22f27501c9e9e8d8803ca1c15"),
}


def nfpm() -> Path:
    name, checksum = NFPM_FILES[SYSTEM, MACHINE]
    base = "https://github.com/goreleaser/nfpm/releases/download"
    archive = fetch(f"{base}/v{NFPM}/nfpm_{NFPM}_{name}.tar.gz", checksum)
    program = archive.parent / "nfpm"
    if not program.exists():
        with tarfile.open(archive) as files:
            content = files.extractfile("nfpm")
            assert content
            program.write_bytes(content.read())
        program.chmod(0o755)
    return program
