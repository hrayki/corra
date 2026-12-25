import assert from 'node:assert/strict'
import test from 'node:test'
import { screenOf, type ScreenInputs } from '../src/lib/screen.ts'

const at = (i: Partial<ScreenInputs>): ScreenInputs => ({ hub: 'checking', local: false, offline: false, setupOpen: false, ...i })

test('a computer with its own runner is usable without the hub, unless you still have to sign in', () => {
  for (const hub of ['unset', 'unreachable', 'checking'] as const) {
    assert.equal(screenOf(at({ hub, local: true })), 'ready', hub)
    assert.notEqual(screenOf(at({ hub })), 'ready', hub)
  }
  assert.equal(screenOf(at({ hub: 'signin', local: true })), 'signin')
  assert.equal(screenOf(at({ hub: 'signin', local: true, offline: true })), 'ready')
})
