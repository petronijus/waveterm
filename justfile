# Wave task runner — https://just.systems. `just` lists the recipes.
# The fast lane (`just check`) is what the pre-push hook and the Claude Code
# Stop hook run; `just ci` is the full gate before a change counts as done.
# There is no hosted CI: these recipes are the CI, run on macOS, Linux and
# Windows (Git Bash) machines.

set shell := ["bash", "-euo", "pipefail", "-c"]

go_packages := "./cmd/... ./pkg/... ./db/..."

# List the recipes
default:
    @just --list --unsorted

# ── setup ────────────────────────────────────────────────────────────────

# One-time setup of a clone on a new machine (idempotent)
setup: doctor
    lefthook install
    cargo fetch --locked
    go mod download

# Check this machine against the pinned toolchain
doctor:
    tools/dev/doctor.sh

# ── fast lane ────────────────────────────────────────────────────────────

# Formatting, clippy, vet, the docs check and the tests
check: fmt-check lint lint-go lint-docs test test-go && prune

# Format every source file in place
fmt:
    tools/dev/format.sh --all

# Fail if any source file is not formatted
fmt-check:
    tools/dev/format.sh --check --all

# Static analysis
lint:
    cargo clippy --locked --workspace --all-targets --features driver -- -D warnings

# Static analysis of the Go part
lint-go:
    go vet {{ go_packages }}
    cd tsunami && go vet ./...

# Clippy for Windows from another system: `rustup target add x86_64-pc-windows-gnu` first
check-windows:
    tools/dev/check-windows.sh

# Docs name only recipes, files, headings and imports that exist
lint-docs:
    tools/dev/docs-check.py

# The docs agent goes through every change since its last review (the pre-push hook asks for it)
docs-review:
    tools/dev/docs-review.py run

# Unit tests, and the terminal against real programs on a real PTY
test:
    cargo test --locked --workspace --features driver

# Tests of the Go part; Go runs again only what changed
test-go:
    go test {{ go_packages }} | { grep -v "no test files" || true; }
    cd tsunami && go test ./... | { grep -v "no test files" || true; }

# The backend crate against the real wavesrv
test-backend:
    wavesrv="$(tools/backend/build.py)"; WAVESRV="$wavesrv" cargo test --locked -p wave-backend --test wavesrv -- --ignored

# Write what is made from the Go types: schemas, the Go client, the Rust side of the RPC
gen *options:
    tools/backend/generate.py {{ options }}

# Bundle the pages of the app's own web views from tools/web into assets/web (needs Node)
build-pages:
    cd tools/web && npm ci --no-audit --no-fund && node build.mjs

# ── full gate ────────────────────────────────────────────────────────────

# Everything: the fast lane, generated files, the backend, the running app, the optimised build
ci: check (gen "--check") test-backend test-ui build && prune-release

# Drive the app in a hidden window: every scenario in tools/dev/ui, or the ones named
test-ui *scenarios:
    tools/dev/ui-check.py {{ scenarios }}

# Optimised build
build:
    cargo build --locked --release

# wavesrv and wsh for this machine in dist; with --all what a package needs (Node)
build-backend *options:
    tools/backend/build.py {{ options }}

# ── packages ─────────────────────────────────────────────────────────────

# Installers for this system in target/package (docs/release.md)
package *options:
    tools/package/package.py {{ options }}

# Sign them for the updater, with the key that WAVETERM_UPDATE_SECRET_KEY names
sign-packages directory="target/package":
    tools/package/sign.py {{ quote(directory) }}

# Every size of the icon from assets/icon/icon.svg
icon:
    tools/package/icon.py

# ── everyday ─────────────────────────────────────────────────────────────

# Run the app (debug build)
run *args:
    wavesrv="$(tools/backend/build.py)"; WAVESRV="$wavesrv" cargo run --locked --features driver -- {{ args }}

# Drop what the last builds left in target/debug that the recipes above do not use
prune:
    tools/dev/prune-target.py target/debug \
        "cargo test --locked --workspace --features driver --no-run" \
        "cargo clippy --locked --workspace --all-targets --features driver -- -D warnings" \
        "cargo build --locked --features driver"

prune-release:
    tools/dev/prune-target.py target/release "cargo build --locked --release"
