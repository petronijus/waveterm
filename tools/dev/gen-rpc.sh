#!/usr/bin/env bash
# Generates crates/wave-backend/src/generated.rs from the Go types in a
# checkout of Wave (WAVE_REPO, ../waveterm by default). The checkout stays as
# it is. With --check, only says whether the file is current.
set -euo pipefail
cd "$(dirname "$0")/../.."
wave="$(cd "${WAVE_REPO:-../waveterm}" && pwd)"
target=crates/wave-backend/src/generated.rs
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python3 - "$wave/cmd/generaters/main.go" "$PWD/tools/gen-rpc/main.go" > "$work/overlay.json" <<'PY'
import json, sys
print(json.dumps({"Replace": {sys.argv[1]: sys.argv[2]}}))
PY
(cd "$wave" && go run -overlay "$work/overlay.json" ./cmd/generaters) > "$work/generated.rs"
rustfmt --edition 2024 --config-path rustfmt.toml "$work/generated.rs"
if cmp -s "$work/generated.rs" "$target"; then
  echo "$target is current"
elif [ "${1:-}" = --check ]; then
  echo "$target is out of date: just gen-rpc" >&2
  exit 1
else
  cp "$work/generated.rs" "$target"
  echo "$target written"
fi
