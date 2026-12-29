#!/bin/sh
# Builds the Windows installer on a Mac, signed and checked, from the commit
# that is checked out. README, Sign the Windows installer, has the one-time setup.
#
#   sh scripts/build-windows-signed.sh
set -eu

cd "$(dirname "$0")/.."
TARGET=x86_64-pc-windows-msvc
OUT=src-tauri/target/$TARGET/release/bundle/nsis
# As in setup-windows-signing.sh: Terminal may not find Homebrew and Rust itself.
PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"

fail() {
  echo "build-windows-signed: $1" >&2
  exit 1
}

# Homebrew keeps LLVM off the PATH, because macOS has its own.
command -v llvm-rc >/dev/null || PATH="$(brew --prefix llvm)/bin:$PATH"
for TOOL in jsign makensis osslsigncode llvm-rc lld-link cargo-xwin rustup npm; do
  command -v "$TOOL" >/dev/null || fail "$TOOL is missing; see Sign the Windows installer in README.md"
done
# Asks for untracked files by name, because Git's settings can hide them.
CHANGES=$(git status --porcelain --untracked-files=normal) || fail "Git can't say whether this is a clean commit"
[ -z "$CHANGES" ] || fail "there are uncommitted changes; sign only what's in Git"

# A bad login or certificate should show now, not after the whole build.
TRIAL=$(mktemp -d)
trap 'rm -rf "$TRIAL"' EXIT
echo "# Möbius signing trial" > "$TRIAL/trial.ps1"
sh scripts/sign-windows.sh "$TRIAL/trial.ps1" || fail "signing doesn't work yet, so nothing was built"

echo "build-windows-signed: building $(git log -1 --format='%h %s')"
npm ci
rustup target add "$TARGET"
# Leaves only the installer built now, whatever version was built before.
rm -rf "$OUT"
npx tauri build --runner cargo-xwin --target "$TARGET" --bundles nsis \
  --config src-tauri/tauri.windows-signed.conf.json
sh scripts/check-windows-signing.sh "$PWD/$OUT/"*-setup.exe
echo "build-windows-signed: done. Test that installer on Windows before publishing it."
