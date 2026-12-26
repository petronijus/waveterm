#!/usr/bin/env python3
"""Write what the editor knows about CSS and HTML (crates/wave-app/web-data).

The source is Microsoft's @vscode/web-custom-data (MIT), the data that Monaco
completes and explains CSS and HTML with. It needs npm, only here.
"""

import json
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

PACKAGE = "@vscode/web-custom-data@0.6.4"
TARGET = Path(__file__).resolve().parents[2] / "crates/wave-app/web-data"
OUT_OF_USE = {"obsolete", "nonstandard"}
# Prefixes that nobody writes any more; WebKit's are still needed.
GONE = ("-ms-", "-o-", "-khtml-", "-xv-", "-atsc-", "-moz-")


def text(entry: dict) -> str:
    description = entry.get("description") or ""
    return (description if isinstance(description, str) else description["value"]).strip()


def without_empty(entry: dict) -> dict:
    return {key: value for key, value in entry.items() if value}


def named(entry: dict) -> dict:
    return without_empty({"name": entry["name"], "about": text(entry)})


def in_use(entries: list[dict]) -> list[dict]:
    return [entry for entry in entries if not entry["name"].lstrip(":@").startswith(GONE)]


def css(data: dict) -> dict:
    def a_property(entry: dict) -> dict:
        kinds = [kind for kind in entry.get("restrictions", []) if kind != "enum"]
        return without_empty(
            {
                **named(entry),
                "syntax": entry.get("syntax", ""),
                "kinds": kinds,
                "values": [named(value) for value in in_use(entry.get("values", [])) if " " not in value["name"]],
                "of": entry.get("atRule", ""),
                "old": entry.get("status") in OUT_OF_USE,
            }
        )

    by_use = sorted(in_use(data["properties"]), key=lambda entry: (-entry.get("relevance", 50), entry["name"]))
    return {
        "properties": [a_property(entry) for entry in by_use],
        "rules": [named(entry) for entry in in_use(data["atDirectives"])],
        "pseudo_classes": [named(entry) for entry in in_use(data["pseudoClasses"])],
        "pseudo_elements": [named(entry) for entry in in_use(data["pseudoElements"])],
    }


def html(data: dict) -> dict:
    def an_attribute(entry: dict) -> dict:
        return without_empty({**named(entry), "set": entry.get("valueSet", "")})

    def a_tag(entry: dict) -> dict:
        attributes = [an_attribute(attribute) for attribute in entry["attributes"]]
        return without_empty({**named(entry), "void": entry.get("void", False), "attributes": attributes})

    return {
        "tags": [a_tag(entry) for entry in data["tags"]],
        "attributes": [an_attribute(entry) for entry in data["globalAttributes"]],
        "sets": {entry["name"]: [named(value) for value in entry["values"]] for entry in data["valueSets"]},
    }


def main() -> None:
    with tempfile.TemporaryDirectory() as directory:
        command = ["npm", "pack", "--silent", "--pack-destination", directory, PACKAGE]
        archive = subprocess.run(command, check=True, capture_output=True, encoding="utf-8").stdout.strip()
        with tarfile.open(Path(directory) / archive) as files:
            license = files.extractfile("package/LICENSE.md")
            assert license, "the package has no license"
            (TARGET / "LICENSE.md").write_bytes(license.read())
            for name, convert in [("css", css), ("html", html)]:
                source = files.extractfile(f"package/data/browsers.{name}-data.json")
                assert source, f"the package has no data for {name}"
                data = json.dumps(convert(json.load(source)), ensure_ascii=False, separators=(",", ":"))
                (TARGET / f"{name}.json").write_text(data + "\n", encoding="utf-8")
                print(f"{name}.json: {len(data) // 1024} KB")


if __name__ == "__main__":
    sys.exit(main())
