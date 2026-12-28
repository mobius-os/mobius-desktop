#!/bin/sh
# Signs one Windows program with the publisher's Certum cloud certificate, and
# timestamps it so the signature outlives the certificate. Tauri calls this for
# everything it puts in the installer (src-tauri/tauri.windows-signed.conf.json).
#
#   sh scripts/sign-windows.sh <file>
#
# The Certum login stays in this Mac's keychain (README, Sign the Windows
# installer) and goes only to jsign, never to the build's own tools.
set -eu

CERTUM_LOGIN=$(security find-generic-password -s mobius-windows-signing -w) || {
  echo "sign-windows: this Mac's keychain has no mobius-windows-signing login" >&2
  exit 1
}
export CERTUM_LOGIN

exec jsign --storetype CERTUMCLOUD --storepass env:CERTUM_LOGIN \
  --tsaurl http://timestamp.digicert.com --tsmode RFC3161 \
  --name Möbius --url https://mobius.you \
  --replace "$1"
