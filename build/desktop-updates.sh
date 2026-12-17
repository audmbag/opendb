#!/bin/sh
# Write the latest.json that the desktop app reads from the latest release to update itself:
#
#   build/desktop-updates.sh <folder of the files> <version>      such as release 0.2.0-beta.2
#
# For each system, the file the app downloads and its signature, made with the key of Tauri. The updater looks for
# <os>-<arch>-<installer> first, then for <os>-<arch>: an AppImage and a .deb each update with their own kind of file.
set -eu

fail() { printf 'desktop-updates: %s\n' "$*" >&2; exit 1; }

[ $# -eq 2 ] || fail "usage: build/desktop-updates.sh <folder> <version>"
folder=$1
version=$2
base="${OPENDB_RELEASES_URL:-https://github.com/audmbag/opendb/releases}/download/v$version"
platforms='{}'

add() {
    [ -f "$folder/$2.sig" ] || fail "$folder/$2.sig is missing."
    platforms=$(printf '%s' "$platforms" | jq \
        --arg key "$1" \
        --arg signature "$(cat "$folder/$2.sig")" \
        --arg url "$base/$2" \
        '. + {($key): {signature: $signature, url: $url}}')
}

for arch in x86_64 aarch64; do
    add "linux-$arch" "opendb-desktop-linux-$arch.AppImage"
    add "linux-$arch-appimage" "opendb-desktop-linux-$arch.AppImage"
    add "linux-$arch-deb" "opendb-desktop-linux-$arch.deb"
    add "darwin-$arch" "opendb-desktop-macos-$arch.app.tar.gz"
    add "darwin-$arch-app" "opendb-desktop-macos-$arch.app.tar.gz"
done
add "windows-x86_64" "opendb-desktop-windows-x86_64-setup.exe"
add "windows-x86_64-nsis" "opendb-desktop-windows-x86_64-setup.exe"

jq -n \
    --arg version "$version" \
    --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    --argjson platforms "$platforms" \
    '{version: $version, notes: "", pub_date: $date, platforms: $platforms}'
