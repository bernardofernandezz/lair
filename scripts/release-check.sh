#!/bin/sh
# Pre-release preflight check for lair.
# Verifies version alignment, changelog entry, shell scripts, formatting, clippy,
# Rust tests, web build/tests, and git state without tagging or pushing anything.
#
# Usage:
#   scripts/release-check.sh [tag]
#   scripts/release-check.sh v1.0.0
set -eu

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  echo "usage: $0 [tag]"
  echo "Defaults tag to v<version from Cargo.toml>."
  exit 0
fi

if [ $# -gt 1 ]; then
  echo "usage: $0 [tag]" >&2
  exit 2
fi

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

cargo_version=$(awk -F'"' '
  /^\[package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version = / { print $2; exit }
' Cargo.toml)

if [ -z "$cargo_version" ]; then
  echo "error: could not read [package] version from Cargo.toml" >&2
  exit 1
fi

tag=${1:-"v$cargo_version"}
case "$tag" in
  v*) ;;
  *)
    echo "error: tag '$tag' must start with 'v' (e.g. v$cargo_version)" >&2
    exit 1
    ;;
esac
version=${tag#v}

step() {
  printf '\n==> %s\n' "$1"
}

step "1/8 Checking Cargo.toml version matches $tag"
if ! grep -qx "version = \"$version\"" Cargo.toml; then
  echo "error: Cargo.toml version ($cargo_version) does not match tag $tag ($version)" >&2
  exit 1
fi
echo "ok: Cargo.toml version = \"$version\""

step "2/8 Checking CHANGELOG.md has a '## $version' heading"
if ! awk -v v="$version" '$0 == "## " v || index($0, "## " v " ") == 1 { found = 1 } END { exit !found }' CHANGELOG.md; then
  echo "error: CHANGELOG.md is missing a '## $version' heading" >&2
  exit 1
fi
echo "ok: found '## $version' in CHANGELOG.md"

step "3/8 Checking shell syntax (install.sh and scripts/*.sh)"
for script in install.sh scripts/*.sh; do
  [ -f "$script" ] || continue
  first_line=$(head -n 1 "$script")
  case "$first_line" in
    *bash*)
      if command -v bash >/dev/null 2>&1; then
        bash -n "$script"
      else
        sh -n "$script"
      fi
      ;;
    *)
      sh -n "$script"
      ;;
  esac
done
echo "ok: shell syntax clean"

step "4/8 Running cargo fmt --check"
cargo fmt --check

step "5/8 Running cargo clippy --all-targets -- -D warnings"
cargo clippy --all-targets -- -D warnings

step "6/8 Running cargo test"
cargo test

step "7/8 Building and testing web UI (bun run build && bun test)"
(cd web && bun run build && bun test)

step "8/8 Checking git working tree and tag status"
warnings=0
if [ -n "$(git status --porcelain)" ]; then
  echo "warning: working tree has uncommitted or untracked changes:" >&2
  git status -s >&2
  warnings=$((warnings + 1))
fi
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null 2>&1; then
  echo "warning: local tag '$tag' already exists" >&2
  warnings=$((warnings + 1))
fi
if [ "$warnings" -eq 0 ]; then
  echo "ok: working tree clean and tag '$tag' does not exist locally"
fi

printf '\nAll preflight checks passed for %s.\n' "$tag"
if [ "$warnings" -gt 0 ]; then
  echo "Review the git warning(s) above before tagging."
fi
printf '\nWhen ready to cut the release, run:\n'
printf '  git tag -a %s -m "Release %s"\n' "$tag" "$tag"
printf '  git push origin %s\n' "$tag"
