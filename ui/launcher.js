const $ = (id) => document.getElementById(id)

const ERRORS = {
  network: "Couldn't reach Möbius. Check your connection and try again.",
  signin: "Sign-in didn't work. Please try again.",
  denied: 'Sign-in was cancelled on mobius.you.',
  browser: "Couldn't open your browser for Google sign-in. Is a web browser installed?",
  workspaces: "Couldn't load your workspaces. Please try again.",
  expired: 'You were signed out. Please sign in again.',
}
const STATUS = { starting: 'Starting', stopped: 'Stopped', failed: 'Failed' }
const LOCAL_STATUS = {
  creating: 'Setting up',
  starting: 'Starting',
  running: 'Running',
  resizing: 'Resizing',
  stopping: 'Stopping',
  stopped: 'Stopped',
  deleting: 'Deleting',
  failed: "Didn't work",
}
const BUSY = new Set(['creating', 'starting', 'resizing', 'stopping', 'deleting'])

// Each list's rows as last drawn, by the list's element: workspace id to
// { shown, node }, `shown` being what the row was drawn from.
const drawn = new WeakMap()

// Draws again only the rows whose workspace changed, and leaves every other
// row's element in place. The app sends its state often (a refresh each time
// the window comes forward, which the first click into it does, and each step
// of another workspace's start): a row replaced or moved between a button's
// press and its release would lose that click.
function redraw(list, items, makeRow) {
  const before = drawn.get(list) || new Map()
  const after = new Map()
  const nodes = items.map((item) => {
    const shown = JSON.stringify(item)
    const kept = before.get(item.id)
    const node = kept && kept.shown === shown ? kept.node : makeRow(item)
    after.set(item.id, { shown, node })
    return node
  })
  drawn.set(list, after)
  // Changed rows take their old row's place, and gone ones leave...
  for (const [id, old] of before) {
    const now = after.get(id)
    if (!now) old.node.remove()
    else if (now.node !== old.node) old.node.replaceWith(now.node)
  }
  // ...so only new rows, or a changed order, put anything in place.
  nodes.forEach((node, index) => {
    const at = list.children[index]
    if (at !== node) list.insertBefore(node, at || null)
  })
}

// Where the last press began. A click goes to what its press and release
// have in common, so a button that moved between them sends its click to the
// row around it instead.
let pressedOn = null
document.addEventListener('pointerdown', (event) => { pressedOn = event.target }, true)

// The sizes a new local workspace may take on this computer, from the app.
let sizeBounds = null
// The local workspace the Resize form is open for, if any: { id, size } with
// the size it opened at, and whether saving restarts it, as the form said
// when it opened.
let resizing = null

