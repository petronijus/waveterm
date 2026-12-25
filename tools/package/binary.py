"""What a program is made for, read from its first bytes, and what a program
for Linux needs. Works on every system, so a mix-up of architectures shows
before a package is built, and no `readelf` is needed."""

from __future__ import annotations

import re
import struct
from pathlib import Path

MACHO = {0x0100000C: "arm64", 0x01000007: "x64"}
ELF = {183: "arm64", 62: "x64", 8: "mips"}
PE = {0xAA64: "arm64", 0x8664: "x64"}

DYNAMIC, STRING_TABLE, NEEDED, VERSION_NEEDS, VERSION_NEEDS_COUNT = 2, 5, 1, 0x6FFFFFFE, 0x6FFFFFFF


def made_for(path: Path) -> tuple[str, str] | None:
    """System and processor; none for a file that is not a program."""
    with path.open("rb") as file:
        head = file.read(4096)
    if head[:4] == b"\xcf\xfa\xed\xfe":
        return "macos", MACHO.get(struct.unpack_from("<I", head, 4)[0], "?")
    if head[:4] == b"\x7fELF":
        order = "<" if head[5] == 1 else ">"
        return "linux", ELF.get(struct.unpack_from(f"{order}H", head, 18)[0], "?")
    if head[:2] == b"MZ" and len(head) > 64:
        at = struct.unpack_from("<I", head, 0x3C)[0]
        if head[at : at + 4] == b"PE\0\0":
            return "windows", PE.get(struct.unpack_from("<H", head, at + 4)[0], "?")
    return None


def wave_version(path: Path) -> str | None:
    """The version that Go's linker wrote into `wavesrv` or `wsh`."""
    match = re.search(rb"-X main\.WaveVersion=([0-9A-Za-z.+-]+)", path.read_bytes())
    return match[1].decode() if match else None


def linux_needs(path: Path) -> tuple[list[str], str]:
    """The libraries of a 64-bit program for Linux, and the lowest version of
    glibc that it runs with ("" without glibc)."""
    data = path.read_bytes()
    assert data[:6] == b"\x7fELF\x02\x01", f"{path} is not a 64-bit little-endian ELF file"
    table, entry_size, entries = (*struct.unpack_from("<Q", data, 32), *struct.unpack_from("<HH", data, 54))
    segments = [struct.unpack_from("<IIQQQQQQ", data, table + i * entry_size) for i in range(entries)]

    def offset(address: int) -> int:
        """Where in the file is what the program sees at `address`?"""
        for kind, _, start, virtual, _, size, _, _ in segments:
            if kind == 1 and virtual <= address < virtual + size:
                return address - virtual + start
        raise ValueError(f"nothing at {address:#x}")

    tags: list[tuple[int, int]] = []
    for kind, _, start, _, _, size, _, _ in segments:
        if kind == DYNAMIC:
            tags = [struct.unpack_from("<QQ", data, at) for at in range(start, start + size, 16)]
            tags = tags[: next((i for i, (tag, _) in enumerate(tags) if tag == 0), len(tags))]
    first = dict(reversed(tags))
    if STRING_TABLE not in first:
        return [], ""
    strings = offset(first[STRING_TABLE])

    def string(at: int) -> str:
        return data[strings + at : data.index(b"\0", strings + at)].decode()

    versions = []
    at = offset(first[VERSION_NEEDS]) if VERSION_NEEDS in first else 0
    for _ in range(first.get(VERSION_NEEDS_COUNT, 0)):
        _, count, _, names, following = struct.unpack_from("<HHIII", data, at)
        name = at + names
        for _ in range(count):
            _, _, _, text, next_name = struct.unpack_from("<IHHII", data, name)
            versions.append(string(text))
            name += next_name
        at += following
    glibc = [tuple(map(int, v[6:].split("."))) for v in versions if re.fullmatch(r"GLIBC_[0-9.]+", v)]
    return [string(value) for tag, value in tags if tag == NEEDED], ".".join(map(str, max(glibc, default=())))
