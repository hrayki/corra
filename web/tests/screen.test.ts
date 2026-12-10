import assert from 'node:assert/strict'
import test from 'node:test'
import { canLeaveSetup, screenOf, type ScreenInputs } from '../src/lib/screen.ts'

const at = (i: Partial<ScreenInputs>): ScreenInputs => ({ hub: 'checking', local: false, offline: false, setupOpen: false, ...i })

test('Desktop without a hub leaves setup once its local runner comes up', () => {
  assert.equal(screenOf(at({ hub: 'unset' })), 'setup')
  assert.equal(screenOf(at({ hub: 'unset', local: true })), 'ready')
})

test('an unreachable hub is usable through the local runner', () => {
  assert.equal(screenOf(at({ hub: 'unreachable' })), 'unreachable')
  assert.equal(screenOf(at({ hub: 'unreachable', local: true })), 'ready')
  assert.equal(screenOf(at({ hub: 'checking', local: true })), 'ready')
  assert.equal(screenOf(at({ hub: 'checking' })), 'loading')
})

test('signing in wins over the local runner until the person chooses offline', () => {
  assert.equal(screenOf(at({ hub: 'signin', local: true })), 'signin')
  assert.equal(screenOf(at({ hub: 'signin', local: true, offline: true })), 'ready')
})

test('setup opened by hand can go back only to a screen worth going back to', () => {
  assert.equal(screenOf(at({ hub: 'open', setupOpen: true })), 'setup')
  assert.ok(canLeaveSetup(at({ hub: 'open', setupOpen: true })))
  assert.ok(canLeaveSetup(at({ hub: 'unreachable', setupOpen: true })))
  assert.ok(!canLeaveSetup(at({ hub: 'unset', setupOpen: true })))
  assert.ok(!canLeaveSetup(at({ hub: 'checking', setupOpen: true })))
  assert.ok(!canLeaveSetup(at({ hub: 'open' })))
})
