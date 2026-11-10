// Dictation for the workspace page, through the Mac's own speech recognition
// (the small native module in native/mac-dictation). Chromium's built-in
// speech recognition only works in Google's own Chrome, so without this the
// chat's mic button listens and never writes anything. Not available on
// Windows and Linux, or if the module didn't build.
//
// One session at a time, owned by one page. The page names each session; every
// update carries that name, so the page can drop updates from one it replaced.
// A session ends when the page stops it, starts another, reloads or goes away.

function loadNative() {
  if (process.platform !== 'darwin') return null
  try {
    return require('mobius-mac-dictation')
  } catch {
    return null
  }
}

function createDictation(native) {
  let owner = null // { contents, detach }

  function release() {
    owner?.detach()
    owner = null
  }

  function stop(contents = null) {
    if (!owner || (contents && owner.contents !== contents)) return
    release()
    native.stop()
  }

  /** Listens for `contents`; updates go to it as "native:dictation" messages. */
  function start(contents, session) {
    stop()
    const send = (update) => {
      if (!contents.isDestroyed()) contents.send('native:dictation', { session, ...update })
    }
    const gone = () => stop(contents)
    const navigated = (details) => {
      if (details?.isMainFrame && !details.isSameDocument) stop(contents)
    }
    contents.once('destroyed', gone)
    contents.on('render-process-gone', gone)
    contents.on('did-start-navigation', navigated)
    const mine = {
      contents,
      detach() {
        contents.off('destroyed', gone)
        contents.off('render-process-gone', gone)
        contents.off('did-start-navigation', navigated)
      },
    }
    owner = mine
    native.start((kind, value) => {
      if (owner !== mine) return
      if (kind === 'text') return send({ type: 'text', text: value })
      if (kind === 'end') {
        release()
        send({ type: 'end', error: value || null })
      }
    })
  }

  function available() {
    try {
      return !!native && native.available() === true
    } catch {
      return false
    }
  }

  return { available, start, stop }
}

module.exports = { createDictation, dictation: createDictation(loadNative()) }
