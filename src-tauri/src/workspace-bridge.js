// The native bridge the Möbius shell looks for, as in the phone app. It exists
// only in the workspace's own top-level page, on the workspace's own address:
// never in mini-app frames (this script runs in the top frame only) and never
// on another site. The app checks the caller again for every call, and the
// workspace's address is the only one allowed to make them (app.rs).
;(() => {
  const ORIGIN = __ORIGIN__
  // Set by the app when this Mac can dictate (native.rs).
  const CAN_DICTATE = __CAN_DICTATE__
  if (window.top !== window || location.origin !== ORIGIN) return

  const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args)
  const bridge = {
    signOut: () => invoke('native_sign_out'),
  }

  if (CAN_DICTATE) {
    // startDictation(listener) listens until stopDictation(), another start, or
    // the end of the page. The listener gets { type: "text", text } with
    // everything heard since the start, as it currently reads, and
    // { type: "end", error } if the session ends by itself; error is null,
    // "declined", "blocked", "unavailable" or "failed".
    let session = 0
    let listener = null
    Object.defineProperty(window, '__mobiusNativeDictation', {
      value: (update) => {
        if (!listener || update?.session !== session) return
        const current = listener
        if (update.type === 'end') listener = null
        current(update.type === 'text'
          ? { type: 'text', text: String(update.text ?? '') }
          : { type: 'end', error: update.error ?? null })
      },
    })
    bridge.startDictation = (onUpdate) => {
      if (typeof onUpdate !== 'function') return Promise.reject(new TypeError('startDictation(listener)'))
      session += 1
      listener = onUpdate
      return invoke('native_start_dictation', { session })
    }
    bridge.stopDictation = () => {
      session += 1
      listener = null
      return invoke('native_stop_dictation')
    }
  }

  Object.defineProperty(window, 'MobiusNative', { value: Object.freeze(bridge), enumerable: true })
})()
