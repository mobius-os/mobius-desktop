// Möbius for the desktop: one window, one mobius.you account, every workspace.
//
// Like the phone app, it shows a start screen until you sign in (in a small
// mobius.you window; Google's sign-in continues in your browser), then the list of your workspaces, and opens one in the same
// window. The Workspace menu switches between them. The last workspace opens
// again at the next launch.

const path = require('node:path')
const {
  app, BrowserWindow, Menu, WebContentsView, dialog, ipcMain, safeStorage, session, shell,
} = require('electron')
const {
  AccountError, AccountService, AUTH_CALLBACK_SCHEME, MOBIUS_BASE_URL,
  authorizeUrl, newPkce, parseCallback, workspaceOrigin,
} = require('./account')
const { navigationTarget, popupTarget, signInTarget } = require('./links')
const { Store } = require('./store')
const signInSheet = require('./sign-in-sheet')
const { dictation } = require('./dictation')

const WORKSPACE_PARTITION = 'persist:workspaces'
const CRASH_WINDOW_MS = 30_000
// The sign-in window's own web data, kept in memory only.
const SIGN_IN_PARTITION = 'mobius-sign-in'
// Asked for by the shell; everything else is refused.
const WORKSPACE_PERMISSIONS = new Set([
  'clipboard-read', 'clipboard-sanitized-write', 'fileSystem', 'fullscreen',
  'media', 'notifications', 'pointerLock',
])
// The workspace shell's offline worker; see configureWorkspaceSession.
const OFFLINE_WORKER_URLS = ['https://*/sw.js', 'https://*/sw.js?*']

let store
let account
let mainWindow = null
let workspaceView = null
let currentWorkspace = null // { url, origin, name }
let pendingSignIn = null // { verifier, state }
let signInWindow = null
let pendingLinks = []
const state = {
  screen: 'start', // "start" | "workspaces"
  busy: false,
  signInWhere: null, // while signing in: "window" | "browser"
  error: null,
  errorMessage: null,
  account: null,
  workspaces: [],
}

// ---- one running copy, which receives the sign-in link ----

if (!app.requestSingleInstanceLock()) {
  app.quit()
} else {
  if (process.defaultApp && process.argv.length >= 2) {
    app.setAsDefaultProtocolClient(AUTH_CALLBACK_SCHEME, process.execPath, [path.resolve(process.argv[1])])
  } else {
    app.setAsDefaultProtocolClient(AUTH_CALLBACK_SCHEME)
  }
  pendingLinks.push(...linksIn(process.argv))
  app.on('open-url', (event, url) => {
    event.preventDefault()
    receiveLink(url)
  })
  app.on('second-instance', (_event, argv) => {
    linksIn(argv).forEach(receiveLink)
    showWindow()
  })
  app.whenReady().then(start)
  app.on('window-all-closed', () => {
    if (process.platform !== 'darwin') app.quit()
  })
  app.on('activate', () => showWindow())
}

function linksIn(argv) {
  return argv.filter((arg) => typeof arg === 'string' && arg.startsWith(`${AUTH_CALLBACK_SCHEME}:`))
}

// ---- startup ----

async function start() {
  store = new Store(app.getPath('userData'), safeStorage)
  // Development builds can talk to a stand-in mobius.you (see test/e2e.js).
  const baseUrl = !app.isPackaged && process.env.MOBIUS_DESKTOP_BASE_URL
  account = baseUrl ? new AccountService({ baseUrl }) : new AccountService()
  configureWorkspaceSession()
  registerIpc()
  createWindow()
  buildMenu()

  const token = await store.loadToken()
  if (token) {
    state.account = store.get('account') || null
    state.workspaces = store.get('workspaces') || []
    state.screen = 'workspaces'
    const last = store.get('lastWorkspace')
    if (last) openWorkspace(last)
    refreshWorkspaces()
  }
  publish()
  const links = pendingLinks
  pendingLinks = []
  links.forEach(receiveLink)
}

function deviceName() {
  const kind = { darwin: 'Mac', win32: 'Windows PC', linux: 'Linux computer' }[process.platform] || 'Computer'
  return `${kind} (Möbius desktop)`
}

