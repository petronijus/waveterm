#!/usr/bin/env python3
"""Builds the app and packs it for this system.

    tools/package/package.py [--arch arm64|x64] [--format FORMAT ...]   (`just package`)

The results land in target/package. Unless `--no-backend` says that dist is
ready, the Go part is built first (tools/backend/build.py --all).
Nothing is signed with anybody's identity or sent anywhere unless the
environment asks for it; docs/release.md has the variables.

`--program` packs a program that was built before, for example a stand-in for
another system with `--system`; `--debug` packs the debug build with the UI
check's driver.

Python >= 3.9; only fetches nfpm and the AppImage runtime, once.
"""

from __future__ import annotations

import argparse
import os
import shutil
import sys
import wave
from pathlib import Path

import licenses
import linux
import macos
import symbols
import windows
from binary import made_for
from common import MACHINE, OUT, ROOT, SYSTEM, Package, Problem, answer, fresh, run, say, version


def build(package: Package, debug: bool) -> Path:
    if package.system != SYSTEM:
        raise Problem(f"the program for {package.system} is built on {package.system}; --program packs one that exists")
    options = ["--features", "driver"] if debug else ["--release"]
    # Without --target for this machine, so that it shares what other builds left.
    directory = ROOT / "target"
    if package.arch != MACHINE:
        options += ["--target", package.target]
        directory /= package.target
    # An issue that was closed after that is not fixed in this build. The date of
    # the build itself would say nothing, and compile the app again each time.
    built = os.environ.get("SOURCE_DATE_EPOCH") or answer("git", "log", "-1", "--format=%ct", cwd=ROOT)
    environment = os.environ | {"WAVETERM_BUILT": built}
    run("cargo", "build", "--locked", "--package", "wave-app", *options, cwd=ROOT, env=environment)
    return directory / ("debug" if debug else "release") / package.program


def check(package: Package, program: Path) -> None:
    if not program.is_file():
        raise Problem(f"there is no {program}")
    if made_for(program) != (package.system, package.arch):
        raise Problem(f"{program} is for {made_for(program)}, not for {package.system} on {package.arch}")
    # A program for a window has no output on Windows.
    if (package.system, package.arch) == (SYSTEM, MACHINE) and SYSTEM != "windows":
        said = answer(program, "--version")
        if said.split()[-1:] != [package.version]:
            raise Problem(f"{program} says it is {said!r}, not {package.version}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--arch", choices=["arm64", "x64"], default=MACHINE)
    parser.add_argument("--system", choices=["macos", "linux", "windows"], default=SYSTEM)
    parser.add_argument("--format", choices=linux.FORMATS, action="append", help="of those for Linux")
    parser.add_argument("--program", type=Path, help="pack this one instead of building")
    parser.add_argument("--debug", action="store_true", help="the debug build, with the driver")
    parser.add_argument("--bundle-only", action="store_true", help="on macOS: no dmg and no zip")
    parser.add_argument("--no-backend", action="store_true", help="take the Go part from dist as it is")
    options = parser.parse_args()
    package = Package(version(), options.system, options.arch, is_debug=options.debug)

    OUT.mkdir(parents=True, exist_ok=True)
    program = options.program or build(package, options.debug)
    check(package, program)
    if not options.no_backend and package.system == SYSTEM:
        run(sys.executable, ROOT / "tools" / "backend" / "build.py", "--all", "--arch", package.arch)
    parts = fresh(OUT / f"parts-{package.system}-{package.arch}")
    wave.collect(package, parts)
    licenses.write(package, parts / "licenses" / "libraries.txt")

    def collect(resources: Path, kind: str) -> None:
        shutil.copytree(parts, resources, symlinks=True, dirs_exist_ok=True)
        # crates/wave-app/src/package.rs reads it.
        (resources / "package").write_text(f"{kind}\n", encoding="utf-8")

    if package.system == "macos":
        app = macos.bundle(package, program, collect)
        say(f"{app.name}: Info.plist and signature are valid")
        if macos.identity() == macos.AD_HOC:
            say(f"signed ad hoc: {macos.IDENTITY} names no identity, so this is for this computer only")
        results = [app] if options.bundle_only else macos.pack(package, app)
    elif package.system == "linux":
        results = linux.pack(package, program, collect, options.format or linux.FORMATS)
    else:
        results = windows.pack(package, program, collect)
    if not options.bundle_only:
        results += symbols.pack(package)
    shutil.rmtree(parts)
    for result in results:
        size = sum(path.lstat().st_size for path in [result, *result.rglob("*")])
        say(f"{result.relative_to(ROOT)}  {size / 1e6:.1f} MB")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Problem as problem:
        print(f"package.py: {problem}", file=sys.stderr)
        sys.exit(1)
