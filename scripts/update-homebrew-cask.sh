#!/bin/sh
# Writes the Homebrew cask for a published release into a checkout of the
# tap (github.com/mdsohelmia/homebrew-termon).
# Usage: scripts/update-homebrew-cask.sh VERSION SHA256 TAP_DIR
#   VERSION: 0.1.0 (no "v")
#   SHA256:  of Termon-VERSION-macos-universal.dmg (its .sha256 file)
# Users install with: brew install --cask mdsohelmia/termon/termon
set -eu
version="$1"
sha256="$2"
tap="$3"

echo "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+' || {
    echo "bad version: $version" >&2
    exit 2
}
case "$sha256" in
    *[!0-9a-f]*) echo "bad sha256: $sha256" >&2; exit 2 ;;
esac
[ "${#sha256}" -eq 64 ] || { echo "bad sha256 length" >&2; exit 2; }

mkdir -p "$tap/Casks"
cat > "$tap/Casks/termon.rb" <<CASK
cask "termon" do
  version "$version"
  sha256 "$sha256"

  url "https://github.com/mdsohelmia/termon/releases/download/v#{version}/Termon-#{version}-macos-universal.dmg"
  name "Termon"
  desc "Native SSH client and infrastructure workstation"
  homepage "https://github.com/mdsohelmia/termon"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: :monterey

  app "Termon.app"

  # Termon isn't notarized yet, so macOS would refuse the first open. The
  # download is already checked against the sha256 above; clearing the
  # quarantine flag spares users the Open Anyway step.
  postflight_steps do
    run "/usr/bin/xattr",
        args:           ["-dr", "com.apple.quarantine", "{{appdir}}/Termon.app"],
        writable_paths: ["Termon.app"],
        writable_base:  :appdir
  end

  # Upgrades and uninstalls quit a running Termon first.
  uninstall quit: "dev.termon.Termon"

  zap trash: [
    "~/Library/Application Support/dev.termon.Termon",
    "~/Library/Caches/dev.termon.Termon",
    "~/Library/Preferences/dev.termon.Termon.plist",
    "~/Library/Saved Application State/dev.termon.Termon.savedState",
  ]

  caveats <<~EOS
    Termon is not notarized by Apple yet. Homebrew cleared the quarantine
    flag after checking the download, so it opens without the Gatekeeper
    prompt.
  EOS
end
CASK
echo "$tap/Casks/termon.rb"
