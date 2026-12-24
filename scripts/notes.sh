#!/bin/bash
# Prints what CHANGELOG.md says about one version. Fails when it says nothing.
# Usage: scripts/notes.sh 0.1.0
set -euo pipefail
cd "$(dirname "$0")/.."
version=${1:?usage: scripts/notes.sh VERSION}

notes=$(awk -v head="## [$version]" '
  /^## / { inside = (index($0, head) == 1); next }
  /^\[[^]]+\]: / { next }
  inside { print }
' CHANGELOG.md)

if [[ -z "${notes//[[:space:]]/}" ]]; then
  echo "CHANGELOG.md has no section for $version" >&2
  exit 1
fi
# Leading blank lines would end up at the top of the release page.
printf '%s\n' "$notes" | sed '/./,$!d'
