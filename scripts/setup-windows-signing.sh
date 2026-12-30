#!/bin/sh
# Prepares the Mac of the person the Certum certificate is issued to: installs the
# tools, downloads the app's code, saves the Certum login and signs a test file.
# It needs nothing else from this repository, so it can be sent to them on its own.
# If it stops, run it again; it's safe to repeat.
#
#   sh setup-windows-signing.sh <screenshot of the SimplySign QR code>
#
# Once the login is saved, the screenshot isn't needed any more. The login is never
# shown and stays in this Mac's keychain, where sign-windows.sh reads it.
set -eu

REPO=mobius-os/mobius-desktop-app
CODE=$HOME/mobius-desktop-app
TEST_FILE=$HOME/Desktop/mobius-signing-test.exe
# A new Rust or Homebrew is otherwise only found by the next Terminal window.
PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

step() {
  printf '\n== %s\n' "$1"
}

fail() {
  echo "setup-windows-signing: $1" >&2
  exit 1
}

saved_login() {
  security find-generic-password -s mobius-windows-signing -w 2>/dev/null
}

[ "$(uname)" = Darwin ] || fail "this runs on a Mac"
QR=${1:-}
EMAIL=
if [ -n "$QR" ]; then
  [ -f "$QR" ] || fail "there is no such picture: $QR"
  printf 'Email of your Certum account: '
  read -r EMAIL
  case $EMAIL in
    *[!A-Za-z0-9.@_+-]* | @* | *@) fail "that isn't an email address" ;;
    *@*) ;;
    *) fail "that isn't an email address" ;;
  esac
elif ! saved_login >/dev/null; then
  fail "add the screenshot of the QR code: sh setup-windows-signing.sh <screenshot>"
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

step "Installing the tools"
if ! command -v brew >/dev/null; then
  curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh -o "$WORK/homebrew.sh"
  /bin/bash "$WORK/homebrew.sh"
fi
brew install gh node zbar jsign makensis osslsigncode llvm lld

step "Downloading the app's code"
gh auth status --hostname github.com >/dev/null 2>&1 ||
  gh auth login --hostname github.com --git-protocol https --web
gh auth setup-git --hostname github.com
gh repo view "$REPO" --json name >/dev/null ||
  fail "your GitHub account can't open $REPO; ask the developer for read access"
if [ -d "$CODE" ]; then
  # The scripts used below come from here, so a repeat has to get their fixes.
  git -C "$CODE" switch -q main && git -C "$CODE" pull -q --ff-only ||
    fail "couldn't update $CODE; ask the developer"
else
  gh repo clone "$REPO" "$CODE"
fi

if [ -n "$QR" ]; then
  step "Saving the Certum login"
  LINK=$(zbarimg --quiet --raw "$QR") || fail "there is no readable QR code in $QR"
  SECRET=$(printf '%s\n' "$LINK" | sed -n 's/^otpauth:.*[?&]secret=\([A-Za-z2-7]*\).*/\1/p')
  [ -n "$SECRET" ] || fail "that isn't the QR code that sets up SimplySign: $QR"
  # Through security's input, because other programs can see a command's arguments.
  echo "add-generic-password -U -a certum -s mobius-windows-signing -w \"$EMAIL|$SECRET\"" |
    security -i >/dev/null
  [ "$(saved_login)" = "$EMAIL|$SECRET" ] || fail "the keychain didn't save the login"
fi

step "Signing a test file"
# 0.2.4, because the latest release may have no Windows installer. Signed elsewhere
# first, so an unsigned file never ends up on the desktop.
gh release download v0.2.4 --repo "$REPO" --pattern '*-setup.exe' --output "$WORK/test.exe"
sh "$CODE/scripts/sign-windows.sh" "$WORK/test.exe" ||
  fail "Certum didn't sign the test file. Once it has issued the certificate, run this again with the screenshot and check the email you enter"
sh "$CODE/scripts/check-windows-signing.sh" "$WORK/test.exe"
mv "$WORK/test.exe" "$TEST_FILE"

step "Installing Rust, which builds the app (this can take a while)"
if ! command -v rustup >/dev/null; then
  curl -fsSL https://sh.rustup.rs -o "$WORK/rustup.sh"
  sh "$WORK/rustup.sh" -y
fi
cargo install --locked cargo-xwin

step "Done"
echo "Send the developer the test file from your desktop: $(basename "$TEST_FILE")"
echo "Move the QR code screenshot to a password manager and delete it from this Mac."
echo "Never send the QR code or your Certum login to anyone, including the developer."
