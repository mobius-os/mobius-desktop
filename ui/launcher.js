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
  stopping: 'Stopping',
  stopped: 'Stopped',
  deleting: 'Deleting',
  failed: "Didn't work",
}
const BUSY = new Set(['creating', 'starting', 'stopping', 'deleting'])

// The sizes a new local workspace may take on this computer, from the app.
let sizeBounds = null

function render(state) {
  if (!state) return
  if (state.localSizes) sizeBounds = state.localSizes
  const signedIn = state.screen === 'workspaces'
  $('start').hidden = signedIn
  $('workspaces').hidden = !signedIn

  const message = state.errorMessage || ERRORS[state.error] || null
  if (!signedIn) {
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
  $('loading').hidden = !state.busy
  $('empty').hidden = state.busy || !!message || state.workspaces.length > 0 || local.length > 0

  const list = $('list')
  list.replaceChildren(...state.workspaces.map(row))

  $('local').hidden = !state.localAvailable && local.length === 0
  // An open form stays authoritative: a refresh must not offer New workspace
  // again, which would reset the sizes being chosen.
  $('new-local').hidden = !state.localAvailable || !$('new-local-form').hidden
  $('local-error').hidden = !state.localError
  $('local-error').textContent = state.localError || ''
  $('local-list').replaceChildren(...local.map(localRow))
}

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
    if (workspace.status === 'running') action('Stop', 'stop')
    else action('Start', 'start')
    action('Delete', 'delete')
    item.append(actions)
    const open = () => window.desktop.local(workspace.id, 'open')
    item.addEventListener('click', open)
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

function openNewLocal() {
  // Sizes are seeded only when a closed form opens, never over a draft.
  if (!$('new-local-form').hidden) return
  if (sizeBounds) {
    prepareResource('new-local-cpus',
      { min: sizeBounds.min.cpus, max: sizeBounds.max.cpus, default: sizeBounds.default.cpus }, '')
    prepareResource('new-local-memory',
      { min: sizeBounds.min.memoryGib, max: sizeBounds.max.memoryGib, default: sizeBounds.default.memoryGib }, ' GB')
    prepareResource('new-local-disk',
      { min: sizeBounds.min.diskGib, max: sizeBounds.max.diskGib, default: sizeBounds.default.diskGib }, ' GB')
  }
  $('new-local-form').hidden = false
  $('new-local').hidden = true
  $('new-local-name').select()
}

function closeNewLocal() {
  $('new-local-form').hidden = true
  $('new-local').hidden = false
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
  const d = sizeBounds ? sizeBounds.default : { cpus: 2, memoryGib: 6, diskGib: 64 }
  window.desktop.createLocal($('new-local-name').value, {
    cpus: heldNumber($('new-local-cpus'), d.cpus),
    memoryGib: heldNumber($('new-local-memory'), d.memoryGib),
    diskGib: heldNumber($('new-local-disk'), d.diskGib),
  })
  closeNewLocal()
})
window.addEventListener('focus', () => {
  if (!$('workspaces').hidden) window.desktop.refresh()
})

window.desktop.onState(render)
window.desktop.state().then(render)