function render(state) {
  if (!state) return
  // None where workspaces aren't given a size (WSL on Windows): the form doesn't ask.
  sizeBounds = state.localSizes || null
  const signedIn = state.screen === 'workspaces'
  $('start').hidden = signedIn
  $('workspaces').hidden = !signedIn

  const message = state.errorMessage || ERRORS[state.error] || null
  if (!signedIn) {
    $('start-shared-app').hidden = !state.sharedApp
    $('sign-in').disabled = state.busy
    const where = state.busy ? state.signInWhere : null
    $('sign-in').textContent = !state.busy ? 'Sign in with Möbius'
      : where === 'browser' ? 'Waiting for your browser…' : 'Signing in…'
    $('waiting').hidden = !where
    $('waiting-text').textContent = where === 'browser'
      ? 'Continue with Google in your browser, then come back here.'
      : 'Finish signing in in the Möbius window.'
    $('other-account').hidden = state.busy
    $('start-error').hidden = !message
    $('start-error').textContent = message || ''
    return
  }

  $('name').textContent = state.account?.name || ''
  $('email').textContent = state.account?.email || ''
  $('list-error').hidden = !message
  $('list-error').textContent = message || ''
  const local = state.local || []
  const own = local.length > 0 || state.workspaces.some((item) => item.kind !== 'shared')
  $('shared-app').hidden = !state.sharedApp || !state.sharedAppAsks || state.busy || !!message
  $('shared-app').textContent = own
    ? 'Choose where to open the app you were sent.'
    : 'The app you were sent needs a workspace of your own.'
  $('loading').hidden = !state.busy
  $('empty').hidden = state.busy || !!message || state.workspaces.length > 0 || local.length > 0

  redraw($('list'), state.workspaces, row)

  $('local').hidden = !state.localAvailable && local.length === 0 && !state.wslSetup
  renderWslSetup(state.wslSetup)
  renderLinuxSetup(state.linuxSetup)
  // An open form stays authoritative: a refresh must not offer New workspace
  // again, which would reset the sizes being chosen.
  // While the computer is set up (WSL, or Linux), New workspace waits for it.
  $('new-local').hidden = !state.localAvailable || !!state.wslSetup || !!state.linuxSetup || !$('new-local-form').hidden
  driveChoice = state.localDrives || null
  renderDrives()
  $('local-error').hidden = !state.localError
  $('local-error').textContent = state.localError || ''
  redraw($('local-list'), local, localRow)
  updateResize(local)
}

// A bar in one part per step: the ones behind are full, the one under way moves.
// It is named after its workspace, so two busy ones can be told apart.
function stepsBar(name, at, names) {
  const bar = document.createElement('div')
  bar.className = 'steps'
  bar.setAttribute('role', 'progressbar')
  bar.setAttribute('aria-label', name)
  bar.setAttribute('aria-valuemin', '0')
  bar.setAttribute('aria-valuemax', String(names.length))
  bar.setAttribute('aria-valuenow', String(at))
  bar.setAttribute('aria-valuetext', `Step ${at + 1} of ${names.length}: ${names[at]}`)
  bar.append(...names.map((name, index) => {
    const part = document.createElement('span')
    part.className = index < at ? 'step done' : index === at ? 'step current' : 'step'
    part.title = name
    return part
  }))
  return bar
}

// Windows: setting up WSL, step by step (local::setup::SetupView): check this
// PC, choose the drive workspaces go on, install or finish installing,
// restart, then reopen. Something of WSL that's there but not working can be
// removed to start over. What each step offers is decided by the app; the
// buttons only ask for it.
const BY_YOURSELF = 'You can also add it yourself: turn on Virtual Machine Platform in “Turn Windows features on or off” and install Windows Subsystem for Linux from the Microsoft Store, or run “wsl --install --no-distribution” in PowerShell as administrator. Then restart Windows and open Möbius again.'
// Which of the four steps each of the app's steps is at (removing has none).
const WIZARD_AT = { checking: 0, blocked: 0, setup: 1, installing: 2, restart: 3, ready: 4 }
const CHECK_MARK = { ok: '✓', bad: '✕', unknown: '?', wait: '…' }
let wslSetup = null
let wslChoice = null
let wslDrive = null

// A setup's steps, the one at `at` under way.
function markSteps(list, at) {
  list.querySelectorAll('li').forEach((item, index) => {
    item.className = index < at ? 'done' : index === at ? 'current' : ''
    if (index === at) item.setAttribute('aria-current', 'step')
    else item.removeAttribute('aria-current')
  })
}

// What the app found on this computer (local::setup::CheckView), a line each.
function renderChecks(list, checks) {
  list.hidden = checks.length === 0
  list.replaceChildren(...checks.map((check) => {
    const item = document.createElement('li')
    item.className = `check ${check.state}`
    const mark = document.createElement('span')
    mark.className = 'check-mark'
    mark.setAttribute('aria-hidden', 'true')
    mark.textContent = CHECK_MARK[check.state] || ''
    const label = document.createElement('span')
    label.textContent = check.label
    const value = document.createElement('span')
    value.className = 'check-value'
    value.textContent = check.value
    item.append(mark, label, value)
    return item
  }))
}

