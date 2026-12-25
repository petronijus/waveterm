"""The Go part of the package: `wavesrv`, `wsh` and their files, as
tools/backend/build.py --all left them in dist."""

from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

from binary import made_for, wave_version
from common import ROOT, Package, Problem, run, say

WSH_TARGETS = [
    "darwin.arm64",
    "darwin.x64",
    "linux.arm64",
    "linux.mips",
    "linux.mips64",
    "linux.x64",
    "windows.arm64.exe",
    "windows.x64.exe",
]
SCHEMAS = ["aipresets", "backgrounds", "connections", "settings", "waveai", "widgets"]
SCAFFOLD = ["app-init.go.tmpl", "app-main.go.tmpl", "dist", "go.mod", "nm", "package.json", "tailwind.css"]
NODE_SYSTEMS = {"macos": "darwin", "linux": "linux", "windows": "win32"}


def collect(package: Package, resources: Path) -> str:
    """Copies everything that `wavesrv` looks for into `resources`, as
    crates/wave-backend/src/server.rs names it to `wavesrv`. Returns its
    version."""
    dist = ROOT / "dist"
    how = "just build-backend --all"

    server = f"wavesrv.{package.arch}{'.exe' if package.system == 'windows' else ''}"
    source = dist / "bin" / server
    if not source.is_file():
        raise Problem(f"there is no {source}: {how}")
    if made_for(source) != (package.system, package.arch):
        raise Problem(f"{source} is for {made_for(source)}: {how}")
    version = wave_version(source)
    if version != package.version:
        raise Problem(f"{source} is {version}, not {package.version}: {how}")
    (resources / "bin").mkdir(parents=True)
    shutil.copy2(source, resources / "bin" / server)

    # `wavesrv` puts the `wsh` of its own version on every computer it connects
    # to. One is missing now and then: its compiler fails without an error.
    for target in WSH_TARGETS:
        source = dist / "bin" / f"wsh-{version}-{target}"
        if not source.is_file():
            raise Problem(f"{server} is {version}, but there is no {source.name} beside it: {how}")
        if wave_version(source) != version:
            raise Problem(f"{source.name} says it is {wave_version(source)}: {how}")
        shutil.copy2(source, resources / "bin" / source.name)

    for name in SCHEMAS:
        source = dist / "schema" / f"{name}.json"
        if not source.is_file():
            raise Problem(f"there is no {source}: {how}")
        (resources / "schema").mkdir(exist_ok=True)
        shutil.copy2(source, resources / "schema")

    for name in SCAFFOLD:
        if not (dist / "tsunamiscaffold" / name).exists():
            raise Problem(f"there is no {dist / 'tsunamiscaffold' / name}: {how}")
    scaffold = resources / "tsunamiscaffold"
    shutil.copytree(dist / "tsunamiscaffold", scaffold, symlinks=True)
    native_modules(package, scaffold)

    for name in ["LICENSE", "NOTICE"]:
        (resources / "licenses").mkdir(exist_ok=True)
        shutil.copy2(ROOT / name, resources / "licenses" / f"wave-{name}")
    return version


def native_modules(package: Package, scaffold: Path) -> None:
    """Tailwind, which builds the widgets written in Go, is partly machine code
    for the computer where Wave was built."""
    modules = [path for path in (scaffold / "nm").rglob("*.node") if not path.is_symlink()]
    if modules and all(made_for(module) == (package.system, package.arch) for module in modules):
        return
    say(f"fetching the widgets' Tailwind for {package.system} on {package.arch}")
    shutil.rmtree(scaffold / "nm")
    npm = "npm.cmd" if os.name == "nt" else "npm"
    options = ["--ignore-scripts", "--no-audit", "--no-fund", "--omit=dev"]
    system = [f"--os={NODE_SYSTEMS[package.system]}", f"--cpu={package.arch}"]
    if package.system == "linux":
        system.append("--libc=glibc")
    run(npm, "ci", *options, *system, cwd=scaffold, stdout=subprocess.DEVNULL)
    (scaffold / "node_modules").rename(scaffold / "nm")
    modules = list((scaffold / "nm").rglob("*.node"))
    if not modules or any(made_for(module) != (package.system, package.arch) for module in modules):
        raise Problem("npm did not bring Tailwind for that system")