// ---- window ----

function createWindow() {
  const bounds = store.get('windowBounds') || {}
  mainWindow = new BrowserWindow({
    width: bounds.width || 1280,
    height: bounds.height || 820,
    x: bounds.x,
    y: bounds.y,
    minWidth: 380,
    minHeight: 500,
    title: 'Möbius',
    backgroundColor: '#000000',
    show: false,
    webPreferences: {
      preload: path.join(__dirname, 'launcher-preload.js'),
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
    },
  })
  if (bounds.maximized) mainWindow.maximize()
  mainWindow.once('ready-to-show', () => mainWindow.show())
  mainWindow.loadFile(path.join(__dirname, 'launcher', 'index.html'))
  lockDown(mainWindow.webContents, () => 'block')
  mainWindow.on('resize', layoutWorkspace)
  mainWindow.on('close', () => {
    store.set('windowBounds', { ...mainWindow.getNormalBounds(), maximized: mainWindow.isMaximized() })
  })
  mainWindow.on('closed', () => {
    mainWindow = null
    workspaceView = null
    currentWorkspace = null
  })
}

function showWindow() {
  if (!app.isReady()) return
  if (!mainWindow) {
    createWindow()
    publish()
    const last = state.screen === 'workspaces' && store.get('lastWorkspace')
    if (last) openWorkspace(last)
  }
  if (mainWindow.isMinimized()) mainWindow.restore()
  mainWindow.show()
  mainWindow.focus()
}

function layoutWorkspace() {
  if (!mainWindow || !workspaceView) return
  const [width, height] = mainWindow.getContentSize()
  workspaceView.setBounds({ x: 0, y: 0, width, height })
}

/** Keeps a page from wandering off: decide(url) says where a navigation may go. */
function lockDown(contents, decide) {
  contents.on('will-navigate', (event, url) => {
    const target = decide(url)
    if (target === 'stay') return
    event.preventDefault()
    if (target === 'external') shell.openExternal(url)
  })
  contents.setWindowOpenHandler(() => ({ action: 'deny' }))
}

// ---- workspaces ----

function configureWorkspaceSession() {
  const workspaces = session.fromPartition(WORKSPACE_PARTITION)
  const allowed = (origin) => !!currentWorkspace && origin === currentWorkspace.origin
  workspaces.setPermissionRequestHandler((_contents, permission, callback, details) => {
    const origin = safeOrigin(details.requestingUrl)
    callback(WORKSPACE_PERMISSIONS.has(permission) && allowed(origin))
  })
  workspaces.setPermissionCheckHandler((_contents, permission, requestingOrigin) =>
    WORKSPACE_PERMISSIONS.has(permission) && allowed(safeOrigin(requestingOrigin)))
  // A signed-in workspace page dies on every load while the shell's offline
  // worker (/sw.js) answers its navigation: Chromium's page process sends a
  // malformed CacheStorage message and is killed for it (Electron 44 to 46
  // alike). So workspaces run without that worker. Push notifications have
  // their own worker (sw-push.js) and are not affected.
  workspaces.webRequest.onBeforeRequest({ urls: OFFLINE_WORKER_URLS }, (_details, callback) =>
    callback({ cancel: true }))
}

/** Removes the offline worker a workspace installed before it was blocked, once per workspace. */
async function removeOfflineWorker(contents, origin) {
  const done = store.get('offlineWorkerRemoved') || []
  if (done.includes(origin)) return
  // This unregisters the push worker too; the shell registers it again as it loads.
  // Only a removal that worked is remembered, so a failed one is tried again next time.
  try {
    await contents.session.clearStorageData({ origin, storages: ['serviceworkers'] })
    store.set('offlineWorkerRemoved', [...done, origin])
  } catch {}
}

function safeOrigin(url) {
  try {
    return new URL(url).origin
  } catch {
    return null
  }
}

