#!/usr/bin/env bash
# Checks this machine against the toolchain pinned in AGENTS.md and prints
# the fix for anything missing. Exit 1 when something required is wrong.
# `check && ok … || bad …` is if/else here: ok and warn only print.
# shellcheck disable=SC2015
set -uo pipefail

fail=0
ok() { printf '  \033[32m✓\033[0m %s\n' "$1"; }
bad() { printf '  \033[31m✗\033[0m %s\n      → %s\n' "$1" "$2"; fail=1; }
warn() { printf '  \033[33m!\033[0m %s\n      → %s\n' "$1" "$2"; }
has() { command -v "$1" >/dev/null 2>&1; }

# The first version number in a command's output.
ver() { "$@" 2>/dev/null | grep -Eo '[0-9]+\.[0-9]+(\.[0-9]+)?' | head -1; }
# at_least <have> <want>: version comparison by sort -V.
at_least() { [[ -n "$1" && "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -1)" == "$2" ]]; }
# The pacman package that owns a tool, if pacman installed it.
pacman_pkg() { has pacman && has "$1" && pacman -Qqo "$(command -v "$1")" 2>/dev/null; }
# tool_ver <tool> <args…>: the tool's own answer, else its package's version
# (distro builds can lack the stamp: Arch's gitleaks prints "version is set
# by build process").
tool_ver() {
  local v pkg
  v="$(ver "$@")"
  if [[ -z "$v" ]] && pkg="$(pacman_pkg "$1")"; then
    v="$(pacman -Q "$pkg" | awk '{print $2}' | grep -Eo '^[0-9]+\.[0-9]+(\.[0-9]+)?')"
  fi
  printf '%s' "$v"
}
# How to install a package on this machine.
install() {
  if has pacman; then echo "sudo pacman -S $1"
  elif has brew; then echo "brew install $1"
  else echo "install $1 (docs/development.md, Toolchain)"; fi
}

echo "Toolchain"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
want_rust="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$root/rust-toolchain.toml")"
if has rustup; then
  rustup toolchain list | grep -q "^$want_rust-" && ok "rust $want_rust (rust-toolchain.toml)" \
    || bad "rust $want_rust missing" "rustup toolchain install $want_rust"
else
  bad "rustup missing (it reads rust-toolchain.toml)" "https://rustup.rs"
fi
want_go="$(sed -n 's/^go \([0-9.]*\)$/\1/p' "$root/go.mod")"
v="$(ver go version)"
at_least "$v" "$want_go" && ok "go $v" || bad "go ${v:-missing} (want ≥ $want_go: go.mod)" "$(install go)"
# libghostty-vt builds Ghostty's own Zig sources, which need exactly 0.17.
v="$(ver "${ZIG:-zig}" version)"
[[ "$v" == 0.17* ]] && ok "zig $v" || bad "zig ${v:-missing} (want 0.17.x: libghostty-vt)" "$(install zig), or point ZIG at a 0.17 binary"
case "$(uname)" in
  Darwin)
    # GPUI compiles its shaders with the Metal toolchain.
    xcrun -f metal >/dev/null 2>&1 && ok "metal compiler" || bad "metal compiler missing" "xcodebuild -downloadComponent MetalToolchain" ;;
  Linux)
    # The browser pane is WebKitGTK; GPUI needs the X11 and font libraries.
    for lib in webkit2gtk-4.1 gtk+-3.0 xkbcommon-x11 xcb fontconfig; do
      pkg-config --exists "$lib" 2>/dev/null && ok "$lib" || bad "$lib missing" "docs/development.md, Linux"
    done ;;
esac

echo "Dev tools"
tools=(just lefthook python3 uvx)
for t in "${tools[@]}"; do
  has "$t" && ok "$t" || bad "$t missing" "$(install "$(sed 's/^python3$/python/; s/^uvx$/uv/' <<<"$t")")"
done
v="$(ver node --version)"
at_least "$v" 20 && ok "node $v" || warn "node ${v:-missing} (want ≥ 20)" "$(install node): only packages and \`just build-pages\` need it"
# The pre-commit hook runs `gitleaks git --pre-commit --staged` (8.19+).
v="$(tool_ver gitleaks version)"
at_least "$v" 8.19 && ok "gitleaks $v" || bad "gitleaks ${v:-missing or unknown version} (want ≥ 8.19)" "$(install gitleaks)"

echo "Project"
# --git-path: in a linked worktree `.git` is a file and the hooks live in the
# main checkout's git directory.
pre_commit="$(git -C "$root" rev-parse --path-format=absolute --git-path hooks/pre-commit)"
[[ -x "$pre_commit" ]] && grep -q lefthook "$pre_commit" \
  && ok "git hooks installed" || warn "git hooks not installed" "lefthook install"

exit $fail