function renderWslSetup(setup) {
  wslSetup = setup || null
  $('wsl-setup').hidden = !setup
  if (!setup) return
  const step = setup.step
  const at = WIZARD_AT[step]
  $('wsl-steps').hidden = at === undefined
  markSteps($('wsl-steps'), at)
  $('wsl-setup-text').textContent = setup.headline
  $('wsl-setup-detail').hidden = !setup.detail
  $('wsl-setup-detail').textContent = setup.detail || ''
  $('wsl-setup-detail').classList.toggle('failed-detail', !!setup.failure)
  $('wsl-setup-progress').hidden = !['checking', 'installing', 'removing'].includes(step)

  // The checklist, while there's something to decide or fix.
  const checks = ['blocked', 'setup', 'restart'].includes(step) ? setup.checks : []
  renderChecks($('wsl-checks'), checks)

  // Choosing the drive: one with room, or Install can't be pressed.
  wslChoice = step === 'setup' ? setup.drives || null : null
  $('wsl-drive-section').hidden = !wslChoice
  if (wslChoice) {
    wslDrive = renderDriveList($('wsl-drives'), $('wsl-drives-none'), wslChoice, wslDrive, (name) => {
      wslDrive = name
      renderWslSetup(wslSetup)
    })
  }

  const button = $('wsl-setup-button')
  const label = step === 'setup' ? setup.installLabel
    : step === 'restart' ? 'Restart now'
    : step === 'ready' ? 'Reopen Möbius' : null
  button.hidden = !label
  button.textContent = label || ''
  button.disabled = step === 'setup' && (!setup.systemRoomy || (!!wslChoice && !wslDrive))
  $('wsl-remove').hidden = !setup.canRemove
  $('wsl-check').hidden = !['blocked', 'setup', 'restart'].includes(step)

  const hint = step === 'setup'
    // After a failure (not one of space, which the card says how to fix), or
    // when the space can't be measured, the way by hand.
    ? (setup.failure && (setup.systemRoomy || setup.spaceUnknown) ? BY_YOURSELF : 'Windows asks for your permission first. Installing takes a few minutes, then Windows needs a restart.')
    : step === 'restart' ? 'Save your work in other apps first.'
    : step === 'installing' ? 'If Windows asks for permission, choose Yes.'
    : null
  $('wsl-setup-hint').hidden = !hint
  $('wsl-setup-hint').textContent = hint || ''
}

$('wsl-setup-button').addEventListener('click', () => {
  const step = wslSetup?.step
  if (step === 'setup') {
    if ($('wsl-setup-button').disabled) return
    // Until the app says what happened: one prompt from Windows per click.
    $('wsl-setup-button').disabled = true
    window.desktop.wsl('install', wslChoice ? wslDrive : null)
  } else if (step === 'restart') {
    window.desktop.wsl('restart-windows')
  } else if (step === 'ready') {
    window.desktop.wsl('reopen')
  }
})
// Asked first, in a dialog of the app's own.
$('wsl-remove').addEventListener('click', () => window.desktop.wsl('remove'))
$('wsl-check').addEventListener('click', () => window.desktop.wsl('check'))

// Linux: what this computer needs before it can host a workspace, and adding
// it (local::linux::SetupView). The app decides and words all of it. While the
// card shows, the app looks at the computer again every few seconds and as
// soon as the window comes back, so what's fixed elsewhere shows by itself.
const LINUX_AT = { checking: 0, blocked: 0, setup: 1, installing: 1, 'log-in-again': 1 }
let linuxSetup = null