async function openWorkspace(url) {
  const origin = workspaceOrigin(url)
  if (!origin || !mainWindow) return
  const token = store.token
  if (!token) return signedOut()
  closeWorkspace()
  const known = state.workspaces.find((item) => workspaceOrigin(item.url) === origin)
  currentWorkspace = { url, origin, name: known?.name || new URL(url).host }
  store.set('lastWorkspace', url)
  mainWindow.setTitle(`${currentWorkspace.name} — Möbius`)

  workspaceView = new WebContentsView({
    webPreferences: {
      partition: WORKSPACE_PARTITION,
      preload: path.join(__dirname, 'workspace-preload.js'),
      additionalArguments: [
        `--mobius-workspace-origin=${origin}`,
        ...(dictation.available() ? ['--mobius-dictation'] : []),
      ],
      contextIsolation: true,
      sandbox: true,
      nodeIntegration: false,
      spellcheck: true,
    },
  })
  workspaceView.setBackgroundColor('#000000')
  mainWindow.contentView.addChildView(workspaceView)
  layoutWorkspace()
  const contents = workspaceView.webContents
  lockDown(contents, (target) => navigationTarget(target, origin))
  contents.setWindowOpenHandler(({ url: target }) => {
    const where = popupTarget(target, origin)
    if (where === 'external') shell.openExternal(target)
    if (where !== 'child') return { action: 'deny' }
    return {
      action: 'allow',
      overrideBrowserWindowOptions: {
        width: 520,
        height: 720,
        autoHideMenuBar: true,
        webPreferences: { partition: WORKSPACE_PARTITION, contextIsolation: true, sandbox: true },
      },
    }
  })
  contents.on('did-create-window', (child) => {
    // A blank window may go anywhere the sign-in needs, but only http(s).
    child.webContents.on('will-navigate', (event, target) => {
      if (!/^https?:/i.test(target)) event.preventDefault()
    })
    child.webContents.setWindowOpenHandler(({ url: target }) => {
      if (/^https?:/i.test(target)) shell.openExternal(target)
      return { action: 'deny' }
    })
  })
  // A page that dies on every load must not reload forever. A broken stored
  // service worker is the usual culprit (Chromium kills the page over its
  // cache calls), so the second crash clears it; the third gives up.
  const crashes = []
  contents.on('render-process-gone', async (_event, details) => {
    if (details.reason === 'clean-exit' || workspaceView?.webContents !== contents) return
    const now = Date.now()
    crashes.push(now)
    while (crashes[0] < now - CRASH_WINDOW_MS) crashes.shift()
    if (crashes.length === 2) {
      await contents.session.clearStorageData({ origin, storages: ['serviceworkers', 'cachestorage'] }).catch(() => {})
    }
    if (workspaceView?.webContents !== contents) return
    if (crashes.length <= 2) return contents.reload()
    workspaceKeptCrashing()
  })
  buildMenu()

  await removeOfflineWorker(contents, origin)
  if (workspaceView?.webContents !== contents) return
  let first
  try {
    first = await account.webSession(token, url)
  } catch (error) {
    if (workspaceView?.webContents !== contents) return
    if (error instanceof AccountError && error.kind === 'unauthorized') return signedOut('expired')
    // Without a hand-off the workspace still opens; it asks to sign in itself.
    first = { url, headers: {} }
  }
  if (workspaceView?.webContents !== contents) return
  const extraHeaders = Object.entries(first.headers).map(([name, value]) => `${name}: ${value}\n`).join('')
  // A redirect inside the shell can abort the first load; that is not an error.
  contents.loadURL(first.url, { extraHeaders }).catch(() => {})
}

function closeWorkspace() {
  if (workspaceView && mainWindow) {
    mainWindow.contentView.removeChildView(workspaceView)
    workspaceView.webContents.close()
  }
  workspaceView = null
  currentWorkspace = null
  if (mainWindow) mainWindow.setTitle('Möbius')
}

function workspaceKeptCrashing() {
  const name = currentWorkspace?.name || 'The workspace'
  closeWorkspace()
  store.set('lastWorkspace', null)
  Object.assign(state, { screen: 'workspaces', error: null, errorMessage: `${name} kept crashing, so it was closed. Open it again to retry.` })
  publish()
  buildMenu()
}

function showWorkspaceList() {
  closeWorkspace()
  store.set('lastWorkspace', null)
  buildMenu()
  refreshWorkspaces()
}

