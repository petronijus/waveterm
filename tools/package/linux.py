"""Linux: deb, rpm and pacman packages with nfpm, an AppImage and a tar.gz.
Everything but the program itself can be packed on any Unix."""

from __future__ import annotations

import json
import os
import shutil
import stat
import subprocess
import tarfile
from pathlib import Path

import symbols
from binary import linux_needs
from common import (
    HERE,
    HOMEPAGE,
    ICONS,
    LICENSE,
    MAINTAINER,
    NAME,
    PROGRAM,
    SUMMARY,
    Package,
    Problem,
    fetch,
    fresh,
    nfpm,
    run,
    say,
)

PLACE = f"/usr/lib/{PROGRAM}"
DESKTOP = HERE / "linux" / f"{PROGRAM}.desktop"
# They see to /usr/bin/waveterm, which the packages up to 0.14 left in an odd state.
LINK, UNLINK = HERE / "linux" / "command.sh", HERE / "linux" / "uncommand.sh"

# The packages with a library, in Debian and in Arch. RPM has the library's own
# name. A library that is not here stops the packaging: its package would be
# missing on somebody's computer.
LIBRARIES = {
    "libwebkit2gtk-4.1.so.0": ("libwebkit2gtk-4.1-0", "webkit2gtk-4.1"),
    "libjavascriptcoregtk-4.1.so.0": ("libjavascriptcoregtk-4.1-0", "webkit2gtk-4.1"),
    "libsoup-3.0.so.0": ("libsoup-3.0-0", "libsoup3"),
    "libgtk-3.so.0": ("libgtk-3-0t64 | libgtk-3-0", "gtk3"),
    "libgdk-3.so.0": ("libgtk-3-0t64 | libgtk-3-0", "gtk3"),
    "libgdk_pixbuf-2.0.so.0": ("libgdk-pixbuf-2.0-0", "gdk-pixbuf2"),
    "libcairo.so.2": ("libcairo2", "cairo"),
    "libcairo-gobject.so.2": ("libcairo-gobject2", "cairo"),
    "libpango-1.0.so.0": ("libpango-1.0-0", "pango"),
    "libpangocairo-1.0.so.0": ("libpangocairo-1.0-0", "pango"),
    "libatk-1.0.so.0": ("libatk1.0-0t64 | libatk1.0-0", "at-spi2-core"),
    "libharfbuzz.so.0": ("libharfbuzz0b", "harfbuzz"),
    "libglib-2.0.so.0": ("libglib2.0-0t64 | libglib2.0-0", "glib2"),
    "libgobject-2.0.so.0": ("libglib2.0-0t64 | libglib2.0-0", "glib2"),
    "libgio-2.0.so.0": ("libglib2.0-0t64 | libglib2.0-0", "glib2"),
    "libgmodule-2.0.so.0": ("libglib2.0-0t64 | libglib2.0-0", "glib2"),
    "libX11.so.6": ("libx11-6", "libx11"),
    "libX11-xcb.so.1": ("libx11-xcb1", "libx11"),
    "libXi.so.6": ("libxi6", "libxi"),
    "libXcursor.so.1": ("libxcursor1", "libxcursor"),
    "libXrandr.so.2": ("libxrandr2", "libxrandr"),
    "libXtst.so.6": ("libxtst6", "libxtst"),
    "libxcb.so.1": ("libxcb1", "libxcb"),
    "libxcb-xkb.so.1": ("libxcb-xkb1", "libxcb"),
    "libxkbcommon.so.0": ("libxkbcommon0", "libxkbcommon"),
    "libxkbcommon-x11.so.0": ("libxkbcommon-x11-0", "libxkbcommon-x11"),
    "libwayland-client.so.0": ("libwayland-client0", "wayland"),
    "libfontconfig.so.1": ("libfontconfig1", "fontconfig"),
    "libfreetype.so.6": ("libfreetype6", "freetype2"),
    "libgcc_s.so.1": ("libgcc-s1", "gcc-libs"),
    "libstdc++.so.6": ("libstdc++6", "gcc-libs"),
}
GLIBC = ("libc.so.", "libm.so.", "libdl.so.", "libpthread.so.", "librt.so.", "ld-linux", "libutil.so.")
# The renderer opens one of them by itself, so the program does not name them.
RENDERERS = {
    "deb": ["libvulkan1", "mesa-vulkan-drivers"],
    "rpm": ["vulkan-loader", "mesa-vulkan-drivers"],
    "archlinux": ["vulkan-icd-loader", "vulkan-driver"],
}

# With it an AppImage starts by itself. The same program for every image.
RUNTIME = "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-"
RUNTIMES = {
    "arm64": ("aarch64", "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"),
    "x64": ("x86_64", "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"),
}

FORMATS = ["deb", "rpm", "pacman", "appimage", "tar"]


def dependencies(program: Path) -> dict[str, list[str]]:
    libraries, glibc = linux_needs(program)
    unknown = [name for name in libraries if name not in LIBRARIES and not name.startswith(GLIBC)]
    if unknown:
        raise Problem(f"the program needs {', '.join(unknown)}: add the packages to LIBRARIES in {__file__}")
    known = [name for name in libraries if name in LIBRARIES]
    result = {
        "deb": sorted({LIBRARIES[name][0] for name in known}),
        "archlinux": sorted({LIBRARIES[name][1] for name in known}),
        "rpm": sorted(f"{name}()(64bit)" for name in known),
    }
    if glibc:
        say(f"the program needs glibc {glibc} or newer")
        result["deb"].insert(0, f"libc6 (>= {glibc})")
        result["archlinux"].insert(0, f"glibc>={glibc}")
        result["rpm"].insert(0, f"libc.so.6(GLIBC_{glibc})(64bit)")
    return result


