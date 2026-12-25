#!/bin/sh
# Notarizes the .dmg of a signed Mac build and staples the ticket to it. Tauri
# does that for the app, but only signs the .dmg it then puts the app in
# (https://github.com/tauri-apps/tauri/issues/7533), and the .dmg is what
# people download.
#
#   sh scripts/notarize-mac-dmg.sh [path to the .dmg]
#
# Uses the App Store Connect key Tauri notarizes the app with: APPLE_API_KEY,
# APPLE_API_ISSUER and APPLE_API_KEY_PATH.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
DMG=${1:-$(echo "$ROOT"/src-tauri/target/universal-apple-darwin/release/bundle/dmg/*.dmg)}

[ -f "$DMG" ] || { echo "notarize-mac-dmg: there is no .dmg at $DMG" >&2; exit 1; }

xcrun notarytool submit "$DMG" --key "$APPLE_API_KEY_PATH" \
  --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER" --wait
# Also fails when Apple refused the .dmg: there is no ticket to staple then.
xcrun stapler staple "$DMG"
echo "notarize-mac-dmg: the .dmg is notarized."
