// The mobius.you account API, the same one the Möbius phone app signs in with.
//
// Sign-in is OAuth with PKCE: the system browser opens the authorize page, which
// sends the browser back to AUTH_REDIRECT_URI with a one-time code. The app
// trades that code (and its verifier) for an app token. The token lists the
// account's workspaces and makes one-time web-session hand-offs, so a workspace
// opens already signed in.
//
// The app is its own client on mobius.you, "mobius-desktop". Its return address
// uses the app's own link scheme (its bundle id, registered on the computer as
// a link the app handles), so it never collides with the phone app's when both
// are installed on one Mac. It reports the computer's kind as its device
// platform: macos, windows or linux.

const crypto = require('node:crypto')

const MOBIUS_BASE_URL = 'https://www.mobius.you'
const CLIENT_ID = 'mobius-desktop'
const AUTH_CALLBACK_SCHEME = 'you.mobius.desktop'
const AUTH_REDIRECT_URI = `${AUTH_CALLBACK_SCHEME}://auth/callback`

/** The device platform mobius.you records for this computer. */
function devicePlatform(platform = process.platform) {
  if (platform === 'darwin') return 'macos'
  if (platform === 'win32') return 'windows'
  return 'linux'
}
const DEVICE_PLATFORM = devicePlatform()
const REQUEST_TIMEOUT_MS = 30_000

class AccountError extends Error {
  /** kind: "unauthorized" | "network" | "server" | "denied" | "invalid" */
  constructor(kind, message, code) {
    super(message || kind)
    this.kind = kind
    this.code = code
  }
}

const base64url = (buffer) => buffer.toString('base64url')

/** A fresh PKCE verifier, its S256 challenge, and a state value. */
function newPkce() {
  const verifier = base64url(crypto.randomBytes(48))
  const challenge = base64url(crypto.createHash('sha256').update(verifier).digest())
  const state = base64url(crypto.randomBytes(24))
  return { verifier, challenge, state }
}

// provider ("google", "apple" or "email") skips mobius.you's choices and goes
// straight to that sign-in; mobius.you shows the choices for any other value.
function authorizeUrl({ challenge, state }, { forceLogin = false, provider = null, baseUrl = MOBIUS_BASE_URL } = {}) {
  const url = new URL('/app/v1/authorize', baseUrl)
  url.searchParams.set('response_type', 'code')
  url.searchParams.set('client_id', CLIENT_ID)
  url.searchParams.set('redirect_uri', AUTH_REDIRECT_URI)
  url.searchParams.set('code_challenge', challenge)
  url.searchParams.set('code_challenge_method', 'S256')
  url.searchParams.set('state', state)
  if (forceLogin) url.searchParams.set('prompt', 'login')
  if (provider) url.searchParams.set('provider', provider)
  return url.toString()
}

function timingSafeEqualText(a, b) {
  const left = Buffer.from(String(a))
  const right = Buffer.from(String(b))
  return left.length === right.length && crypto.timingSafeEqual(left, right)
}

/**
 * Reads the authorize page's redirect. Returns { code } on success; throws
 * AccountError "denied" when the person backed out and "invalid" for a link
 * that isn't the answer to this sign-in (wrong address or state).
 */
function parseCallback(link, expectedState) {
  let url
  try {
    url = new URL(link)
  } catch {
    throw new AccountError('invalid')
  }
  if (`${url.protocol}//${url.host}${url.pathname}` !== AUTH_REDIRECT_URI) throw new AccountError('invalid')
  const state = url.searchParams.get('state')
  if (!state || !expectedState || !timingSafeEqualText(state, expectedState)) throw new AccountError('invalid')
  const error = url.searchParams.get('error')
  if (error) throw new AccountError(error === 'access_denied' ? 'denied' : 'server', null, error)
  const code = url.searchParams.get('code')
  if (!code) throw new AccountError('invalid')
  return { code }
}

class AccountService {
  constructor({ baseUrl = MOBIUS_BASE_URL, fetchImpl = globalThis.fetch } = {}) {
    this.baseUrl = baseUrl.replace(/\/+$/, '')
    this.fetch = fetchImpl
  }

  async #call(path, { method = 'GET', token, body } = {}) {
    const headers = { Accept: 'application/json' }
    if (token) headers.Authorization = `Bearer ${token}`
    if (body !== undefined) headers['Content-Type'] = 'application/json'
    let response
    try {
      response = await this.fetch(this.baseUrl + path, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body),
        // A redirect here means the wrong host: fail rather than follow it.
        redirect: 'manual',
        signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
      })
    } catch (error) {
      throw new AccountError('network', error?.message)
    }
    if (response.status === 401) throw new AccountError('unauthorized')
    let data = null
    try {
      data = await response.json()
    } catch {
      data = null
    }
    if (!response.ok) {
      throw new AccountError('server', data?.message, data?.error || `http_${response.status}`)
    }
    if (data === null || typeof data !== 'object') throw new AccountError('server', null, 'invalid_response')
    return data
  }

  /** { token, account: { id, email, name } } */
  async exchange(code, verifier, deviceName) {
    const data = await this.#call('/app/v1/token', {
      method: 'POST',
      body: {
        code,
        code_verifier: verifier,
        device: { name: deviceName, platform: DEVICE_PLATFORM },
        grant_type: 'authorization_code',
        client_id: CLIENT_ID,
        redirect_uri: AUTH_REDIRECT_URI,
      },
    })
    if (typeof data.token !== 'string' || !data.token) throw new AccountError('server', null, 'invalid_response')
    const account = data.account && typeof data.account === 'object' ? data.account : {}
    return {
      token: data.token,
      account: {
        id: String(account.id ?? ''),
        email: String(account.email ?? ''),
        name: String(account.name ?? ''),
      },
    }
  }

  /** [{ id, name, url, status, kind }] with https urls only. */
  async workspaces(token) {
    const data = await this.#call('/api/app/v1/workspaces', { token })
    const list = Array.isArray(data.workspaces) ? data.workspaces : []
    return list
      .filter((item) => item && typeof item.url === 'string' && workspaceOrigin(item.url))
      .map((item) => ({
        id: String(item.id ?? item.url),
        name: String(item.name || 'Möbius'),
        url: item.url,
        status: String(item.status || 'running'),
        kind: String(item.kind || 'owned'),
      }))
  }

  /** The first page that opens returnTo signed in: { url, headers }. */
  async webSession(token, returnTo) {
    const data = await this.#call('/app/v1/web-session', {
      method: 'POST',
      token,
      body: { return_to: returnTo },
    })
    if (typeof data.url !== 'string' || !data.url.startsWith(`${this.baseUrl}/`)) {
      throw new AccountError('server', null, 'invalid_response')
    }
    const headers = {}
    for (const [name, value] of Object.entries(data.headers || {})) {
      if (typeof value === 'string') headers[name] = value
    }
    return { url: data.url, headers }
  }

  async revoke(token) {
    await this.#call('/app/v1/revoke', { method: 'POST', body: { token } })
  }
}

/** "https://host[:port]" of a workspace address, or null when it isn't https. */
function workspaceOrigin(url) {
  try {
    const parsed = new URL(url)
    if (parsed.protocol !== 'https:' || parsed.username || parsed.password) return null
    return parsed.origin
  } catch {
    return null
  }
}

module.exports = {
  AccountError,
  AccountService,
  AUTH_CALLBACK_SCHEME,
  AUTH_REDIRECT_URI,
  devicePlatform,
  MOBIUS_BASE_URL,
  authorizeUrl,
  newPkce,
  parseCallback,
  workspaceOrigin,
}
