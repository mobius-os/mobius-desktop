const test = require('node:test')
const assert = require('node:assert/strict')
const { navigationTarget, popupTarget } = require('../src/links')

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
