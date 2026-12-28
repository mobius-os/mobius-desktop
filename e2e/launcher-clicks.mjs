// The start screen's note about a shared app shows only when it waits for you.
// The workspace list keeps a press on a row's button through state updates;
// Windows without WSL working is walked through setting it up (check this PC,
// choose a drive, install or finish, restart; or remove and start over);
// Linux adds what it lacks for hosting; and Windows with WSL chooses a drive
// with room for a new workspace: the start screen's own page (ui/) in headless Chrome with a stand-in for the app
// (ui/desktop.js), driven with real mouse events over the DevTools protocol.
// No dependencies beyond Node (22 or later, for its WebSocket) and a Chrome
// or Chromium; with OUT set, each setup step is also saved as a screenshot there:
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

// Records what the page asks of the app; window.push(state) sends it a state,
// and is there once the page listens.
const standIn = `;(() => {
  window.calls = []
  const call = (name) => (...args) => { window.calls.push([name, ...args]); return Promise.resolve(null) }
  window.desktop = Object.freeze({
    state: () => Promise.resolve(null),
    signIn: call('signIn'), cancelSignIn: call('cancelSignIn'), open: call('open'), refresh: call('refresh'),
    signOut: call('signOut'), openWebsite: call('openWebsite'), createLocal: call('createLocal'),
    resizeLocal: call('resizeLocal'), local: call('local'), wsl: call('wsl'), linuxSetup: call('linuxSetup'),
    onState: (fn) => { window.push = fn; return Promise.resolve() },
  })
})()`

