#!/usr/bin/env python3
"""Writes what is made from the Go types: the schemas of the configuration, the
Go client of the RPC, and its Rust side in crates/wave-backend.

    tools/backend/generate.py            (`just gen`)
    tools/backend/generate.py --check    only says whether they are current

Python >= 3.9, Go, rustfmt.
"""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "package"))
from common import ROOT, Problem, answer, run

RUST = ROOT / "crates" / "wave-backend" / "src" / "generated.rs"
GO = [ROOT / "pkg" / "wshrpc" / "wshclient" / "wshclient.go", ROOT / "pkg" / "waveobj" / "metaconsts.go"]
GO += [ROOT / "pkg" / "wconfig" / "metaconsts.go"]


def written() -> dict[Path, bytes]:
    files = [RUST, *GO, *(ROOT / "schema").glob("*.json")]
    return {file: file.read_bytes() if file.exists() else b"" for file in files}


def main() -> int:
    is_check = sys.argv[1:] == ["--check"]
    before = written()
    run("go", "run", "./cmd/generateschema", cwd=ROOT, stdout=subprocess.DEVNULL)
    run("go", "run", "./cmd/generatego", cwd=ROOT, stdout=subprocess.DEVNULL)
    rust = answer("go", "run", "./cmd/generaters", cwd=ROOT) + "\n"
    config = ROOT / "rustfmt.toml"
    formatted = answer("rustfmt", "--edition", "2024", "--config-path", config, input=rust)
    RUST.write_text(formatted + "\n", encoding="utf-8", newline="\n")
    run("gofmt", "-w", *GO)
    after = written()
    changed = [file for file, content in after.items() if before.get(file) != content]
    for file in changed:
        print(f"{file.relative_to(ROOT)} {'was out of date: just gen' if is_check else 'written'}")
    if is_check:
        for file in changed:
            file.write_bytes(before.get(file, b""))
    return 1 if is_check and changed else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Problem as problem:
        print(f"generate.py: {problem}", file=sys.stderr)
        sys.exit(1)
