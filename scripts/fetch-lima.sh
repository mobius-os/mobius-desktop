#!/bin/sh
# Puts the Lima the Mac app ships into src-tauri/resources/lima: the pinned
# release, checked against its published checksum, with limactl signed for
# Apple's virtualization (Lima runs each local workspace's Linux machine; see
# src-tauri/src/local/). Tauri runs this before every Mac build and `npm start`
# (tauri.macos.conf.json), and waits for it: the build copies these files next
# to the app (beside the executable under `npm start`, where the app looks in
# development). It does nothing when the right version is there.
#
# APPLE_SIGNING_IDENTITY signs limactl with that identity (a Developer ID for
# releases); without it, limactl is signed ad hoc, which runs on this Mac.
set -eu

VERSION=2.3.1
# From https://github.com/lima-vm/lima/releases/download/v2.3.1/SHA256SUMS
SHA256=79d2b6c357cfd1c4a93ead440d7f545c5b5e159d1c2090c4a2b418cfa4198bc1

ROOT=$(cd "$(dirname "$0")/.." && pwd -P)
DEST="$ROOT/src-tauri/resources/lima"
STAMP="$DEST/.version"

if [ "$(uname -s)" != Darwin ]; then
  echo "fetch-lima: Lima ships with the Mac app only; nothing to do here." >&2
  exit 0
fi
if [ -f "$STAMP" ] && [ "$(cat "$STAMP")" = "$VERSION" ] && [ -x "$DEST/bin/limactl" ]; then
  exit 0
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
ARCHIVE="$WORK/lima.tar.gz"
curl -fsSL -o "$ARCHIVE" \
  "https://github.com/lima-vm/lima/releases/download/v$VERSION/lima-$VERSION-Darwin-arm64.tar.gz"
echo "$SHA256  $ARCHIVE" | shasum -a 256 -c - >/dev/null

mkdir -p "$WORK/lima"
tar -xzf "$ARCHIVE" -C "$WORK/lima"
# limactl, and the guest agent and templates it finds next to it (../share/lima).
rm -rf "$DEST"
mkdir -p "$DEST/bin" "$DEST/share"
cp "$WORK/lima/bin/limactl" "$DEST/bin/limactl"
cp -R "$WORK/lima/share/lima" "$DEST/share/lima"
cp "$WORK/lima/share/doc/lima/LICENSE" "$DEST/LICENSE" 2>/dev/null || true

# Lima's own entitlements (vz.entitlements in its repository): without
# com.apple.security.virtualization, macOS refuses to start the machine.
codesign --force --options runtime \
  --entitlements "$ROOT/src-tauri/lima.entitlements" \
  --sign "${APPLE_SIGNING_IDENTITY:--}" \
  "$DEST/bin/limactl"

echo "$VERSION" > "$STAMP"
echo "fetch-lima: Lima $VERSION is ready in src-tauri/resources/lima."
