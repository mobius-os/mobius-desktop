// The Mac's own sign-in sheet (ASWebAuthenticationSession), through the small
// native module in native/mac-web-auth. It runs Safari's engine outside the
// app, so Google accepts it (it refuses the app's own windows), it fills in
// saved passwords and passkeys, and it hands the app's return link straight
// back, without a browser tab. Not available elsewhere, or if the module
// didn't build: then the app uses its own sign-in window.

let native = null
if (process.platform === 'darwin') {
  try {
    native = require('mobius-mac-web-auth')
  } catch {
    native = null
  }
}

class SignInSheetError extends Error {
  constructor(kind) {
    super(`Sign-in sheet: ${kind}`)
    this.kind = kind // "cancelled" | "start" | "failed"
  }
}

function available() {
  return native !== null
}

/**
 * Opens the sheet on `window` and resolves with the return link (a URL with
 * `scheme`). `ephemeral` ignores Safari's saved sign-ins (another account).
 */
function signIn({ url, scheme, ephemeral = false, window = null }) {
  return new Promise((resolve, reject) => {
    if (!native) return reject(new SignInSheetError('start'))
    const handle = window && !window.isDestroyed() ? window.getNativeWindowHandle() : null
    native.start(url, scheme, ephemeral === true, handle, (error, link) => {
      if (error) reject(new SignInSheetError(error))
      else resolve(link)
    })
  })
}

function cancel() {
  native?.cancel()
}

module.exports = { available, signIn, cancel, SignInSheetError }
