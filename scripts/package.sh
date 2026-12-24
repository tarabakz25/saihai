#!/bin/bash
# Packs dist/Saihai.app into a zip and a dmg, and writes SHA256SUMS.
# DIST replaces the folder, as in bundle.sh.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "${DIST:-$root/dist}"
version=$(plutil -extract CFBundleShortVersionString raw Saihai.app/Contents/Info.plist)
arch=$(lipo -archs Saihai.app/Contents/MacOS/saihai)
[[ "$arch" != *" "* ]] || arch=universal
name="Saihai-$version-macos-$arch"

rm -f "$name.zip" "$name.dmg" SHA256SUMS
ditto -c -k --norsrc --noextattr --keepParent Saihai.app "$name.zip"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ditto Saihai.app "$work/Saihai.app"
ln -s /Applications "$work/Applications"
# hdiutil now and then finds its own volume busy, above all on CI machines.
for attempt in 1 2 3; do
  if hdiutil create -quiet -ov -fs HFS+ -format UDZO -volname "Saihai $version" \
    -srcfolder "$work" "$name.dmg"; then
    break
  fi
  [[ $attempt -lt 3 ]] || { echo "could not make the dmg" >&2; exit 1; }
  sleep 5
done

shasum -a 256 "$name.zip" "$name.dmg" | tee SHA256SUMS
