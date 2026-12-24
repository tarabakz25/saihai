#!/bin/bash
# Prepares a release: sets the version in Cargo.toml and Cargo.lock, and turns
# the "Unreleased" part of CHANGELOG.md into a section for that version.
# It changes these three files only. Committing, tagging and pushing stay with
# you; the commands are printed at the end.
#
#   scripts/release.sh 0.2.0
set -euo pipefail
cd "$(dirname "$0")/.."

version=${1:?usage: scripts/release.sh VERSION}
version=${version#v}
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "$version is not a version such as 0.2.0 or 0.2.0-beta.1" >&2
  exit 1
fi
if grep -qF "## [$version]" CHANGELOG.md; then
  echo "CHANGELOG.md already has a section for $version" >&2
  exit 1
fi
scripts/notes.sh Unreleased >/dev/null

repo=https://github.com/tarabakz25/saihai
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

awk -v version="$version" '
  /^\[/ { inside = ($0 == "[workspace.package]") }
  inside && /^version *=/ { $0 = "version = \"" version "\"" }
  { print }
' Cargo.toml >"$work/Cargo.toml"

awk -v version="$version" -v day="$(date +%Y-%m-%d)" -v repo="$repo" '
  /^## \[Unreleased\]/ { print; print ""; print "## [" version "] - " day; next }
  /^\[Unreleased\]: / {
    print "[Unreleased]: " repo "/compare/v" version "...HEAD"
    print "[" version "]: " repo "/releases/tag/v" version
    next
  }
  { print }
' CHANGELOG.md >"$work/CHANGELOG.md"

cat "$work/Cargo.toml" >Cargo.toml
cat "$work/CHANGELOG.md" >CHANGELOG.md
cargo update --workspace --quiet

cat <<END
Ready for $version. Read the changes, then:

  git diff
  git commit -am "Release $version"
  git push origin main
  # once CI has passed on main:
  git tag v$version && git push origin v$version
END
