// The workspace list keeps a press on a row's button through state updates;
// Windows without WSL is offered Install WSL, then Restart now; and Windows
// with WSL chooses a drive with room for a new workspace: the start
// screen's own page (ui/) in headless Chrome with a stand-in for the app
// (ui/desktop.js), driven with real mouse events over the DevTools protocol.
// No dependencies beyond Node (22 or later, for its WebSocket) and a Chrome
// or Chromium; with OUT set, each WSL step is also saved as a screenshot there:
//   CHROME=/path/to/chrome [OUT=/some/folder] node e2e/launcher-clicks.mjs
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
    resizeLocal: call('resizeLocal'), local: call('local'), wsl: call('wsl'),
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

// Windows without WSL, at a step of adding it (local::WslSetupView).
const wslState = (status, detail = null, space = null) => ({
  screen: 'workspaces', busy: false, account: { name: 'Sam Example', email: 'sam@example.com' },
  workspaces: [{ name: 'Studio', url: 'https://studio.example.com/' }], localAvailable: false, localError: null,
  local: [], wslSetup: { status, detail, space },
})

// Shows `status`, presses the card's button if it has one (twice: the second
// press comes before the app answers), and says what the card showed and what
// the page asked of the app.
async function wslStep(status, detail, space) {
  await tab('Emulation.setDeviceMetricsOverride', { width: 600, height: 640, deviceScaleFactor: 2, mobile: false })
  await tab('Page.navigate', { url: page })
  await run(`new Promise((resolve) => { const ready = () => window.push ? resolve() : setTimeout(ready, 20); ready() })`)
  await run(`window.push(${JSON.stringify(wslState(status, detail, space))})`)
  await settle()
  const shown = await run(`(() => {
    const visible = (id) => !document.getElementById(id).hidden
    return {
      section: visible('local'), newWorkspace: visible('new-local'), progress: visible('wsl-setup-progress'),
      button: visible('wsl-setup-button') ? document.getElementById('wsl-setup-button').textContent : null,
      detail: visible('wsl-setup-detail') ? document.getElementById('wsl-setup-detail').textContent : null,
      space: visible('wsl-setup-space') ? document.getElementById('wsl-setup-space').textContent : null,
      pressable: !document.getElementById('wsl-setup-button').disabled,
    }
  })()`)
  if (process.env.OUT) {
    fs.mkdirSync(process.env.OUT, { recursive: true })
    const { data } = await tab('Page.captureScreenshot', { format: 'png' })
    fs.writeFileSync(path.join(process.env.OUT, `wsl-${status}.png`), Buffer.from(data, 'base64'))
  }
  if (shown.button) {
    const point = await run(`(() => {
      const box = document.getElementById('wsl-setup-button').getBoundingClientRect()
      return [box.x + box.width / 2, box.y + box.height / 2]
    })()`)
    for (let press = 0; press < 2; press += 1) {
      await mouse('mouseMoved', point)
      await mouse('mousePressed', point)
      await mouse('mouseReleased', point)
      await settle()
    }
  }
  // What the presses asked; the space checks the screen makes by itself aside.
  const calls = (await run('window.calls')).filter(([, action]) => action !== 'check-space')
  return { ...shown, calls }
}

// Windows with WSL: New workspace offers the computer's drives (local::DriveChoice).
const drivesState = (drives, suggested) => ({
  screen: 'workspaces', busy: false, account: { name: 'Sam Example', email: 'sam@example.com' },
  workspaces: [], localAvailable: true, localSizes: null, localError: null, local: [],
  localDrives: { needsGib: 16, drives, suggested },
})