function renderLinuxSetup(setup) {
  linuxSetup = setup || null
  $('linux-setup').hidden = !setup
  if (!setup) return
  markSteps($('linux-steps'), LINUX_AT[setup.step])
  $('linux-setup-text').textContent = setup.headline
  $('linux-setup-detail').hidden = !setup.detail
  $('linux-setup-detail').textContent = setup.detail || ''
  $('linux-setup-detail').classList.toggle('failed-detail', setup.failure)
  $('linux-setup-progress').hidden = !['checking', 'installing'].includes(setup.step)
  renderChecks($('linux-checks'), setup.checks)
  $('linux-setup-button').hidden = setup.step !== 'setup'
  $('linux-setup-button').disabled = false
  $('linux-setup-hint').hidden = !setup.hint
  // Only when it changes: writing the same again, at every look at the
  // computer, would drop the selection of whoever copies the command from it.
  if ($('linux-setup-hint').textContent !== (setup.hint || '')) $('linux-setup-hint').textContent = setup.hint || ''
}

$('linux-setup-button').addEventListener('click', () => {
  // Until the app says what happened: one password prompt per click.
  $('linux-setup-button').disabled = true
  window.desktop.linuxSetup('install')
})
const checkLinux = () => { if (linuxSetup && linuxSetup.step !== 'installing') window.desktop.linuxSetup('check') }
setInterval(checkLinux, 5000)
window.addEventListener('focus', checkLinux)

// The free space is measured each time the app sends its state: asked for
// again every few seconds while it decides something on screen (the WSL
// setup's drive and room on Windows' drive, or New workspace's drive), and as
// soon as the window comes back, so freeing space elsewhere shows here
// without pressing anything.
function spaceMatters() {
  const choosingDrive = !!driveChoice && !$('new-local-form').hidden
  return wslSetup?.step === 'setup' || choosingDrive
}
const checkSpace = () => window.desktop.wsl('check-space')
setInterval(() => { if (spaceMatters()) checkSpace() }, 5000)
window.addEventListener('focus', () => { if (spaceMatters()) checkSpace() })

