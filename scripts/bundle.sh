#!/bin/bash
# Makes dist/Saihai.app from one or more builds of the binary. Several builds
# (one per architecture) are joined into a universal one.
#
#   cargo build --release && scripts/bundle.sh target/release/saihai
#
# DIST and VERSION replace the output folder and the version from Cargo.toml.
set -euo pipefail

[[ $# -gt 0 ]] || { echo "usage: scripts/bundle.sh BINARY..." >&2; exit 2; }
for binary in "$@"; do
  [[ -f "$binary" ]] || { echo "there is no file at $binary" >&2; exit 1; }
done

root=$(cd "$(dirname "$0")/.." && pwd)
dist=${DIST:-$root/dist}
version=${VERSION:-$("$root/scripts/version.sh")}
app="$dist/Saihai.app"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create "$@" -output "$app/Contents/MacOS/saihai"
chmod 755 "$app/Contents/MacOS/saihai"
cp "$root/assets/AppIcon.icns" "$app/Contents/Resources/"
mkdir "$app/Contents/Resources/Licenses"
cp "$root/LICENSE" "$app/Contents/Resources/Licenses/Saihai-LICENSE.txt"
"$root/scripts/licenses.py" >"$app/Contents/Resources/Licenses/Third-party.txt"
# Fonts and icons are compiled into the binary; their licenses must travel with it.
for license in "$root"/crates/app/assets/{fonts,material}/*-LICENSE.txt; do
  [[ ! -f "$license" ]] || cp "$license" "$app/Contents/Resources/Licenses/"
done

plist="$app/Contents/Info.plist"
cp "$root/assets/Info.plist" "$plist"
plutil -replace CFBundleShortVersionString -string "$version" "$plist"
# macOS only accepts plain numbers here, so a suffix such as -beta.1 is cut.
plutil -replace CFBundleVersion -string "${version%%-*}" "$plist"
plutil -lint -s "$plist"

# Ad-hoc: there is no developer certificate. Apple silicon runs nothing that
# has no signature at all.
xattr -cr "$app"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"

echo "$app ($version, $(lipo -archs "$app/Contents/MacOS/saihai"))"
