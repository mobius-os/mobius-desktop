// End-to-end run against a stand-in mobius.you: sign in, list, open a real
// workspace, check the bridge, and save screenshots. Run with:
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

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x')
  seen.push(url.pathname)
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
  app.setPath('userData', fs.mkdtempSync(path.join(require('os').tmpdir(), 'mobius-desktop-e2e-')))
  // The system browser would show mobius.you; answer the way it redirects.
  shell.openExternal = async (target) => {
    const state = new URL(target).searchParams.get('state')
    results.authorizeUrl = target
    setTimeout(() => app.emit('open-url', { preventDefault() {} }, `you.mobius.app://auth/callback?code=code_1&state=${state}`), 300)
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
  await launcher.executeJavaScript("document.getElementById('sign-in').click()")
  await until(() => launcher.executeJavaScript("document.querySelectorAll('#list li').length === 2"))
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
  results.requests = seen
  console.log('E2E RESULTS ' + JSON.stringify(results, null, 2))
  server.close()
  app.exit(0)
}
