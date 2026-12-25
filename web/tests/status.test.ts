import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mostUrgent, shownStatus } from '../src/lib/status.ts'

test('a thread that waits for you says so, read or not, also from a collapsed project', () => {
  for (const [unread, open, settled] of [
    [true, false, false],
    [false, true, false],
    [false, false, true],
  ] as const)
    assert.equal(shownStatus('waiting', unread, open, settled), 'waiting')
  assert.equal(shownStatus('idle', true, false), 'done')
  assert.equal(mostUrgent(['done', 'running', 'waiting', 'error']), 'waiting')
  assert.equal(mostUrgent(['idle', 'done', 'running', 'error']), 'error')
})
