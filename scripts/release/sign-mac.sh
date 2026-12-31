#!/usr/bin/env bash
# Packages the built Mac app, signs it with the Developer ID, has Apple
# notarize the app and the .dmg, checks both, and puts the .dmg in <out>.
#
#   bash scripts/release/sign-mac.sh <out>
#
# The built program must be in src-tauri/target, where Tauri would have left it.
set -euo pipefail

mkdir -p "$1"
OUT=$(cd "$1" && pwd -P)
: "${VERSION:?}"
for NAME in APPLE_CERTIFICATE_P12 APPLE_CERTIFICATE_P12_PASSWORD APPLE_SIGNING_IDENTITY \
  APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_P8; do
  [ -n "${!NAME:-}" ] || { echo "::error::The secret $NAME is missing."; exit 1; }
done

umask 077
WORK=$(mktemp -d)
KEYCHAIN=$WORK/signing.keychain-db
trap 'security delete-keychain "$KEYCHAIN" || true; rm -rf "$WORK"' EXIT
PASSWORD=$(openssl rand -hex 24)
printf '%s' "$APPLE_CERTIFICATE_P12" | base64 --decode > "$WORK/certificate.p12"
printf '%s\n' "$APPLE_API_KEY_P8" > "$WORK/notarization.p8"
security create-keychain -p "$PASSWORD" "$KEYCHAIN"
security set-keychain-settings -lut 21600 "$KEYCHAIN"
security unlock-keychain -p "$PASSWORD" "$KEYCHAIN"
security import "$WORK/certificate.p12" -k "$KEYCHAIN" -f pkcs12 \
  -P "$APPLE_CERTIFICATE_P12_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PASSWORD" "$KEYCHAIN" > /dev/null
security list-keychains -d user -s "$KEYCHAIN" login.keychain-db
security find-identity -v -p codesigning "$KEYCHAIN" | grep -F "$APPLE_SIGNING_IDENTITY"
unset APPLE_CERTIFICATE_P12 APPLE_CERTIFICATE_P12_PASSWORD APPLE_API_KEY_P8
export APPLE_API_KEY_PATH=$WORK/notarization.p8
umask 022

cd "$(dirname "$0")/../.."
# Artifacts lose the permission to run.
chmod +x src-tauri/target/universal-apple-darwin/release/mobius-desktop
# `tauri build` runs this before compiling; packaging alone doesn't.
sh scripts/fetch-lima.sh
# On GitHub, Tauri would leave the .dmg's window without its usual layout.
TAURI_BUNDLER_DMG_IGNORE_CI=true npx tauri bundle --target universal-apple-darwin --bundles app,dmg
sh scripts/notarize-mac-dmg.sh
sh scripts/check-mac-signing.sh
cp src-tauri/target/universal-apple-darwin/release/bundle/dmg/*.dmg "$OUT/Mobius_${VERSION}_universal.dmg"
