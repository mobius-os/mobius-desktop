#!/bin/sh
# Checks that a Windows program is signed, timestamped and unchanged since, and
# says by whom. windows/hooks.nsh runs it on the uninstaller while a signed
# installer is built, and build-windows-signed.sh on the finished installer.
#
#   sh scripts/check-windows-signing.sh <file>
#
# Whether Windows trusts the publisher only shows on Windows, so osslsigncode's
# own verdict, which depends on this computer's root certificates, isn't used.
set -eu

fail() {
  echo "check-windows-signing: $1: $FILE" >&2
  exit 1
}

FILE=$1
[ -f "$FILE" ] || fail "there is no such file"
INFO=$(osslsigncode verify -ignore-cdp "$FILE" 2>&1) || true
case $INFO in *MISMATCH*) fail "changed after it was signed" ;; esac
PUBLISHER=$(echo "$INFO" | sed -n 's/^[[:space:]]*Subject: //p' | head -n 1)
[ -n "$PUBLISHER" ] || fail "not signed"
case $INFO in *"Timestamp time: "*) ;; *) fail "the signature has no timestamp" ;; esac
echo "check-windows-signing: signed by $PUBLISHER: $FILE"
