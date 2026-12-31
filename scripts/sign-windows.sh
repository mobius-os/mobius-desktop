#!/bin/sh
# Signs one Windows program with the publisher's Certum cloud certificate, and
# timestamps it so the signature outlives the certificate. Tauri calls this for
# everything it puts in the installer (src-tauri/tauri.windows-signed.conf.json).
#
#   sh scripts/sign-windows.sh <file>
#
# On a Mac the Certum login stays in the keychain (README, Sign the Windows
# installer) and goes only to jsign, never to the build's own tools. The Release
# workflow, which compiles nothing where it signs, passes it as CERTUM_LOGIN.
set -eu

if [ -z "${CERTUM_LOGIN:-}" ]; then
  CERTUM_LOGIN=$(security find-generic-password -s mobius-windows-signing -w) || {
    echo "sign-windows: this Mac's keychain has no mobius-windows-signing login" >&2
    exit 1
  }
  export CERTUM_LOGIN
fi

exec jsign --storetype CERTUMCLOUD --storepass env:CERTUM_LOGIN \
  --tsaurl http://timestamp.digicert.com --tsmode RFC3161 \
  --name Möbius --url https://mobius.you \
  --replace "$1"
