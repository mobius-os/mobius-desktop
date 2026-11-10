# Möbius desktop

**Mac: the start screen.** What you see before signing in, with the button that signs you in with your mobius.you account.

![The Möbius desktop start screen on a Mac](assets/screenshot-mac.png)

**Mac: a workspace open in the app.** After signing in you pick a workspace, and it opens in the app window. This one shows the Contribute app.

![A workspace open in Möbius desktop on a Mac](assets/screenshot-mac-workspace.png)

**Windows: the same workspace.** It has the Windows title bar and the app's menu (File, Edit, View, Workspace, Window).

![A workspace open in Möbius desktop on Windows](assets/screenshot-windows-workspace.png)

Möbius for Mac, Windows and Linux. Like the phone app: sign in once with
mobius.you (in a small sign-in window; Google's sign-in continues in your
browser, because Google doesn't allow signing in inside apps), see every
workspace of your account, and open any of them in the app. The Workspace menu switches between them
(Cmd/Ctrl+1–9), File → All workspaces (Cmd/Ctrl+Shift+O) goes back to the list.

## Prototype limits (0.1.0)

- Signs in as the `mobius-desktop` client with its own return link
  (`you.mobius.desktop://auth/callback`) and reports itself as a `macos`,
  `windows` or `linux` device. This needs mobius.you with that client
  (mobius-os/mobius.you#257) live; against an older mobius.you every sign-in
  is refused as an invalid request.
- Unsigned test builds: the Mac build has an ad-hoc signature only, the
  Windows build is a zip without an installer.
- No desktop notifications yet: the shell's web push doesn't work in Electron.

## Develop

    npm install && node node_modules/electron/install.js
    npm start
    npm test
    WORKSPACE_URL=https://<workspace>/ xvfb-run electron --no-sandbox test/e2e.js   # stand-in mobius.you

On a Mac, sign-in uses the system sign-in sheet (ASWebAuthenticationSession), so
Google works without leaving the app. It comes from the small native module in
`native/mac-web-auth`, which `npm install` compiles as a universal (arm64 + x64)
binary; that needs the Xcode command line tools (`xcode-select --install`). Builds
don't recompile it (`npmRebuild: false`). Without the module, and on Windows and
Linux, the app uses its own sign-in window and Google continues in the browser.

The chat's mic button uses the Mac's own speech recognition, from the second native
module in `native/mac-dictation` (built the same way). Chromium's built-in speech
recognition only works in Google's own Chrome, so without the module, and on Windows
and Linux, dictation isn't available. macOS asks for the microphone and for speech
recognition the first time; both texts are in `mac.extendInfo`. Running from source
(`npm start`) uses Electron's own bundle, which lacks those texts, so dictation is off
there; try it in a built app.

## Build

    npx electron-builder --linux             # AppImage + deb
    npx electron-builder --mac               # zip (sign on a Mac, or ad-hoc with rcodesign)
                                             # mac.extendInfo.CFBundleName is "Mo\u0308bius" (decomposed ö) on purpose:
                                             # it must match the bundle's folder names or Electron can't find its helpers and crashes at launch
    npx electron-builder --win zip -c.win.signExecutable=false          # unsigned; the icon and file details are still set
                                             # never signAndEditExecutable=false: it also skips the icon (Electron's shows)
