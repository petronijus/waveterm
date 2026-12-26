#!/usr/bin/env python3
"""Drive the real application and check what it does.

Runs the debug build with GPUI Kit's driver (`GPUI_KIT_DRIVER=stdin`): the
app stays in the background and gets its input in-process, so nothing on the
desktop is touched. Every scenario (a file in tools/dev/ui/ with SETTINGS and
`scenario(kit)`) gets a home of its own, with its own `wavesrv` and store.
What is typed goes to real shells, which prove what they received by writing
files; browser panes load pages from a server in this script. Screenshots
land in target/ui/ (without web pages: those are native views GPUI does not
paint).

    tools/dev/ui-check.py [scenario ...]      (`just test-ui`)

Python >= 3.9, standard library only.
"""

from __future__ import annotations

import importlib
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

SCENARIOS = Path(__file__).resolve().parent / "ui"
sys.path.insert(0, str(SCENARIOS))
import kit  # noqa: E402

AT_ONCE = 3


def main() -> int:
    known = sorted(path.stem for path in SCENARIOS.glob("*.py") if path.stem != "kit")
    names = sys.argv[1:] or known
    unknown = set(names) - set(known)
    if unknown:
        print(f"no scenario {', '.join(sorted(unknown))}; there are {', '.join(known)}", file=sys.stderr)
        return 2
    subprocess.run(["cargo", "build", "--locked", "--features", "driver"], cwd=kit.ROOT, check=True)
    wavesrv = subprocess.run(
        [sys.executable, kit.ROOT / "tools" / "backend" / "build.py"],
        check=True,
        stdout=subprocess.PIPE,
        encoding="utf-8",
    ).stdout.strip()
    kit.SHOTS.mkdir(parents=True, exist_ok=True)

    def run(name: str) -> str:
        module = importlib.import_module(name)
        return kit.run(name, module.SETTINGS, module.scenario, wavesrv)

    with ThreadPoolExecutor(AT_ONCE) as pool:
        results = dict(zip(names, pool.map(run, names)))
    for name, failure in results.items():
        if failure:
            print(f"  FAILED  {name}: {failure}", file=sys.stderr)
    return 1 if any(results.values()) else 0


if __name__ == "__main__":
    if os.name == "nt" and not sys.flags.utf8_mode:
        # Python reads and writes in the system's old character set there.
        sys.exit(subprocess.run([sys.executable, "-X", "utf8", *sys.argv]).returncode)
    sys.exit(main())
