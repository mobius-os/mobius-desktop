const { test } = require('node:test')
const assert = require('node:assert/strict')
const { EventEmitter } = require('node:events')
const { createDictation } = require('../src/dictation')

function fakeNative({ available = true } = {}) {
  const native = {
    listeners: [],
    stops: 0,
    available: () => available,
    start(listener) { native.listeners.push(listener) },
    stop() { native.stops += 1 },
  }
  return native
}

function fakePage() {
  const page = new EventEmitter()
  page.sent = []
  page.destroyed = false
  page.isDestroyed = () => page.destroyed
  page.send = (channel, update) => page.sent.push({ channel, ...update })
  return page
}

test('speech reaches the page under the session it started', () => {
  const native = fakeNative()
  const dictation = createDictation(native)
  const page = fakePage()
  dictation.start(page, 7)
  native.listeners[0]('text', 'hello')
  native.listeners[0]('text', 'hello there')
  native.listeners[0]('end', 'blocked')
  native.listeners[0]('text', 'late')

  assert.deepEqual(page.sent, [
    { channel: 'native:dictation', session: 7, type: 'text', text: 'hello' },
    { channel: 'native:dictation', session: 7, type: 'text', text: 'hello there' },
    { channel: 'native:dictation', session: 7, type: 'end', error: 'blocked' },
  ])
  assert.equal(page.listenerCount('destroyed'), 0, 'an ended session lets go of the page')
})

test('a new session silences the one it replaces', () => {
  const native = fakeNative()
  const dictation = createDictation(native)
  const page = fakePage()
  dictation.start(page, 1)
  dictation.start(page, 2)
  native.listeners[0]('text', 'old words')
  native.listeners[1]('text', 'new words')

  assert.equal(native.stops, 1)
  assert.deepEqual(page.sent.map((update) => update.session), [2])
})

test('reloading or closing the page stops listening; staying on it does not', () => {
  const native = fakeNative()
  const dictation = createDictation(native)
  const page = fakePage()
  dictation.start(page, 1)
  page.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true })
  page.emit('did-start-navigation', { isMainFrame: false, isSameDocument: false })
  assert.equal(native.stops, 0)
  page.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false })
  assert.equal(native.stops, 1)

  dictation.start(page, 2)
  page.emit('destroyed')
  assert.equal(native.stops, 2)
})

test('only the page that is listening can stop it', () => {
  const native = fakeNative()
  const dictation = createDictation(native)
  const listening = fakePage()
  dictation.start(listening, 1)
  dictation.stop(fakePage())
  assert.equal(native.stops, 0)
  dictation.stop(listening)
  assert.equal(native.stops, 1)
})

test('without the Mac module there is no dictation', () => {
  assert.equal(createDictation(null).available(), false)
  assert.equal(createDictation(fakeNative({ available: false })).available(), false)
  assert.equal(createDictation({ available() { throw new Error('broken') } }).available(), false)
  assert.equal(createDictation(fakeNative()).available(), true)
})
