// End-to-end run against a stand-in mobius.you: sign in with email in the
// app's sign-in window, list, open a real workspace, check the bridge, sign
// out, then sign in with Google (which continues in the browser), and save
// screenshots. Run with:
//   WORKSPACE_URL=https://… OUT=dir xvfb-run electron test/e2e.js
const http = require('node:http')
const fs = require('node:fs')
const path = require('node:path')
const { app, shell, BrowserWindow, webContents } = require('electron')

const WORKSPACE_URL = process.env.WORKSPACE_URL
const OUT = process.env.OUT || path.join(__dirname, '..', 'dist', 'e2e')
const HANDOFF = 'X-Mobius-Web-Session'
const seen = []
const results = {}

let authState = null
const SIGNIN_PAGE = `<!doctype html><title>Sign in</title><body style="font:16px sans-serif;padding:24px">
<h1>Sign in to Möbius</h1>
<form method="post" action="/auth/google"><button id="google">Continue with Google</button></form>
<form method="post" action="/signin/email"><input id="email" name="email"><input id="password" name="password" type="password"><button id="email-go">Sign in</button></form>`
const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x')
  seen.push(`${req.method} ${url.pathname}`)
  if (url.pathname === '/app/v1/authorize') {
    authState = url.searchParams.get('state')
    res.writeHead(302, { Location: '/app/v1/signin' }); return res.end()
  }
  if (url.pathname === '/app/v1/signin' && req.method === 'GET') { res.writeHead(200, { 'Content-Type': 'text/html' }); return res.end(SIGNIN_PAGE) }
  if (url.pathname === '/signin/email' && req.method === 'POST') {
    res.writeHead(302, { Location: `you.mobius.desktop://auth/callback?code=code_1&state=${authState}` }); return res.end()
  }
  if (url.pathname === '/auth/google' && req.method === 'POST') {
    res.writeHead(302, { Location: 'https://accounts.google.com/o/oauth2/v2/auth?client_id=x' }); return res.end()
  }
  const json = (status, body) => { res.writeHead(status, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(body)) }
  if (url.pathname === '/app/v1/token') return json(200, { token: 'tok_e2e', account: { id: '1', name: 'Alen', email: 'alen@example.com' } })
  if (url.pathname === '/api/app/v1/workspaces') {
    if (req.headers.authorization !== 'Bearer tok_e2e') return json(401, {})
    return json(200, { workspaces: [
      { id: 'a', name: "Alen's Möbius", url: WORKSPACE_URL, status: 'running', kind: 'owned' },
      { id: 'b', name: 'Kodecta team', url: 'https://team.example.com', status: 'starting', kind: 'shared' },
    ] })
  }
  if (url.pathname === '/app/v1/web-session') return json(200, { url: `${base}/consume`, headers: { [HANDOFF]: 'handoff_1' } })
  if (url.pathname === '/consume') {
    results.handoffHeader = req.headers[HANDOFF.toLowerCase()] || null
    res.writeHead(302, { Location: WORKSPACE_URL }); return res.end()
  }
  if (url.pathname === '/app/v1/revoke') return json(200, {})
  json(404, {})
})
let base
const wait = (ms) => new Promise((r) => setTimeout(r, ms))
async function until(check, ms = 20000) {
  const end = Date.now() + ms
  while (Date.now() < end) { if (await check()) return true; await wait(200) }
  throw new Error('timed out')
}

server.listen(0, '127.0.0.1', () => {
  base = `http://127.0.0.1:${server.address().port}`
  process.env.MOBIUS_DESKTOP_BASE_URL = base
  // This run drives the app's own sign-in window (the Mac's sheet can't be scripted).
  process.env.MOBIUS_DESKTOP_SIGN_IN_WINDOW = '1'
  app.setPath('userData', fs.mkdtempSync(path.join(require('os').tmpdir(), 'mobius-desktop-e2e-')))
  // Only Google's sign-in goes to the browser; it answers with the app's link.
  results.browserOpened = []
  shell.openExternal = async (target) => {
    results.browserOpened.push(target)
    const state = new URL(target).searchParams.get('state')
    setTimeout(() => app.emit('open-url', { preventDefault() {} }, `you.mobius.desktop://auth/callback?code=code_2&state=${state}`), 300)
  }
  require('../src/main.js')
  app.whenReady().then(run).catch((error) => { console.error('E2E FAILED', error); app.exit(1) })
})

