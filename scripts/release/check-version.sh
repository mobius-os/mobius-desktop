#!/usr/bin/env bash
# Checks that the commit being built can be released, before anything is built,
# and passes its version on to the other jobs.
#
#   DRAFT=<true|false> bash scripts/release/check-version.sh
set -euo pipefail
cd "$(dirname "$0")/../.."

fail() {
  echo "::error::$1" >&2
  exit 1
}

# Only merged code is released. The signing environments refuse other branches
# too, but only after everything is built.
[ "$GITHUB_REF" = refs/heads/main ] || fail "Run this on main, not on $GITHUB_REF."

VERSION=$(jq -r .version src-tauri/tauri.conf.json)
[[ $VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "The app's version is \"$VERSION\", not like 1.2.3."
CARGO_VERSION=$(sed -n 's/^version = "\(.*\)"$/\1/p' src-tauri/Cargo.toml | head -n 1)
[ "$(jq -r .version package.json)" = "$VERSION" ] && [ "$CARGO_VERSION" = "$VERSION" ] ||
  fail "package.json, src-tauri/tauri.conf.json and src-tauri/Cargo.toml name different versions."
if [ "$DRAFT" = true ]; then VERSION=$VERSION bash scripts/release/release-state.sh > /dev/null; fi

echo "version=$VERSION" >> "$GITHUB_OUTPUT"
echo "Building Möbius $VERSION from $GITHUB_SHA."
