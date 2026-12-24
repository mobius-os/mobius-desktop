// The start screen and workspace list talk to the app only through these calls
// (the launcher_* commands in src-tauri/src/lib.rs).
;(() => {
  const internals = window.__TAURI_INTERNALS__
  const invoke = (command, args) => internals.invoke(command, args)
  const sizeArgument = (size) => ({
    cpus: Number(size.cpus),
    memoryGib: Number(size.memoryGib),
    diskGib: Number(size.diskGib),
  })
  window.desktop = Object.freeze({
    state: () => invoke('launcher_state'),
    signIn: (forceLogin = false) => invoke('launcher_sign_in', { forceLogin: forceLogin === true }),
    cancelSignIn: () => invoke('launcher_cancel_sign_in'),
    open: (url) => invoke('launcher_open', { url: String(url) }),
    refresh: () => invoke('launcher_refresh'),
    signOut: () => invoke('launcher_sign_out'),
    openWebsite: () => invoke('launcher_open_website'),
    createLocal: (name, size, drive) => invoke('launcher_create_local', {
      name: String(name),
      cpus: Number(size.cpus),
      memoryGib: Number(size.memoryGib),
      diskGib: Number(size.diskGib),
      drive: drive == null ? null : String(drive),
    }),
    resizeLocal: (id, size, from, restart) => invoke('launcher_resize_local', {
      id: String(id),
      size: sizeArgument(size),
      from: sizeArgument(from),
      restart: restart === true,
    }),
    local: (id, action) => invoke('launcher_local', { id: String(id), action: String(action) }),
    wsl: (action, drive) => invoke('launcher_wsl', { action: String(action), drive: drive == null ? null : String(drive) }),
    linuxSetup: (action) => invoke('launcher_linux_setup', { action: String(action) }),
    onState: (listener) => invoke('plugin:event|listen', {
      event: 'state',
      target: { kind: 'Any' },
      handler: internals.transformCallback((event) => listener(event.payload)),
    }),
  })
})()
