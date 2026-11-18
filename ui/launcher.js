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

function render(state) {
  if (!state) return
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
  $('loading').hidden = !state.busy
  $('empty').hidden = state.busy || !!message || state.workspaces.length > 0

  const list = $('list')
  list.replaceChildren(...state.workspaces.map(row))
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
window.addEventListener('focus', () => {
  if (!$('workspaces').hidden) window.desktop.refresh()
})

window.desktop.onState(render)
window.desktop.state().then(render)
