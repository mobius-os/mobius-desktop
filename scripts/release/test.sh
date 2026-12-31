#!/usr/bin/env bash
# Runs the scripts on Linux with throwaway keys and stand-ins for GitHub (gh)
# and the Mac's tools. It can't show that Apple accepts anything.
#
#   bash scripts/release/test.sh
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
T=$(mktemp -d /tmp/release-test.XXXXXX)
trap 'GNUPGHOME=$T/gpg gpgconf --kill gpg-agent; rm -rf "$T"' EXIT
mkdir -p "$T/bin" "$T/home/Desktop"
SHA=$(printf 'a%.0s' {1..40})
export T HOME=$T/home PATH="$T/bin:$PATH" GITHUB_OUTPUT=$T/output GITHUB_STEP_SUMMARY=$T/summary \
  GITHUB_REPOSITORY=me/app GITHUB_REF=refs/heads/main GITHUB_SHA=$SHA
LOG=$T/log

passed() { echo "ok - $1"; }
broken() { echo "not ok - $1"; cat "$T/last"; exit 1; }
stops_with() { # <name> <text it must say> <command...>
  local name=$1 text=$2; shift 2
  if "$@" > "$T/last" 2>&1; then broken "$name (it didn't stop)"; fi
  grep -qF "$text" "$T/last" || broken "$name (without saying: $text)"
  passed "$name"
}
works() { # <name> <command...>
  local name=$1; shift
  "$@" > "$T/last" 2>&1 || broken "$name"
  passed "$name"
}

# --- Stand-ins ---------------------------------------------------------------
cat > "$T/bin/gh" <<'GH'
#!/usr/bin/env bash
# Answers from files in $T: tag, tag_sha, releases, draft, environment and branches (JSON), fail_releases.
case "$*" in
  "repo view "*) echo me/app ;;
  *"/deployment-branch-policies "*) jq -r "${@: -1}" "$T/branches" ;;
  *"/environments/"*" --jq "*) jq -r "${@: -1}" "$T/environment" ;;
  *"/environments/"*) cat "$T/environment" ;;
  *"/matching-refs/tags/"*) [ ! -s "$T/tag_sha" ] || jq -nr --arg ref "refs/tags/$(cat "$T/tag")" "[{\$ref}] | ${@: -1}" ;;
  *"/commits/$(cat "$T/tag") "*) cat "$T/tag_sha" ;;
  *"/releases?per_page=100") [ ! -e "$T/fail_releases" ] || { echo "no answer"; exit 1; } >&2; cat "$T/releases" ;;
  "secret set "*"--env release-signing") cat > "$T/secret.$3" ;;
  "secret delete "*) exit 1 ;;
  "release view "*"--json targetCommitish"* | "release view "*"--json assets"*) jq -r "${@: -1}" "$T/draft" ;;
  "release view "*"--json url"*) echo https://github.com/me/app/releases/draft ;;
  "release "*) echo "$*" >> "$T/log" ;;
  *) echo "gh stand-in: $*" >&2; exit 1 ;;
esac
GH
printf '#!/bin/sh\necho Darwin\n' > "$T/bin/uname"
printf '#!/bin/sh\ntrue\n' > "$T/bin/open"
cat > "$T/bin/security" <<'SEC'
#!/bin/sh
echo "security $1" >> "$T/log"
case "$1" in
  find-identity) echo '1) ABC "Developer ID Application: Test (TEAM1)"' ;;
  import) case "$*" in *"-P right"*) ;; *) exit 1 ;; esac ;;
