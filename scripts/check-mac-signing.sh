#!/bin/sh
# Checks that a built Mac app is ready to publish: signed with a Developer ID,
# notarized and stapled, and so is the limactl inside it (signed, timestamped,
# and still allowed to use Apple's virtualization).
#
#   sh scripts/check-mac-signing.sh [path to the .app]
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
APP=${1:-$ROOT/src-tauri/target/universal-apple-darwin/release/bundle/macos/Möbius.app}
LIMACTL="$APP/Contents/Resources/lima/bin/limactl"

fail() {
  echo "check-mac-signing: $1" >&2
  exit 1
}

[ -d "$APP" ] || fail "there is no app at $APP"
[ -f "$LIMACTL" ] || fail "the app has no limactl"

codesign --verify --deep --strict "$APP" || fail "the app's signature is broken"
for FILE in "$APP" "$LIMACTL"; do
  INFO=$(codesign -dvv "$FILE" 2>&1)
  echo "$INFO" | grep -q '^Authority=Developer ID Application: ' || fail "not signed with a Developer ID: $FILE"
  echo "$INFO" | grep -q '^Timestamp=' || fail "the signature has no timestamp: $FILE"
  echo "$INFO" | grep -q 'flags=.*runtime' || fail "signed without the hardened runtime: $FILE"
done
codesign -d --entitlements - "$LIMACTL" 2>/dev/null | grep -q com.apple.security.virtualization ||
  fail "limactl lost its virtualization entitlement"

xcrun stapler validate "$APP" || fail "no notarization ticket is stapled to the app"
spctl --assess --type execute -vv "$APP" || fail "macOS would block the app"
echo "check-mac-signing: the app is signed and notarized."
