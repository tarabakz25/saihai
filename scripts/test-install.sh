#!/bin/bash
# Tests bundle.sh, package.sh and install.sh together: packs a stand-in for
# the app, serves it as a release from this machine and installs it into a
# temporary folder. Touches neither dist/ nor /Applications.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
work=$(cd "$(mktemp -d)" && pwd -P)
server=''
app=''
cleanup() {
  [[ -z "$app" ]] || kill "$app" 2>/dev/null || true
  if [[ -n "$server" ]]; then
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT

passed() { echo "ok: $1"; }
failed() { echo "FAILED: $1" >&2; exit 1; }

# ---- Two releases, and one that was tampered with ----

cat >"$work/app.c" <<'END'
#include <unistd.h>
int main(void) { return sleep(120); }
END
for arch in arm64 x86_64; do
  cc -arch "$arch" -mmacosx-version-min=12.0 -o "$work/app-$arch" "$work/app.c"
done
release() { # version
  local version=$1 files="$work/site/download/v$1" file
  DIST=$files VERSION=$version "$root/scripts/bundle.sh" "$work/app-arm64" "$work/app-x86_64" >/dev/null
  DIST=$files "$root/scripts/package.sh" >/dev/null
  rm -r "$files/Saihai.app"
  for file in "Saihai-$version-macos-universal.zip" "Saihai-$version-macos-universal.dmg"; do
    [[ -s "$files/$file" ]] || failed "package.sh made $file"
  done
}
jobs=()
for version in 9.0.0 9.1.0 9.2.0; do
  release "$version" &
  jobs+=($!)
done
for job in "${jobs[@]}"; do wait "$job" || failed "making the releases"; done
printf 'x' >>"$work/site/download/v9.2.0/Saihai-9.2.0-macos-universal.zip"
passed "universal app, zip and dmg are made"

# Answers /latest with a redirect to the newest tag, as GitHub does.
cat >"$work/server.py" <<'END'
import functools, http.server, os, sys
site, port_file = sys.argv[1:]
class Handler(http.server.SimpleHTTPRequestHandler):
    def do_HEAD(self):
        if self.path == "/latest":
            self.send_response(302)
            self.send_header("Location", "/tag/v" + open(os.path.join(site, "latest")).read().strip())
            self.end_headers()
        elif self.path.startswith("/tag/"):
            self.send_response(200)
            self.end_headers()
        else:
            super().do_HEAD()
    def log_message(self, *args):
        pass
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Handler, directory=site))
with open(port_file + ".new", "w") as file:
    file.write(str(server.server_port))
os.rename(port_file + ".new", port_file)
server.serve_forever()
END
echo 9.0.0 >"$work/site/latest"
python3 "$work/server.py" "$work/site" "$work/port" &
server=$!
for _ in $(seq 100); do [[ -f "$work/port" ]] && break; sleep 0.1; done

# ---- Installing ----

folder="$work/My Applications"
installed="$folder/Saihai.app"
install() { # further environment, as NAME=value
  # Piped, as people run it.
  env SAIHAI_RELEASES_URL="http://127.0.0.1:$(cat "$work/port")" SAIHAI_INSTALL_DIR="$folder" "$@" \
    sh <"$root/scripts/install.sh" >"$work/output" 2>&1
}
expect() { # version, what this shows
  local found
  found=$(plutil -extract CFBundleShortVersionString raw "$installed/Contents/Info.plist")
  [[ "$found" == "$1" ]] || failed "$2 (found $found)"
  codesign --verify --strict --deep "$installed" || failed "$2 (signature)"
  [[ "$(ls -A "$folder")" == Saihai.app ]] || failed "$2 (left files behind)"
  passed "$2"
}
refuses() { # expected message, what this shows, further environment
  local message=$1 what=$2
  shift 2
  if install "$@"; then failed "$what"; fi
  grep -q "$message" "$work/output" || { cat "$work/output" >&2; failed "$what"; }
}

install || { cat "$work/output" >&2; failed "a first install"; }
expect 9.0.0 "a first install takes the latest release"

touch "$installed/Contents/leftover"
echo 9.1.0 >"$work/site/latest"
install || { cat "$work/output" >&2; failed "an update"; }
[[ ! -e "$installed/Contents/leftover" ]] || failed "an update keeps nothing of the old version"
expect 9.1.0 "an update replaces the old version"

refuses "checksum" "a wrong checksum is refused" SAIHAI_VERSION=9.2.0
expect 9.1.0 "a wrong checksum leaves the installed version alone"

refuses "Does that release exist" "an unknown version is refused" SAIHAI_VERSION=9.9.9
expect 9.1.0 "an unknown version leaves the installed version alone"

"$installed/Contents/MacOS/saihai" &
app=$!
sleep 1
refuses "is running" "a running app is not replaced" SAIHAI_VERSION=9.0.0
kill "$app"
wait "$app" 2>/dev/null || true
app=''
expect 9.1.0 "a running app is not replaced"

install SAIHAI_VERSION=v9.0.0 || { cat "$work/output" >&2; failed "a chosen version"; }
expect 9.0.0 "a chosen version is installed, with or without the v"

if [[ "$(id -u)" != 0 ]]; then
  chmod 555 "$installed"
  if install SAIHAI_VERSION=9.1.0; then
    chmod 755 "$installed"
    expect 9.1.0 "a write-protected old version is replaced"
  else
    chmod 755 "$installed"
    expect 9.0.0 "an update that cannot finish leaves the old version in place"
  fi
fi
