// End-to-end run of the built app against a stand-in mobius.you and a
// stand-in workspace: sign in with email in the app's sign-in window, list,
// open the workspace (signed in through the header hand-off), check the
// bridge, the link rules and who may use web permissions, sign out from the
// workspace, sign in with Google (which continues in the "browser" and comes
// back through the app's link to the running copy), relaunch signed in, then
// open a shared App Store link, in the running copy and as the app starts.
// Saves screenshots.
//
// Linux, under a virtual display with an unlocked keyring (see e2e/linux.sh,
// which also sets up the workspace's https address and trusted certificate):
//   APP=…/mobius-desktop CERT=… KEY=… WORKSPACE_HOST=workspace.test OUT=dir node e2e/run.mjs
import http from 'node:http'
import https from 'node:https'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawn, execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const here = path.dirname(fileURLToPath(import.meta.url))
const APP = process.env.APP
const OUT = process.env.OUT || path.join(here, '..', 'dist', 'e2e')
const HOST = process.env.WORKSPACE_HOST || 'workspace.test'
// A mini-app frame on another address of the same server.
const FRAME_HOST = process.env.FRAME_HOST || 'frame.test'
const HANDOFF = 'mobius-web-session-code'
const seen = []
const reports = {}
const commands = []
// The page each hand-off was asked for.
const handoffs = []
const results = {}
let mode = 'email'
let authState = null
let base
let workspaceUrl
let workspacePort

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
async function until(what, check, ms = 30000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    if (await check()) return
    await wait(200)
  }
  throw new Error(`timed out waiting for ${what}`)
}
const saw = (entry) => seen.some((item) => item.startsWith(entry))

// ---- the stand-in mobius.you ----

const signInPage = () => `<!doctype html><title>Sign in</title>
<body style="font:16px system-ui,sans-serif;padding:32px;background:#fff;color:#111">
<h1>Sign in to Möbius</h1><p>Stand-in mobius.you (${mode})</p>
<form id="google" method="post" action="/auth/google"><button>Continue with Google</button></form>
<form id="email" method="post" action="/signin/email"><input name="email" value="sam@example.com"> <button>Sign in</button></form>
<script>setTimeout(() => document.getElementById(${JSON.stringify(mode)}).submit(), 1500)</script>`

// Asks for permissions the shell uses (notifications and the microphone,
// one of the app's stand-in devices); run by the workspace, its frame
// (another site, allowed the microphone and camera) and a pop-up sent on to
// that site. WebKit asks only after a click, so each page shows a purple
// button the run clicks (clickPurple).
const askButton = '<button id="ask" style="width:240px;height:48px;border:0;background:#6b53d4;color:#fff">Ask</button>'
const askPermissions = `async function askPermissions() {
  const out = {}
  try { out.notifications = await Notification.requestPermission() } catch (error) { out.notifications = error.name }
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
    stream.getTracks().forEach((track) => track.stop())
    out.microphone = 'granted'
  } catch (error) { out.microphone = error.name || String(error) }
  return out
}`

const frame = `<!doctype html><body style="margin:0">${askButton}<script>
${askPermissions}
const tell = (body) => fetch('/frame-report', { method: 'POST', body: JSON.stringify(body) })
tell({ bridge: typeof window.MobiusNative, internals: typeof window.__TAURI_INTERNALS__ })
document.getElementById('ask').onclick = async (event) => {
  event.target.remove()
  tell({ permissions: await askPermissions() })
}
</script>`

// A pop-up the workspace opened blank, then sent to another site.
const popup = `<!doctype html><body style="margin:0;padding:16px">${askButton}<script>
${askPermissions}
document.getElementById('ask').onclick = async (event) => {
  event.target.remove()
  const permissions = await askPermissions()
  await fetch('/frame-report', { method: 'POST', body: JSON.stringify({ popup: permissions }) })
  window.close()
}
</script>`