esac
SEC
printf '#!/bin/sh\necho "xcrun $*" >> "$T/log"\n' > "$T/bin/xcrun"
cat > "$T/bin/npx" <<'NPX'
#!/bin/sh
echo "npx $*" >> "$T/log"
[ -x src-tauri/target/universal-apple-darwin/release/mobius-desktop ] || exit 1
# The keys must not reach the packaging tool, only what it signs with.
[ -z "$APPLE_CERTIFICATE_P12$APPLE_CERTIFICATE_P12_PASSWORD$APPLE_API_KEY_P8" ] || exit 1
[ -f "$APPLE_API_KEY_PATH" ] || exit 1
mkdir -p src-tauri/target/universal-apple-darwin/release/bundle/dmg
echo dmg > "src-tauri/target/universal-apple-darwin/release/bundle/dmg/Möbius_1.2.3_universal.dmg"
NPX
chmod +x "$T"/bin/*

# --- check-version.sh ------------------------------------------------------------
# A copy of the app's version files, beside the scripts.
C=$T/code; mkdir -p "$C/src-tauri" "$C/scripts"; cp -R "$ROOT/scripts/release" "$C/scripts/"
echo '{"version":"1.2.3"}' > "$C/src-tauri/tauri.conf.json"
printf '[package]\nversion = "1.2.3"\n[dependencies.x]\nversion = "9.9.9"\n' > "$C/src-tauri/Cargo.toml"
check() { DRAFT=${1:-true} RELEASE=${2:-all together} WINDOWS_SIGNING=${3:-} bash "$C/scripts/release/check-version.sh"; }
on_github() { # <tag> <is it a draft> <its files>...: the only release there
  jq -nc '[{tag_name: $ARGS.positional[0], draft: ($ARGS.positional[1] == "true"), assets: [$ARGS.positional[2:][] | {name: .}]}]' --args "$@" > "$T/releases"
}
outputs() { # <name> <platforms> <releases, as "tag|title|platforms;">
  local got
  got=$(sed -n 's/^platforms=//p' "$GITHUB_OUTPUT" | tail -n 1)/$(sed -n 's/^releases=//p' "$GITHUB_OUTPUT" | tail -n 1 | jq -r '[.[] | "\(.tag)|\(.title)|\(.platforms);"] | add')
  [ "$got" = "$2/$3" ] || { echo "$got" > "$T/last"; broken "$1"; }
  passed "$1"
}
echo '{"version":"1.2.3"}' > "$C/package.json"; : > "$T/tag_sha"; echo v1.2.3 > "$T/tag"; echo '[]' > "$T/releases"
works "a new version on main is built" check
grep -qx "version=1.2.3" "$GITHUB_OUTPUT" || broken "its version is passed on"
outputs "all together is one release" "linux mac" "v1.2.3|Möbius 1.2.3|linux mac;"
check true "all together" on > /dev/null
outputs "Windows joins it once it's on" "linux mac windows" "v1.2.3|Möbius 1.2.3|linux mac windows;"
check true "all separately" on > /dev/null
outputs "separately is one release each" "linux mac windows" \
  "v1.2.3-linux|Möbius 1.2.3 for Linux|linux;v1.2.3-mac|Möbius 1.2.3 for Mac|mac;v1.2.3-windows|Möbius 1.2.3 for Windows|windows;"
check true "only Mac" on > /dev/null
outputs "only Mac is one release for Mac" mac "v1.2.3-mac|Möbius 1.2.3 for Mac|mac;"
stops_with "only Windows needs Windows to be on" "Signing for Windows is off" check true "only Windows"
stops_with "an unknown choice is refused" "There is no release" check true "all of it"
stops_with "another branch is refused" "Run this on main" env GITHUB_REF=refs/heads/other DRAFT=false RELEASE="all together" WINDOWS_SIGNING= bash "$C/scripts/release/check-version.sh"
echo '{"version":"1.2.4"}' > "$C/package.json"
stops_with "two different versions are refused" "different versions" check
echo '{"version":"1.2.3"}' > "$C/package.json"; on_github v1.2.3 false Mobius_1.2.3_universal.dmg
stops_with "a published version is refused" "already published" check
works "a published version can still be built as a trial" check false
stops_with "a system isn't released twice in one version" "The release v1.2.3 already has Mobius_1.2.3_universal.dmg" check true "only Mac"
stops_with "neither is one of several" "The release v1.2.3 already has Mobius_1.2.3_universal.dmg" check true "all separately"
works "a system the version was not released for can follow" check true "only Linux"
on_github v1.2.3-mac false Mobius_1.2.3_universal.dmg
stops_with "a system released alone isn't released again with the others" "The release v1.2.3-mac already has" check
on_github v1.2.3 true; printf 'b%.0s' {1..40} > "$T/tag_sha"
stops_with "a tag on another commit is refused" "already names another commit" check
works "a tag of the version doesn't stop a release for one system" check true "only Mac"
echo v1.2.3-mac > "$T/tag"
stops_with "that release's own tag does" "The tag v1.2.3-mac already names another commit" check true "only Mac"
works "a tag for one system doesn't stop the others" check true "only Linux"
echo v1.2.3 > "$T/tag"
: > "$T/tag_sha"

# --- draft-release.sh ----------------------------------------------------------
mkdir -p "$T/files" && touch "$T/files/a.dmg"
draft() { VERSION=1.2.3 TAG=v1.2.3 TITLE="Möbius 1.2.3" PLATFORMS="linux mac" bash "$ROOT/scripts/release/draft-release.sh" "$T/files"; }
on_draft() { # <commit it's for> <its files (JSON)>
  echo "{\"targetCommitish\":\"$1\",\"assets\":$2}" > "$T/draft"
}
on_draft "$SHA" '[{"name":"by-hand.exe"}]'
: > "$LOG"; works "an existing draft is filled, beside files added for this commit" draft
! grep -q "release create" "$LOG" && grep -q "release upload v1.2.3 .*a.dmg" "$LOG" || broken "the existing draft is kept"
on_draft main '[{"name":"a.dmg"}]'
: > "$LOG"; works "a draft of another commit moves to this one when all its files are replaced" draft
grep -q "release edit v1.2.3 .*--target $SHA" "$LOG" && ! grep -q -e "--notes" "$LOG" || broken "it names this commit and keeps its notes"
grep -q "commit $SHA: https://" "$GITHUB_STEP_SUMMARY" || broken "the run's summary names the commit"
on_draft "$(printf 'c%.0s' {1..40})" '[{"name":"a.dmg"},{"name":"by-hand.exe"},{"name":"old.deb"}]'
: > "$LOG"; stops_with "files of another commit never stay on a draft of this one" "didn't build: by-hand.exe, old.deb." draft
[ ! -s "$LOG" ] || broken "a stopped draft is left as it was"
echo '[]' > "$T/releases"; : > "$LOG"; works "a missing draft is made" draft
grep -q "release create v1.2.3 .*--draft --target $SHA" "$LOG" || broken "it is a draft of this commit"
! grep -q -e "--notes .*$SHA" "$LOG" || broken "its notes name no commit, which a later run would leave wrong"
on_github v1.2.3-mac true Mobius_1.2.3_universal.dmg; : > "$LOG"
stops_with "a system is on one draft only" "The release v1.2.3-mac already has" draft
[ ! -s "$LOG" ] || broken "nothing is sent when another draft has it"
on_github v1.2.3-linux true mobius-desktop_1.2.3_amd64.deb mobius-desktop_1.2.3_amd64.AppImage SHA256SUMS
stops_with "every file to delete there is named" "has mobius-desktop_1.2.3_amd64.deb and mobius-desktop_1.2.3_amd64.AppImage." draft
on_github v1.2.3-linux true mobius-desktop_1.2.3_amd64.AppImage
stops_with "either Linux file is enough to stop" "The release v1.2.3-linux already has mobius-desktop_1.2.3_amd64.AppImage" draft
on_github v1.2.2 false mobius-desktop_1.2.2_amd64.deb SHA256SUMS SHA256SUMS.asc
works "another version's checksums don't" draft
on_github v1.2.3 false; : > "$LOG"
stops_with "files of a published release are never replaced" "already published" draft
[ ! -s "$LOG" ] || broken "nothing is sent to a published release"
touch "$T/fail_releases"; : > "$LOG"
stops_with "an unanswered question is not a missing release" "no answer" draft
[ ! -s "$LOG" ] || broken "nothing is sent when GitHub doesn't answer"
rm "$T/fail_releases"

# --- set-up-keys.sh, then sign-linux.sh with what it saved ---------------------
export GNUPGHOME=$T/gpg; mkdir -m 700 "$GNUPGHOME"
gpg --batch --quiet --pinentry-mode loopback --passphrase secret --quick-gen-key "Test <t@example.com>" ed25519 sign never 2>/dev/null
RELEASE_KEY=$(gpg --list-keys --with-colons | awk -F: '$1 == "fpr" { print $10; exit }')
export RELEASE_KEY
# Stands in for the window that asks for the passphrase on the Mac.
printf 'pinentry-mode loopback\npassphrase-file %s\n' "$T/pass" > "$GNUPGHOME/gpg.conf"; printf secret > "$T/pass"
echo cert > "$T/cert.p12"; echo p8 > "$T/key.p8"
cat > "$T/env" <<ENV
export APPLE_SIGNING_IDENTITY="Developer ID Application: Test (TEAM1)"
APPLE_API_ISSUER=issuer
APPLE_API_KEY='KEYID'
APPLE_API_KEY_PATH=$T/key.p8
ENV
set_up() { (cd "$T" && printf '%s\n' "$@" | bash "$ROOT/scripts/release/set-up-keys.sh" cert.p12 env); }
no_secrets() { ! compgen -G "$T/secret.*" >/dev/null || broken "$1"; }
environment() { # <who approves (JSON)> <can admins skip it> <branches (JSON)>
  echo "{\"can_admins_bypass\":$2,\"protection_rules\":[{\"type\":\"branch_policy\"},{\"type\":\"required_reviewers\",\"reviewers\":$1}],\"deployment_branch_policy\":{\"custom_branch_policies\":true}}" > "$T/environment"
  echo "{\"branch_policies\":$3}" > "$T/branches"
}
MAINTAINER='[{"type":"User","reviewer":{"login":"maintainer"}}]' MAIN='[{"name":"main","type":"branch"}]'
environment '[]' false "$MAIN"
stops_with "keys need an environment someone approves" "nobody has to approve" set_up right secret
environment "$MAINTAINER" true "$MAIN"
stops_with "keys need an environment administrators can't skip" "administrators can skip" set_up right secret
environment "$MAINTAINER" false '[{"name":"main","type":"branch"},{"name":"*","type":"branch"}]'
stops_with "keys need an environment only main can use" "isn't limited to main" set_up right secret
echo '{"can_admins_bypass":false,"protection_rules":[{"type":"required_reviewers","reviewers":[{"reviewer":{"login":"maintainer"}}]}],"deployment_branch_policy":null}' > "$T/environment"
stops_with "keys need an environment with a branch rule" "isn't limited to main" set_up right secret
environment "$MAINTAINER" false "$MAIN"
stops_with "a wrong .p12 password stops it" "doesn't open" set_up wrong
stops_with "a wrong passphrase stops it" "doesn't sign" set_up right wrong
no_secrets "a stopped setup saves nothing"
works "the keys are saved" set_up right secret
works "running it again is safe" set_up right secret
[ "$(gpg --list-keys --with-colons | grep -c '^sub')" = 1 ] || broken "running it again makes no second subkey"
[ "$(cat "$T/secret.APPLE_SIGNING_IDENTITY")|$(cat "$T/secret.APPLE_API_KEY")" = \
  "Developer ID Application: Test (TEAM1)|KEYID" ] || broken "the values are saved without quotes"
[ "$(base64 -d < "$T/secret.APPLE_CERTIFICATE_P12")" = cert ] || broken "the certificate is saved whole"
if gpg --homedir "$(mktemp -d "$T/x.XXXX")" --batch --import-options show-only --import --with-colons "$T/secret.GPG_SIGNING_KEY" 2>/dev/null |
  awk -F: '$1 == "sec" && $15 != "#" { found = 1 } END { exit !found }'; then
  broken "the release key itself is never saved"
fi
passed "only the signing subkey is saved, not the release key"
grep -qF "the subkey $(gpg --list-keys --with-colons | awk -F: '$1 == "sub" { sub_ = 1 } $1 == "fpr" && sub_ { print $10; exit }')" "$T/last" ||
  broken "it names the subkey to revoke if it leaks"

mkdir -p "$T/built/deb" "$T/built/appimage"
echo deb > "$T/built/deb/any name.deb"; echo img > "$T/built/appimage/x.AppImage"
sign_linux() {
  VERSION=1.2.3 GPG_SIGNING_KEY=$(cat "$T/secret.GPG_SIGNING_KEY") GPG_PASSPHRASE=$1 \
    bash "$ROOT/scripts/release/sign-linux.sh" "$T/built" "$T/linux"
}
works "the Linux files are signed" sign_linux secret
# Someone with only the published public key.
mkdir -m 700 "$T/reader"
GNUPGHOME=$T/reader gpg --quiet --batch --import "$HOME/Desktop/mobius-releases.asc" 2>/dev/null
works "the published key verifies them" env GNUPGHOME="$T/reader" gpg --batch --verify "$T/linux/SHA256SUMS.asc" "$T/linux/SHA256SUMS"
works "the checksums name the published files" sh -c 'cd "$T/linux" && sha256sum -c SHA256SUMS && test "$(grep -c mobius-desktop_1.2.3_amd64 SHA256SUMS)" = 2'
touch "$T/built/deb/second.deb"
stops_with "two .deb files stop it" "Expected one .deb, found 2" sign_linux secret

# --- sign-mac.sh ---------------------------------------------------------------
M=$T/mac; mkdir -p "$M/scripts"; cp -R "$ROOT/scripts/release" "$M/scripts/"; mkdir -p "$M/src-tauri/target/universal-apple-darwin/release"
touch "$M/src-tauri/target/universal-apple-darwin/release/mobius-desktop"
for S in fetch-lima notarize-mac-dmg check-mac-signing; do printf '#!/bin/sh\necho %s >> "$T/log"\n' "$S" > "$M/scripts/$S.sh"; done
sign_mac() {
  VERSION=1.2.3 APPLE_CERTIFICATE_P12=$(cat "$T/secret.APPLE_CERTIFICATE_P12") APPLE_CERTIFICATE_P12_PASSWORD=right \
    APPLE_SIGNING_IDENTITY="Developer ID Application: Test (TEAM1)" APPLE_API_ISSUER=i APPLE_API_KEY=k \
    APPLE_API_KEY_P8=$1 bash "$M/scripts/release/sign-mac.sh" "$T/macout"
}
stops_with "a missing Apple secret is named" "The secret APPLE_API_KEY_P8 is missing" sign_mac ""
: > "$LOG"; works "the Mac app is packaged and signed" sign_mac p8
[ -f "$T/macout/Mobius_1.2.3_universal.dmg" ] || broken "the .dmg has the published name"
[ "$(grep -E '^(fetch|npx|notarize|check|security delete)' "$LOG" | cut -d' ' -f1,2 | tr '\n' ,)" = \
  "fetch-lima,npx tauri,notarize-mac-dmg,check-mac-signing,security delete-keychain," ] || { cp "$LOG" "$T/last"; broken "sign, notarize, check and clean up, in that order"; }
passed "it notarizes, checks and removes the certificate, in that order"
echo "All passed."