async function refreshWorkspaces() {
  const token = store.token
  if (!token) return signedOut()
  state.busy = state.workspaces.length === 0
  state.error = null
  state.errorMessage = null
  publish()
  try {
    state.workspaces = await account.workspaces(token)
    store.set('workspaces', state.workspaces)
  } catch (error) {
    if (error.kind === 'unauthorized') return signedOut('expired')
    state.error = error.kind === 'network' ? 'network' : 'workspaces'
  } finally {
    state.busy = false
  }
  publish()
  buildMenu()
}

// ---- sign-in ----

function beginSignIn(forceLogin) {
  closeSignIn()
  const signIn = newPkce()
  pendingSignIn = signIn
  Object.assign(state, { busy: true, signInWhere: 'window', error: null, errorMessage: null })
  publish()
  const url = authorizeUrl(signIn, { forceLogin, baseUrl: account.baseUrl })
  if (useSignInSheet()) signInWithSheet(signIn, url, forceLogin)
  else openSignInWindow(signIn, url)
}

// On a Mac, the system sign-in sheet: Google works in it too. The tests can
// ask for the app's own window instead.
function useSignInSheet() {
  return signInSheet.available() && !(!app.isPackaged && process.env.MOBIUS_DESKTOP_SIGN_IN_WINDOW)
}

async function signInWithSheet(signIn, url, forceLogin) {
  let link
  try {
    // "Use a different account" ignores the sign-ins Safari remembers.
    link = await signInSheet.signIn({ url, scheme: AUTH_CALLBACK_SCHEME, ephemeral: forceLogin, window: mainWindow })
  } catch (error) {
    if (pendingSignIn !== signIn) return
    // The sheet couldn't open at all: the app's own window still works.
    if (error.kind === 'start') return openSignInWindow(signIn, url)
    pendingSignIn = null
    return signInEnded(error.kind === 'cancelled' ? null : 'signin')
  }
  if (pendingSignIn === signIn) receiveLink(link)
}

/**
 * The mobius.you sign-in page in a small window of the app. Email and Apple
 * finish here and the window catches the answer itself. Google refuses to sign
 * in inside apps, so choosing it continues this same sign-in in the browser.
 */
function openSignInWindow(signIn, url) {
  const accountOrigin = new URL(account.baseUrl).origin
  const win = new BrowserWindow({
    parent: mainWindow || undefined,
    width: 480,
    height: 720,
    minWidth: 360,
    minHeight: 480,
    title: 'Sign in to Möbius',
    autoHideMenuBar: true,
    backgroundColor: '#000000',
    show: false,
    webPreferences: { partition: SIGN_IN_PARTITION, contextIsolation: true, sandbox: true, nodeIntegration: false },
  })
  signInWindow = win
  const contents = win.webContents
  const current = () => signInWindow === win && pendingSignIn === signIn
  const route = (event, target) => {
    const where = signInTarget(target, accountOrigin, AUTH_CALLBACK_SCHEME)
    if (where === 'stay') return
    event.preventDefault()
    if (!current()) return
    if (where === 'callback') {
      closeSignIn()
      receiveLink(target)
    } else if (where === 'browser') {
      continueInBrowser(signIn)
    } else if (where === 'external') {
      shell.openExternal(target)
    }
  }
  contents.on('will-navigate', route)
  contents.on('will-redirect', route)
  contents.setWindowOpenHandler(({ url: target }) => {
    if (/^https?:/i.test(target)) shell.openExternal(target)
    return { action: 'deny' }
  })
  contents.on('did-fail-load', (_event, code, _description, _url, isMainFrame) => {
    // -3 is a navigation this window cancelled itself (its answer, or Google).
    if (!isMainFrame || code === -3 || !current()) return
    closeSignIn()
    signInEnded('network')
  })
  win.on('page-title-updated', (event) => event.preventDefault())
  win.once('ready-to-show', () => win.show())
  win.on('closed', () => {
    if (signInWindow !== win) return
    signInWindow = null
    // Closed by hand before finishing: the sign-in is cancelled.
    if (pendingSignIn === signIn && state.signInWhere === 'window') {
      pendingSignIn = null
      signInEnded(null)
    }
  })
  contents.loadURL(url).catch(() => {})
}

