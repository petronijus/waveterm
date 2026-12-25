"""What turns the places in a crash report into functions, files and lines.

It is three quarters of the program, so it does not go to everybody. It stays in
target/package/symbols, and packed it is a file of the release, for whoever
reads a report (docs/debugging.md)."""

from __future__ import annotations

import shutil
import subprocess
from pathlib import Path

from common import NAME, OUT, SYSTEM, Package, run, say

PLACE = OUT / "symbols"


def split(program: Path, packed: Path, package: Package) -> None:
    """Takes them out of the copy of `program` that goes into a package."""
    if package.system != SYSTEM or package.is_debug:
        return
    PLACE.mkdir(parents=True, exist_ok=True)
    if SYSTEM == "macos":
        # It complains about each object of a library that is gone since the build.
        run("dsymutil", packed, "-o", replaced(place(package, ".dSYM")), stderr=subprocess.PIPE)
        run("strip", "-S", packed, stderr=subprocess.PIPE)
    elif SYSTEM == "linux":
        symbols = replaced(place(package, ".debug"))
        run("objcopy", "--only-keep-debug", program, symbols)
        run("strip", "--strip-debug", packed)
        run("objcopy", f"--add-gnu-debuglink={symbols}", packed)
    elif program.with_suffix(".pdb").exists():
        shutil.copy2(program.with_suffix(".pdb"), replaced(place(package, ".pdb")))


def pack(package: Package) -> list[Path]:
    results = []
    for symbols in (place(package, end) for end in (".dSYM", ".debug", ".pdb")):
        if package.system == SYSTEM and not package.is_debug and symbols.exists():
            say("packing the symbols")
            name = package.file("-symbols")
            results.append(Path(shutil.make_archive(str(name), "zip", PLACE, symbols.name)))
    return results


def place(package: Package, end: str) -> Path:
    return PLACE / f"{NAME}-{package.version}-{package.system}-{package.arch}{end}"


def replaced(path: Path) -> Path:
    if path.is_dir():
        shutil.rmtree(path)
    path.unlink(missing_ok=True)
    return path
