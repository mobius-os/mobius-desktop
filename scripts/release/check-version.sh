#!/usr/bin/env bash
# Checks that the commit being built can be released, before anything is built,
# and passes on its version, the systems to build for, and the releases to make:
# one for them all, v<version>, or one each, such as v<version>-mac.
#
#   DRAFT=<true|false> RELEASE=<choice in release.yml> WINDOWS_SIGNING=<on, or empty> \
#     bash scripts/release/check-version.sh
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

case $RELEASE in
  "all together" | "all separately")
    PLATFORMS="linux mac"
    [ "$WINDOWS_SIGNING" != on ] || PLATFORMS="$PLATFORMS windows" ;;
  "only Linux") PLATFORMS=linux ;;
  "only Mac") PLATFORMS=mac ;;
  "only Windows")
    [ "$WINDOWS_SIGNING" = on ] || fail "Signing for Windows is off on GitHub. README.md, Release, says how to release it by hand."
    PLATFORMS=windows ;;
  *) fail "There is no release \"$RELEASE\"." ;;
esac
RELEASES=$(jq -nc --arg version "$VERSION" --arg platforms "$PLATFORMS" --arg release "$RELEASE" '
  if $release == "all together" then [{tag: "v\($version)", title: "Möbius \($version)", platforms: $platforms}]
  else [$platforms | split(" ")[] | {tag: "v\($version)-\(.)", title: "Möbius \($version) for \(.[:1] | ascii_upcase)\(.[1:])", platforms: .}]
  end')
if [ "$DRAFT" = true ]; then
  jq -r '.[] | "\(.tag) \(.platforms)"' <<< "$RELEASES" | while read -r TAG PLATFORMS; do
    VERSION=$VERSION TAG=$TAG PLATFORMS=$PLATFORMS bash scripts/release/release-state.sh > /dev/null
  done
fi

printf '%s\n' "version=$VERSION" "platforms=$PLATFORMS" "releases=$RELEASES" >> "$GITHUB_OUTPUT"
echo "Building Möbius $VERSION for $PLATFORMS from $GITHUB_SHA."
