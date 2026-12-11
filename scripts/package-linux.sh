#!/bin/sh
# Builds Termon for Linux and packages it.
# Usage: scripts/package-linux.sh [deb|appimage|tar|all]   (default: all)
# Writes to target/dist/:
#   termon_<version>-1_<debarch>.deb            (cargo-deb)
#   Termon-<version>-linux-<arch>.AppImage      (appimagetool, pinned)
#   termon-<version>-linux-<arch>.tar.gz
# and a .sha256 next to each.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
what="${1:-all}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
arch="$(uname -m)"
dist="$root/target/dist"
linux="$root/assets/linux"
mkdir -p "$dist"

# appimagetool 1.9.0, verified by checksum before it runs.
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/1.9.0/appimagetool-x86_64.AppImage"
APPIMAGETOOL_SHA256="46fdd785094c7f6e545b61afcfb0f3d98d8eab243f644b4b17698c01d06083d1"

checksum() {
    (cd "$dist" && sha256sum "$(basename "$1")" > "$(basename "$1").sha256")
}

cargo build --release --locked -p termon
binary="$root/target/release/termon"

# The files every package installs, under a prefix ($1).
install_tree() {
    install -Dm755 "$binary" "$1/bin/termon"
    install -Dm644 "$linux/dev.termon.Termon.desktop" "$1/share/applications/dev.termon.Termon.desktop"
    install -Dm644 "$linux/dev.termon.Termon.metainfo.xml" "$1/share/metainfo/dev.termon.Termon.metainfo.xml"
    for icon in "$linux"/icons/hicolor/*/apps/dev.termon.Termon.png; do
        size="$(basename "$(dirname "$(dirname "$icon")")")"
        install -Dm644 "$icon" "$1/share/icons/hicolor/$size/apps/dev.termon.Termon.png"
    done
}

package_tar() {
    name="termon-$version-linux-$arch"
    stage="$root/target/$name"
    rm -rf "$stage"
    install_tree "$stage"
    install -Dm644 README.md "$stage/README.md"
    cat > "$stage/INSTALL.txt" <<TXT
Termon $version for Linux ($arch)

Run it from here:     ./bin/termon
Install for yourself: cp -r bin share ~/.local/
                      (then Termon appears in your applications menu)

Needs a Wayland or X11 desktop with a working Vulkan driver, plus
fontconfig and xkbcommon (present on most desktops). Passwords and keys
are kept in the Secret Service keyring (GNOME Keyring, KWallet).
TXT
    tar -C "$root/target" -czf "$dist/$name.tar.gz" "$name"
    rm -rf "$stage"
    checksum "$dist/$name.tar.gz"
    echo "$dist/$name.tar.gz"
}

package_deb() {
    command -v cargo-deb >/dev/null || cargo install --locked cargo-deb --version 3.8.0
    deb="$(cargo deb -p termon --no-build --output "$dist" | tail -n 1)"
    checksum "$deb"
    echo "$deb"
}

package_appimage() {
    if [ "$arch" != x86_64 ]; then
        echo "AppImage: only x86_64 is set up" >&2
        return 1
    fi
    tool="$root/target/appimagetool-1.9.0.AppImage"
    if [ ! -x "$tool" ]; then
        curl -fsSL -o "$tool.part" "$APPIMAGETOOL_URL"
        echo "$APPIMAGETOOL_SHA256  $tool.part" | sha256sum -c - >/dev/null
        mv "$tool.part" "$tool"
        chmod +x "$tool"
    fi
    appdir="$root/target/Termon.AppDir"
    rm -rf "$appdir"
    install_tree "$appdir/usr"
    cp "$linux/dev.termon.Termon.desktop" "$appdir/dev.termon.Termon.desktop"
    cp "$linux/icons/hicolor/256x256/apps/dev.termon.Termon.png" "$appdir/dev.termon.Termon.png"
    ln -s usr/bin/termon "$appdir/AppRun"
    out="$dist/Termon-$version-linux-$arch.AppImage"
    # Extract-and-run: CI runners have no FUSE.
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$arch" "$tool" --no-appstream "$appdir" "$out" >/dev/null
    rm -rf "$appdir"
    checksum "$out"
    echo "$out"
}

case "$what" in
    deb) package_deb ;;
    appimage) package_appimage ;;
    tar) package_tar ;;
    all) package_deb; package_appimage; package_tar ;;
    *) echo "usage: $0 [deb|appimage|tar|all]" >&2; exit 2 ;;
esac
