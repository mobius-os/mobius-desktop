// The workspace list keeps a press on a row's button through state updates:
// the start screen's own page (ui/) in headless Chrome with a stand-in for
// the app (ui/desktop.js), driven with real mouse events over the DevTools
// protocol. No dependencies beyond Node (22 or later, for its WebSocket) and
// a Chrome or Chromium:
//   CHROME=/path/to/chrome node e2e/launcher-clicks.mjs
import http from 'node:http'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'

const ui = path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'ui')
const CHROME = process.env.CHROME || 'google-chrome'

// Records what the page asks of the app; window.push(state) sends it a state.
const standIn = `;(() => {
  let listener = null
  window.calls = []
  const call = (name) => (...args) => { window.calls.push([name, ...args]); return Promise.resolve(null) }
  window.push = (state) => listener(state)
  window.desktop = Object.freeze({
    state: () => Promise.resolve(null),
    signIn: call('signIn'), cancelSignIn: call('cancelSignIn'), open: call('open'), refresh: call('refresh'),
    signOut: call('signOut'), openWebsite: call('openWebsite'), createLocal: call('createLocal'),
    resizeLocal: call('resizeLocal'), local: call('local'),
    onState: (fn) => { listener = fn; return Promise.resolve() },
  })
})()`

// A workspace being created above a running one, at step `at` of its creation.
const CREATE = ['Preparing a private Linux machine', 'Starting it and installing Docker',
  'Downloading Möbius, which takes several minutes', 'Getting Möbius ready']
const state = (at) => ({
  screen: 'workspaces', busy: false, account: { name: 'Sam Example', email: 'sam@example.com' },
  workspaces: [], localAvailable: true, localError: null,
  local: [
    { id: 'new', name: 'Sandbox', url: 'http://127.0.0.1:47003/', status: 'creating', detail: `${CREATE[at]}…`,
      size: null, running: false, steps: { at, names: CREATE } },
    { id: 'a', name: 'Studio', url: 'http://127.0.0.1:47001/', status: 'running', detail: null,
      size: { cpus: 4, memoryGib: 8, diskGib: 64 }, running: true, steps: null },
  ],
})

const server = http.createServer((request, response) => {
  const name = new URL(request.url, 'http://x').pathname.slice(1) || 'index.html'
  if (name === 'desktop.js') return response.end(standIn)
  const file = path.join(ui, path.basename(name))
  if (!fs.existsSync(file)) return response.writeHead(404).end()
  const type = { '.html': 'text/html', '.css': 'text/css', '.js': 'text/javascript', '.png': 'image/png' }
  response.writeHead(200, { 'Content-Type': `${type[path.extname(file)] || 'application/octet-stream'}; charset=utf-8` })
  fs.createReadStream(file).pipe(response)
})
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
const page = `http://127.0.0.1:${server.address().port}/index.html`

const profile = fs.mkdtempSync(path.join(os.tmpdir(), 'launcher-clicks-'))
const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
  '--no-first-run', '--no-default-browser-check', '--no-sandbox', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] })
const browserUrl = await new Promise((resolve, reject) => {
  let text = ''
  chrome.stderr.on('data', (chunk) => {
    text += chunk
    const found = text.match(/DevTools listening on (ws:\/\/\S+)/)
    if (found) resolve(found[1])
  })
  chrome.on('exit', (code) => reject(new Error(`Chrome exited (${code}): ${text}`)))
})

const socket = new WebSocket(browserUrl)
await new Promise((resolve) => socket.addEventListener('open', resolve, { once: true }))
let nextId = 1
const waiting = new Map()
socket.addEventListener('message', (event) => {
  const message = JSON.parse(event.data)
  const done = waiting.get(message.id)
  if (!done) return
  waiting.delete(message.id)
  if (message.error) done.reject(new Error(message.error.message))
  else done.resolve(message.result)
})
const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
  const id = nextId++
  waiting.set(id, { resolve, reject })
  socket.send(JSON.stringify({ id, method, params, sessionId }))
})
const { targetId } = await send('Target.createTarget', { url: 'about:blank' })
const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true })
const tab = (method, params) => send(method, params, sessionId)
const run = async (expression) =>
  (await tab('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })).result.value
const mouse = (type, [x, y]) => tab('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 })
const settle = () => run('new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))')

// Presses Stop on the running row, does `between` while the button is down,
// releases where the press began, and returns what the page asked of the app.
async function pressStop(width, at, between) {
  await tab('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: 1, mobile: false })
  await tab('Page.navigate', { url: page })
  await run(`new Promise((resolve) => { const ready = () => window.push ? resolve() : setTimeout(ready, 20); ready() })`)
  await run(`window.push(${JSON.stringify(state(at))})`)
  await settle()
  const point = await run(`(() => {
    const stop = [...document.querySelectorAll('#local-list button')].find((button) => button.textContent === 'Stop')
    const box = stop.getBoundingClientRect()
    return [box.x + box.width / 2, box.y + box.height / 2]
  })()`)
  await mouse('mouseMoved', point)
  await mouse('mousePressed', point)
  await run(between)
  await settle()
  await mouse('mouseReleased', point)
  await settle()
  return run('window.calls')
}

const failures = []
const check = (what, actual, expected) => {
  try {
    assert.deepEqual(actual, expected)
    console.log(`ok   ${what}`)
  } catch {
    failures.push(what)
    console.log(`FAIL ${what}: ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`)
  }
}

try {
  await tab('Page.enable')
  // 600 and 390 px: where the creation's step lines wrap differently.
  for (const width of [600, 390]) {
    for (let at = 0; at + 1 < CREATE.length; at += 1) {
      const calls = await pressStop(width, at, `window.push(${JSON.stringify(state(at + 1))})`)
      check(`${width} px: Stop still stops when the row above goes from step ${at + 1} to ${at + 2}`,
        calls, [['local', 'a', 'stop']])
    }
    // Whatever moves the row under the pointer, a press on Stop never opens it.
    for (const moved of [16, -16]) {
      const calls = await pressStop(width, 1,
        `document.getElementById('local-list').style.transform = 'translateY(${moved}px)'`)
      check(`${width} px: Stop moved ${moved} px under the pointer doesn't open the workspace`, calls, [])
    }
  }
} finally {
  socket.close()
  // Its profile goes once Chrome has stopped writing to it.
  const exited = new Promise((resolve) => chrome.once('exit', resolve))
  chrome.kill()
  await exited
  server.close()
  fs.rmSync(profile, { recursive: true, force: true })
}
if (failures.length) {
  console.log(`${failures.length} failed`)
  process.exit(1)
}
console.log('all passed')