async function shot(contents, name) {
  fs.mkdirSync(OUT, { recursive: true })
  const image = await contents.capturePage()
  fs.writeFileSync(path.join(OUT, `${name}.png`), image.toPNG())
}

async function run() {
  await until(() => BrowserWindow.getAllWindows()[0]?.webContents && !BrowserWindow.getAllWindows()[0].webContents.isLoading())
  const win = BrowserWindow.getAllWindows()[0]
  const launcher = win.webContents
  await wait(800)
  await shot(launcher, '1-start')
  const signInWindow = () => BrowserWindow.getAllWindows().find((w) => w !== win && !w.isDestroyed())
  const signInPage = async () => {
    await until(() => signInWindow() && !signInWindow().webContents.isLoading() &&
      signInWindow().webContents.executeJavaScript("!!document.getElementById('google')"))
    return signInWindow()
  }
  await launcher.executeJavaScript("document.getElementById('sign-in').click()")
  let page = await signInPage()
  results.signInWindowTitle = page.getTitle()
  results.launcherWhileSigningIn = await launcher.executeJavaScript("document.getElementById('waiting').textContent.trim()")
  await shot(page.webContents, '1b-signin-window')
  await page.webContents.executeJavaScript("document.getElementById('email').value='a@b.c'; document.getElementById('password').value='x'; document.getElementById('email-go').click()")
  await until(() => launcher.executeJavaScript("document.querySelectorAll('#list li').length === 2"))
  results.emailSignInStayedInApp = results.browserOpened.length === 0
  results.signInWindowClosedAfterEmail = !signInWindow()
  await wait(400)
  await shot(launcher, '2-workspaces')
  await launcher.executeJavaScript("document.querySelector('#list li').click()")
  const workspace = () => webContents.getAllWebContents().find((c) => c !== launcher && c.getURL())
  await until(() => workspace() && !workspace().isLoading(), 40000)
  await wait(5000)
  const view = workspace()
  results.workspaceUrl = view.getURL()
  results.bridgeTop = await view.executeJavaScript("typeof window.MobiusNative === 'object' && typeof MobiusNative.signOut")
  results.bridgeInFrames = await view.executeJavaScript("[...document.querySelectorAll('iframe')].map(f => { try { return typeof f.contentWindow.MobiusNative } catch { return 'cross-origin' } })")
  results.title = win.getTitle()
  await shot(view, '3-workspace')
  // A page of the workspace itself (one that doesn't send you to sign in).
  const origin = new URL(WORKSPACE_URL).origin
  await view.loadURL(`${origin}/manifest.webmanifest`).catch(() => {})
  await wait(1000)
  results.bridgeOnWorkspacePage = await view.executeJavaScript("typeof window.MobiusNative?.signOut")
  results.bridgeInSameOriginFrame = await view.executeJavaScript(`new Promise((done) => {
    const f = document.createElement('iframe'); f.src = location.origin + '/manifest.webmanifest';
    f.onload = () => done(typeof f.contentWindow.MobiusNative); document.body.append(f) })`)
  results.signOut = await view.executeJavaScript('MobiusNative.signOut()')
  await until(() => launcher.executeJavaScript("!document.getElementById('start').hidden"))
  results.backAtStart = true
  results.workspaceClosed = !webContents.getAllWebContents().some((c) => c !== launcher && !c.isDestroyed() && c.getURL())

  // Closing the sign-in window cancels the sign-in.
  await launcher.executeJavaScript("document.getElementById('sign-in').click()")
  page = await signInPage()
  page.close()
  await until(() => launcher.executeJavaScript("!document.getElementById('sign-in').disabled"))
  results.closingWindowCancels = true

  // Google: the window closes and the same sign-in continues in the browser.
  await launcher.executeJavaScript("document.getElementById('sign-in').click()")
  page = await signInPage()
  await page.webContents.executeJavaScript("document.getElementById('google').click()")
  await until(() => results.browserOpened.length === 1)
  results.googleOpenedInBrowser = results.browserOpened[0]
  results.browserWentStraightToGoogle = new URL(results.browserOpened[0]).searchParams.get('provider') === 'google'
  results.launcherWhileInBrowser = await launcher.executeJavaScript("document.getElementById('waiting').textContent.trim()")
  await until(() => launcher.executeJavaScript("document.querySelectorAll('#list li').length === 2"))
  results.signedInWithGoogle = true
  results.signInWindowClosedForGoogle = !signInWindow()
  results.requests = seen
  console.log('E2E RESULTS ' + JSON.stringify(results, null, 2))
  server.close()
  app.exit(0)
}
