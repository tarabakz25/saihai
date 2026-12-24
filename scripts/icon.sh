#!/bin/bash
# Draws assets/AppIcon.icns from its SVG sources.
# Needs macOS's own sips and iconutil, and nothing else.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
set_dir="$work/AppIcon.iconset"
mkdir "$set_dir"

draw() { # source, pixels, name
  sips --setProperty format png --resampleHeightWidth "$2" "$2" \
    "$1" --out "$set_dir/icon_$3.png" >/dev/null
}

# At 16 pixels the full drawing turns to mush, so that size has its own.
draw assets/AppIcon-16.svg 16 16x16
draw assets/AppIcon.svg 32 16x16@2x
for size in 32 128 256 512; do
  draw assets/AppIcon.svg "$size" "${size}x${size}"
  draw assets/AppIcon.svg $((size * 2)) "${size}x${size}@2x"
done

iconutil --convert icns --output assets/AppIcon.icns "$set_dir"
echo "assets/AppIcon.icns"
