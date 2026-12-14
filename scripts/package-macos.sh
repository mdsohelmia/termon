#!/bin/sh
# Builds Termon.app and a compressed DMG for distribution (ad-hoc signed).
# Usage: scripts/package-macos.sh [target]
#   target: aarch64-apple-darwin, x86_64-apple-darwin, universal (both,
#   joined with lipo), or empty for this Mac's own architecture.
# Writes target/dist/Termon-<version>-macos-<arch>.dmg and its .sha256.
# TERMON_PREBUILT=1 packages binaries already in target/<target>/release
# instead of building them (CI builds each architecture in its own job).
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
target="${1:-$(rustc -vV | sed -n 's/^host: //p')}"
dist="$root/target/dist"
mkdir -p "$dist"

build() {
    if [ -n "${TERMON_PREBUILT:-}" ]; then
        [ -x "target/$1/release/termon" ] || {
            echo "missing prebuilt target/$1/release/termon" >&2
            exit 2
        }
        return
    fi
    rustup target add "$1" >/dev/null
    cargo build --release --locked -p termon --target "$1"
}

case "$target" in
    universal)
        build aarch64-apple-darwin
        build x86_64-apple-darwin
        arch=universal
        binary="$root/target/universal/termon"
        mkdir -p "$(dirname "$binary")"
        lipo -create -output "$binary" \
            target/aarch64-apple-darwin/release/termon \
            target/x86_64-apple-darwin/release/termon
        ;;
    aarch64-apple-darwin | x86_64-apple-darwin)
        build "$target"
        arch="${target%%-*}"
        [ "$arch" = aarch64 ] && arch=arm64
        binary="$root/target/$target/release/termon"
        ;;
    *)
        echo "unsupported target: $target" >&2
        exit 2
        ;;
esac

stage="$root/target/dmg-$arch"
rm -rf "$stage"
mkdir -p "$stage"
scripts/bundle-macos.sh "$binary" "$stage/Termon.app" >/dev/null
ln -s /Applications "$stage/Applications"

dmg="$dist/Termon-$version-macos-$arch.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname "Termon $version" -srcfolder "$stage" \
    -fs HFS+ -format UDZO -ov "$dmg"
rm -rf "$stage"
(cd "$dist" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256")
echo "$dmg"
