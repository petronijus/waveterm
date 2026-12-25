#!/usr/bin/env bash
# Takes from a checkout of Wave (WAVE_REPO, ../waveterm by default) what this
# app must have the same: crates/wave-backend/src/generated.rs, made from the
# Go types, and copies of the schemas and defaults of the configuration in
# crates/wave-app/schema. The checkout stays as it is. With --check, only says
# whether the files are current.
set -euo pipefail
cd "$(dirname "$0")/../.."
wave="$(cd "${WAVE_REPO:-../waveterm}" && pwd)"
schemas=crates/wave-app/schema
outdated=0
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python3 - "$wave/cmd/generaters/main.go" "$PWD/tools/gen-rpc/main.go" > "$work/overlay.json" <<'PY'
import json, sys
print(json.dumps({"Replace": {sys.argv[1]: sys.argv[2]}}))
PY
(cd "$wave" && go run -overlay "$work/overlay.json" ./cmd/generaters) > "$work/generated.rs"
rustfmt --edition 2024 --config-path rustfmt.toml "$work/generated.rs"

take() {
  if cmp -s "$1" "$2"; then
    echo "$2 is current"
  elif [ "$mode" = --check ]; then
    echo "$2 is out of date: just gen-rpc" >&2
    outdated=1
  else
    cp "$1" "$2"
    echo "$2 written"
  fi
}

mode="${1:-}"
take "$work/generated.rs" crates/wave-backend/src/generated.rs
for name in aipresets backgrounds connections settings waveai widgets; do
  take "$wave/schema/$name.json" "$schemas/$name.json"
done
for name in flags uithemes; do
  take "$wave/pkg/wconfig/defaultconfig/$name.json" "$schemas/default-$name.json"
done
exit "$outdated"