const account = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x')
  seen.push(`${req.method} ${url.pathname}`)
  const json = (status, body) => {
    res.writeHead(status, { 'Content-Type': 'application/json' })
    res.end(JSON.stringify(body))
  }
  const read = (done) => {
    let body = ''
    req.on('data', (chunk) => (body += chunk))
    req.on('end', () => done(body))
  }
  switch (url.pathname) {
    case '/app/v1/authorize':
      authState = url.searchParams.get('state')
      results.authorize = Object.fromEntries(url.searchParams)
      res.writeHead(302, { Location: '/app/v1/signin' })
      return res.end()
    case '/app/v1/signin':
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
      return res.end(signInPage())
    case '/signin/email':
      res.writeHead(302, { Location: `you.mobius.desktop://auth/callback?code=code_1&state=${authState}` })
      return res.end()
    case '/auth/google':
      res.writeHead(302, { Location: 'https://accounts.google.com/o/oauth2/v2/auth?client_id=x' })
      return res.end()
    case '/app/v1/token':
      return read((body) => {
        const data = JSON.parse(body)
        seen.push(`token ${data.code}`)
        results.device = data.device
        json(200, { token: 'tok_e2e', account: { id: '1', name: 'Sam', email: 'sam@example.com' } })
      })
    case '/api/app/v1/workspaces':
      if (req.headers.authorization !== 'Bearer tok_e2e') return json(401, {})
      return json(200, { workspaces: [
        { id: 'a', name: "Sam's Möbius", url: workspaceUrl, status: 'running', kind: 'owned' },
        { id: 'b', name: 'Kodecta team', url: 'https://team.example.com/', status: 'starting', kind: 'shared' },
      ] })
    case '/app/v1/web-session':
      return read((body) => {
        handoffs.push(JSON.parse(body).return_to)
        json(200, { url: `${base}/consume`, headers: { 'Mobius-Web-Session-Code': 'handoff_1' } })
      })
    case '/consume':
      results.handoffHeader = req.headers[HANDOFF] || null
      res.writeHead(302, { Location: workspaceUrl })
      return res.end()
    case '/app/v1/revoke':
      return read((body) => {
        results.revoked = JSON.parse(body).token
        json(200, {})
      })
    case '/browser-opened':
      return read((body) => {
        seen.push(`browser ${body}`)
        json(200, {})
      })
    default:
      json(404, {})
  }
})

// ---- the stand-in workspace, on https ----

const workspacePage = () => `<!doctype html><title>Stand-in workspace</title>
<body style="font:16px system-ui,sans-serif;padding:32px;background:#101014;color:#eee">
<h1>Sam's Möbius (stand-in)</h1>
<p id="bridge"></p>
<iframe id="frame" allow="microphone; camera" src="https://${FRAME_HOST}:${workspacePort}/frame" style="border:1px solid #333;width:300px;height:60px"></iframe>
<p>${askButton}</p>
<script>
${askPermissions}
const report = (key, value) => fetch('/report', { method: 'POST', body: JSON.stringify({ key, value }) })
const keys = window.MobiusNative ? Object.keys(window.MobiusNative) : null
document.getElementById('bridge').textContent = 'MobiusNative: ' + JSON.stringify(keys)
report('bridge', keys)
async function poll() {
  const command = await (await fetch('/next')).text()
  if (command === 'ping') report('pong', true)
  if (command === 'external') location.href = 'https://example.com/outside'
  if (command === 'forbidden') {
    try { await window.__TAURI_INTERNALS__.invoke('launcher_state'); report('forbidden', 'allowed') }
    catch (error) { report('forbidden', String(error)) }
  }
  if (command === 'signout') report('signOut', await window.MobiusNative.signOut())
  setTimeout(poll, 300)
}
poll()
// Asks itself, then opens a blank pop-up and sends it to another site.
document.getElementById('ask').onclick = async (event) => {
  event.target.remove()
  // Both within the click: the first ask starts at once.
  const asked = askPermissions()
  const popup = window.open('', '', 'width=320,height=200,left=1100,top=680')
  popup.location.href = 'https://${FRAME_HOST}:${workspacePort}/popup'
  report('permissions', await asked)
}
</script>`

