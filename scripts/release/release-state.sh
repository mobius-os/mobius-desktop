#!/usr/bin/env bash
# Says "draft" or "none" for the release v$VERSION. Fails if it's already
# published, or if its tag names another commit than $GITHUB_SHA: the files
# would not be what the tag says. GitHub shows drafts only to a token that may
# write; without one, a draft counts as "none".
#
#   VERSION=<version> bash scripts/release/release-state.sh
set -euo pipefail

TAG=v$VERSION
fail() {
  echo "::error::$1" >&2
  exit 1
}

TAGGED=$(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/tags/$TAG" --jq ".[] | select(.ref == \"refs/tags/$TAG\") | .ref")
if [ -n "$TAGGED" ]; then
  TAGGED=$(gh api "repos/$GITHUB_REPOSITORY/commits/$TAG" --jq .sha)
  [ "$TAGGED" = "$GITHUB_SHA" ] || fail "The tag $TAG already names another commit, $TAGGED. Raise the app's version first, or turn the draft release off for a trial."
fi
DRAFT=$(gh release list --repo "$GITHUB_REPOSITORY" --limit 100 --json tagName,isDraft \
  --jq ".[] | select(.tagName == \"$TAG\") | .isDraft")
case $DRAFT in
  "") echo none ;;
  true) echo draft ;;
  *) fail "$TAG is already published. Raise the app's version first, or turn the draft release off for a trial." ;;
esac
