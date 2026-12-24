#!/bin/sh
# Installs Saihai, or updates it.
#
#   curl -fsSL https://raw.githubusercontent.com/tarabakz25/saihai/main/scripts/install.sh | sh
#
# SAIHAI_VERSION       a version such as 0.1.0, instead of the latest release
# SAIHAI_INSTALL_DIR   a folder, instead of /Applications or ~/Applications
# SAIHAI_RELEASES_URL  another address for the releases, for tests
#
# To uninstall, quit Saihai and delete Saihai.app. Your data stays in
# ~/Library/Application Support/saihai; read "アンインストール" in the README
# before you delete that too, because unmerged work can be in it.
set -eu

releases=${SAIHAI_RELEASES_URL:-https://github.com/tarabakz25/saihai/releases}
work=
stage=
target=

say() { printf '%s\n' "$*"; }
fail() {
  printf 'saihai: %s\n' "$*" >&2
  exit 1
}

cleanup() {
  # Interrupted between the two moves: put the old version back.
  if [ -n "$stage" ] && [ -d "$stage/previous.app" ] && [ ! -e "$target" ]; then
    mv "$stage/previous.app" "$target" || {
      printf 'saihai: the previous version is at %s\n' "$stage/previous.app" >&2
      stage=
    }
  fi
  [ -z "$stage" ] || rm -rf "$stage"
  [ -z "$work" ] || rm -rf "$work"
}

fetch() {
  curl --fail --silent --show-error --location --retry 3 --output "$2" "$1"
}

refuse_while_running() {
  # shellcheck disable=SC2009 # pgrep would also match command lines that only mention the path
  if ps -axo comm= | grep -q '/Saihai\.app/Contents/MacOS/saihai$'; then
    fail "Saihai is running. Quit it (⌘Q) and run this again."
  fi
}

latest_version() {
  # The page of the latest release redirects to its tag.
  page=$(curl --fail --silent --show-error --location --head --output /dev/null \
    --write-out '%{url_effective}' "$releases/latest") || fail "could not reach $releases"
  case "$page" in
    */tag/v*) printf '%s\n' "${page##*/tag/v}" ;;
    *) fail "there is no release yet at $releases" ;;
  esac
}

main() {
  [ "$(uname -s)" = Darwin ] || fail "Saihai runs on macOS only."
  system=$(sw_vers -productVersion)
  [ "${system%%.*}" -ge 12 ] || fail "Saihai needs macOS 12 or later; this is $system."
  refuse_while_running

  trap cleanup EXIT
  trap 'exit 1' HUP INT TERM

  version=${SAIHAI_VERSION:-}
  [ -n "$version" ] || version=$(latest_version)
  version=${version#v}
  case "$version" in
    '' | *[!0-9A-Za-z.-]*) fail "\"$version\" is not a version." ;;
  esac

  work=$(mktemp -d)
  name="Saihai-$version-macos-universal.zip"
  say "Downloading Saihai $version"
  fetch "$releases/download/v$version/SHA256SUMS" "$work/SHA256SUMS" ||
    fail "could not download the checksums of $version. Does that release exist?"
  fetch "$releases/download/v$version/$name" "$work/$name" ||
    fail "could not download $name"

  wanted=$(awk -v name="$name" '$2 == name { print $1 }' "$work/SHA256SUMS")
  [ -n "$wanted" ] || fail "SHA256SUMS does not name $name"
  actual=$(shasum -a 256 "$work/$name" | awk '{ print $1 }')
  [ "$wanted" = "$actual" ] || fail "the checksum of $name is wrong; nothing was installed."

  ditto -x -k "$work/$name" "$work/unpacked"
  new="$work/unpacked/Saihai.app"
  [ -d "$new" ] || fail "$name does not contain Saihai.app"
  codesign --verify --strict --deep "$new" || fail "the app's signature is damaged; nothing was installed."

  if [ -n "${SAIHAI_INSTALL_DIR:-}" ]; then
    folder=$SAIHAI_INSTALL_DIR
  elif [ -w /Applications ]; then
    folder=/Applications
  else
    folder=$HOME/Applications
  fi
  mkdir -p "$folder"
  folder=$(cd "$folder" && pwd -P)
  target="$folder/Saihai.app"

  # The new version is copied next to the old one first, so that swapping them
  # is two renames. The old one is deleted only once the new one is in place.
  stage=$(mktemp -d "$folder/.saihai-install.XXXXXX")
  ditto "$new" "$stage/Saihai.app"
  refuse_while_running
  if [ -e "$target" ]; then
    mv "$target" "$stage/previous.app" || fail "could not replace $target"
  fi
  mv "$stage/Saihai.app" "$target" || fail "could not put the new version at $target"

  say "Installed Saihai $version at $target"
  say "Open it with:  open \"$target\""
}

# Everything is in main, so that a download cut short runs nothing.
main
