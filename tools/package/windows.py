"""Windows: an installer made with NSIS, and a zip to unpack anywhere."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import zipfile
from pathlib import Path

import symbols
from common import HERE, ICONS, NAME, SYSTEM, Package, Problem, fresh, run, say

# The certificate's fingerprint, as Wave's builds name it.
CERTIFICATE = "WINDOWS_SIGN_CERT_SHA1"
TIMESTAMPS = "http://timestamp.digicert.com"


def sdk(program: str) -> str:
    """A tool of the Windows SDK, which is on the PATH only in its own shell."""
    found = shutil.which(program)
    kits = Path(os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")) / "Windows Kits" / "10" / "bin"
    machine = "arm64" if "ARM64" in os.environ.get("PROCESSOR_ARCHITECTURE", "") else "x64"
    newest = sorted(
        kits.glob(f"10.*/{machine}/{program}"), key=lambda path: [int(n) for n in path.parts[-3].split(".")]
    )
    if not found and not newest:
        raise Problem(f"{program} is missing: install the Windows SDK")
    return found or str(newest[-1])


def add_long_paths(program: Path) -> None:
    """GPUI links its manifest into the program (scaling, version of the
    controls), and a program can have only one: this adds to it."""
    if SYSTEM != "windows":
        return say("not on Windows: the program's manifest stays without long paths")
    resource = f"{program};#1"
    manifest = HERE / "windows" / "longpaths.manifest"
    run(sdk("mt.exe"), "-nologo", f"-inputresource:{resource}", "-manifest", manifest, f"-outputresource:{resource}")


def sign(*files: Path) -> None:
    fingerprint = os.environ.get(CERTIFICATE)
    if not fingerprint:
        return say(f"not signed: {CERTIFICATE} names no certificate, so Windows will warn about the installer")
    options = ["/sha1", fingerprint, "/fd", "sha256", "/td", "sha256", "/tr", TIMESTAMPS]
    run(sdk("signtool.exe"), "sign", *options, *files)


def makensis() -> str:
    usual = Path(os.environ.get("PROGRAMFILES(X86)", r"C:\Program Files (x86)")) / "NSIS" / "makensis.exe"
    return os.environ.get("MAKENSIS") or shutil.which("makensis") or str(usual)


def pack(package: Package, program: Path, collect) -> list[Path]:
    results = []
    for kind, make in {"setup": installer, "zip": portable}.items():
        tree = fresh(package.out / f"windows-{package.arch}") / f"{NAME}-{package.version}-windows-{package.arch}"
        tree.mkdir()
        shutil.copy2(program, tree / package.program)
        symbols.split(program, tree / package.program, package)
        add_long_paths(tree / package.program)
        collect(tree, kind)
        # The signature is the last thing that touches a program.
        sign(tree / package.program, *(tree / "bin").glob("wavesrv.*.exe"), *(tree / "bin").glob("wsh-*-windows.*.exe"))
        results.append(make(package, tree))
        shutil.rmtree(tree.parent)
    return results


def installer(package: Package, tree: Path) -> Path:
    result = package.file("-setup.exe")
    numbers = re.match(r"\d+\.\d+\.\d+", package.version)
    assert numbers, f"{package.version} is not a semantic version"
    defines = {
        "VERSION": package.version,
        "NUMBERS": f"{numbers[0]}.0",
        "SOURCE": tree,
        "OUTPUT": result,
        "ICON": ICONS / "icon.ico",
        "ARCH": package.arch,
    }
    options = [f"-D{name}={value}" for name, value in defines.items()]
    run(makensis(), "-V2", "-WX", *options, HERE / "windows" / "installer.nsi", stdout=subprocess.PIPE)
    sign(result)
    return result


def portable(package: Package, tree: Path) -> Path:
    result = package.file(".zip")
    with zipfile.ZipFile(result, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as file:
        for path in sorted(tree.rglob("*")):
            file.write(path, path.relative_to(tree.parent))
    return result
