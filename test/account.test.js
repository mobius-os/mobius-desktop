const test = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const { AccountService, AUTH_REDIRECT_URI, authorizeUrl, devicePlatform, newPkce, parseCallback, workspaceOrigin } = require('../src/account')

test('the challenge is the S256 hash of the verifier', () => {
  const pkce = newPkce()
  assert.ok(pkce.verifier.length >= 43 && pkce.verifier.length <= 128)
  assert.equal(pkce.challenge, crypto.createHash('sha256').update(pkce.verifier).digest('base64url'))
})

test('the authorize page is the desktop client with PKCE', () => {
  const url = new URL(authorizeUrl({ challenge: 'c', state: 's' }, { forceLogin: true }))
  assert.equal(url.origin + url.pathname, 'https://www.mobius.you/app/v1/authorize')
  assert.equal(url.searchParams.get('client_id'), 'mobius-desktop')
  assert.equal(url.searchParams.get('redirect_uri'), AUTH_REDIRECT_URI)
  assert.equal(url.searchParams.get('code_challenge_method'), 'S256')
  assert.equal(url.searchParams.get('prompt'), 'login')
  assert.equal(url.searchParams.get('provider'), null)
})

test('a named provider goes straight to that sign-in', () => {
  const url = new URL(authorizeUrl({ challenge: 'c', state: 's' }, { provider: 'google' }))
  assert.equal(url.searchParams.get('provider'), 'google')
  assert.equal(url.searchParams.get('prompt'), null)
})

test('a callback is accepted only for this sign-in', () => {
  assert.deepEqual(parseCallback(`${AUTH_REDIRECT_URI}?code=abc&state=s1`, 's1'), { code: 'abc' })
  assert.throws(() => parseCallback(`${AUTH_REDIRECT_URI}?code=abc&state=other`, 's1'), { kind: 'invalid' })
  assert.throws(() => parseCallback('you.mobius.desktop://elsewhere?code=abc&state=s1', 's1'), { kind: 'invalid' })
  assert.throws(() => parseCallback(`${AUTH_REDIRECT_URI}?error=access_denied&state=s1`, 's1'), { kind: 'denied' })
})

test('workspace addresses must be https', () => {
  assert.equal(workspaceOrigin('https://a.example.com/x'), 'https://a.example.com')
  assert.equal(workspaceOrigin('http://a.example.com'), null)
  assert.equal(workspaceOrigin('https://u:p@a.example.com'), null)
})

function fakeFetch(routes) {
  const calls = []
  const fetchImpl = async (url, init) => {
    calls.push({ url, init })
    const [status, body] = routes[new URL(url).pathname] || [404, {}]
    return { status, ok: status >= 200 && status < 300, json: async () => body }
  }
  return { calls, fetchImpl }
}

test('exchange sends the code, verifier and device, and returns the token', async () => {
  const { calls, fetchImpl } = fakeFetch({ '/app/v1/token': [200, { token: 't', account: { email: 'a@b.c' } }] })
  const session = await new AccountService({ fetchImpl }).exchange('code', 'verifier', 'Mac (Möbius desktop)')
  assert.equal(session.token, 't')
  assert.equal(session.account.email, 'a@b.c')
  const body = JSON.parse(calls[0].init.body)
  assert.equal(body.grant_type, 'authorization_code')
  assert.equal(body.code_verifier, 'verifier')
  assert.deepEqual(body.device, { name: 'Mac (Möbius desktop)', platform: devicePlatform() })
  assert.equal(body.client_id, 'mobius-desktop')
  assert.equal(body.redirect_uri, 'you.mobius.desktop://auth/callback')
  assert.equal(calls[0].init.redirect, 'manual')
})

test('a 401 means signed out', async () => {
  const { fetchImpl } = fakeFetch({ '/api/app/v1/workspaces': [401, { error: 'invalid_token' }] })
  await assert.rejects(new AccountService({ fetchImpl }).workspaces('t'), { kind: 'unauthorized' })
})

test('the workspace list keeps https workspaces only', async () => {
  const { calls, fetchImpl } = fakeFetch({ '/api/app/v1/workspaces': [200, { workspaces: [
    { id: 1, name: 'Home', url: 'https://home.example.com', status: 'running' },
    { id: 2, name: 'Bad', url: 'javascript:alert(1)' },
  ] }] })
  const list = await new AccountService({ fetchImpl }).workspaces('t')
  assert.deepEqual(list.map((w) => w.name), ['Home'])
  assert.equal(calls[0].init.headers.Authorization, 'Bearer t')
})

test('a web session must start on mobius.you', async () => {
  const good = fakeFetch({ '/app/v1/web-session': [200, { url: 'https://www.mobius.you/app/v1/web-session/consume', headers: { 'X-Code': 'c' } }] })
  assert.deepEqual(await new AccountService({ fetchImpl: good.fetchImpl }).webSession('t', 'https://home.example.com/'),
    { url: 'https://www.mobius.you/app/v1/web-session/consume', headers: { 'X-Code': 'c' } })
  const bad = fakeFetch({ '/app/v1/web-session': [200, { url: 'https://evil.example/consume' }] })
  await assert.rejects(new AccountService({ fetchImpl: bad.fetchImpl }).webSession('t', 'https://home.example.com/'), { kind: 'server' })
})

test('signs in as the desktop client with its own return address', () => {
  assert.equal(AUTH_REDIRECT_URI, 'you.mobius.desktop://auth/callback')
})

test('the device platform names the kind of computer', () => {
  assert.equal(devicePlatform('darwin'), 'macos')
  assert.equal(devicePlatform('win32'), 'windows')
  assert.equal(devicePlatform('linux'), 'linux')
})
