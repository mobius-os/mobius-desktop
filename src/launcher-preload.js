// The start screen and workspace list talk to the app only through these calls.
const { contextBridge, ipcRenderer } = require('electron')

contextBridge.exposeInMainWorld('desktop', Object.freeze({
  state: () => ipcRenderer.invoke('launcher:state'),
  signIn: (forceLogin = false) => ipcRenderer.invoke('launcher:signIn', forceLogin === true),
  cancelSignIn: () => ipcRenderer.invoke('launcher:cancelSignIn'),
  open: (url) => ipcRenderer.invoke('launcher:open', String(url)),
  refresh: () => ipcRenderer.invoke('launcher:refresh'),
  signOut: () => ipcRenderer.invoke('launcher:signOut'),
  openWebsite: () => ipcRenderer.invoke('launcher:openWebsite'),
  onState: (listener) => {
    ipcRenderer.on('state', (_event, value) => listener(value))
  },
}))
