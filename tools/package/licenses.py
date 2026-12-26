"""The licenses of the libraries inside the program. Most of them ask for
their text to go along with it."""

from __future__ import annotations

import json
from pathlib import Path

from common import ROOT, Package, answer

# Data in the program that no crate brings.
WEB_DATA = ROOT / "crates" / "wave-app" / "web-data" / "LICENSE.md"
TEXTS = ("license", "licence", "copying", "notice", "unlicense")


def write(package: Package, file: Path) -> None:
    common = ["--locked", "--manifest-path", ROOT / "Cargo.toml"]
    used = ["tree", *common, "--package", "wave-app", "--target", package.target, "--edges", "normal"]
    names = set(answer("cargo", *used, "--prefix", "none", "--format", "{p}").replace(" (*)", "").splitlines())
    names = {tuple(name.split()[:2]) for name in names}
    metadata = ["metadata", *common, "--format-version", "1", "--filter-platform", package.target]
    crates = json.loads(answer("cargo", *metadata))["packages"]
    crates = [crate for crate in crates if (crate["name"], f"v{crate['version']}") in names]

    # Hundreds of crates share a few texts, word for word.
    by_text: dict[str, list[str]] = {}
    for crate in sorted(crates, key=lambda crate: crate["name"]):
        if not crate["source"]:
            continue
        directory = Path(crate["manifest_path"]).parent
        files = [path for path in sorted(directory.iterdir()) if path.name.lower().startswith(TEXTS) and path.is_file()]
        text = "\n\n".join(path.read_text(encoding="utf-8", errors="replace").strip() for path in files)
        text = text or f"No text in the package; its license is {crate['license']}."
        origin = crate["repository"] or f"https://crates.io/crates/{crate['name']}"
        by_text.setdefault(text, []).append(f"{crate['name']} {crate['version']} ({crate['license']}) {origin}")
    parts = ["\n".join(crates) + "\n\n" + text for text, crates in by_text.items()]
    origin = "@vscode/web-custom-data https://github.com/microsoft/vscode-custom-data"
    parts.append(f"{origin}\n\n{WEB_DATA.read_text(encoding='utf-8').strip()}")
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(("\n\n" + "=" * 78 + "\n\n").join(parts) + "\n", encoding="utf-8")