// Opens New workspace on `state`, presses each of `presses` (drive names, or
// 'Create'), and says what the form showed and asked of the app.
async function driveForm(state, presses) {
  await tab('Emulation.setDeviceMetricsOverride', { width: 600, height: 700, deviceScaleFactor: 2, mobile: false })
  await tab('Page.navigate', { url: page })
  await run(`new Promise((resolve) => { const ready = () => window.push ? resolve() : setTimeout(ready, 20); ready() })`)
  await run(`window.push(${JSON.stringify(state)})`)
  await settle()
  const press = async (selector) => {
    const point = await run(`(() => {
      const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect()
      return [box.x + box.width / 2, box.y + box.height / 2]
    })()`)
    await mouse('mouseMoved', point)
    await mouse('mousePressed', point)
    await mouse('mouseReleased', point)
    await settle()
  }
  await press('#new-local')
  for (const name of presses) {
    if (name === 'Create') await press('#new-local-create')
    else await press(`#new-local-drives .drive:nth-child(${state.localDrives.drives.findIndex((drive) => drive.name === name) + 1})`)
  }
  const shown = await run(`(() => ({
    chosen: [...document.querySelectorAll('#new-local-drives .drive[aria-checked="true"] .drive-name')].map((name) => name.textContent),
    disabled: [...document.querySelectorAll('#new-local-drives .drive:disabled .drive-name')].map((name) => name.textContent),
    create: !document.getElementById('new-local-create').disabled,
    none: document.getElementById('new-local-drives-none').hidden ? null : document.getElementById('new-local-drives-none').textContent,
  }))()`)
  if (process.env.OUT) {
    await run(`document.getElementById('local').scrollIntoView()`)
    await settle()
    const { data } = await tab('Page.captureScreenshot', { format: 'png' })
    fs.mkdirSync(process.env.OUT, { recursive: true })
    fs.writeFileSync(path.join(process.env.OUT, `drives-${presses.join('-') || 'open'}-${state.localDrives.suggested || 'none'}.png`), Buffer.from(data, 'base64'))
  }
  const all = await run('window.calls')
  const calls = all.filter(([name]) => name === 'createLocal').map(([, , , drive]) => drive)
  return { ...shown, calls, checkedSpace: all.some(([name, action]) => name === 'wsl' && action === 'check-space') }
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

  // Windows without WSL: the section says so and offers to add it, never New workspace.
  const offered = await wslStep('offered')
  check('Without WSL, On this computer offers Install WSL and no New workspace',
    [offered.section, offered.newWorkspace, offered.button], [true, false, 'Install WSL'])
  check('Install WSL asks the app once, however often it is pressed before the app answers',
    offered.calls, [['wsl', 'install']])
  const declined = await wslStep('declined')
  check('A No in Windows’ prompt says nothing changed and offers it again',
    [declined.detail, declined.button, declined.calls], ['Windows didn’t get permission, so nothing changed.', 'Install WSL', [['wsl', 'install']]])
  const installing = await wslStep('installing')
  check('While WSL installs, the card shows it under way with nothing to press',
    [installing.progress, installing.button, installing.calls], [true, null, []])
  const restart = await wslStep('restart')
  check('Once WSL is added, Restart now restarts Windows',
    [restart.button, restart.calls], ['Restart now', [['wsl', 'restart-windows']]])
  const failed = await wslStep('failed', 'The virtual machine could not be started.')
  check('A failed install says why in WSL’s words and offers Try again',
    [failed.detail, failed.button, failed.calls], ['The virtual machine could not be started.', 'Try again', [['wsl', 'install']]])
  const lowDisk = await wslStep('low-disk', 'WSL installs on C:, Windows’ own drive, and needs about 4 GB free there. It has 1 GB.',
    { drive: 'C:', freeGib: 1, needsGib: 4, enough: false })
  check('Short of space, the card says so once and its button stays disabled', [lowDisk.space, lowDisk.pressable], [null, false])
  // Still on the short card: within a few seconds the screen asks for the space
  // again by itself, and freed space turns Install WSL on without a press.
  await run(`window.calls.length = 0`)
  await run(`new Promise((resolve) => setTimeout(resolve, 5500))`)
  const askedAgain = (await run('window.calls')).some(([name, action]) => name === 'wsl' && action === 'check-space')
  await run(`window.push(${JSON.stringify(wslState('offered', null, { drive: 'C:', freeGib: 9, needsGib: 4, enough: true }))})`)
  await settle()
  const freed = await run(`!document.getElementById('wsl-setup-button').disabled`)
  check('Short of space, the space is asked for again by itself, and freed space turns Install WSL on',
    [askedAgain, freed], [true, true])
  const roomy = await wslStep('offered', null, { drive: 'C:', freeGib: 37, needsGib: 4, enough: true })
  check('With room, the card shows Windows’ drive’s free space and Install WSL can be pressed',
    [roomy.space, roomy.calls], ['WSL goes on C:, Windows’ own drive, which has 37 GB free.', [['wsl', 'install']]])
  check('Too little space on Windows’ drive says how much WSL needs, and Install WSL can’t be pressed',
    [lowDisk.detail, lowDisk.button, lowDisk.calls], ['WSL installs on C:, Windows’ own drive, and needs about 4 GB free there. It has 1 GB.', 'Install WSL', []])
  const unfinished = await wslStep('unfinished', 'There is not enough space on the disk.')
  check('WSL still not ready after the restart shows what its installer last said and offers Try again',
    [unfinished.detail, unfinished.button, unfinished.calls], ['There is not enough space on the disk.', 'Try again', [['wsl', 'install']]])

  // Windows with WSL: New workspace chooses a drive, and only one with room.
  const drives = [{ name: 'C:', freeGib: 3, enough: false }, { name: 'D:', freeGib: 120, enough: true },
    { name: 'E:', freeGib: 400, enough: true }]
  const opened = await driveForm(drivesState(drives, 'D:'), [])
  check('New workspace measures the drives at once and starts on the suggested one, a full drive greyed out',
    [opened.checkedSpace, opened.chosen, opened.disabled, opened.create, opened.none], [true, ['D:'], ['C:'], true, null])
  const onE = await driveForm(drivesState(drives, 'D:'), ['C:', 'E:', 'Create'])
  check('A full drive can\u2019t be chosen; another can, and Create makes the workspace there',
    onE.calls, ['E:'])
  const full = [{ name: 'C:', freeGib: 3, enough: false }, { name: 'D:', freeGib: 9, enough: false }]
  const noRoom = await driveForm(drivesState(full, null), ['Create'])
  check('With no drive that has room, nothing is chosen, Create can\u2019t be pressed, and the form says why',
    [noRoom.chosen, noRoom.create, noRoom.calls, noRoom.none],
    [[], false, [], 'No drive has the 16 GB free a workspace needs. Free up space on one (Settings \u203a System \u203a Storage): this updates by itself.'])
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
