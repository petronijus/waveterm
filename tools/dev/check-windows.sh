#!/usr/bin/env bash
# Clippy for Windows from macOS or Linux: what is only compiled there breaks
# without anybody noticing. Nothing is linked, so zig is enough of a C compiler
# and an empty file enough of a resource.
#
# The app itself is built with MSVC on Windows; this is the GNU target, whose
# headers zig brings along.
set -euo pipefail
cd "$(dirname "$0")/../.."
target=x86_64-pc-windows-gnu
if ! rustup target list --installed | grep -qx "$target"; then
  echo "missing: rustup target add $target" >&2
  exit 1
fi
zig="${ZIG:-zig}"
wrappers="$PWD/target/check-windows"
mkdir -p "$wrappers"

# cc-rs names the target in a way that zig does not know. They are in the PATH,
# so not under names that the build for this system looks for.
wrap() {
  cat >"$wrappers/$1" <<EOF
#!/usr/bin/env bash
arguments=()
for argument in "\$@"; do
  case "\$argument" in --target=*) ;; *) arguments+=("\$argument") ;; esac
done
exec "$zig" $2 "\${arguments[@]}"
EOF
}
wrap windows-cc "cc -target x86_64-windows-gnu"
wrap windows-c++ "c++ -target x86_64-windows-gnu"
wrap windows-ar ar
cat >"$wrappers/x86_64-w64-mingw32-windres" <<'EOF'
#!/usr/bin/env bash
while [ $# -gt 0 ]; do
  case "$1" in
    -o | --output) : >"$2"; shift ;;
    --output=*) : >"${1#*=}" ;;
  esac
  shift
done
EOF
chmod +x "$wrappers"/*

export PATH="$wrappers:$PATH"
export CC_x86_64_pc_windows_gnu="$wrappers/windows-cc"
export CXX_x86_64_pc_windows_gnu="$wrappers/windows-c++"
export AR_x86_64_pc_windows_gnu="$wrappers/windows-ar"
exec cargo clippy --locked --workspace --all-targets --features driver --target "$target" -- -D warnings
