#!/usr/bin/env bash
# Format (or, with --check, verify) files by type. The single formatter entry
# point for `just fmt`, the lefthook pre-commit hook and the Claude Code
# PostToolUse hook, so all three agree.
#
#   tools/dev/format.sh [--check] <file>...
#   tools/dev/format.sh [--check] --all
#   tools/dev/format.sh --edit <file>...   (the Claude Code hook, after every edit)
#
# --edit leaves unused imports alone: an edit that adds an import usually
# comes before the edit that uses it, and autofixing it away in between
# deletes the import the next edit needs. The pre-commit hook and
# `just check` still catch the ones that stay unused.
#
# Exit 1 when --check finds unformatted files, a linter reports something the
# formatter cannot fix, or a required formatter is missing.
# Plain bash 3.2 (macOS /bin/bash) compatible.
set -uo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
cd "$root" || exit 1

check=false mid_edit=false
case "${1:-}" in
  --check) check=true; shift ;;
  --edit) mid_edit=true; shift ;;
esac

files=()
if [[ "${1:-}" == "--all" ]]; then
  while IFS= read -r f; do files+=("$f"); done < <(git ls-files --cached --others --exclude-standard \
    '*.py' '*.rs' '*.go')
else
  files=("$@")
fi

python=() rust=() go=()
for f in ${files[@]+"${files[@]}"}; do
  [[ -f "$f" ]] || continue
  case "$f" in
    *.py) python+=("$f") ;;
    *.rs) rust+=("$f") ;;
    *.go) go+=("$f") ;;
  esac
done

status=0
run() { "$@" || status=1; }
need() { command -v "$1" >/dev/null 2>&1 || { echo "format.sh: $1 is required for $2 files (just doctor)" >&2; status=1; return 1; }; }

if ((${#python[@]})) && need uvx Python; then
  lint_opts=()
  if $mid_edit; then lint_opts=(--ignore F401); fi
  if $check; then
    run uvx ruff format --check --quiet "${python[@]}"
    run uvx ruff check --quiet "${python[@]}"
  else
    # Fix lint first (removing an import can leave lines only the formatter
    # cleans), format, then report only what is still wrong: a long line the
    # formatter has since split is not a complaint.
    uvx ruff check --fix --exit-zero --quiet ${lint_opts[@]+"${lint_opts[@]}"} "${python[@]}" >/dev/null
    run uvx ruff format --quiet "${python[@]}"
    run uvx ruff check --quiet ${lint_opts[@]+"${lint_opts[@]}"} "${python[@]}"
  fi
fi

if ((${#rust[@]})) && need rustfmt Rust; then
  if $check; then run rustfmt --check --edition 2024 "${rust[@]}"
  else run rustfmt --edition 2024 "${rust[@]}"; fi
fi

if ((${#go[@]})) && need gofmt Go; then
  if $check; then
    unformatted="$(gofmt -l "${go[@]}")" || status=1
    if [[ -n "$unformatted" ]]; then printf 'not formatted: %s\n' $unformatted >&2; status=1; fi
  else run gofmt -w "${go[@]}"; fi
fi

exit $status
