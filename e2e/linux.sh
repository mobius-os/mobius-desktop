#!/bin/sh
# Runs e2e/run.mjs on Linux: a virtual display, a session bus with an
# unlocked keyring (the app keeps its token there), and a workspace address
# on https. The workspace's certificate must be trusted by the system and its
# hosts must point at 127.0.0.1 ("127.0.0.1 workspace.test frame.test" in
# /etc/hosts); the certificate covers both names.
#   APP=… CERT=… KEY=… OUT=… sh e2e/linux.sh
set -e
# A throwaway home, so the keyring and app data start empty.
export HOME="$(mktemp -d)"
here=$(cd "$(dirname "$0")" && pwd)
exec xvfb-run -a -s "-screen 0 1440x900x24" dbus-run-session -- sh -c '
  printf "e2e" | gnome-keyring-daemon --unlock --components=secrets > /dev/null
  node "$0/run.mjs"
' "$here"