const workspace = https.createServer({ cert: fs.readFileSync(process.env.CERT), key: fs.readFileSync(process.env.KEY) }, (req, res) => {
  const url = new URL(req.url, 'https://x')
  if (url.pathname === '/report') {
    let body = ''
    req.on('data', (chunk) => (body += chunk))
    return req.on('end', () => {
      const { key, value } = JSON.parse(body)
      reports[key] = value
      res.end('{}')
    })
  }
  if (url.pathname === '/next') return res.end(commands.shift() || '')
  if (url.pathname === '/frame' || url.pathname === '/popup') {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    return res.end(url.pathname === '/frame' ? frame : popup)
  }
  if (url.pathname === '/frame-report') {
    let body = ''
    req.on('data', (chunk) => (body += chunk))
    return req.on('end', () => {
      reports.frame = { ...reports.frame, ...JSON.parse(body) }
      res.end('{}')
    })
  }
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
  res.end(workspacePage())
})

// ---- driving the app ----

const listen = (server, ...args) => new Promise((resolve) => server.listen(...args, () => resolve(server.address().port)))

function shot(name) {
  fs.mkdirSync(OUT, { recursive: true })
  const file = path.join(OUT, `${name}.png`)
  execFileSync('import', ['-window', 'root', file])
  return file
}

/** Clicks the first thing on screen painted in the start screen's purple. */
function clickPurple(kind) {
  const file = shot(`_find-${kind}`)
  const [x, y] = execFileSync('python3', [path.join(here, 'find.py'), file, kind]).toString().trim().split(' ')
  fs.rmSync(file)
  execFileSync('xdotool', ['mousemove', x, y, 'click', '1'])
}

let app
let home
function launch(...args) {
  return spawn(APP, args, {
    env: {
      ...process.env,
      HOME: home,
      XDG_DATA_HOME: path.join(home, '.local', 'share'),
      PATH: `${path.join(home, 'bin')}:${process.env.PATH}`,
      MOBIUS_DESKTOP_BASE_URL: base,
      MOBIUS_DESKTOP_SIGN_IN_WINDOW: '1',
      MOBIUS_DESKTOP_FAKE_MEDIA: '1',
      E2E_ACCOUNT: base,
      E2E_APP: APP,
    },
    stdio: ['ignore', 'inherit', 'inherit'],
  })
}

