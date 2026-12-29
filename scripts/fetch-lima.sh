#!/bin/sh
# Puts the Lima the Mac and Linux apps ship into src-tauri/resources/lima: the
# pinned release, checked against its published checksum (Lima runs each local
# workspace's Linux machine; see src-tauri/src/local/). On a Mac, limactl is
# also signed for Apple's virtualization. Tauri runs this before every build
# and `npm start` there (tauri.macos.conf.json, tauri.linux.conf.json), and
# waits for it: the build copies these files next to the app (beside the
# executable under `npm start`, where the app looks in development). It does
# nothing when the right version, signed with the right identity, is there.
#
# APPLE_SIGNING_IDENTITY signs limactl with that identity (a Developer ID for
# releases); without it, limactl is signed ad hoc, which runs on this Mac.
set -eu

VERSION=2.3.1
# From https://github.com/lima-vm/lima/releases/download/v2.3.1/SHA256SUMS
DARWIN_ARM64=79d2b6c357cfd1c4a93ead440d7f545c5b5e159d1c2090c4a2b418cfa4198bc1
LINUX_X86_64=7689effbf7725295236084c620d8f6c53e3a5a8d262f14c92fd2e19459e51f13

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
DEST="$ROOT/src-tauri/resources/lima"
STAMP="$DEST/.version"

# The architecture being built for (Tauri says), which may not be this computer's.
case "$(uname -s)-${TAURI_ENV_ARCH:-$(uname -m)}" in
  # A Mac build is for both kinds of Mac; only Apple silicon hosts workspaces.
  Darwin-*) PLATFORM=Darwin-arm64 SHA256=$DARWIN_ARM64 ;;
  Linux-x86_64) PLATFORM=Linux-x86_64 SHA256=$LINUX_X86_64 ;;
  Linux-*)
    # Möbius's image is only published for Intel and AMD, so elsewhere the app
    # opens the account's workspaces only.
    rm -rf "$DEST"
    exit 0
    ;;
  *)
    echo "fetch-lima: Lima ships with the Mac and Linux apps only; nothing to do here." >&2
    exit 0
    ;;
esac
# On a Mac the identity counts too: a release build must not reuse the ad-hoc
# signed limactl of an earlier build, which Apple refuses to notarize.
IDENTITY=${APPLE_SIGNING_IDENTITY:--}
# So does this script: a change to what it ships must reach copies fetched before.
READY="$VERSION $PLATFORM $(cksum < "$0")"
if [ "$(uname -s)" = Darwin ]; then READY="$READY $IDENTITY"; fi
if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$READY" ] && [ -x "$DEST/bin/limactl" ]; then
  exit 0
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
ARCHIVE="$WORK/lima.tar.gz"
curl -fsSL -o "$ARCHIVE" \
  "https://github.com/lima-vm/lima/releases/download/v$VERSION/lima-$VERSION-$PLATFORM.tar.gz"
if command -v sha256sum >/dev/null 2>&1; then SUM=sha256sum; else SUM="shasum -a 256"; fi
echo "$SHA256  $ARCHIVE" | $SUM -c - >/dev/null

mkdir -p "$WORK/lima"
tar -xzf "$ARCHIVE" -C "$WORK/lima"
# limactl, and the guest agent and templates it finds next to it (../share/lima).
rm -rf "$DEST"
mkdir -p "$DEST/bin" "$DEST/share"
cp "$WORK/lima/bin/limactl" "$DEST/bin/limactl"
cp -R "$WORK/lima/share/lima" "$DEST/share/lima"
# The guest agent for macOS machines: the app only runs Linux ones, and Apple
# refuses to notarize an app with this unsigned program in it.
rm -f "$DEST"/share/lima/lima-guestagent.Darwin-*
cp "$WORK/lima/share/doc/lima/LICENSE" "$DEST/LICENSE" 2>/dev/null || true

if [ "$(uname -s)" = Darwin ]; then
  # Lima's own entitlements (vz.entitlements in its repository): without
  # com.apple.security.virtualization, macOS refuses to start the machine.
  # Notarization also needs Apple's timestamp, which ad-hoc signatures can't have.
  if [ "$IDENTITY" = - ]; then TIMESTAMP=--timestamp=none; else TIMESTAMP=--timestamp; fi
  codesign --force --options runtime "$TIMESTAMP" \
    --entitlements "$ROOT/src-tauri/lima.entitlements" \
    --sign "$IDENTITY" \
    "$DEST/bin/limactl"
fi

echo "$READY" > "$STAMP"
echo "fetch-lima: Lima $VERSION is ready in src-tauri/resources/lima."
