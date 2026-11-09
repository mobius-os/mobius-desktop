// The native bridge the Möbius shell looks for, as in the phone app. It exists
// only in the workspace's own top-level page, on the workspace's own address:
// never in mini-app frames (preloads don't run there) and never on another site.
// The app checks the sender again for every call.
const { contextBridge, ipcRenderer } = require('electron')

const prefix = '--mobius-workspace-origin='
const origin = (process.argv.find((arg) => arg.startsWith(prefix)) || '').slice(prefix.length)

if (origin && globalThis.location?.origin === origin && window.top === window) {
  contextBridge.exposeInMainWorld('MobiusNative', Object.freeze({
    signOut: () => ipcRenderer.invoke('native:signOut'),
  }))
}
