#!/bin/sh
# Assemble the archive of a version, as install.sh and install.ps1 unpack it:
#
#   build/package.sh <binary> <os>-<arch>      such as target/x86_64-unknown-linux-gnu/dist/opendb linux-x86_64
#
# The archive holds the binary, VERSION, LICENSE, public/ with the assets of `npm run build`, and resources/views/,
# which the binary reads beside itself. The zip of Windows also holds install.ps1, which `opendb self-update
# --rollback` and `opendb uninstall` run. It is written in build/dist, with the version of Cargo.toml, or OPENDB_VERSION.
set -eu

fail() { printf 'package: %s\n' "$*" >&2; exit 1; }

[ $# -eq 2 ] || fail "usage: build/package.sh <binary> <os>-<arch>"
binary=$1
platform=$2
root=$(cd "$(dirname "$0")/.." && pwd)
version=${OPENDB_VERSION:-$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)}
dist="$root/build/dist"

[ -f "$binary" ] || fail "$binary does not exist."
[ -f "$root/public/build/manifest.json" ] || fail "the assets are missing: run npm run build first."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT INT TERM
stage="$work/opendb"
mkdir -p "$stage/resources" "$dist"

cp "$binary" "$stage/"
printf '%s\n' "$version" > "$stage/VERSION"
cp "$root/LICENSE" "$stage/"
cp -R "$root/public" "$stage/public"
rm -f "$stage/public/hot"
cp -R "$root/resources/views" "$stage/resources/views"

case $platform in
    windows-*)
        cp "$root/build/install.ps1" "$stage/"
        archive="$dist/opendb-$platform.zip"
        rm -f "$archive"
        if command -v zip > /dev/null 2>&1; then
            (cd "$stage" && zip -qr "$archive" .)
        else
            (cd "$stage" && 7z a -tzip -bso0 "$archive" .)
        fi
        ;;
    *)
        archive="$dist/opendb-$platform.tar.xz"
        tar -C "$stage" -cJf "$archive" .
        ;;
esac

printf '%s\n' "$archive"