function localRow(workspace) {
  const busy = BUSY.has(workspace.status)
  const item = document.createElement('li')
  item.className = 'local-item'
  if (!busy) {
    item.tabIndex = 0
    item.setAttribute('role', 'button')
  } else {
    item.classList.add('busy')
  }
  const badge = document.createElement('span')
  badge.className = 'badge local-badge'
  badge.textContent = (workspace.name.trim()[0] || 'M').toUpperCase()
  const info = document.createElement('div')
  info.className = 'info'
  const title = document.createElement('div')
  title.className = 'title'
  title.textContent = workspace.name
  const detail = document.createElement('div')
  detail.className = !workspace.detail ? 'url' : workspace.status === 'failed' ? 'url detail failed-detail' : 'url detail'
  detail.textContent = workspace.detail || workspace.url.replace(/^http:\/\//, '').replace(/\/$/, '')
  info.append(title, detail)
  if (busy && workspace.steps) {
    const { at, names } = workspace.steps
    // Every step's line is laid out in the same place and only the one under
    // way is shown, so the row is as tall as its longest step at this width
    // from the first step on: a new step never moves the rows below it (a
    // button moved between press and release would lose its click).
    detail.classList.add('step-lines')
    detail.replaceChildren(...names.map((name, index) => {
      const line = document.createElement('span')
      line.className = index === at ? 'step-line' : 'step-line hidden'
      line.textContent = `Step ${index + 1} of ${names.length}: ${name}…`
      return line
    }))
    info.append(stepsBar(workspace.name, at, names))
  }
  if (workspace.setupCode) info.append(setupCode(workspace))
  else if (workspace.setupUnknown) info.append(setupUnknown(workspace))
  const status = document.createElement('span')
  status.className = `status ${workspace.status}`
  status.textContent = LOCAL_STATUS[workspace.status] || ''
  item.append(badge, info, status)

  if (!busy) {
    const actions = document.createElement('div')
    actions.className = 'actions'
    const action = (label, name) => {
      const button = document.createElement('button')
      button.type = 'button'
      button.className = 'ghost small'
      button.textContent = label
      button.addEventListener('click', (event) => {
        event.stopPropagation()
        window.desktop.local(workspace.id, name)
      })
      actions.append(button)
    }
    // A start that failed can leave its machine running: it can be stopped
    // too, which on Windows makes room for another workspace.
    if (workspace.running || workspace.status === 'running') action('Stop', 'stop')
    if (workspace.status !== 'running') action('Start', 'start')
    // Only once Lima has said how big it is: Resize starts from that.
    if (workspace.size) {
      const resize = document.createElement('button')
      resize.type = 'button'
      resize.className = 'ghost small'
      resize.textContent = 'Resize'
      resize.addEventListener('click', (event) => {
        event.stopPropagation()
        openResize(workspace)
      })
      actions.append(resize)
    }
    action('Delete', 'delete')
    item.append(actions)
    const open = () => window.desktop.local(workspace.id, 'open')
    item.addEventListener('click', () => {
      // A press that began on a button and ended off it (the row moved under
      // the pointer) lands here: it never means Open.
      if (pressedOn?.closest?.('button')) return
      open()
    })
    item.addEventListener('keydown', (event) => {
      if (event.target === item && (event.key === 'Enter' || event.key === ' ')) {
        event.preventDefault()
        open()
      }
    })
  }
  return item
}

// Möbius creates the workspace's owner only with this one-time code.
function setupCode(workspace) {
  const box = document.createElement('div')
  box.className = 'setup-code'
  const line = document.createElement('div')
  line.className = 'setup-code-line'
  const label = document.createElement('span')
  label.textContent = 'Setup code'
  const code = document.createElement('code')
  code.textContent = workspace.setupCode
  code.addEventListener('click', (event) => event.stopPropagation())
  const copy = document.createElement('button')
  copy.type = 'button'
  copy.className = 'ghost small'
  copy.textContent = 'Copy'
  copy.addEventListener('click', (event) => {
    event.stopPropagation()
    window.desktop.local(workspace.id, 'copy-setup-code')
    copy.textContent = 'Copied'
  })
  copy.addEventListener('keydown', (event) => event.stopPropagation())
  line.append(label, code, copy)
  const hint = document.createElement('p')
  hint.className = 'hint'
  hint.textContent = 'Open the workspace and enter this code to create your account. It works once.'
  box.append(line, hint)
  return box
}

// Möbius didn't say whether the workspace has its owner, or its code couldn't
// be read: it doesn't open by itself until that is known.
function setupUnknown(workspace) {
  const box = document.createElement('div')
  box.className = 'setup-code'
  const line = document.createElement('div')
  line.className = 'setup-code-line'
  const text = document.createElement('span')
  text.textContent = "Couldn't check whether this workspace has its account yet."
  const retry = document.createElement('button')
  retry.type = 'button'
  retry.className = 'ghost small'
  retry.textContent = 'Check again'
  retry.addEventListener('click', (event) => {
    event.stopPropagation()
    window.desktop.local(workspace.id, 'check-setup')
    retry.textContent = 'Checking…'
    retry.disabled = true
  })
  retry.addEventListener('keydown', (event) => event.stopPropagation())
  line.append(text, retry)
  box.append(line)
  return box
}

function row(workspace) {
  const item = document.createElement('li')
  item.tabIndex = 0
  item.setAttribute('role', 'button')
  const badge = document.createElement('span')
  badge.className = 'badge'
  badge.textContent = (workspace.name.trim()[0] || 'M').toUpperCase()
  const info = document.createElement('div')
  info.className = 'info'
  const title = document.createElement('div')
  title.className = 'title'
  title.textContent = workspace.name
  const url = document.createElement('div')
  url.className = 'url'
  url.textContent = workspace.url.replace(/^https:\/\//, '').replace(/\/$/, '')
  info.append(title, url)
  item.append(badge, info)
  if (STATUS[workspace.status]) {
    const status = document.createElement('span')
    status.className = `status ${workspace.status}`
    status.textContent = STATUS[workspace.status]
    item.append(status)
  }
  const chevron = document.createElement('span')
  chevron.className = 'chevron'
  chevron.textContent = '›'
  item.append(chevron)
  const open = () => window.desktop.open(workspace.url)
  item.addEventListener('click', open)
  item.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault()
      open()
    }
  })
  return item
}

