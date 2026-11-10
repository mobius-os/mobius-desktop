// The native bridge the Möbius shell looks for, as in the phone app. It exists
// only in the workspace's own top-level page, on the workspace's own address:
// never in mini-app frames (preloads don't run there) and never on another site.
// The app checks the sender again for every call.
const { contextBridge, ipcRenderer } = require('electron')

const prefix = '--mobius-workspace-origin='
const origin = (process.argv.find((arg) => arg.startsWith(prefix)) || '').slice(prefix.length)
// Set by the app when this Mac can dictate (see dictation.js).
const canDictate = process.argv.includes('--mobius-dictation')

if (origin && globalThis.location?.origin === origin && window.top === window) {
  const bridge = {
    signOut: () => ipcRenderer.invoke('native:signOut'),
  }

  if (canDictate) {
    // startDictation(listener) listens until stopDictation(), another start, or
    // the end of the page. The listener gets { type: "text", text } with
    // everything heard since the start, as it currently reads, and
    // { type: "end", error } if the session ends by itself; error is null,
    // "declined", "blocked", "unavailable" or "failed".
    let session = 0
    let listener = null
    ipcRenderer.on('native:dictation', (_event, update) => {
      if (!listener || update?.session !== session) return
      const current = listener
      if (update.type === 'end') listener = null
      current(update.type === 'text'
        ? { type: 'text', text: String(update.text ?? '') }
        : { type: 'end', error: update.error ?? null })
    })
    bridge.startDictation = (onUpdate) => {
      if (typeof onUpdate !== 'function') return Promise.reject(new TypeError('startDictation(listener)'))
      session += 1
      listener = onUpdate
      return ipcRenderer.invoke('native:startDictation', session)
    }
    bridge.stopDictation = () => {
      session += 1
      listener = null
      return ipcRenderer.invoke('native:stopDictation')
    }
  }

  contextBridge.exposeInMainWorld('MobiusNative', Object.freeze(bridge))
}
