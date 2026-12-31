#!/bin/bash
# Run once, on the Mac that has the keys: checks the Mac and Linux signing keys
# and saves them in the release-signing environment, so the Release workflow can
# sign. Nothing is saved unless every key works. It's safe to run again, such as
# after the certificate is renewed.
#
#   bash scripts/release/set-up-keys.sh <certificate.p12> <.env with the Apple values>
#
# The .p12 is the Developer ID Application certificate with its private key:
# Keychain Access → My Certificates → right-click it → Export. The .env has
# APPLE_SIGNING_IDENTITY, APPLE_API_ISSUER, APPLE_API_KEY and APPLE_API_KEY_PATH.
set -euo pipefail

ENVIRONMENT=release-signing
# "Mobius Releases": the key every release is signed with.
RELEASE_KEY=${RELEASE_KEY:-C6FA778992917BBB2C8CD80CF65C09B3D5DF57BC}
PUBLIC_KEY=$HOME/Desktop/mobius-releases.asc

step() { printf '\n== %s\n' "$1"; }
fail() { echo "set-up-keys: $1" >&2; exit 1; }
ask_secret() { # <variable> <question>
  read -r -s -p "$2: " "$1"
  echo
}
from_env() { # <name>: its value in the .env, with or without export and quotes
  sed -n -E "s/^[[:space:]]*(export[[:space:]]+)?$1=//p" "$ENV_FILE" | tail -n 1 |
    sed -E -e 's/[[:space:]]+$//' -e 's/^"(.*)"$/\1/' -e "s/^'(.*)'\$/\1/"
}

[ "$(uname)" = Darwin ] || fail "this runs on the Mac that signs releases"
[ $# -eq 2 ] || fail "usage: bash scripts/release/set-up-keys.sh <certificate.p12> <.env with the Apple values>"
CERTIFICATE=$1 ENV_FILE=$2
[ -f "$CERTIFICATE" ] || fail "there is no certificate at $CERTIFICATE"
[ -f "$ENV_FILE" ] || fail "there is no file at $ENV_FILE"
for TOOL in gh gpg xcrun; do command -v "$TOOL" >/dev/null || fail "$TOOL is missing"; done

umask 077
WORK=$(mktemp -d /tmp/keys.XXXXXX)
cleanup() {
  security delete-keychain "$WORK/check.keychain-db" 2>/dev/null || true
  GNUPGHOME=$WORK/gpg gpgconf --kill gpg-agent 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

step "Who can use the keys"
SCRIPTS=$(cd "$(dirname "$0")" && pwd -P)
bash "$SCRIPTS/check-environment.sh" "$ENVIRONMENT" || fail "stopped; nothing was saved"
REPO=$(cd "$SCRIPTS" && gh repo view --json nameWithOwner --jq .nameWithOwner)

step "Apple certificate"
IDENTITY=$(from_env APPLE_SIGNING_IDENTITY)
case $IDENTITY in
  "Developer ID Application: "*) ;;
  *) fail "APPLE_SIGNING_IDENTITY in $ENV_FILE is not a Developer ID Application certificate" ;;
esac
ask_secret P12_PASSWORD "Password you gave the .p12"
# The same import the workflow does, in a keychain of its own.
security create-keychain -p check "$WORK/check.keychain-db"
security import "$CERTIFICATE" -k "$WORK/check.keychain-db" -f pkcs12 -P "$P12_PASSWORD" >/dev/null ||
  fail "the .p12 doesn't open with that password"
security find-identity -v -p codesigning "$WORK/check.keychain-db" | grep -F "$IDENTITY" >/dev/null ||
  fail "the .p12 doesn't hold \"$IDENTITY\" with its private key"

step "Apple notarization key"
ISSUER=$(from_env APPLE_API_ISSUER)
KEY_ID=$(from_env APPLE_API_KEY)
KEY_PATH=$(from_env APPLE_API_KEY_PATH)
KEY_PATH=${KEY_PATH/#\~/$HOME}
KEY_PATH=${KEY_PATH/#\$HOME/$HOME}
[ -f "$KEY_PATH" ] || fail "APPLE_API_KEY_PATH in $ENV_FILE names no file: $KEY_PATH"
xcrun notarytool history --key "$KEY_PATH" --key-id "$KEY_ID" --issuer "$ISSUER" >/dev/null ||
  fail "Apple refused the notarization key"

step "Linux signing key"
# A subkey that can only sign, for GitHub. The release key stays on this Mac,
# and can revoke the subkey if it ever leaks.
signing_subkey() {
  gpg --list-secret-keys --with-colons "$RELEASE_KEY" |
    awk -F: '$1 == "ssb" { usable = $12 ~ /s/ && $2 !~ /[erin]/ } $1 == "fpr" && usable && !found { print $10; found = 1 }'
}
gpg --list-secret-keys "$RELEASE_KEY" >/dev/null 2>&1 || fail "this Mac doesn't have the release key $RELEASE_KEY"
SUBKEY=$(signing_subkey)
if [ -z "$SUBKEY" ]; then
  gpg --batch --quick-add-key "$RELEASE_KEY" ed25519 sign never
  SUBKEY=$(signing_subkey)
fi
[ -n "$SUBKEY" ] || fail "gpg didn't make the signing subkey"
gpg --batch --armor --export-secret-subkeys "$SUBKEY!" > "$WORK/subkey.asc"
ask_secret GPG_PASSPHRASE "Passphrase of the release key (Return if it has none)"
# Signs once with nothing but what GitHub gets.
mkdir "$WORK/gpg"
printf '%s' "$GPG_PASSPHRASE" > "$WORK/passphrase"
check_gpg() {
  GNUPGHOME=$WORK/gpg gpg --quiet --batch --pinentry-mode loopback --passphrase-file "$WORK/passphrase" "$@"
}
check_gpg --import "$WORK/subkey.asc"
echo check | check_gpg --local-user "$RELEASE_KEY" --detach-sign > "$WORK/check.sig" ||
  fail "the exported signing key doesn't sign; is the passphrase right?"

step "Saving the keys"
save() { gh secret set "$1" --repo "$REPO" --env "$ENVIRONMENT"; }
base64 < "$CERTIFICATE" | save APPLE_CERTIFICATE_P12
printf '%s' "$P12_PASSWORD" | save APPLE_CERTIFICATE_P12_PASSWORD
printf '%s' "$IDENTITY" | save APPLE_SIGNING_IDENTITY
printf '%s' "$ISSUER" | save APPLE_API_ISSUER
printf '%s' "$KEY_ID" | save APPLE_API_KEY
save APPLE_API_KEY_P8 < "$KEY_PATH"
save GPG_SIGNING_KEY < "$WORK/subkey.asc"
if [ -n "$GPG_PASSPHRASE" ]; then
  printf '%s' "$GPG_PASSPHRASE" | save GPG_PASSPHRASE
else
  gh secret delete GPG_PASSPHRASE --repo "$REPO" --env "$ENVIRONMENT" 2>/dev/null || true
fi

umask 022
gpg --armor --export "$RELEASE_KEY" > "$PUBLIC_KEY"
step "Done"
echo "GitHub signs the Linux files with the subkey $SUBKEY. If it leaks, that's the one to revoke (README.md, Keys)."
echo "Delete the .p12 now: $CERTIFICATE"
echo "Publish the new public key, $PUBLIC_KEY: a copy from before the subkey can't check releases signed on GitHub."