$('sign-in').addEventListener('click', () => window.desktop.signIn(false))
$('other-account').addEventListener('click', () => window.desktop.signIn(true))
$('cancel').addEventListener('click', () => window.desktop.cancelSignIn())
$('sign-out').addEventListener('click', () => window.desktop.signOut())
$('website').addEventListener('click', () => window.desktop.openWebsite())
// Sets one size slider to its preset and the limits this computer allows, and
// marks the ends of its scale. The number field above the slider shows its
// value and takes an exact one: a wide range has more whole values than a drag
// can land on. `unit` is appended to each end of the scale (e.g. ' GB').
function prepareResource(id, bound, unit) {
  const input = $(id)
  const entry = $(`${id}-value`)
  if (!bound) return
  const suffix = unit || ''
  for (const field of [input, entry]) {
    field.min = bound.min
    field.max = bound.max
  }
  input.value = bound.default
  entry.value = input.value
  $(`${id}-min`).textContent = `${bound.min}${suffix}`
  $(`${id}-max`).textContent = `${bound.max}${suffix}`
  input.oninput = () => { entry.value = input.value }
  // The slider follows each valid value as it is typed. A value outside the
  // limits is left for the form's own check to point out on Create, so a size
  // is never changed unseen; a cleared field gets the slider's value back.
  entry.oninput = () => {
    if (entry.value !== '' && entry.checkValidity()) input.value = entry.value
  }
  entry.onchange = () => {
    if (entry.value === '') entry.value = input.value
  }
}

const SIZED_HINT = $('new-local-hint').textContent
// Windows: WSL's processors and memory are shared by all its Linux machines.
const SHARED_HINT = 'It uses the processors and memory WSL gives Linux on this computer, and its disk grows as it fills. Its data stays on this computer. One workspace on this computer runs at a time. The first start downloads Linux and Möbius, which takes several minutes.'
if (!navigator.userAgent.includes('Mac')) $('new-local-name').value = 'My PC'
if (navigator.userAgent.includes('Linux')) {
  // A virtual machine of its own, as on a Mac, but one thing it's kept from
  // is refused from inside it (local/computer-guard.sh).
  $('new-local-boundary').textContent = 'It’s a virtual machine of its own that sees none of your files. Its own firewall keeps it from private services on this computer (localhost), which anything that got full control of that machine could turn off.'
  $('new-local-boundary').hidden = false
}
if (navigator.userAgent.includes('Windows')) {
  // A Mac gives each workspace a virtual machine of its own; WSL runs all its
  // distributions in one, whose root can still mount Windows' drives.
  $('local-subtitle').textContent = 'Workspaces this computer hosts, each in its own Linux distribution in WSL'
  $('new-local-boundary').hidden = false
}

// Windows: the drives a new workspace may go on, with their free space
// (local::DriveChoice), and the one chosen. A drive without room can't be
// chosen, and with none chosen Create can't be pressed; the app asks again
// as it creates (local::place_on).
let driveChoice = null
let chosenDrive = null

// Each drive list's buttons, by the list's element: drive name to { button, free }.
const driveButtons = new WeakMap()

function driveButton(name, choose) {
  const button = document.createElement('button')
  button.type = 'button'
  button.className = 'drive'
  button.setAttribute('role', 'radio')
  const label = document.createElement('span')
  label.className = 'drive-name'
  label.textContent = name
  const free = document.createElement('span')
  free.className = 'drive-free'
  button.append(label, free)
  button.addEventListener('click', () => choose(name))
  return { button, free }
}