/** Google: the same sign-in (same check values) goes on in the browser,
 *  straight to Google, since that's what the person just chose. */
function continueInBrowser(signIn) {
  state.signInWhere = 'browser'
  closeSignIn()
  publish()
  shell.openExternal(authorizeUrl(signIn, { provider: 'google', baseUrl: account.baseUrl })).catch(() => {
    if (pendingSignIn !== signIn) return
    pendingSignIn = null
    signInEnded('browser')
  })
}

/** Ends whichever sign-in UI is open: the app's window or the Mac's sheet. */
function closeSignIn() {
  signInSheet.cancel()
  const win = signInWindow
  signInWindow = null
  if (win && !win.isDestroyed()) win.close()
}

function signInEnded(error) {
  Object.assign(state, { busy: false, signInWhere: null, error, errorMessage: null })
  publish()
}

async function receiveLink(link) {
  if (!app.isReady() || !store) {
    pendingLinks.push(link)
    return
  }
  const signIn = pendingSignIn
  if (!signIn) return showWindow()
  closeSignIn()
  showWindow()
  let code
  try {
    ({ code } = parseCallback(link, signIn.state))
  } catch (error) {
    if (error.kind === 'invalid') return // not the answer to this sign-in
    pendingSignIn = null
    return signInEnded(error.kind === 'denied' ? 'denied' : 'signin')
  }
  pendingSignIn = null
  state.signInWhere = null
  try {
    const session = await account.exchange(code, signIn.verifier, deviceName())
    await store.saveToken(session.token)
    store.set('account', session.account)
    state.account = session.account
    state.screen = 'workspaces'
    state.workspaces = []
    state.busy = false
    publish()
    await refreshWorkspaces()
  } catch (error) {
    state.busy = false
    state.error = error.kind === 'network' ? 'network' : 'signin'
    state.errorMessage = error.kind === 'server' ? error.message : null
    publish()
  }
}

/** Signs this app out: the token is revoked, and the workspaces' web data cleared. */
async function signOut() {
  const token = store.token
  if (token) account.revoke(token).catch(() => {})
  signedOut()
  await Promise.all([WORKSPACE_PARTITION, SIGN_IN_PARTITION].map((name) =>
    session.fromPartition(name).clearStorageData().catch(() => {})))
}

function signedOut(reason = null) {
  closeWorkspace()
  store.clearAccount()
  pendingSignIn = null
  closeSignIn()
  Object.assign(state, { screen: 'start', busy: false, signInWhere: null, error: reason, errorMessage: null, account: null, workspaces: [] })
  publish()
  buildMenu()
}

// ---- talking to the pages ----

function publish() {
  if (mainWindow && !mainWindow.isDestroyed()) mainWindow.webContents.send('state', state)
}

function fromLauncher(event) {
  return mainWindow && event.sender === mainWindow.webContents && event.senderFrame === mainWindow.webContents.mainFrame
}

/** Only the workspace's own top-level page, on the workspace's own address. */
function fromWorkspace(event) {
  const contents = workspaceView?.webContents
  return !!contents && event.sender === contents && event.senderFrame === contents.mainFrame &&
    safeOrigin(event.senderFrame.url) === currentWorkspace?.origin
}

