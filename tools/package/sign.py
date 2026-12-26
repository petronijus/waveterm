#!/usr/bin/env python3
"""Signs packages for the updater, and checks them.

    tools/package/sign.py [DIRECTORY]   (`just sign-packages`)

The directory is target/package, or another one where the packages of all three
systems came together.

WAVETERM_UPDATE_SECRET_KEY names the file with the secret key of minisign;
it asks for the key's password. The app accepts an update only with a signature
by the key in tools/package/update.pub, which is compiled into it. The signed
comment is the file's name with its version, so an old release cannot be passed
off as a new one. docs/release.md tells how the key is made.

A version of the channel `pj` also gets the files by which Wave 0.14 finds it
(electron.py).

Python >= 3.9, standard library only.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

import electron
from common import HERE, NAME, OUT, Problem, answer, run, say, version

KEY = "WAVETERM_UPDATE_SECRET_KEY"
ENDS = (".dmg", ".zip", ".deb", ".rpm", ".pkg.tar.zst", ".AppImage", ".tar.gz", "-setup.exe")


def main() -> None:
    parser = argparse.ArgumentParser(description="Signs packages for the updater, and checks them.")
    parser.add_argument("directory", nargs="?", type=Path, default=OUT, help="where they are (target/package)")
    directory = parser.parse_args().directory
    secret = os.environ.get(KEY)
    if not secret:
        raise Problem(f"{KEY} is not set: it names the file with the secret key that signs updates (docs/release.md)")
    if not Path(secret).is_file():
        raise Problem(f"{KEY} names {secret}, which is not a file")
    public = Path(os.environ.get("WAVETERM_UPDATE_PUBLIC_KEY") or HERE / "update.pub")
    if not public.is_file():
        raise Problem(f"there is no {public}: without it no app accepts the updates (docs/release.md)")
    minisign = os.environ.get("MINISIGN", "minisign")
    files = [
        path
        for path in sorted(directory.glob(f"{NAME}-{version()}-*"))
        if path.name.endswith(ENDS) and not path.name.endswith("-symbols.zip")
    ]
    if not files:
        raise Problem(f"there is no package of version {version()} in {directory}: run `just package` first")
    for file in files:
        # One signature each, as every one has a comment of its own.
        # minisign 2 would choose an ending by the kind of the key, and the app
        # looks for one: it can read both kinds.
        signature = Path(f"{file}.minisig")
        run(minisign, "-S", "-s", secret, "-x", signature, "-m", file, "-t", file.name)
        try:
            comment = answer(minisign, "-V", "-Q", "-p", public, "-x", signature, "-m", file)
        except Problem:
            signature.unlink()
            raise Problem(f"the app would refuse {file.name}: {public} is not the public half of {secret}") from None
        if comment != file.name:
            raise Problem(f"the signature of {file.name} says {comment!r}")
        say(signature.name)
    if electron.is_for(version()):
        electron.write(version(), directory)


if __name__ == "__main__":
    try:
        main()
    except Problem as problem:
        print(f"sign.py: {problem}", file=sys.stderr)
        sys.exit(1)
