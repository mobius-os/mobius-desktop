#!/usr/bin/env bash
# Collects the Linux files in <out>, under the names they're published with, and
# signs their checksums there (scripts/sign-checksums.sh).
#
#   bash scripts/release/sign-linux.sh <folder with the built files> <out>
#
# GPG_SIGNING_KEY is only the signing subkey of the release key (set-up-keys.sh
# exports it); the release key itself never leaves its Mac.
set -euo pipefail

BUILT=$1 OUT=$2
# "Mobius Releases": the key every release is signed with.
RELEASE_KEY=${RELEASE_KEY:-C6FA778992917BBB2C8CD80CF65C09B3D5DF57BC}
: "${VERSION:?}" "${GPG_SIGNING_KEY:?The secret GPG_SIGNING_KEY is missing.}"

umask 077
GNUPGHOME=$(mktemp -d /tmp/gpg.XXXXXX)
export GNUPGHOME
trap 'gpgconf --kill gpg-agent; rm -rf "$GNUPGHOME"' EXIT
printf '%s' "${GPG_PASSPHRASE:-}" > "$GNUPGHOME/passphrase"
printf 'batch\npinentry-mode loopback\npassphrase-file %s\n' "$GNUPGHOME/passphrase" > "$GNUPGHOME/gpg.conf"
gpg --import <<< "$GPG_SIGNING_KEY"
umask 022

mkdir -p "$OUT"
for KIND in deb AppImage; do
  # Exactly one of each, whatever Tauri calls it.
  mapfile -t FILES < <(find "$BUILT" -type f -name "*.$KIND")
  [ "${#FILES[@]}" -eq 1 ] || { echo "::error::Expected one .$KIND, found ${#FILES[@]}."; exit 1; }
  cp "${FILES[0]}" "$OUT/mobius-desktop_${VERSION}_amd64.$KIND"
done
GPG_KEY=$RELEASE_KEY sh "$(dirname "$0")/../sign-checksums.sh" "$OUT"
