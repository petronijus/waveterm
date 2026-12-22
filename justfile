# waveterm-next task runner — https://just.systems. `just` lists the recipes.
# The fast lane (`just check`) is what the pre-push hook and the Claude Code
# Stop hook run; `just ci` is the full gate before a change counts as done.
# There is no hosted CI: these recipes are the CI, run on macOS, Linux and
# Windows (Git Bash) machines.

set shell := ["bash", "-euo", "pipefail", "-c"]

# List the recipes
default:
    @just --list --unsorted

# ── setup ────────────────────────────────────────────────────────────────

# One-time setup of a clone on a new machine (idempotent)
setup: doctor
    lefthook install
    cargo fetch --locked

# Check this machine against the pinned toolchain
doctor:
    tools/dev/doctor.sh

# ── fast lane ────────────────────────────────────────────────────────────

# Formatting, clippy, the docs check and the tests
check: fmt-check lint lint-docs test && prune

# Format every source file in place
fmt:
    tools/dev/format.sh --all

# Fail if any source file is not formatted
fmt-check:
    tools/dev/format.sh --check --all

# Static analysis
lint:
    cargo clippy --locked --workspace --all-targets --features driver -- -D warnings

# Docs name only recipes, files, headings and imports that exist
lint-docs:
    tools/dev/docs-check.py

# Unit tests, and the terminal against real programs on a real PTY
test:
    cargo test --locked --workspace --features driver

# The backend crate against the real wavesrv, from a checkout of Wave where it was built (WAVE_REPO, ../waveterm by default)
test-backend:
    wavesrv="$(tools/dev/wavesrv-path.sh)"; WAVESRV="$wavesrv" cargo test --locked -p wave-backend --test wavesrv -- --ignored

# Write the Rust side of Wave's RPC from the Go types of that checkout
gen-rpc:
    tools/dev/gen-rpc.sh

# ── full gate ────────────────────────────────────────────────────────────

# Everything: the fast lane, the backend, the running app, the optimised build
ci: check test-backend test-ui build && prune-release

# Drive the app in a hidden window: typing, splits, focus, closing
test-ui:
    tools/dev/ui-check.py

# Optimised build
build:
    cargo build --locked --release

# ── everyday ─────────────────────────────────────────────────────────────

# Run the app (debug build)
run *args:
    wavesrv="$(tools/dev/wavesrv-path.sh)"; WAVESRV="$wavesrv" cargo run --locked --features driver -- {{ args }}

# Drop what the last builds left in target/debug that the recipes above do not use
prune:
    tools/dev/prune-target.py target/debug \
        "cargo test --locked --workspace --features driver --no-run" \
        "cargo clippy --locked --workspace --all-targets --features driver -- -D warnings" \
        "cargo build --locked --features driver"

prune-release:
    tools/dev/prune-target.py target/release "cargo build --locked --release"
