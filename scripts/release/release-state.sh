#!/usr/bin/env bash
# Says "draft" or "none" for the release $TAG. Fails if it's already published, or
# if its tag names another commit than $GITHUB_SHA: the files would not be what the
# tag says. Fails too if another release has this version for one of $PLATFORMS:
# there would be two different files of the same name. GitHub shows drafts only to a
# token that may write; without one, a draft counts as "none".
#
#   VERSION=<version> TAG=<tag> PLATFORMS="<linux, mac, windows>" bash scripts/release/release-state.sh
set -euo pipefail

fail() {
  echo "::error::$1" >&2
  exit 1
}

TAGGED=$(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/tags/$TAG" --jq ".[] | select(.ref == \"refs/tags/$TAG\") | .ref")
if [ -n "$TAGGED" ]; then
  TAGGED=$(gh api "repos/$GITHUB_REPOSITORY/commits/$TAG" --jq .sha)
  [ "$TAGGED" = "$GITHUB_SHA" ] || fail "The tag $TAG already names another commit, $TAGGED. Raise the app's version first, or turn the draft release off for a trial."
fi

RELEASES=$(gh api "repos/$GITHUB_REPOSITORY/releases?per_page=100")
FILES=
for PLATFORM in $PLATFORMS; do
  case $PLATFORM in
    linux) FILES="$FILES mobius-desktop_${VERSION}_amd64.deb mobius-desktop_${VERSION}_amd64.AppImage" ;;
    mac) FILES="$FILES Mobius_${VERSION}_universal.dmg" ;;
    windows) FILES="$FILES Mobius_${VERSION}_x64-setup.exe" ;;
  esac
done
TAKEN=$(jq -r --arg tag "$TAG" --arg files "$FILES" '($files | split(" ")) as $files |
  [.[] | select(.tag_name != $tag) | .tag_name as $other | [.assets[].name | select(IN($files[]))] | select(. != []) |
    "The release \($other) already has \(join(" and "))."] | join(" ")' <<< "$RELEASES")
# The checksums can't be looked for: their names are the same in every version.
[ -z "$TAKEN" ] || fail "$TAKEN If that's a draft, first delete those files from it (for Linux, SHA256SUMS and SHA256SUMS.asc too); otherwise raise the app's version, or turn the draft release off for a trial."
DRAFT=$(jq -r --arg tag "$TAG" '.[] | select(.tag_name == $tag) | .draft' <<< "$RELEASES")
case $DRAFT in
  "") echo none ;;
  true) echo draft ;;
  *) fail "$TAG is already published. Raise the app's version first, or turn the draft release off for a trial." ;;
esac