def pack(package: Package, program: Path, collect, formats: list[str]) -> list[Path]:
    results = []
    for kind in formats:
        tree = fresh(package.out / f"linux-{package.arch}") / f"{NAME}-{package.version}-linux-{package.arch}"
        tree.mkdir()
        shutil.copy2(program, tree / PROGRAM)
        (tree / PROGRAM).chmod(0o755)
        symbols.split(program, tree / PROGRAM, package)
        collect(tree, kind)
        make = {"appimage": appimage, "tar": tarball}.get(kind)
        results.append(make(package, tree) if make else system_package(package, tree, kind))
        shutil.rmtree(tree.parent)
    return results


def system_package(package: Package, tree: Path, kind: str) -> Path:
    format_, end = {"deb": ("deb", ".deb"), "rpm": ("rpm", ".rpm"), "pacman": ("archlinux", ".pkg.tar.zst")}[kind]
    icons = [
        {"src": str(icon), "dst": f"/usr/share/icons/hicolor/{icon.stem}x{icon.stem}/apps/{PROGRAM}.png"}
        for icon in sorted(ICONS.glob("*.png"))
    ]
    command = {"src": f"{PLACE}/{PROGRAM}", "dst": f"/usr/bin/{PROGRAM}", "type": "symlink"}
    description = {
        "name": PROGRAM,
        "arch": {"x64": "amd64", "arm64": "arm64"}[package.arch],
        "platform": "linux",
        "version": package.version,
        "version_schema": "semver",
        "release": "1",
        "section": "utils",
        "priority": "optional",
        "maintainer": MAINTAINER,
        "description": SUMMARY,
        "homepage": HOMEPAGE,
        "license": LICENSE,
        "umask": 0o022,
        "contents": [
            {"src": str(tree), "dst": PLACE, "type": "tree"},
            *([] if kind == "pacman" else [command]),
            {"src": str(DESKTOP), "dst": f"/usr/share/applications/{PROGRAM}.desktop"},
            {"src": str(ICONS / "icon.svg"), "dst": f"/usr/share/icons/hicolor/scalable/apps/{PROGRAM}.svg"},
            *icons,
        ],
        "depends": dependencies(tree / PROGRAM)[format_],
        "recommends": RENDERERS[format_],
        # With rpm the old package goes after everything else but this script.
        "rpm": {"group": "System/Shells", "summary": SUMMARY, "scripts": {"posttrans": str(LINK)}},
        "archlinux": {"packager": MAINTAINER, "scripts": {"postupgrade": str(LINK)}},
        "scripts": {
            "deb": {"postinstall": str(LINK)},
            "rpm": {},
            "archlinux": {"postinstall": str(LINK), "preremove": str(UNLINK)},
        }[format_],
    }
    # Every JSON file is a YAML file, which is what nfpm reads.
    config = tree.parent / "nfpm.yaml"
    config.write_text(json.dumps(description, indent=2), encoding="utf-8")
    result = package.file(end)
    run(nfpm(), "package", "--config", config, "--packager", format_, "--target", result, stdout=subprocess.DEVNULL)
    return result


def appimage(package: Package, tree: Path) -> Path:
    directory = tree.parent / "AppDir"
    (directory / "usr" / "lib").mkdir(parents=True)
    shutil.copytree(tree, directory / "usr" / "lib" / PROGRAM, symlinks=True)
    shutil.copy2(HERE / "linux" / "AppRun", directory)
    shutil.copy2(DESKTOP, directory)
    shutil.copy2(ICONS / "256.png", directory / f"{PROGRAM}.png")
    (directory / ".DirIcon").symlink_to(f"{PROGRAM}.png")
    image = tree.parent / "squashfs"
    options = [
        "-root-owned",
        "-noappend",
        "-no-xattrs",
        "-comp",
        "zstd",
        "-Xcompression-level",
        "19",
        "-quiet",
        "-no-progress",
    ]
    mksquashfs = os.environ.get("MKSQUASHFS", "mksquashfs")
    run(mksquashfs, directory, image, *options, stdout=subprocess.DEVNULL)
    name, checksum = RUNTIMES[package.arch]
    result = package.file(".AppImage")
    with result.open("wb") as file:
        file.write(fetch(RUNTIME + name, checksum).read_bytes())
        with image.open("rb") as content:
            shutil.copyfileobj(content, file)
    result.chmod(result.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return result


def tarball(package: Package, tree: Path) -> Path:
    share = tree / "share"
    share.mkdir()
    shutil.copy2(DESKTOP, share)
    shutil.copy2(ICONS / "icon.svg", share / f"{PROGRAM}.svg")

    def anybody(entry: tarfile.TarInfo) -> tarfile.TarInfo:
        entry.uid = entry.gid = 0
        entry.uname = entry.gname = "root"
        return entry

    result = package.file(".tar.gz")
    with tarfile.open(result, "w:gz") as file:
        file.add(tree, tree.name, filter=anybody)
    return result