// A list of drives to choose from (local::DriveChoice), each with its free
// space; one without room can't be chosen. The choice stands while its drive
// has room, otherwise the app's suggestion. Gives back the drive chosen.
// A drive keeps its button through every look at the space (every few seconds),
// so the focus and a press under way stay on it.
function renderDriveList(list, none, choice, chosen, choose) {
  const roomy = (name) => choice.drives.some((drive) => drive.name === name && drive.enough)
  if (!roomy(chosen)) chosen = choice.suggested || null
  const focused = list.contains(document.activeElement) ? document.activeElement : null
  const before = driveButtons.get(list) || new Map()
  const after = new Map(choice.drives.map((drive) => [drive.name, before.get(drive.name) || driveButton(drive.name, choose)]))
  driveButtons.set(list, after)
  for (const [name, { button }] of before) if (!after.has(name)) button.remove()
  choice.drives.forEach((drive, index) => {
    const { button, free } = after.get(drive.name)
    button.setAttribute('aria-checked', String(drive.name === chosen))
    button.disabled = !drive.enough
    free.textContent = drive.enough ? `${drive.freeGib} GB free` : `${drive.freeGib} GB free · needs ${choice.needsGib} GB`
    if (list.children[index] !== button) list.insertBefore(button, list.children[index] || null)
  })
  // Only a drive that went away or ran out of room gives the focus up.
  if (focused && (!focused.isConnected || focused.disabled)) list.querySelector('[aria-checked="true"]')?.focus()
  const nothing = !choice.drives.some((drive) => drive.enough)
  none.hidden = !nothing
  none.textContent =
    `No drive has the ${choice.needsGib} GB free a workspace needs. Free up space on one (Settings › System › Storage): this updates by itself.`
  return chosen
}

function renderDrives() {
  const choice = driveChoice
  $('new-local-drive-section').hidden = !choice
  $('new-local-create').disabled = false
  if (!choice) return
  chosenDrive = renderDriveList($('new-local-drives'), $('new-local-drives-none'), choice, chosenDrive, (name) => {
    chosenDrive = name
    renderDrives()
  })
  $('new-local-create').disabled = !chosenDrive
}

function openNewLocal() {
  // Sizes are seeded only when a closed form opens, never over a draft.
  if (!$('new-local-form').hidden) return
  closeResize()
  // Starts on the app's suggestion, and asks for each drive's space now.
  chosenDrive = driveChoice?.suggested || null
  renderDrives()
  if (driveChoice) checkSpace()
  if (sizeBounds) {
    prepareResource('new-local-cpus',
      { min: sizeBounds.min.cpus, max: sizeBounds.max.cpus, default: sizeBounds.default.cpus }, '')
    prepareResource('new-local-memory',
      { min: sizeBounds.min.memoryGib, max: sizeBounds.max.memoryGib, default: sizeBounds.default.memoryGib }, ' GB')
    prepareResource('new-local-disk',
      { min: sizeBounds.min.diskGib, max: sizeBounds.max.diskGib, default: sizeBounds.default.diskGib }, ' GB')
  }
  $('new-local-resources').hidden = !sizeBounds
  $('new-local-hint').textContent = sizeBounds ? SIZED_HINT : SHARED_HINT
  $('new-local-form').hidden = false
  $('new-local').hidden = true
  $('new-local-name').select()
}

function closeNewLocal() {
  $('new-local-form').hidden = true
  $('new-local').hidden = false
}

