#!/bin/sh
# Creates a self-signed code-signing certificate, "Termon Local Signing", in
# your login keychain, so local builds share one signing identity.
#
# Why: the keychain remembers which app may read Termon's saved passwords
# and keys. An ad-hoc signed build is a different app after every rebuild,
# so macOS asks again each time. Signed with this certificate, every build is
# the same app, and "Always Allow" sticks.
#
# This is for your own builds only. Releases for other people still need an
# Apple Developer ID and notarization.
#
# Usage: scripts/make-signing-cert.sh [keychain]   (default: login keychain)
set -eu
name="Termon Local Signing"
keychain="${1:-$HOME/Library/Keychains/login.keychain-db}"

if security find-certificate -c "$name" "$keychain" >/dev/null 2>&1; then
    echo "\"$name\" already exists in $keychain"
    exit 0
fi

# macOS's own LibreSSL: its PKCS#12 files are ones `security import` reads
# (OpenSSL 3's default encryption isn't).
openssl=/usr/bin/openssl
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cat > "$work/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $name
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CNF
"$openssl" req -x509 -newkey rsa:3072 -sha256 -days 3650 -nodes \
    -config "$work/cert.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
# A one-off password just to carry the key into the keychain.
pass="$("$openssl" rand -hex 16)"
"$openssl" pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
    -name "$name" -passout "pass:$pass" -out "$work/cert.p12"
# Only codesign may use the private key.
security import "$work/cert.p12" -k "$keychain" -P "$pass" -T /usr/bin/codesign >/dev/null
echo "Created \"$name\" in $keychain."
echo "Builds from scripts/bundle-macos.sh and make dmg are now signed with it."
