#!/usr/bin/env python3
"""Builds Wave's Go part into dist/, side by side as `wavesrv` wants it:
dist/bin, dist/schema, dist/tsunamiscaffold.

    tools/backend/build.py                 `wavesrv` and `wsh` for this machine
    tools/backend/build.py --all [--arch arm64|x64]
                                           what a package needs: `wsh` for every
                                           system, and the widgets' scaffold

Prints the path of `wavesrv`, and nothing else, to standard output. $WAVESRV
names another one, which then is only printed. Go skips what is up to date, so
this is quick to run before everything that starts the server.

`wavesrv` needs C (SQLite): the system's compiler on macOS, Zig elsewhere.

Python >= 3.9, Go; Node for --all.
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "package"))
from common import MACHINE, ROOT, SYSTEM, Problem, answer, fresh, run, version

DIST = ROOT / "dist"
GO_SYSTEM = {"macos": "darwin", "linux": "linux", "windows": "windows"}
GO_ARCH = {"arm64": "arm64", "x64": "amd64", "mips": "mips", "mips64": "mips64"}
# Where `wavesrv` can be asked to connect to.
WSH_TARGETS = [
    ("darwin", "arm64"),
    ("darwin", "x64"),
    ("linux", "arm64"),
    ("linux", "x64"),
    ("linux", "mips"),
    ("linux", "mips64"),
    ("windows", "x64"),
    ("windows", "arm64"),
]
# glibc 2.28 is that of Debian 10 and Red Hat 8.
ZIG_TARGETS = {
    ("linux", "arm64"): "aarch64-linux-gnu.2.28",
    ("linux", "x64"): "x86_64-linux-gnu.2.28",
    ("windows", "arm64"): "aarch64-windows-gnu",
    ("windows", "x64"): "x86_64-windows-gnu",
}


def build_time() -> str:
    """Of the last commit: the time of the build itself would make every one
    different, and Go link it again."""
    return answer("git", "log", "-1", "--format=%cd", "--date=format:%Y%m%d%H%M", cwd=ROOT)


def go_build(output: Path, package: str, system: str, arch: str, ldflags: str, *options: str, **variables: str) -> None:
    env = os.environ | {"GOOS": system, "GOARCH": GO_ARCH[arch]} | variables
    run("go", "build", *options, "-ldflags", ldflags, "-o", output, package, cwd=ROOT, env=env, stdout=sys.stderr)


def build_server(arch: str, stamp: str) -> Path:
    system = GO_SYSTEM[SYSTEM]
    output = DIST / "bin" / f"wavesrv.{arch}{'.exe' if SYSTEM == 'windows' else ''}"
    variables = {"CGO_ENABLED": "1"}
    if SYSTEM != "macos" and "CC" not in os.environ:
        variables["CC"] = f"{os.environ.get('ZIG', 'zig')} cc -target {ZIG_TARGETS[system, arch]}"
    tags = "osusergo,sqlite_omit_load_extension"
    go_build(output, "./cmd/server", system, arch, stamp, "-tags", tags, **variables)
    return output


def build_wsh(system: str, arch: str, stamp: str) -> None:
    name = f"wsh-{version()}-{system}.{arch}{'.exe' if system == 'windows' else ''}"
    go_build(DIST / "bin" / name, "./cmd/wsh", system, arch, f"-s -w {stamp}", CGO_ENABLED="0")


def drop_other_versions() -> None:
    """`wsh` has the version in its name, so an old one is never written over."""
    for file in (DIST / "bin").glob("wsh-*"):
        if not file.name.startswith(f"wsh-{version()}-"):
            file.unlink()


def build_scaffold() -> None:
    """What `wavesrv` puts beside a widget written in Go to build it."""
    npm = "npm.cmd" if os.name == "nt" else "npm"
    tsunami = ROOT / "tsunami"
    frontend, templates = tsunami / "frontend", tsunami / "templates"
    quiet = {"stdout": sys.stderr}
    run(npm, "ci", "--no-audit", "--no-fund", cwd=frontend, **quiet)
    run(npm, "run", "build", cwd=frontend, **quiet)
    scaffold = fresh(DIST / "tsunamiscaffold")
    shutil.copy2(templates / "package.json.tmpl", scaffold / "package.json")
    shutil.copy2(templates / "package-lock.json.tmpl", scaffold / "package-lock.json")
    run(npm, "ci", "--no-audit", "--no-fund", cwd=scaffold, **quiet)
    (scaffold / "node_modules").rename(scaffold / "nm")
    shutil.copytree(frontend / "dist", scaffold / "dist")
    sources = scaffold / "dist" / "tw"
    sources.mkdir()
    # Tailwind looks for the names of classes in these.
    used = [*(frontend / "src" / "element").glob("*.tsx"), *(tsunami / "ui").glob("*.go")]
    for file in [*used, tsunami / "engine" / "errcomponent.go"]:
        shutil.copy2(file, sources)
    for file in [*templates.glob("*.go.tmpl"), templates / "tailwind.css"]:
        shutil.copy2(file, scaffold)
    shutil.copy2(templates / "gitignore.tmpl", scaffold / ".gitignore")
    shutil.copy2(templates / "empty-gomod.tmpl", scaffold / "go.mod")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--all", action="store_true", help="everything that a package needs")
    parser.add_argument("--arch", choices=["arm64", "x64"], default=MACHINE)
    options = parser.parse_args()
    if not options.all and os.environ.get("WAVESRV"):
        print(os.environ["WAVESRV"])
        return 0

    (DIST / "bin").mkdir(parents=True, exist_ok=True)
    drop_other_versions()
    stamp = f"-X main.BuildTime={build_time()} -X main.WaveVersion={version()}"
    server = build_server(options.arch, stamp)
    targets = WSH_TARGETS if options.all else [(GO_SYSTEM[SYSTEM], options.arch)]
    # Go compiles in parallel by itself; more than two would only take memory.
    with ThreadPoolExecutor(2) as pool:
        list(pool.map(lambda target: build_wsh(*target, stamp), targets))
    shutil.copytree(ROOT / "schema", DIST / "schema", dirs_exist_ok=True)
    if options.all:
        build_scaffold()
    print(server)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Problem as problem:
        print(f"build.py: {problem}", file=sys.stderr)
        sys.exit(1)
