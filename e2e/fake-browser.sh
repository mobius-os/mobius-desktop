#!/bin/sh
# Stands in for the computer's browser during e2e/run.mjs: notes the address
# it was asked to open and, for Google's sign-in, answers with the app's own
# link (which starts a second copy of the app, as the system does).
url="$1"
curl -s -X POST --data-binary "$url" "$E2E_ACCOUNT/browser-opened" > /dev/null
case "$url" in
  *provider=google*)
    state=$(printf '%s' "$url" | sed -n 's/.*[?&]state=\([^&]*\).*/\1/p')
    sleep 1
    "$E2E_APP" "you.mobius.desktop://auth/callback?code=code_2&state=$state" > /dev/null 2>&1 &
    ;;
esac
