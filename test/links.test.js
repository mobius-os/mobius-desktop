const test = require('node:test')
const assert = require('node:assert/strict')
const { navigationTarget, popupTarget, signInTarget } = require('../src/links')

const home = 'https://home.example.com'

test('the workspace and mobius.you stay in the app', () => {
  assert.equal(navigationTarget('https://home.example.com/chat/1', home), 'stay')
  assert.equal(navigationTarget('https://www.mobius.you/login', home), 'stay')
})

test('other sites and app links open outside', () => {
  assert.equal(navigationTarget('https://github.com/', home), 'external')
  assert.equal(navigationTarget('mailto:a@b.c', home), 'external')
  assert.equal(navigationTarget('https://home.example.com.evil.net/', home), 'external')
})

test('anything else is refused', () => {
  assert.equal(navigationTarget('file:///etc/passwd', home), 'block')
  assert.equal(navigationTarget('javascript:alert(1)', home), 'block')
})

test('blank and same-workspace pop-ups stay in the app; others open outside', () => {
  assert.equal(popupTarget('about:blank', home), 'child')
  assert.equal(popupTarget('', home), 'child')
  assert.equal(popupTarget('https://home.example.com/apps/x', home), 'child')
  assert.equal(popupTarget('https://docs.example.org', home), 'external')
  assert.equal(popupTarget('chrome://settings', home), 'block')
})

test('the sign-in window keeps mobius.you and Apple, catches its answer, and sends Google to the browser', () => {
  const at = (url) => signInTarget(url, 'https://www.mobius.you', 'you.mobius.desktop')
  assert.equal(at('https://www.mobius.you/?action=signin'), 'stay')
  assert.equal(at('https://www.mobius.you/app/v1/signin'), 'stay')
  assert.equal(at('https://mobius.you/signin/email'), 'stay')
  assert.equal(at('https://appleid.apple.com/auth/authorize?x=1'), 'stay')
  assert.equal(at('you.mobius.desktop://auth/callback?code=1&state=s'), 'callback')
  assert.equal(at('https://accounts.google.com/o/oauth2/v2/auth?x=1'), 'browser')
  assert.equal(at('https://github.com/mobius-os/mobius'), 'external')
  assert.equal(at('https://apple.com.evil.net/'), 'external')
  assert.equal(at('file:///etc/passwd'), 'block')
  assert.equal(at('javascript:alert(1)'), 'block')
})

test('a development stand-in for mobius.you may be plain http', () => {
  assert.equal(signInTarget('http://127.0.0.1:5000/signin', 'http://127.0.0.1:5000', 'you.mobius.desktop'), 'stay')
  assert.equal(signInTarget('http://example.com/', 'http://127.0.0.1:5000', 'you.mobius.desktop'), 'external')
})