// A workspace being created above a running one, at step `at` of its creation.
const CREATE = ['Preparing a Linux machine', 'Starting it and installing Docker',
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

// The start screen, `width` px wide, showing `state`.
async function load(width, state) {
  await tab('Emulation.setDeviceMetricsOverride', { width, height: 900, deviceScaleFactor: 1, mobile: false })
  await tab('Page.navigate', { url: page })
  await run(`new Promise((resolve) => { const ready = () => window.push ? resolve() : setTimeout(ready, 20); ready() })`)
  await run(`window.push(${JSON.stringify(state)})`)
  await settle()
}

// Presses Stop on the running row, does `between` while the button is down,
// releases where the press began, and returns what the page asked of the app.
async function pressStop(width, at, between) {
  await load(width, state(at))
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

// Windows setting up WSL, at one step (local::setup::SetupView).
const CHECKS = {
  version: { label: 'Windows version', state: 'ok', value: 'Build 22631' },
  virtualization: { label: 'Virtualization', state: 'ok', value: 'On' },
  space: { label: 'Space for WSL on Windows’ drive', state: 'ok', value: '37 GB free' },
  program: { label: 'WSL program', state: 'bad', value: 'Not installed' },
  platform: { label: 'Virtual Machine Platform', state: 'ok', value: 'On' },
}
const DRIVES = { needsGib: 16, suggested: 'D:', drives: [{ name: 'C:', freeGib: 3, enough: false },
  { name: 'D:', freeGib: 120, enough: true }, { name: 'E:', freeGib: 400, enough: true }] }
const setupView = (step, more = {}) => ({
  step, headline: '', detail: null, failure: false, checks: [], installLabel: null, systemRoomy: false,
  spaceUnknown: false, canRemove: false, drives: null, ...more,
})
const NOTHING = 'This computer can host a workspace once it has the Windows Subsystem for Linux (WSL).'
const PARTIAL = 'WSL is partly installed: the WSL program is missing.'
const partialView = (more = {}) => setupView('setup', {
  headline: PARTIAL, checks: Object.values(CHECKS), installLabel: 'Finish installing WSL', systemRoomy: true,
  canRemove: true, drives: DRIVES, ...more,
})
const wslState = (view) => ({
  screen: 'workspaces', busy: false, account: { name: 'Sam Example', email: 'sam@example.com' },
  workspaces: [{ name: 'Studio', url: 'https://studio.example.com/' }], localAvailable: false, localError: null,
  local: [], wslSetup: view,
})

// Shows `view`, presses each of `presses` (a selector; the main button is
// pressed twice, the second press coming before the app answers), and says
// what the card showed and what the page asked of the app.
async function wslStep(view, presses = [], shot = view.step) {
  await tab('Emulation.setDeviceMetricsOverride', { width: 600, height: 900, deviceScaleFactor: 2, mobile: false })
  await tab('Page.navigate', { url: page })
  await run(`new Promise((resolve) => { const ready = () => window.push ? resolve() : setTimeout(ready, 20); ready() })`)
  await run(`window.push(${JSON.stringify(wslState(view))})`)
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
  for (const selector of presses) {
    await press(selector)
    if (selector === '#wsl-setup-button') await press(selector)
  }
  const shown = await run(`(() => {
    const visible = (id) => !document.getElementById(id).hidden
    const text = (id) => visible(id) ? document.getElementById(id).textContent : null
    return {
      section: visible('local'), newWorkspace: visible('new-local'), progress: visible('wsl-setup-progress'),
      headline: text('wsl-setup-text'), detail: text('wsl-setup-detail'),
      failure: document.getElementById('wsl-setup-detail').classList.contains('failed-detail'),
      button: text('wsl-setup-button'), pressable: !document.getElementById('wsl-setup-button').disabled,
      remove: visible('wsl-remove'), check: visible('wsl-check'), hint: text('wsl-setup-hint'),
      steps: visible('wsl-steps') ? [...document.querySelectorAll('#wsl-steps li')].map((item) => item.className || '-') : null,
      checks: visible('wsl-checks') ? [...document.querySelectorAll('#wsl-checks .check')].map((item) => item.className) : null,
      drives: visible('wsl-drive-section') ? [...document.querySelectorAll('#wsl-drives .drive')].map((drive) =>
        drive.querySelector('.drive-name').textContent + (drive.disabled ? ' full' : '') + (drive.getAttribute('aria-checked') === 'true' ? ' chosen' : '')) : null,
      none: text('wsl-drives-none'),
    }
  })()`)
  if (process.env.OUT) {
    fs.mkdirSync(process.env.OUT, { recursive: true })
    await run(`document.getElementById('local').scrollIntoView()`)
    await settle()
    const { data } = await tab('Page.captureScreenshot', { format: 'png' })
    fs.writeFileSync(path.join(process.env.OUT, `wsl-${shot}.png`), Buffer.from(data, 'base64'))
  }
  // What the presses asked; the space checks the screen makes by itself aside.
  const calls = (await run('window.calls')).filter(([, action]) => action !== 'check-space')
  return { ...shown, calls }
}

// Linux adding what hosting needs, at one step (local::linux::SetupView).
const linuxView = (step, more = {}) => ({ step, headline: '', detail: null, failure: false, checks: [], hint: null, ...more })
const LINUX_CHECKS = [['Virtualization', 'ok', 'On'], ['Access to virtualization', 'bad', 'Not allowed for your account'],
  ['QEMU', 'bad', 'Not installed'], ['UEFI firmware for QEMU', 'bad', 'Not installed'], ['SSH', 'ok', 'Installed'],
  ['Space for a workspace', 'ok', '84 GB free']].map(([label, state, value]) => ({ label, state, value }))
const linuxState = (view) => ({ ...wslState(null), localAvailable: true, linuxSetup: view })

// Shows `view`, presses its button twice when it has one (the second press
// comes before the app answers), and says what the card showed and asked.
async function linuxStep(view, shot = view.step) {
  await load(600, linuxState(view))
  const point = await run(`(() => {
    const box = document.getElementById('linux-setup-button').getBoundingClientRect()
    return box.width ? [box.x + box.width / 2, box.y + box.height / 2] : null
  })()`)
  if (process.env.OUT) {
    fs.mkdirSync(process.env.OUT, { recursive: true })
    const { data } = await tab('Page.captureScreenshot', { format: 'png' })
    fs.writeFileSync(path.join(process.env.OUT, `linux-${shot}.png`), Buffer.from(data, 'base64'))
  }
  for (const type of point ? ['mouseMoved', 'mousePressed', 'mouseReleased', 'mousePressed', 'mouseReleased'] : []) await mouse(type, point)
  await settle()
  return run(`(() => {
    const visible = (id) => document.getElementById(id).checkVisibility()
    const text = (id) => visible(id) ? document.getElementById(id).textContent : null
    return {
      card: visible('linux-setup'), newWorkspace: visible('new-local'), progress: visible('linux-setup-progress'),
      headline: text('linux-setup-text'), detail: text('linux-setup-detail'), hint: text('linux-setup-hint'),
      failure: document.getElementById('linux-setup-detail').classList.contains('failed-detail'),
      button: text('linux-setup-button'),
      steps: [...document.querySelectorAll('#linux-steps li')].map((item) => item.className || '-'),
      checks: visible('linux-checks') ? [...document.querySelectorAll('#linux-checks .check')].map((item) => item.className) : null,
      calls: window.calls,
    }
  })()`)
}

// The looks at the computer asked for once the window comes back.
const linuxLooks = () => run(`window.dispatchEvent(new Event('focus')); window.calls.filter(([name]) => name === 'linuxSetup')`)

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

  // A start that failed can leave the machine running (Möbius didn't answer, or
  // its setup failed on WSL): it can be stopped, not only started again.
  for (const [running, offered] of [[true, ['Stop', 'Start', 'Delete']], [false, ['Start', 'Delete']]]) {
    const failed = { ...state(0), local: [{ id: 'a', name: 'Studio', url: 'http://127.0.0.1:47001/', status: 'failed',
      detail: 'Temporary failure resolving \'download.docker.com\'', size: null, running, steps: null }] }
    await load(600, failed)
    const actions = await run(`[...document.querySelectorAll('#local-list .actions button')].map((button) => button.textContent)`)
    check(`A failed start whose machine ${running ? 'still runs offers Stop and Start' : 'is stopped offers Start'}`, actions, offered)
  }

  // Windows setting up WSL: the wizard, never New workspace.
  const checking = await wslStep(setupView('checking', { headline: 'Checking this PC for WSL…' }))
  check('First the app checks this PC: step 1 under way, nothing to press, no New workspace',
    [checking.section, checking.newWorkspace, checking.progress, checking.steps, checking.button, checking.remove],
    [true, false, true, ['current', '-', '-', '-'], null, false])

  const partial = await wslStep(partialView(), ['#wsl-setup-button'], 'partial')
  check('A partial install says what is missing, lists what Windows said, and offers to finish or start over',
    [partial.headline, partial.checks, partial.steps, partial.button, partial.remove, partial.check],
    [PARTIAL, ['check ok', 'check ok', 'check ok', 'check bad', 'check ok'], ['done', 'current', '-', '-'],
      'Finish installing WSL', true, true])
  check('The drive for workspaces starts on the suggested one, a full drive greyed out',
    partial.drives, ['C: full', 'D: chosen', 'E:'])
  check('Finish installing asks the app once, with the drive chosen, however often it is pressed',
    partial.calls, [['wsl', 'install', 'D:']])
  const wslOnE = await wslStep(partialView(), ['#wsl-drives .drive:nth-child(1)', '#wsl-drives .drive:nth-child(3)', '#wsl-setup-button'], 'partial-e')
  check('A full drive can’t be chosen; another can, and the install puts workspaces there',
    [wslOnE.drives, wslOnE.calls], [['C: full', 'D:', 'E: chosen'], [['wsl', 'install', 'E:']]])
  const removing = await wslStep(partialView(), ['#wsl-remove', '#wsl-check'], 'partial-remove')
  check('Remove WSL and start over, and Check again, ask the app (it asks the person first)',
    removing.calls, [['wsl', 'remove'], ['wsl', 'check']])

  const nothing = await wslStep(setupView('setup', { headline: NOTHING, checks: Object.values(CHECKS),
    installLabel: 'Install WSL', systemRoomy: true, drives: DRIVES }), ['#wsl-setup-button'], 'nothing')
  check('Nothing installed offers Install WSL and no removal',
    [nothing.headline, nothing.button, nothing.remove, nothing.calls], [NOTHING, 'Install WSL', false, [['wsl', 'install', 'D:']]])

  const SHORT = 'WSL installs on C:, Windows’ own drive, and needs about 3 GB free there. It has 1 GB. Free up space (Settings › System › Storage): this updates by itself.'
  const shortView = setupView('setup', { headline: NOTHING, detail: SHORT, failure: true, installLabel: 'Install WSL',
    systemRoomy: false, drives: DRIVES, checks: [CHECKS.version, CHECKS.virtualization,
      { label: 'Space for WSL on Windows’ drive', state: 'bad', value: '1 GB free, needs 3 GB' }, CHECKS.program,
      { ...CHECKS.platform, state: 'bad', value: 'Off' }] })
  const short = await wslStep(shortView, ['#wsl-setup-button'], 'short')
  check('Short of space on Windows’ drive, the card says how much and Install WSL can’t be pressed',
    [short.detail, short.failure, short.pressable, short.calls], [SHORT, true, false, []])
  // Still on the short card: within a few seconds the screen asks for the space
  // again by itself, and freed space turns Install WSL on without a press.
  await run(`window.calls.length = 0`)
  await run(`new Promise((resolve) => setTimeout(resolve, 5500))`)
  const askedAgain = (await run('window.calls')).some(([name, action]) => name === 'wsl' && action === 'check-space')
  await run(`window.push(${JSON.stringify(wslState({ ...shortView, detail: null, failure: false, systemRoomy: true }))})`)
  await settle()
  const freed = await run(`!document.getElementById('wsl-setup-button').disabled`)
  check('Short of space, the space is asked for again by itself, and freed space turns Install WSL on',
    [askedAgain, freed], [true, true])
  const UNKNOWN = 'WSL installs on C:, Windows’ own drive, and needs about 3 GB free there. The app couldn’t measure how much it has, so it can’t install WSL yet. It keeps trying; Check again tries now.'
  const unknown = await wslStep({ ...shortView, detail: UNKNOWN, spaceUnknown: true, checks: [CHECKS.version, CHECKS.virtualization,
    { label: 'Space for WSL on Windows’ drive', state: 'unknown', value: 'Couldn’t tell' }, CHECKS.program,
    { ...CHECKS.platform, state: 'bad', value: 'Off' }] }, ['#wsl-setup-button', '#wsl-check'], 'space-unknown')
  check('Space that can’t be measured holds Install WSL back, with Check again and the way by hand',
    [unknown.detail, unknown.pressable, unknown.calls, unknown.hint.startsWith('You can also add it yourself')],
    [UNKNOWN, false, [['wsl', 'check']], true])
  const noDrive = await wslStep(partialView({ drives: { needsGib: 16, suggested: null,
    drives: [{ name: 'C:', freeGib: 9, enough: false }, { name: 'D:', freeGib: 12, enough: false }] } }),
  ['#wsl-setup-button'], 'no-drive')
  check('With no drive that has room for workspaces, Install can’t be pressed and the card says why',
    [noDrive.pressable, noDrive.calls, noDrive.none],
    [false, [], 'No drive has the 16 GB free a workspace needs. Free up space on one (Settings › System › Storage): this updates by itself.'])

  const declined = await wslStep(partialView({ detail: 'Windows didn’t get permission, so nothing changed.' }), [], 'declined')
  check('A No in Windows’ prompt is a note, not a failure, and Finish installing is offered again',
    [declined.detail, declined.failure, declined.button], ['Windows didn’t get permission, so nothing changed.', false, 'Finish installing WSL'])
  const failed = await wslStep(partialView({ detail: 'WSL’s installer last said: There is not enough space on the disk.', failure: true }), [], 'failed')
  check('A failed install says why in WSL’s words and how to add WSL by hand',
    [failed.detail, failed.failure, failed.hint.startsWith('You can also add it yourself')],
    ['WSL’s installer last said: There is not enough space on the disk.', true, true])

  const installing = await wslStep(setupView('installing', { headline: 'Installing WSL… This takes a few minutes. Keep Möbius open.' }))
  check('While WSL installs, step 3 is under way with nothing to press',
    [installing.progress, installing.steps, installing.button, installing.remove, installing.check, installing.drives],
    [true, ['done', 'done', 'current', '-'], null, false, false, null])
  const removingNow = await wslStep(setupView('removing', { headline: 'Removing WSL…' }))
  check('While WSL is removed, the card shows it under way without the setup steps',
    [removingNow.progress, removingNow.steps, removingNow.button], [true, null, null])
  const restart = await wslStep(setupView('restart', { headline: 'Restart Windows to finish setting up WSL, then open Möbius again.',
    checks: [CHECKS.version, { label: 'Restart', state: 'wait', value: 'Windows is waiting for one' }] }), ['#wsl-setup-button'])
  check('Once WSL is installed, step 4 restarts Windows',
    [restart.steps, restart.button, restart.checks, restart.calls],
    [['done', 'done', 'done', 'current'], 'Restart now', ['check ok', 'check wait'], [['wsl', 'restart-windows'], ['wsl', 'restart-windows']]])
  const blocked = await wslStep(setupView('blocked', { headline: 'This PC can’t run WSL yet.', failure: true,
    detail: 'Virtualization is turned off in this PC’s firmware (BIOS or UEFI).',
    checks: [CHECKS.version, { label: 'Virtualization', state: 'bad', value: 'Off in the PC’s firmware' }] }), ['#wsl-check'])
  check('Something only the person can fix says what to do and offers Check again, not Install',
    [blocked.failure, blocked.button, blocked.check, blocked.checks, blocked.calls],
    [true, null, true, ['check ok', 'check bad'], [['wsl', 'check']]])
  const ready = await wslStep(setupView('ready', { headline: 'WSL is ready. Reopen Möbius to start using it.' }), ['#wsl-setup-button'])
  check('WSL ready without a restart offers to reopen Möbius',
    [ready.steps, ready.button, ready.calls[0]], [['done', 'done', 'done', 'done'], 'Reopen Möbius', ['wsl', 'reopen']])

  // Linux: one card until the computer has what hosting needs, never New workspace.
  const looking = await linuxStep(linuxView('checking', { headline: 'Checking this computer…' }))
  check('Linux: first the app checks the computer, with nothing to press and no New workspace',
    [looking.card, looking.newWorkspace, looking.progress, looking.steps, looking.button, looking.checks],
    [true, false, true, ['current', '-', '-'], null, null])
  const ASKS = 'Your system asks for your password first. Then what’s missing is installed from your system’s own software, and your account is allowed to use virtualization.'
  const LACKS = 'This computer can host a workspace once it has what’s missing below.'
  const lacking = await linuxStep(linuxView('setup', { headline: LACKS, checks: LINUX_CHECKS, hint: ASKS }))
  check('Linux: what is missing is listed, and Set up asks the app once however often it is pressed',
    [lacking.headline, lacking.steps, lacking.checks, lacking.button, lacking.hint, lacking.calls],
    [LACKS, ['done', 'current', '-'], ['check ok', 'check bad', 'check bad', 'check bad', 'check ok', 'check ok'],
      'Set up this computer', ASKS, [['linuxSetup', 'install']]])
  const BY_HAND = 'You can also do it in a terminal, then log out and back in: sudo sh -c \'apt-get update || true; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends qemu-system-x86 qemu-utils ovmf openssh-client\' && sudo usermod -aG kvm $USER'
  const failedView = linuxView('setup', { headline: LACKS, checks: LINUX_CHECKS, hint: BY_HAND, failure: true,
    detail: 'Setting up didn’t work: E: Unable to locate package qemu-system-x86' })
  const broke = await linuxStep(failedView, 'failed')
  check('Linux: a setup that failed says why and how to do it by hand, and can be tried again',
    [broke.failure, broke.hint, broke.button], [true, BY_HAND, 'Set up this computer'])
  // Selected to be copied, while the app sends what it sent before.
  await run(`getSelection().selectAllChildren(document.getElementById('linux-setup-hint'));
    window.push(${JSON.stringify(linuxState(failedView))})`)
  await settle()
  check('Linux: the command stays selected when the card looks again and nothing changed',
    await run('getSelection().toString()'), BY_HAND)
  const adding = await linuxStep(linuxView('installing', { headline: 'Setting up this computer… This takes a few minutes. Keep Möbius open.' }))
  check('Linux: while it is set up there is nothing to press, and the screen doesn’t look again meanwhile',
    [adding.progress, adding.button, adding.steps, await linuxLooks()],
    [true, null, ['done', 'current', '-'], []])
  const again = await linuxStep(linuxView('log-in-again', { headline: 'Almost ready: log out of this computer and back in, then open Möbius again.',
    checks: LINUX_CHECKS.map((item, index) => ({ ...item, state: index === 1 ? 'wait' : 'ok', value: index === 1 ? 'From your next login' : 'Installed' })) }))
  check('Linux: access that counts from the next login asks for that login only', [again.button, again.checks[1]], [null, 'check wait'])
  const stuck = await linuxStep(linuxView('blocked', { headline: 'This computer doesn’t have room for a new workspace.', failure: true, checks: LINUX_CHECKS,
    detail: 'A workspace needs 16 GB free in your home folder, and it has 9 GB. Free up some space.' }))
  check('Linux: something only the person can fix has no Set up, and the screen looks again when its window comes back',
    [stuck.failure, stuck.button, await linuxLooks()],
    [true, null, [['linuxSetup', 'check']]])
  await run(`window.push(${JSON.stringify(linuxState(null))})`)
  await settle()
  check('Linux: a computer that has everything shows New workspace instead of the card',
    await run(`['linux-setup', 'new-local'].map((id) => document.getElementById(id).checkVisibility())`), [false, true])

  // What a workspace is kept apart by: its own virtual machine on a Mac and on
  // Linux, where that machine's own firewall does part of it; only WSL's
  // settings on Windows, which the start screen doesn't call private.
  const drives = [{ name: 'C:', freeGib: 3, enough: false }, { name: 'D:', freeGib: 120, enough: true },
    { name: 'E:', freeGib: 400, enough: true }]
  const { userAgent } = await tab('Browser.getVersion')
  for (const [on, agent] of [['a Mac', 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)'],
    ['Windows', 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'], ['Linux', 'Mozilla/5.0 (X11; Linux x86_64)']]) {
    await tab('Emulation.setUserAgentOverride', { userAgent: agent })
    await load(600, drivesState(drives, 'D:'))
    await run(`document.getElementById('new-local').click()`)
    const said = await run(`[document.getElementById('local-subtitle').textContent.includes('private'),
      document.getElementById('new-local-boundary').checkVisibility()]`)
    check(`On ${on} the start screen says how far a workspace is kept apart`, said, [on !== 'Windows', on !== 'a Mac'])
  }
  await tab('Emulation.setUserAgentOverride', { userAgent })

  // Windows with WSL: New workspace chooses a drive, and only one with room.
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

  // The space is measured again every few seconds: in both pickers a drive
  // keeps its focus, and a press under way, through a refresh.
  const room = (free) => drives.map((drive) => drive.name === 'E:' ? { ...drive, ...free } : drive)
  const pickers = [
    ['The setup’s picker', '#wsl-drives', (list) => wslState(partialView({ drives: { needsGib: 16, suggested: 'D:', drives: list } }))],
    ['New workspace’s picker', '#new-local-drives', (list) => drivesState(list, 'D:')],
  ]
  for (const [picker, list, showing] of pickers) {
    const refresh = async (free) => {
      await run(`window.push(${JSON.stringify(showing(room(free)))})`)
      await settle()
    }
    const open = async () => {
      await load(600, showing(drives))
      if (list === '#new-local-drives') await run(`document.getElementById('new-local').click()`)
      await settle()
    }
    const onE = `document.querySelector('${list} .drive:nth-child(3)')`
    const nameOf = (drive) => run(`${drive}?.querySelector?.('.drive-name')?.textContent ?? null`)
    const chosen = () => nameOf(`document.querySelector('${list} [aria-checked="true"]')`)
    for (const [what, free] of [['an unchanged', {}], ['a changed', { freeGib: 398 }]]) {
      await open()
      await run(`${onE}.focus()`)
      await refresh(free)
      check(`${picker} keeps the focus on E: through ${what} refresh, with D: chosen`,
        [await nameOf('document.activeElement'), await chosen()], ['E:', 'D:'])
      await open()
      const point = await run(`(() => { const box = ${onE}.getBoundingClientRect(); return [box.x + box.width / 2, box.y + box.height / 2] })()`)
      await mouse('mouseMoved', point)
      await mouse('mousePressed', point)
      await refresh(free)
      await mouse('mouseReleased', point)
      await settle()
      check(`${picker} chooses E: when ${what} refresh lands between press and release`, await chosen(), 'E:')
    }
    await open()
    await run(`${onE}.focus()`)
    await refresh({ freeGib: 9, enough: false })
    check(`${picker} moves the focus to the chosen drive once the focused one has no room`,
      await nameOf('document.activeElement'), 'D:')
  }

  // The note about a shared link's app that waits for a workspace.
  const waiting = { ...state(0), local: [], localAvailable: false, sharedApp: 'pages', sharedAppAsks: true }
  const own = { id: 'o', name: 'Home', url: 'https://home.example/', status: 'running', kind: 'owned' }
  const theirs = { ...own, id: 't', name: 'Team', kind: 'shared' }
  const choose = 'Choose where to open the app you were sent.'
  const needsOwn = 'The app you were sent needs a workspace of your own.'
  for (const [name, change, expected] of [
    ['Asks where to open a shared app', { workspaces: [own, theirs] }, choose],
    ['Says a shared app needs a workspace of your own', { workspaces: [theirs] }, needsOwn],
    ['Says so with no workspaces at all', {}, needsOwn],
    ['Says nothing before the app has looked', { workspaces: [own], sharedAppAsks: false }, null],
    ['Says nothing while the list loads', { busy: true }, null],
    ['Says nothing when the list failed to load', { error: 'network' }, null],
    ['Says nothing without a shared app', { workspaces: [own], sharedApp: null }, null],
  ]) {
    await load(1000, { ...waiting, ...change })
    check(name, await run(`(() => { const note = document.getElementById('shared-app'); return note.hidden ? null : note.textContent })()`), expected)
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