function registerIpc() {
  ipcMain.handle('launcher:state', (event) => (fromLauncher(event) ? state : null))
  ipcMain.handle('launcher:signIn', (event, forceLogin) => {
    if (fromLauncher(event)) beginSignIn(forceLogin === true)
  })
  ipcMain.handle('launcher:cancelSignIn', (event) => {
    if (!fromLauncher(event)) return
    pendingSignIn = null
    closeSignIn()
    signInEnded(null)
  })
  ipcMain.handle('launcher:open', (event, url) => {
    if (fromLauncher(event) && state.workspaces.some((item) => item.url === url)) openWorkspace(url)
  })
  ipcMain.handle('launcher:refresh', (event) => {
    if (fromLauncher(event) && !workspaceView && state.screen === 'workspaces') refreshWorkspaces()
  })
  ipcMain.handle('launcher:signOut', (event) => {
    if (fromLauncher(event)) return signOut()
  })
  ipcMain.handle('launcher:openWebsite', (event) => {
    if (fromLauncher(event)) shell.openExternal(MOBIUS_BASE_URL)
  })
  // The workspace ended its session: like the phone, the app signs out too and
  // shows its start screen. Resolve first, so the page's call completes.
  ipcMain.handle('native:signOut', (event) => {
    if (!fromWorkspace(event)) throw new Error('not allowed')
    setImmediate(() => signOut())
    return true
  })
  // Dictation for the chat's mic button (dictation.js); the page names each session.
  ipcMain.handle('native:startDictation', (event, session) => {
    if (!fromWorkspace(event) || !dictation.available() || !Number.isSafeInteger(session)) {
      throw new Error('not allowed')
    }
    dictation.start(event.sender, session)
    return true
  })
  ipcMain.handle('native:stopDictation', (event) => {
    if (!fromWorkspace(event)) throw new Error('not allowed')
    dictation.stop(event.sender)
    return true
  })
}

// ---- menu ----

function buildMenu() {
  const mac = process.platform === 'darwin'
  const signedIn = state.screen === 'workspaces'
  const items = signedIn ? state.workspaces.slice(0, 9).map((item, index) => ({
    label: item.name,
    type: 'radio',
    checked: currentWorkspace?.origin === workspaceOrigin(item.url),
    accelerator: `CmdOrCtrl+${index + 1}`,
    click: () => openWorkspace(item.url),
  })) : []
  const go = (fn) => () => workspaceView && fn(workspaceView.webContents)
  const template = [
    ...(mac ? [{ role: 'appMenu' }] : []),
    {
      label: mac ? 'File' : '&File',
      submenu: [
        { label: 'All workspaces', accelerator: 'CmdOrCtrl+Shift+O', enabled: signedIn, click: showWorkspaceList },
        { type: 'separator' },
        { label: 'Sign out', enabled: signedIn, click: confirmSignOut },
        { type: 'separator' },
        mac ? { role: 'close' } : { role: 'quit' },
      ],
    },
    { role: 'editMenu' },
    {
      label: 'View',
      submenu: [
        { label: 'Reload', accelerator: 'CmdOrCtrl+R', click: go((c) => c.reload()) },
        { label: 'Back', accelerator: mac ? 'Cmd+[' : 'Alt+Left', click: go((c) => c.navigationHistory.canGoBack() && c.navigationHistory.goBack()) },
        { label: 'Forward', accelerator: mac ? 'Cmd+]' : 'Alt+Right', click: go((c) => c.navigationHistory.canGoForward() && c.navigationHistory.goForward()) },
        { type: 'separator' },
        { label: 'Actual size', accelerator: 'CmdOrCtrl+0', click: go((c) => c.setZoomLevel(0)) },
        { label: 'Zoom in', accelerator: 'CmdOrCtrl+Plus', click: go((c) => c.setZoomLevel(c.getZoomLevel() + 0.5)) },
        { label: 'Zoom out', accelerator: 'CmdOrCtrl+-', click: go((c) => c.setZoomLevel(c.getZoomLevel() - 0.5)) },
        { type: 'separator' },
        { role: 'togglefullscreen' },
        { label: 'Developer tools', accelerator: mac ? 'Alt+Cmd+I' : 'Ctrl+Shift+I', click: () => (workspaceView?.webContents || mainWindow?.webContents)?.toggleDevTools() },
      ],
    },
    { label: 'Workspace', submenu: items.length ? items : [{ label: 'No workspaces', enabled: false }] },
    { role: 'windowMenu' },
  ]
  Menu.setApplicationMenu(Menu.buildFromTemplate(template))
}

async function confirmSignOut() {
  if (!mainWindow) return signOut()
  const { response } = await dialog.showMessageBox(mainWindow, {
    type: 'question',
    buttons: ['Sign out', 'Cancel'],
    defaultId: 1,
    cancelId: 1,
    message: 'Sign out of Möbius on this computer?',
    detail: 'Your workspaces stay as they are. You can sign in again any time.',
  })
  if (response === 0) signOut()
}
