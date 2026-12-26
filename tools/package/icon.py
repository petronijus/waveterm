#!/usr/bin/env python3
"""Makes every size of the icon from assets/icon/icon.svg.

The results are committed, so only a change of the drawing needs this script
and `rsvg-convert` (librsvg). `icon.icns` and `icon.ico` are containers of
PNG files, written here, so that no tool of one system is needed.

    just icon

Python >= 3.9, standard library only.
"""

from __future__ import annotations

import re
import struct
import subprocess
import zlib
from pathlib import Path

ICON = Path(__file__).resolve().parents[2] / "assets" / "icon"
LINUX = [16, 32, 48, 64, 128, 256, 512]
WINDOWS = [16, 20, 24, 32, 40, 48, 64, 256]
# Apple's names for the PNG of a size in pixels; the second ones are for
# screens with two pixels per point.
MACOS = [
    ("icp4", 16),
    ("icp5", 32),
    ("ic07", 128),
    ("ic08", 256),
    ("ic09", 512),
    ("ic11", 32),
    ("ic12", 64),
    ("ic13", 256),
    ("ic14", 512),
    ("ic10", 1024),
]
# On macOS the shape takes 824 of 1024 points, with its shadow in the rest.
GRID = 824 / 1024


def draw(svg: str, size: int) -> bytes:
    command = ["rsvg-convert", "--width", str(size), "--height", str(size), "--format", "png"]
    return subprocess.run(command, input=svg.encode(), stdout=subprocess.PIPE, check=True).stdout


def on_apples_grid(svg: str) -> str:
    match = re.fullmatch(r"\s*<svg[^>]*>(.*)</svg>\s*", svg, re.DOTALL)
    assert match, "icon.svg is not one <svg> element"
    margin = 1024 * (1 - GRID) / 2
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">
      <filter id="shadow" x="-10%" y="-10%" width="120%" height="125%">
        <feDropShadow dx="0" dy="12" stdDeviation="12" flood-opacity="0.35"/>
      </filter>
      <g filter="url(#shadow)">
        <g transform="translate({margin} {margin}) scale({GRID})">{match[1]}</g>
      </g>
    </svg>"""


def icns(svg: str) -> bytes:
    parts = b""
    for name, size in MACOS:
        png = draw(svg, size)
        parts += name.encode() + struct.pack(">I", len(png) + 8) + png
    return b"icns" + struct.pack(">I", len(parts) + 8) + parts


def pixels(png: bytes) -> tuple[int, list[bytearray]]:
    """The size and the rows of a square PNG with four bytes per pixel."""
    size, _, depth, color = struct.unpack(">IIBB", png[16:26])
    assert (depth, color) == (8, 6), "expected 8 bits of red, green, blue and alpha"
    data, at = b"", 8
    while at < len(png):
        length, name = struct.unpack(">I4s", png[at : at + 8])
        data += png[at + 8 : at + 8 + length] if name == b"IDAT" else b""
        at += length + 12
    data = zlib.decompress(data)
    rows, above, width = [], bytearray(size * 4), size * 4
    for start in range(0, len(data), width + 1):
        method, row = data[start], bytearray(data[start + 1 : start + 1 + width])
        for i in range(width):
            left = row[i - 4] if i >= 4 else 0
            up, corner = above[i], above[i - 4] if i >= 4 else 0
            guess = left + up - corner
            nearest = min((left, up, corner), key=lambda value: abs(guess - value))
            row[i] = (row[i] + (0, left, up, (left + up) // 2, nearest)[method]) & 255
        rows.append(row)
        above = row
    return size, rows


def dib(png: bytes) -> bytes:
    """The old form, which every program on Windows reads: a bitmap from the
    bottom up, then a mask that the alpha channel makes superfluous."""
    size, rows = pixels(png)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    picture = b"".join(
        bytes(byte for i in range(0, len(row), 4) for byte in (row[i + 2], row[i + 1], row[i], row[i + 3]))
        for row in reversed(rows)
    )
    return header + picture + bytes((size + 31) // 32 * 4 * size)


def ico(svg: str) -> bytes:
    pictures = [draw(svg, size) for size in WINDOWS]
    pictures = [png if size == 256 else dib(png) for size, png in zip(WINDOWS, pictures)]
    header = struct.pack("<HHH", 0, 1, len(pictures))
    offset = len(header) + 16 * len(pictures)
    for size, picture in zip(WINDOWS, pictures):
        # A size of 256 is written as 0.
        header += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(picture), offset)
        offset += len(picture)
    return header + b"".join(pictures)


def main() -> None:
    svg = (ICON / "icon.svg").read_text(encoding="utf-8")
    (ICON / "icon.icns").write_bytes(icns(on_apples_grid(svg)))
    (ICON / "icon.ico").write_bytes(ico(svg))
    for size in LINUX:
        (ICON / f"{size}.png").write_bytes(draw(svg, size))
    print(f"wrote icon.icns, icon.ico and {len(LINUX)} PNG files to {ICON}")


if __name__ == "__main__":
    main()
