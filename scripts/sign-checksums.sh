#!/bin/sh
# Writes SHA256SUMS for the Linux installers (.deb and .AppImage) in a folder,
# and SHA256SUMS.asc, its GPG signature, to upload with them to a release.
#
#   GPG_KEY=<fingerprint> sh scripts/sign-checksums.sh <folder>
#
# GPG_KEY is the release key. It's required, because gpg's default could be a personal key.
set -eu

[ $# -eq 1 ] || { echo "usage: GPG_KEY=<fingerprint> sh scripts/sign-checksums.sh <folder>" >&2; exit 2; }
: "${GPG_KEY:?set it to the release key fingerprint}"
cd "$1"
if command -v sha256sum >/dev/null 2>&1; then SUM=sha256sum; else SUM="shasum -a 256"; fi

# An old signature must not stay next to new checksums if signing fails.
rm -f SHA256SUMS SHA256SUMS.asc
set --
for FILE in *.deb *.AppImage; do
  if [ -f "$FILE" ]; then set -- "$@" "$FILE"; fi
done
[ $# -gt 0 ] || { echo "sign-checksums: no .deb or .AppImage in $PWD" >&2; exit 1; }

$SUM -- "$@" > SHA256SUMS
gpg --local-user "$GPG_KEY" --armor --output SHA256SUMS.asc --detach-sign SHA256SUMS
gpg --verify SHA256SUMS.asc SHA256SUMS
cat SHA256SUMS
