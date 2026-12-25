#!/usr/bin/env bash
# Prints the path of wavesrv for this machine: $WAVESRV, or the one built in a
# checkout of Wave (WAVE_REPO, ../waveterm by default).
set -euo pipefail
cd "$(dirname "$0")/../.."
if [ -n "${WAVESRV:-}" ]; then
  echo "$WAVESRV"
  exit
fi
case "$(uname -m)" in
  arm64 | aarch64) arch=arm64 ;;
  *) arch=x64 ;;
esac
case "$(uname -s)" in
  MINGW* | MSYS*) suffix=.exe ;;
  *) suffix= ;;
esac
wave="${WAVE_REPO:-../waveterm}"
program="$wave/dist/bin/wavesrv.$arch$suffix"
if [ ! -x "$program" ]; then
  echo "no $program: build it there with \`task build:backend\`, or set WAVESRV" >&2
  exit 1
fi
path="$(cd "$(dirname "$program")" && pwd)/$(basename "$program")"
# A path of Git Bash means nothing to Windows.
if [ -n "$suffix" ]; then path="$(cygpath -m "$path")"; fi
echo "$path"
