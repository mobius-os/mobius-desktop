#!/usr/bin/env bash
# Puts the files in <folder> on the draft release v$VERSION, which it makes if
# there is none. Notes and files already on a draft stay, except files with the
# same names. It never publishes.
#
#   VERSION=<version> bash scripts/release/draft-release.sh <folder>
set -euo pipefail

# Asked again: someone may have published it while this run was building.
STATE=$(bash "$(dirname "$0")/release-state.sh")
if [ "$STATE" = none ]; then
  gh release create "v$VERSION" --repo "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA" \
    --title "Möbius $VERSION" --notes "Built from $GITHUB_SHA."
else
  gh release edit "v$VERSION" --repo "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA"
fi
gh release upload "v$VERSION" "$1"/* --repo "$GITHUB_REPOSITORY" --clobber
gh release view "v$VERSION" --repo "$GITHUB_REPOSITORY" --json url --jq '"Draft release: " + .url' |
  tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
