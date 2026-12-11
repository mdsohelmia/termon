#!/bin/sh
# Wraps a Termon binary in Termon.app with the app icon, ad-hoc signed.
# Usage: scripts/bundle-macos.sh [binary] [app]
#   defaults: target/release/termon → target/release/Termon.app
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
binary="${1:-$root/target/release/termon}"
app="${2:-$root/target/release/Termon.app}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/termon"
cp "$root/assets/app/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Termon</string>
  <key>CFBundleDisplayName</key><string>Termon</string>
  <key>CFBundleIdentifier</key><string>dev.termon.Termon</string>
  <key>CFBundleExecutable</key><string>termon</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict>
</plist>
PLIST
# Signing identity, first found:
#   TERMON_SIGN_IDENTITY (a Developer ID, or any identity's name);
#   "Termon Local Signing" (scripts/make-signing-cert.sh): the same identity
#   every build, so Keychain "Always Allow" survives rebuilds;
#   ad-hoc ("-"): a new identity every build, so macOS asks again for
#   Keychain access after each one.
identity="${TERMON_SIGN_IDENTITY:-}"
if [ -z "$identity" ]; then
    # By hash: a self-signed certificate isn't "valid" to look up by name,
    # but codesign signs with it, and the keychain matches on it.
    identity="$(security find-identity -p codesigning 2>/dev/null |
        awk '/"Termon Local Signing"/ { print $2; exit }')"
fi
if [ -n "$identity" ]; then
    codesign --force --sign "$identity" --timestamp=none "$app" 2>/dev/null
else
    codesign --force --sign - --timestamp=none "$app" 2>/dev/null
fi
codesign --verify --strict "$app"
echo "$app"
