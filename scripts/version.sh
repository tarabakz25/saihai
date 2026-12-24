#!/bin/bash
# Prints the workspace version from Cargo.toml.
set -euo pipefail
cd "$(dirname "$0")/.."

awk -F'"' '
  /^\[/ { inside = ($0 == "[workspace.package]") }
  inside && /^version *=/ { print $2; found = 1; exit }
  END { if (!found) exit 1 }
' Cargo.toml || { echo "no [workspace.package] version in Cargo.toml" >&2; exit 1; }
