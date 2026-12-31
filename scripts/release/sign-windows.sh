#!/usr/bin/env bash
# Packages the built Windows program into its installer, signing the program,
# the uninstaller and the installer (scripts/sign-windows.sh), and puts the
# checked installer in <out>.
#
#   CERTUM_LOGIN=<email>|<secret> bash scripts/release/sign-windows.sh <out>
#
# The built program must be in src-tauri/target, where Tauri would have left it.
set -euo pipefail

mkdir -p "$1"
OUT=$(cd "$1" && pwd -P)
: "${VERSION:?}" "${CERTUM_LOGIN:?The secret CERTUM_LOGIN is missing.}"

cd "$(dirname "$0")/../.."
TARGET=x86_64-pc-windows-msvc
RELEASE=src-tauri/target/$TARGET/release
rm -rf "$RELEASE/bundle"
npx tauri bundle --target "$TARGET" --bundles nsis --config src-tauri/tauri.windows-signed.conf.json
# Tauri stops when the program can't be signed (it packages a signed copy, so the
# one built stays unsigned); windows/hooks.nsh checks the uninstaller.
sh scripts/check-windows-signing.sh "$RELEASE/bundle/nsis/"*-setup.exe
cp "$RELEASE/bundle/nsis/"*-setup.exe "$OUT/Mobius_${VERSION}_x64-setup.exe"