async function main() {
  const accountPort = await listen(account, 0, '127.0.0.1')
  base = `http://127.0.0.1:${accountPort}`
  workspacePort = await listen(workspace, 0, '127.0.0.1')
  workspaceUrl = `https://${HOST}:${workspacePort}/`
  home = fs.mkdtempSync(path.join(os.tmpdir(), 'mobius-desktop-e2e-'))
  // The "browser": notes what it was asked to open, and answers Google's
  // sign-in with the app's own link, the way the real one does.
  fs.mkdirSync(path.join(home, 'bin'))
  fs.copyFileSync(path.join(here, 'fake-browser.sh'), path.join(home, 'bin', 'xdg-open'))
  fs.chmodSync(path.join(home, 'bin', 'xdg-open'), 0o755)

  app = launch()
  await wait(4000)
  shot('01-start')

  clickPurple('button')
  await until('the sign-in page', () => saw('GET /app/v1/signin'))
  await wait(900)
  shot('02-sign-in-window')
  await until('the email sign-in', () => saw('token code_1'))
  await until('the workspace list', () => saw('GET /api/app/v1/workspaces'))
  await wait(1500)
  shot('03-workspaces')

  clickPurple('badge')
  await until('the hand-off', () => saw('GET /consume'))
  await until('the workspace page', () => 'bridge' in reports)
  await until('the mini-app frame', () => 'frame' in reports)
  await wait(1500)
  shot('04-workspace')

  commands.push('forbidden')
  await until('the forbidden call', () => 'forbidden' in reports)
  commands.push('external')
  await until('the outside link', () => saw('browser https://example.com/outside'))
  commands.push('ping')
  await until('the workspace to stay', () => reports.pong === true)

  // The frame's button, then the workspace's (which opens the pop-up), then the pop-up's.
  clickPurple('button')
  await until('the frame to ask', () => reports.frame?.permissions)
  await wait(500)
  clickPurple('button')
  await until('the workspace to ask', () => 'permissions' in reports)
  await wait(1500)
  shot('05-popup')
  clickPurple('button')
  await until('the pop-up to ask', () => reports.frame?.popup)
  await wait(1000)

  commands.push('signout')
  await until('the sign-out', () => 'revoked' in results)
  await wait(1500)
  shot('06-signed-out')

  mode = 'google'
  clickPurple('button')
  await until('Google in the browser', () => seen.some((item) => item.startsWith('browser ') && item.includes('provider=google')))
  await wait(300)
  shot('07-waiting-for-browser')
  await until('the Google sign-in', () => saw('token code_2'))
  await wait(2000)
  shot('08-after-google')

  const listed = seen.filter((item) => item === 'GET /api/app/v1/workspaces').length
  app.kill('SIGTERM')
  await wait(1500)
  app = launch()
  await until('the relaunch to list workspaces', () => seen.filter((item) => item === 'GET /api/app/v1/workspaces').length > listed)
  await wait(2000)
  shot('09-relaunched')

  // As mobius.you's "Open in the desktop app" does: to the running copy, then to none.
  const storePage = `${workspaceUrl}shell/?app=store&intent=app%3Apages`
  handoffs.length = 0
  launch('you.mobius.desktop://store/pages')
  await until('the shared app in the running copy', () => handoffs.includes(storePage))
  await wait(2000)
  shot('10-shared-app')
  app.kill('SIGTERM')
  await wait(1500)
  handoffs.length = 0
  app = launch('you.mobius.desktop://store/pages')
  await until('the shared app as the app starts', () => handoffs.includes(storePage))
  await wait(2000)
  // Straight to the shared app, not to the last workspace first.
  results.sharedAppHandoffs = [...handoffs]
  app.kill('SIGTERM')

  results.reports = reports
  results.checks = {
    signInWindowUsed: saw('GET /app/v1/signin'),
    desktopClient: results.authorize?.client_id === 'mobius-desktop' && results.authorize?.redirect_uri === 'you.mobius.desktop://auth/callback',
    devicePlatform: results.device?.platform === 'linux',
    handoffHeader: results.handoffHeader === 'handoff_1',
    bridgeInWorkspace: JSON.stringify(reports.bridge) === '["signOut"]',
    noBridgeInFrame: reports.frame?.bridge === 'undefined',
    launcherCommandRefused: typeof reports.forbidden === 'string' && reports.forbidden !== 'allowed',
    outsideLinkInBrowser: saw('browser https://example.com/outside'),
    workspaceStayed: reports.pong === true,
    // Only the workspace itself may use web permissions, never another site's
    // frame or a pop-up. WebKit refuses the frame's notifications itself; its
    // microphone request reaches the app, which can't tell on Linux who asks
    // and so refuses it, the workspace's own included (platform::guard_permissions).
    workspaceGetsNotifications: reports.permissions?.notifications === 'granted',
    linuxRefusesMicrophone: reports.permissions?.microphone === 'NotAllowedError',
    frameRefusedPermissions: reports.frame?.permissions?.notifications === 'denied' &&
      reports.frame?.permissions?.microphone === 'NotAllowedError',
    popupRefusedPermissions: reports.frame?.popup?.notifications === 'denied' &&
      reports.frame?.popup?.microphone === 'NotAllowedError',
    // The page closes with the sign-out, often before it can report back.
    signOutFromWorkspace: results.revoked === 'tok_e2e' && reports.signOut !== false,
    googleThroughBrowserAndLink: saw('token code_2'),
    staysSignedInAfterRelaunch: true,
    sharedAppAtStart: results.sharedAppHandoffs.length === 1,
  }
  console.log(JSON.stringify(results, null, 2))
  const failed = Object.entries(results.checks).filter(([, ok]) => !ok)
  console.log(failed.length ? `E2E FAILED: ${failed.map(([name]) => name).join(', ')}` : 'E2E PASSED')
  process.exit(failed.length ? 1 : 0)
}

main().catch((error) => {
  console.error('E2E FAILED', error)
  console.error(JSON.stringify({ seen, reports, results }, null, 2))
  app?.kill('SIGTERM')
  process.exit(1)
})
