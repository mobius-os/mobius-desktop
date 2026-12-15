// The native bridge the Möbius shell looks for, as in the phone app. It exists
// only in the workspace's own top-level page, on the workspace's own address:
// never in mini-app frames (this script runs in the top frame only) and never
// on another site. The app checks the caller again for every call, and the
// workspace's address is the only one allowed to make them (app.rs).
;(() => {
  const ORIGIN = __ORIGIN__
  // Set by the app when this Mac can dictate (native.rs).
  const CAN_DICTATE = __CAN_DICTATE__
  // A one-use sign-in pass when this computer hosts the workspace and it has
  // its owner, else null. The shell reads it once, on this top-level page, and
  // exchanges it for a session (frontend lib/desktopSignIn.js).
  const SIGN_IN_PASS = __SIGN_IN_PASS__
  if (window.top !== window || location.origin !== ORIGIN) return

  if (typeof SIGN_IN_PASS === 'string' && SIGN_IN_PASS) {
    Object.defineProperty(window, '__mobiusDesktopSignIn', {
      value: SIGN_IN_PASS,
      configurable: true,
    })
  }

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

  // The workspace's sign-in and first-time setup screens have no way back to
  // the workspace list, and its own pages can't add one for older workspaces:
  // the app puts an "All workspaces" button below the screen's sign-in, while
  // either screen is up. Its look is kept in a shadow root, so the page's
  // styles don't touch it.
  // Where it goes: after the sign-in form or button, or at the end of setup's card.
  const anchor = () =>
    document.querySelector('[data-auth-surface="login"] .login__card > :is(.login__form, .login__btn)')
    || document.querySelector('.setup > .setup__card > :last-child')
  let back = null
  const backButton = () => {
    const host = document.createElement('div')
    host.style.cssText = 'display:flex;margin-top:12px'
    const root = host.attachShadow({ mode: 'closed' })
    const style = document.createElement('style')
    style.textContent = `
      /* The sign-in button's shape (.login__btn): full width, 6px corners,
         the page's own font at 600; its 1px border is taken out of the padding.
         Its colors are the workspace theme's own (its variables reach into
         the shadow root), so it matches the card in either theme, whatever
         the computer's light or dark setting. Each falls back to an older
         theme's variable, and the text to the card's own color. */
      button {
        box-sizing: border-box;
        width: 100%;
        font: inherit;
        font-weight: 600;
        color: inherit;
        color: var(--text);
        background: var(--btn-fill, var(--bg, transparent));
        border: 1px solid var(--btn-edge, var(--border, currentColor));
        border-radius: 6px;
        padding: 9px;
        cursor: pointer;
        transition: background 0.15s;
      }
      button:hover { background: var(--btn-fill-hover, var(--hover-wash, var(--surface, transparent))); }
      button:focus-visible { outline: 2px solid var(--focus-edge, var(--accent, currentColor)); outline-offset: 2px; }`
    const button = document.createElement('button')
    button.type = 'button'
    button.textContent = '← All workspaces'
    button.addEventListener('click', () => invoke('native_show_workspace_list'))
    root.append(style, button)
    return host
  }
  const updateBack = () => {
    const after = anchor()
    // In place: right after the anchor, or the anchor itself (setup's last
    // child, once it is there). Not made yet is never in place, even when
    // the anchor has nothing after it.
    const placed = back !== null && (after === back || after?.nextElementSibling === back)
    if (after && !placed) {
      back = back || backButton()
      after.after(back)
    } else if (!after && back?.isConnected) {
      back.remove()
    }
  }
  let queued = false
  const watch = () => {
    updateBack()
    new MutationObserver(() => {
      if (queued) return
      queued = true
      requestAnimationFrame(() => {
        queued = false
        updateBack()
      })
    }).observe(document.documentElement, { childList: true, subtree: true })
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', watch, { once: true })
  else watch()
})()
