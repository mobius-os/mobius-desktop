#!/usr/bin/env bash
# Puts the files in <folder> on the draft release $TAG, which it makes if
# there is none. A draft's notes stay, and so do other files of this commit. It
# stops if the draft was for another commit and has files this run doesn't
# replace: they would be published as if they were built from this one. It never
# publishes.
#
#   VERSION=<version> TAG=<tag> TITLE=<title> PLATFORMS="<linux, mac, windows>" \
#     bash scripts/release/draft-release.sh <folder>
set -euo pipefail

# Asked again: someone may have published it while this run was building.
STATE=$(bash "$(dirname "$0")/release-state.sh")
if [ "$STATE" = none ]; then
  gh release create "$TAG" --repo "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA" \
    --title "$TITLE" --notes ""
else
  WAS_FOR=$(gh release view "$TAG" --repo "$GITHUB_REPOSITORY" --json targetCommitish --jq .targetCommitish)
  if [ "$WAS_FOR" != "$GITHUB_SHA" ]; then
    OTHERS=$(gh release view "$TAG" --repo "$GITHUB_REPOSITORY" --json assets --jq '.assets[].name' |
      while read -r NAME; do [ -e "$1/$NAME" ] || echo "$NAME"; done)
    if [ -n "$OTHERS" ]; then
      echo "::error::The draft $TAG was for $WAS_FOR and has files this run didn't build: ${OTHERS//$'\n'/, }. Delete them from the draft and re-run this job, then add them again, built from $GITHUB_SHA." >&2
      exit 1
    fi
  fi
  gh release edit "$TAG" --repo "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA"
fi
gh release upload "$TAG" "$1"/* --repo "$GITHUB_REPOSITORY" --clobber
URL=$(gh release view "$TAG" --repo "$GITHUB_REPOSITORY" --json url --jq .url)
# Named here, not in the notes: those stay when a later run moves the draft.
echo "Draft release $TAG of commit $GITHUB_SHA: $URL" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