// Opens the Resize form at the workspace's present size. The limits are this
// computer's, widened to take in its present size, and the disk can't go below
// what it is: a disk grows but doesn't shrink. The app holds a size to the same
// limits (SizeBounds::for_resize in src-tauri/src/local/machine.rs).
function openResize(workspace) {
  if (resizing && resizing.id === workspace.id) return
  closeNewLocal()
  const now = workspace.size
  // Whether saving restarts it is settled here, with the label that says so,
  // and stays for as long as the form is open: no refresh can turn a press on
  // "Save" into a restart. If the machine starts meanwhile, the app refuses
  // and the row says to open Resize again (local::plan_resize).
  const restart = workspace.running === true
  resizing = { id: workspace.id, size: now, restart }
  const b = sizeBounds || { min: { cpus: 2, memoryGib: 4, diskGib: 16 }, max: now }
  const bound = (key, low) => ({
    min: Math.min(low, now[key]),
    max: Math.max(b.max[key], now[key]),
    default: now[key],
  })
  prepareResource('resize-local-cpus', bound('cpus', b.min.cpus), '')
  prepareResource('resize-local-memory', bound('memoryGib', b.min.memoryGib), ' GB')
  prepareResource('resize-local-disk', bound('diskGib', now.diskGib), ' GB')
  $('resize-local-title').textContent = `Resize “${workspace.name}”`
  // Its machine may run while the row says "Didn't work" (Möbius didn't answer
  // a start), so this follows the machine, not the row's status.
  $('resize-local-save').textContent = restart ? 'Save and restart' : 'Save'
  $('resize-local-hint').textContent = restart
    ? 'Saving stops this workspace, changes its size and starts it again, which takes a minute or two. Its chats, apps and files stay. The disk can grow but not shrink.'
    : 'The new size is used from its next start. Its chats, apps and files stay. The disk can grow but not shrink.'
  $('resize-local-form').hidden = false
  updateResize([workspace])
  $('resize-local-cpus').focus()
}

function closeResize() {
  resizing = null
  $('resize-local-form').hidden = true
}

// Closes the open Resize form when its workspace is gone or something is under way.
function updateResize(local) {
  if (resizing === null) return
  const workspace = local.find((item) => item.id === resizing.id)
  if (!workspace || BUSY.has(workspace.status)) closeResize()
}

// Keeps a size input a whole number within its limits.
function heldNumber(input, fallback) {
  const min = Number(input.min)
  const max = Number(input.max)
  const value = Math.round(Number(input.value))
  if (!Number.isFinite(value)) return fallback
  return Math.min(max, Math.max(min, value))
}

$('new-local').addEventListener('click', openNewLocal)
$('new-local-cancel').addEventListener('click', closeNewLocal)
$('new-local-form').addEventListener('submit', (event) => {
  event.preventDefault()
  if (driveChoice && !chosenDrive) return
  const d = sizeBounds ? sizeBounds.default : { cpus: 2, memoryGib: 6, diskGib: 64 }
  // Without sizes the app gives none (WSL): the defaults only fill the call.
  window.desktop.createLocal($('new-local-name').value, sizeBounds ? {
    cpus: heldNumber($('new-local-cpus'), d.cpus),
    memoryGib: heldNumber($('new-local-memory'), d.memoryGib),
    diskGib: heldNumber($('new-local-disk'), d.diskGib),
  } : d, driveChoice ? chosenDrive : null)
  closeNewLocal()
})
$('resize-local-cancel').addEventListener('click', closeResize)
$('resize-local-form').addEventListener('submit', (event) => {
  event.preventDefault()
  if (resizing === null) return
  const now = resizing.size
  // The size it opened at goes too: the app changes nothing if the workspace
  // isn't that size any more, so values left alone never undo a newer size.
  window.desktop.resizeLocal(resizing.id, {
    cpus: heldNumber($('resize-local-cpus'), now.cpus),
    memoryGib: heldNumber($('resize-local-memory'), now.memoryGib),
    diskGib: heldNumber($('resize-local-disk'), now.diskGib),
  }, now, resizing.restart)
  closeResize()
})
window.addEventListener('focus', () => {
  if (!$('workspaces').hidden) window.desktop.refresh()
})

window.desktop.onState(render)
window.desktop.state().then(render)
